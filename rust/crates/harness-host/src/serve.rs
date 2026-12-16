//! HTTP + SSE server cho chat app native, có UI web và session thật.
//!
//! Bám `harness/serve.py`: session JSONL dùng chung, prompt chạy trong worker
//! tuần tự, sự kiện phát qua `/api/event` và `/api/chat/events`, Basic auth
//! `harness:<secret>`. UI nằm ở `web/index.html` + bundle TypeScript
//! `web/app.js` (JS thuần, không cần Node khi chạy).

use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::agent::{self, AgentConfig};
use crate::config::{is_free_model, Catalog, Settings, UserConfig, APPROVAL_MODES};
use crate::health::HealthStore;
use crate::json::{self, Json};
use crate::router::Router;
use crate::session::{self, Session};
use crate::tools::ToolRuntime;

const MAX_BODY_BYTES: usize = 32 * 1024 * 1024;
const MAX_MESSAGES: usize = 200;
const WALK_SKIP: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    "build",
    "dist",
    ".venv",
    "venv",
    "__pycache__",
];

pub struct ServeConfig {
    pub host: String,
    pub port: u16,
    pub secret: Option<String>,
    pub root: Option<PathBuf>,
}

struct State {
    settings: Settings,
    catalog: Catalog,
    user: Mutex<UserConfig>,
    secret: Option<String>,
    root: Option<PathBuf>,
    home: PathBuf,
    records: Mutex<BTreeMap<String, Arc<LiveSession>>>,
    requests: Mutex<BTreeMap<String, PendingRequest>>,
    bus: Bus,
    approval_timeout: Duration,
}

struct PendingRequest {
    kind: String,
    payload: Json,
    created_ms: u64,
    tx: Sender<Json>,
}

struct Meta {
    title: String,
    created_ms: u64,
    updated_ms: u64,
    archived: bool,
    provider_id: Option<String>,
    model_id: Option<String>,
    agent: String,
    outcome: String,
}

#[derive(Clone, Debug)]
struct PromptJob {
    text: String,
    content: Option<Json>,
}

struct LiveSession {
    session: Arc<Session>,
    meta: Mutex<Meta>,
    pending: AtomicUsize,
    cancel: Arc<AtomicBool>,
    queue: Mutex<VecDeque<PromptJob>>,
    worker_running: AtomicBool,
    /// Quyền đã duyệt trong phiên (action, scope) để không hỏi lại.
    approval_grants: Mutex<std::collections::BTreeSet<(String, String)>>,
}

#[derive(Default)]
struct Bus {
    subs: Mutex<Vec<Sender<Json>>>,
    seq: AtomicUsize,
}

impl Bus {
    fn publish(&self, kind: &str, data: Json) {
        let seq = self.seq.fetch_add(1, Ordering::Relaxed) as u64 + 1;
        let payload = session::object(vec![
            ("type", Json::Str(kind.to_string())),
            ("data", data),
            ("busSeq", Json::Num(seq as f64)),
        ]);
        let mut subs = self.subs.lock().unwrap_or_else(|err| err.into_inner());
        subs.retain(|sub| sub.send(payload.clone()).is_ok());
    }

    fn subscribe(&self) -> Receiver<Json> {
        let (tx, rx) = mpsc::channel();
        self.subs
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .push(tx);
        rx
    }
}

impl LiveSession {
    fn busy(&self) -> bool {
        self.pending.load(Ordering::Relaxed) > 0
    }

    fn to_json(&self, state: &State) -> Json {
        let meta = self.meta.lock().unwrap_or_else(|err| err.into_inner());
        let busy = self.busy();
        let updated = meta.updated_ms;
        let (provider, model) = match (&meta.provider_id, &meta.model_id) {
            (Some(provider), Some(model)) => (provider.clone(), model.clone()),
            _ => state.default_model(),
        };
        session::object(vec![
            ("id", Json::Str(self.session.id.clone())),
            (
                "title",
                Json::Str(if meta.title.is_empty() {
                    "Phiên mới".to_string()
                } else {
                    meta.title.clone()
                }),
            ),
            ("parentID", Json::Null),
            (
                "location",
                session::object(vec![(
                    "directory",
                    Json::Str(self.session.workdir.display().to_string()),
                )]),
            ),
            (
                "model",
                session::object(vec![
                    ("id", Json::Str(model)),
                    ("providerID", Json::Str(provider)),
                ]),
            ),
            ("agent", Json::Str(meta.agent.clone())),
            ("outcome", Json::Str(meta.outcome.clone())),
            (
                "time",
                session::object(vec![
                    ("updated", Json::Num(updated as f64)),
                    (
                        "busy",
                        Json::Num(if busy { updated as f64 } else { 0.0 }),
                    ),
                    (
                        "idle",
                        Json::Num(if busy { 0.0 } else { updated as f64 }),
                    ),
                    (
                        "archived",
                        Json::Num(if meta.archived { updated as f64 } else { 0.0 }),
                    ),
                ]),
            ),
        ])
    }

    /// Xếp prompt vào hàng đợi và bảo đảm chỉ một worker chạy cho mỗi phiên.
    fn enqueue(self: &Arc<Self>, state: &Arc<State>, text: String) {
        self.enqueue_job(state, PromptJob { text, content: None });
    }

    fn enqueue_job(self: &Arc<Self>, state: &Arc<State>, job: PromptJob) {
        {
            let mut meta = self.meta.lock().unwrap_or_else(|err| err.into_inner());
            meta.updated_ms = now_ms();
            meta.outcome.clear();
            if meta.title.is_empty() || meta.title == "Phiên mới" {
                meta.title = job.text
                    .lines()
                    .next()
                    .unwrap_or("")
                    .chars()
                    .take(60)
                    .collect();
            }
        }
        self.pending.fetch_add(1, Ordering::Relaxed);
        self.queue
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .push_back(job);
        state.publish(
            "session.updated",
            session::object(vec![
                ("sessionID", Json::Str(self.session.id.clone())),
                ("queued", Json::Bool(true)),
            ]),
        );
        state.save();

        if self.worker_running.swap(true, Ordering::SeqCst) {
            return;
        }
        let cell = Arc::clone(self);
        let state = Arc::clone(state);
        std::thread::spawn(move || loop {
            let job = cell
                .queue
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .pop_front();
            let Some(job) = job else {
                cell.worker_running.store(false, Ordering::SeqCst);
                // Có prompt chen vào đúng lúc worker vừa rỗng: nhận lại việc.
                if cell
                    .queue
                    .lock()
                    .unwrap_or_else(|err| err.into_inner())
                    .is_empty()
                {
                    break;
                }
                if cell.worker_running.swap(true, Ordering::SeqCst) {
                    break;
                }
                continue;
            };
            // Interrupt cũ không được giết prompt mới xếp hàng.
            cell.cancel.store(false, Ordering::Relaxed);
            {
                let mut meta = cell.meta.lock().unwrap_or_else(|err| err.into_inner());
                meta.updated_ms = now_ms();
            }
            state.publish(
                "session.updated",
                session::object(vec![
                    ("sessionID", Json::Str(cell.session.id.clone())),
                    ("running", Json::Bool(true)),
                ]),
            );
            // Một panic trong tool/parse không được phép làm `pending` kẹt mãi
            // (UI sẽ hiển thị "đang chạy…" vĩnh viễn). Bọc lại, luôn giảm
            // pending và luôn phát trạng thái idle.
            let turn = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run_turn(&state, &cell, &cell.session, &job);
            }));
            cell.pending.fetch_sub(1, Ordering::Relaxed);
            cell.cancel.store(false, Ordering::Relaxed);
            if turn.is_err() {
                let message = "lượt chạy panic; đã dọn trạng thái để phiên không kẹt";
                let _ = cell.session.append(
                    "error",
                    session::object(vec![
                        ("message", Json::Str(message.to_string())),
                        ("phase", Json::Str("panic".to_string())),
                    ]),
                );
                let _ = cell.session.append(
                    "turn.aborted",
                    session::object(vec![
                        ("reason", Json::Str("error".to_string())),
                        ("message", Json::Str(message.to_string())),
                    ]),
                );
                let mut meta = cell.meta.lock().unwrap_or_else(|err| err.into_inner());
                meta.outcome = "failed".to_string();
            }
            let outcome = {
                let mut meta = cell.meta.lock().unwrap_or_else(|err| err.into_inner());
                meta.updated_ms = now_ms();
                meta.outcome.clone()
            };
            let remaining = cell.pending.load(Ordering::Relaxed);
            state.publish(
                "session.updated",
                session::object(vec![
                    ("sessionID", Json::Str(cell.session.id.clone())),
                    ("outcome", Json::Str(outcome)),
                    ("running", Json::Bool(remaining > 0)),
                    ("busy", Json::Bool(remaining > 0)),
                    ("pending", Json::Num(remaining as f64)),
                ]),
            );
            state.save();
        });
    }

    fn interrupt(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// Áp model cho lượt chạy. Model của lượt trước chỉ dùng làm gợi ý (và cho
/// budget context); chỉ lựa chọn tường minh của người dùng mới được ghim.
/// Trước đây mọi session đã chạy xong đều bị ghim vào provider/model cũ, nên
/// khi model đó bị 429 router không còn fallback sang model free khác.
fn apply_session_route(
    settings: &mut Settings,
    meta_provider: Option<&str>,
    meta_model: Option<&str>,
    user_provider: String,
    user_model: String,
    user_pinned: bool,
) {
    // `settings.pinned` có thể đến từ HARNESS_PROVIDER/HARNESS_MODEL của server;
    // giữ nguyên lựa chọn đó. Chỉ khi không ghim cấu hình mới dùng model của
    // lượt trước làm gợi ý.
    if !settings.pinned {
        if let Some(provider) = meta_provider {
            settings.provider = provider.to_string();
        }
        if let Some(model) = meta_model {
            settings.model = model.to_string();
        }
    }
    if user_pinned {
        settings.provider = user_provider;
        settings.model = user_model;
    }
    settings.pinned = settings.pinned || user_pinned;
}

fn run_turn(state: &Arc<State>, live: &Arc<LiveSession>, session: &Session, job: &PromptJob) {
    let text = &job.text;
    let mut settings = state.settings.clone();
    settings.workdir = session.workdir.clone();
    settings.approval = state.user_approval();
    let (user_provider, user_model, user_pinned) = state.user_model();
    let mut agent = "build".to_string();
    {
        let meta = live.meta.lock().unwrap_or_else(|err| err.into_inner());
        apply_session_route(
            &mut settings,
            meta.provider_id.as_deref(),
            meta.model_id.as_deref(),
            user_provider,
            user_model,
            user_pinned,
        );
        if meta.agent == "plan" {
            agent = "plan".to_string();
        }
    }
    // Chế độ plan là chỉ đọc: ép gate sang `plan` bất kể cấu hình approval.
    let approval = if agent == "plan" {
        "plan".to_string()
    } else {
        settings.approval.clone()
    };
    let shell_enabled = std::env::var("HARNESS_SHELL")
        .map(|value| value != "0")
        .unwrap_or(true);
    let mut tools = match ToolRuntime::new(&settings.workdir, shell_enabled) {
        Ok(tools) => tools,
        Err(err) => {
            let _ = session.append(
                "error",
                session::object(vec![
                    ("message", Json::Str(err.clone())),
                    ("phase", Json::Str("tools".to_string())),
                ]),
            );
            let _ = session.append(
                "turn.aborted",
                session::object(vec![
                    ("reason", Json::Str("error".to_string())),
                    ("message", Json::Str(err)),
                ]),
            );
            let mut meta = live.meta.lock().unwrap_or_else(|err| err.into_inner());
            meta.outcome = "failed".to_string();
            return;
        }
    };
    {
        let approval_state = Arc::clone(state);
        let approval_live = Arc::clone(live);
        tools.set_checkpoint(state.home.join("checkpoints"), session.id.clone());
        tools.set_cancel(Arc::clone(&live.cancel));
        tools.set_approval(
            &approval,
            Some(Box::new(move |action: &str, detail: &str| {
                approval_state.request_approval(
                    &approval_live,
                    action,
                    detail,
                    &approval_live.cancel,
                )
            })),
        );
        let form_state = Arc::clone(state);
        let form_live = Arc::clone(live);
        tools.set_form(Some(Box::new(move |question: &str, options: &[String]| {
            form_state.request_form(&form_live, question, options, &form_live.cancel)
        })));
    }
    let health = HealthStore::new(Some(settings.health_path.clone()));
    let mut router = Router::new(&settings, &state.catalog, health);
    let mut config = AgentConfig::from_harness();
    config.stream = state.user_stream();
    config.tools = true;
    config.approval = approval.clone();
    config.agent = agent.clone();
    config.apply_model_budget(&settings.provider, &settings.model, &state.catalog);
    let watch_stop = Arc::new(AtomicBool::new(false));
    // Nếu run_turn panic, guard này dừng watcher để không rò thread.
    struct StopWatcher(Arc<AtomicBool>);
    impl Drop for StopWatcher {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }
    let _stop_watcher = StopWatcher(Arc::clone(&watch_stop));
    let watcher = {
        let state = Arc::clone(state);
        let watched = Arc::clone(&live.session);
        let stop = Arc::clone(&watch_stop);
        std::thread::spawn(move || {
            let mut last = watched
                .events()
                .last()
                .and_then(|event| event.get("seq"))
                .and_then(Json::as_u64)
                .unwrap_or(0);
            while !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(300));
                let events = watched.events();
                let seq = events
                    .last()
                    .and_then(|event| event.get("seq"))
                    .and_then(Json::as_u64)
                    .unwrap_or(last);
                if seq > last {
                    last = seq;
                    state.publish(
                        "session.updated",
                        session::object(vec![(
                            "sessionID",
                            Json::Str(watched.id.clone()),
                        )]),
                    );
                }
            }
        })
    };
    let prompt_content = job.content.clone();
    let result = agent::run_session_with_content(
        &mut router,
        &mut tools,
        session,
        text,
        prompt_content,
        &config,
        &live.cancel,
        &mut |kind, chunk| {
            let kind = match kind {
                crate::provider::DeltaKind::Content => "content",
                crate::provider::DeltaKind::Reasoning => "reasoning",
            };
            state.publish(
                "assistant.delta",
                session::object(vec![
                    ("sessionID", Json::Str(live.session.id.clone())),
                    ("kind", Json::Str(kind.to_string())),
                    ("text", Json::Str(chunk.to_string())),
                ]),
            );
        },
    );
    watch_stop.store(true, Ordering::Relaxed);
    let _ = watcher.join();
    let mut meta = live.meta.lock().unwrap_or_else(|err| err.into_inner());
    meta.outcome = result.outcome;
    if let Some(provider) = Some(result.provider).filter(|value| !value.is_empty()) {
        meta.provider_id = Some(provider);
    }
    if let Some(model) = Some(result.model).filter(|value| !value.is_empty()) {
        meta.model_id = Some(model);
    }
}

impl State {
    /// Provider/model đang có hiệu lực: cấu hình người dùng nếu đã chọn,
    /// ngược lại giữ route mặc định của server.
    fn user_model(&self) -> (String, String, bool) {
        let user = self.user.lock().unwrap_or_else(|err| err.into_inner());
        let (provider, model) = user.provider_model(&self.catalog, &self.settings);
        (provider, model, !user.provider.is_empty())
    }

    fn user_approval(&self) -> String {
        let user = self.user.lock().unwrap_or_else(|err| err.into_inner());
        user.approval_or(&self.settings.approval)
    }

    fn user_stream(&self) -> bool {
        let user = self.user.lock().unwrap_or_else(|err| err.into_inner());
        user.stream
    }

    fn default_model(&self) -> (String, String) {
        let (provider, model, pinned) = self.user_model();
        if pinned {
            return (provider, model);
        }
        self.settings
            .route_from_catalog(&self.catalog)
            .first()
            .cloned()
            .unwrap_or_else(|| (self.settings.provider.clone(), self.settings.model.clone()))
    }

    fn save(&self) {
        let records = self.records.lock().unwrap_or_else(|err| err.into_inner());
        let mut sessions = BTreeMap::new();
        for (id, record) in records.iter() {
            let meta = record.meta.lock().unwrap_or_else(|err| err.into_inner());
            sessions.insert(
                id.clone(),
                session::object(vec![
                    ("title", Json::Str(meta.title.clone())),
                    ("created_ms", Json::Num(meta.created_ms as f64)),
                    ("updated_ms", Json::Num(meta.updated_ms as f64)),
                    ("archived", Json::Bool(meta.archived)),
                    (
                        "provider_id",
                        meta.provider_id
                            .clone()
                            .map(Json::Str)
                            .unwrap_or(Json::Null),
                    ),
                    (
                        "model_id",
                        meta.model_id.clone().map(Json::Str).unwrap_or(Json::Null),
                    ),
                    ("agent", Json::Str(meta.agent.clone())),
                    ("outcome", Json::Str(meta.outcome.clone())),
                ]),
            );
        }
        drop(records);
        let payload = session::object(vec![
            ("version", Json::Num(1.0)),
            ("sessions", Json::Obj(sessions)),
        ]);
        let state_path = self.home.join("serve.json");
        if let Some(parent) = state_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let tmp = self.home.join("serve.tmp");
        if fs::write(&tmp, json::stringify(&payload)).is_ok() {
            let _ = fs::rename(&tmp, &state_path);
        }
    }

    fn publish(&self, kind: &str, data: Json) {
        self.bus.publish(kind, data);
    }

    // -- approval + form requests ---------------------------------------

    fn request(
        &self,
        live: &LiveSession,
        kind: &str,
        fields: Vec<(&str, Json)>,
        cancel: &AtomicBool,
    ) -> Option<Json> {
        let prefix = if kind == "approval" { "apr" } else { "frm" };
        let id = new_request_id(prefix);
        let mut payload = BTreeMap::from([
            ("id".to_string(), Json::Str(id.clone())),
            ("sessionID".to_string(), Json::Str(live.session.id.clone())),
        ]);
        for (key, value) in fields {
            payload.insert(key.to_string(), value);
        }
        let payload = Json::Obj(payload);
        let (tx, rx) = mpsc::channel();
        let requested = format!("{kind}.requested");
        self.requests
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .insert(
                id.clone(),
                PendingRequest {
                    kind: kind.to_string(),
                    payload: payload.clone(),
                    created_ms: now_ms(),
                    tx,
                },
            );
        let _ = live.session.append(&requested, payload.clone());
        self.publish(&requested, payload.clone());
        let deadline = Instant::now() + self.approval_timeout;
        let decision = loop {
            if cancel.load(Ordering::Relaxed) {
                break None;
            }
            if Instant::now() >= deadline {
                break None;
            }
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(value) => break Some(value),
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => break None,
            }
        };
        self.requests
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .remove(&id);
        let decided = format!("{kind}.decided");
        let approved = if kind == "form" {
            decision
                .as_ref()
                .map(|value| !matches!(value, Json::Null))
                .unwrap_or(false)
        } else {
            decision
                .as_ref()
                .and_then(Json::as_bool)
                .unwrap_or(false)
        };
        let data = session::object(vec![
            ("id", Json::Str(id)),
            ("sessionID", Json::Str(live.session.id.clone())),
            ("approved", Json::Bool(approved)),
            ("answer", decision.clone().unwrap_or(Json::Null)),
            ("timeout", Json::Bool(decision.is_none())),
        ]);
        let _ = live.session.append(&decided, data.clone());
        self.publish(&decided, data);
        decision
    }

    fn request_approval(
        &self,
        live: &LiveSession,
        action: &str,
        detail: &str,
        cancel: &AtomicBool,
    ) -> bool {
        let scope = crate::tools::ToolRuntime::approval_scope_public(action, detail);
        let key = (action.to_string(), scope.clone());
        {
            let grants = live.approval_grants.lock().unwrap_or_else(|err| err.into_inner());
            if grants.contains(&key) {
                return true;
            }
        }
        let result = self.request(
            live,
            "approval",
            vec![
                ("action", Json::Str(action.to_string())),
                ("detail", Json::Str(detail.to_string())),
                ("scope", Json::Str(scope.clone())),
            ],
            cancel,
        );
        let approved = result.and_then(|value| value.as_bool()).unwrap_or(false);
        if approved {
            let mut grants = live.approval_grants.lock().unwrap_or_else(|err| err.into_inner());
            grants.insert(key);
        }
        approved
    }

    fn request_form(
        &self,
        live: &LiveSession,
        question: &str,
        options: &[String],
        cancel: &AtomicBool,
    ) -> Option<String> {
        let result = self.request(
            live,
            "form",
            vec![
                ("question", Json::Str(question.to_string())),
                (
                    "options",
                    Json::Arr(options.iter().map(|value| Json::Str(value.clone())).collect()),
                ),
            ],
            cancel,
        );
        result.and_then(|value| value.as_str().map(str::to_string))
    }

    fn pending_requests(&self, approval: bool, session_id: &str) -> Vec<Json> {
        let requests = self.requests.lock().unwrap_or_else(|err| err.into_inner());
        let mut rows: Vec<(u64, Json)> = requests
            .values()
            .filter(|entry| {
                (entry.kind == "approval") == approval
                    && (session_id.is_empty()
                        || entry
                            .payload
                            .get("sessionID")
                            .and_then(Json::as_str)
                            == Some(session_id))
            })
            .map(|entry| (entry.created_ms, entry.payload.clone()))
            .collect();
        rows.sort_by_key(|(created, _)| *created);
        rows.into_iter().map(|(_, payload)| payload).collect()
    }

    fn decide_request(&self, approval: bool, id: &str, approved: bool, answer: Json) -> bool {
        let mut requests = self.requests.lock().unwrap_or_else(|err| err.into_inner());
        let Some(entry) = requests.get(id) else {
            return false;
        };
        if (entry.kind == "approval") != approval {
            return false;
        }
        let entry = requests.remove(id).expect("vừa kiểm tra tồn tại");
        drop(requests);
        let value = if approval { Json::Bool(approved) } else { answer };
        entry.tx.send(value).is_ok()
    }

    fn cancel_requests(&self, session_id: &str) {
        let mut requests = self.requests.lock().unwrap_or_else(|err| err.into_inner());
        let ids: Vec<String> = requests
            .values()
            .filter(|entry| {
                entry.payload.get("sessionID").and_then(Json::as_str) == Some(session_id)
            })
            .map(|entry| {
                entry
                    .payload
                    .get("id")
                    .and_then(Json::as_str)
                    .unwrap_or("")
                    .to_string()
            })
            .collect();
        for id in ids {
            if let Some(entry) = requests.remove(&id) {
                let value = if entry.kind == "approval" {
                    Json::Bool(false)
                } else {
                    Json::Null
                };
                let _ = entry.tx.send(value);
            }
        }
    }

    fn get(&self, id: &str) -> Option<Arc<LiveSession>> {
        self.records
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .get(id)
            .cloned()
    }

    fn busy_count(&self) -> usize {
        self.records
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .values()
            .filter(|record| record.busy())
            .count()
    }

    fn list(&self, archived: bool, order: &str, limit: usize) -> Vec<Arc<LiveSession>> {
        let mut rows: Vec<_> = self
            .records
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .values()
            .filter(|record| {
                let meta = record.meta.lock().unwrap_or_else(|err| err.into_inner());
                meta.archived == archived
            })
            .cloned()
            .collect();
        rows.sort_by_key(|record| {
            let meta = record.meta.lock().unwrap_or_else(|err| err.into_inner());
            meta.updated_ms
        });
        if order != "asc" {
            rows.reverse();
        }
        rows.truncate(limit.max(1));
        rows
    }

    fn create(&self, directory: &str, agent: &str) -> Result<Arc<LiveSession>, String> {
        let workdir = resolve_session_dir(&self.settings.workdir, directory);
        if !workdir.is_dir() {
            return Err(format!("thư mục không tồn tại: {}", workdir.display()));
        }
        let workdir = fs::canonicalize(&workdir)
            .map_err(|err| format!("không canonicalize được {}: {err}", workdir.display()))?;
        if let Some(root) = &self.root {
            if workdir != *root && !workdir.starts_with(root) {
                return Err(format!(
                    "thư mục ngoài --root {}: {} (chọn thư mục trong root hoặc bỏ --root)",
                    root.display(),
                    workdir.display()
                ));
            }
        }
        let id = session::new_session_id();
        let session = Session::create(&self.home, &workdir, Some(&id))?;
        let now = now_ms();
        let title = derive_title(&session);
        let record = Arc::new(LiveSession {
            session: Arc::new(session),
            meta: Mutex::new(Meta {
                title,
                created_ms: now,
                updated_ms: now,
                archived: false,
                provider_id: None,
                model_id: None,
                agent: if agent == "plan" {
                    "plan".to_string()
                } else {
                    "build".to_string()
                },
                outcome: String::new(),
            }),
            pending: AtomicUsize::new(0),
            cancel: Arc::new(AtomicBool::new(false)),
            queue: Mutex::new(VecDeque::new()),
            worker_running: AtomicBool::new(false),
            approval_grants: Mutex::new(std::collections::BTreeSet::new()),
        });
        self.records
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .insert(id, Arc::clone(&record));
        self.save();
        self.publish(
            "session.updated",
            session::object(vec![
                ("sessionID", Json::Str(record.session.id.clone())),
                ("created", Json::Bool(true)),
            ]),
        );
        Ok(record)
    }

    fn delete(&self, id: &str) -> bool {
        let record = self
            .records
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .remove(id);
        let Some(record) = record else {
            return false;
        };
        record.interrupt();
        self.cancel_requests(id);
        let _ = fs::remove_dir_all(&record.session.directory);
        self.save();
        self.publish(
            "session.updated",
            session::object(vec![
                ("sessionID", Json::Str(id.to_string())),
                ("deleted", Json::Bool(true)),
            ]),
        );
        true
    }
}

fn derive_title(session: &Session) -> String {
    for event in session.events() {
        if event.get("type").and_then(Json::as_str) == Some("user.message") {
            let text = event
                .get("data")
                .and_then(|data| data.get("text"))
                .and_then(Json::as_str)
                .unwrap_or("");
            let first = text.lines().next().unwrap_or("").trim();
            if !first.is_empty() {
                return first.chars().take(60).collect();
            }
        }
    }
    "Phiên mới".to_string()
}

/// Client đóng kết nối (đổi trang, EventSource reconnect, tab bị kill) là
/// chuyện bình thường, không phải lỗi server; đừng làm rác log.
fn client_disconnected(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains("broken pipe")
        || lower.contains("connection reset")
        || lower.contains("connection aborted")
        || lower.contains("os error 32")
        || lower.contains("os error 54")
        || lower.contains("os error 104")
}

pub fn run(settings: Settings, catalog: Catalog, config: ServeConfig) -> Result<(), String> {
    settings.ensure_workdir()?;
    let home = settings.session_home.clone();
    let root = match config.root {
        Some(root) => Some(
            fs::canonicalize(&root)
                .map_err(|err| format!("root không dùng được {}: {err}", root.display()))?,
        ),
        None => None,
    };
    let state = Arc::new(load_state(settings, catalog, config.secret, root, home)?);
    let listener = TcpListener::bind((config.host.as_str(), config.port))
        .map_err(|err| format!("không bind được {}:{}: {err}", config.host, config.port))?;
    let address = listener
        .local_addr()
        .map_err(|err| format!("không đọc được địa chỉ: {err}"))?;
    let display = if let Some(rest) = address.to_string().strip_prefix("0.0.0.0:") {
        format!("127.0.0.1:{rest}")
    } else {
        address.to_string().replacen("[::]:", "[::1]:", 1)
    };
    println!("[serve] http://{display}");
    println!("  ui      : http://{display}/");
    println!("  workdir : {}", state.settings.workdir.display());
    match &state.secret {
        Some(secret) => {
            let token = url_encode(secret);
            println!("  link    : http://{display}/?token={token}");
            println!("  link2   : http://harness:{}@{display}/  (fallback, có thể bị browser hỏi)", userinfo_encode(secret));
            println!("  auth    : token URL ?token=... (hoặc Basic harness:<secret>)");
        }
        None => println!("  auth    : TẮT (--no-auth)"),
    }
    let web = web_root();
    if web.join("index.html").is_file() {
        println!("  web     : {}", web.display());
    } else {
        println!("  web     : (nhúng sẵn trong binary)");
    }
    println!("  Ctrl+C để dừng");

    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                let state = Arc::clone(&state);
                std::thread::spawn(move || {
                    if let Err(err) = handle(stream, state) {
                        if !client_disconnected(&err) {
                            eprintln!("[serve] lỗi kết nối: {err}");
                        }
                    }
                });
            }
            Err(err) => eprintln!("[serve] accept lỗi: {err}"),
        }
    }
    Ok(())
}

fn load_state(
    settings: Settings,
    catalog: Catalog,
    secret: Option<String>,
    root: Option<PathBuf>,
    home: PathBuf,
) -> Result<State, String> {
    let mut user = UserConfig::load(&home);
    user.apply_env(&catalog);
    // File cấu hình cũ/hỏng hoặc thiếu token không được làm server chọn
    // provider không dùng được; khi lưu từ UI sẽ có thông báo rõ hơn.
    if !user.provider.is_empty() && !catalog.has_key(&user.provider) {
        user.provider.clear();
        user.model.clear();
    }
    if !user.provider.is_empty() {
        match catalog.provider(&user.provider) {
            Some(spec) => {
                if !spec.models.is_empty()
                    && !spec.models.iter().any(|model| model.id == user.model)
                {
                    user.model = spec.models[0].id.clone();
                }
            }
            None => {
                user.provider.clear();
                user.model.clear();
            }
        }
    }
    if !user.approval.is_empty() && !APPROVAL_MODES.contains(&user.approval.as_str()) {
        user.approval.clear();
    }
    let mut saved: BTreeMap<String, Json> = BTreeMap::new();
    let state_path = home.join("serve.json");
    if let Ok(raw) = fs::read_to_string(&state_path) {
        if let Ok(parsed) = json::parse(&raw) {
            if let Some(sessions) = parsed.get("sessions").and_then(Json::as_obj) {
                saved = sessions.clone();
            }
        }
    }

    let mut records = BTreeMap::new();
    let sessions_dir = home.join("sessions");
    if let Ok(entries) = fs::read_dir(&sessions_dir) {
        let mut dirs: Vec<_> = entries.flatten().map(|entry| entry.path()).collect();
        dirs.sort();
        for directory in dirs {
            if !directory.is_dir() || !directory.join("meta.json").is_file() {
                continue;
            }
            let Ok(session) = Session::load(&directory) else {
                continue;
            };
            let record = saved.get(&session.id);
            let created_ms = record
                .and_then(|row| row.get("created_ms"))
                .and_then(Json::as_u64)
                .unwrap_or_else(|| session::iso_to_ms(Some(&session.created)));
            let updated_ms = record
                .and_then(|row| row.get("updated_ms"))
                .and_then(Json::as_u64)
                .unwrap_or(created_ms);
            let mut title = record
                .and_then(|row| row.get("title"))
                .and_then(Json::as_str)
                .unwrap_or("")
                .to_string();
            if title.is_empty() || title == "Phiên mới" {
                title = derive_title(&session);
            }
            let meta = Meta {
                title,
                created_ms,
                updated_ms,
                archived: record
                    .and_then(|row| row.get("archived"))
                    .and_then(Json::as_bool)
                    .unwrap_or(false),
                provider_id: record
                    .and_then(|row| row.get("provider_id"))
                    .and_then(Json::as_str)
                    .map(|value| value.to_string()),
                model_id: record
                    .and_then(|row| row.get("model_id"))
                    .and_then(Json::as_str)
                    .map(|value| value.to_string()),
                agent: record
                    .and_then(|row| row.get("agent"))
                    .and_then(Json::as_str)
                    .unwrap_or("build")
                    .to_string(),
                outcome: record
                    .and_then(|row| row.get("outcome"))
                    .and_then(Json::as_str)
                    .unwrap_or("")
                    .to_string(),
            };
            let id = session.id.clone();
            records.insert(
                id,
                Arc::new(LiveSession {
                    session: Arc::new(session),
                    meta: Mutex::new(meta),
                    pending: AtomicUsize::new(0),
                    cancel: Arc::new(AtomicBool::new(false)),
                    queue: Mutex::new(VecDeque::new()),
                    worker_running: AtomicBool::new(false),
                    approval_grants: Mutex::new(std::collections::BTreeSet::new()),
                }),
            );
        }
    }
    Ok(State {
        settings,
        catalog,
        user: Mutex::new(user),
        secret,
        root,
        home,
        records: Mutex::new(records),
        requests: Mutex::new(BTreeMap::new()),
        bus: Bus::default(),
        approval_timeout: Duration::from_secs(
            crate::toml_lite::get_i64(
                &crate::config::load_harness_table(),
                "permissions.approval_timeout_s",
                300,
            )
            .clamp(5, 3_600) as u64,
        ),
    })
}

struct Request {
    method: String,
    path: String,
    query: BTreeMap<String, String>,
    headers: BTreeMap<String, String>,
}

fn handle(mut stream: TcpStream, state: Arc<State>) -> Result<(), String> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let mut reader = BufReader::new(stream.try_clone().map_err(|err| err.to_string())?);

    let mut request_line = String::new();
    if reader
        .read_line(&mut request_line)
        .map_err(|err| err.to_string())?
        == 0
    {
        return Ok(());
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("/");

    let mut headers: BTreeMap<String, String> = BTreeMap::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).map_err(|err| err.to_string())? == 0 {
            break;
        }
        if line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }

    let (raw_path, raw_query) = target.split_once('?').unwrap_or((target, ""));
    let path = percent_decode(raw_path);
    let query = parse_query(raw_query);

    if method == "OPTIONS" {
        return write_empty(&mut stream, 204);
    }

    if !authorized(&state, &headers, &query) {
        return unauthorized(&mut stream, &path);
    }

    let body = read_body(&mut reader, &headers).unwrap_or(Json::object());
    route(&mut stream, &state, Request {
        method,
        path,
        query,
        headers,
    }, body)
}

fn read_body(
    reader: &mut BufReader<TcpStream>,
    headers: &BTreeMap<String, String>,
) -> Result<Json, String> {
    let length = headers
        .get("content-length")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(0);
    if length == 0 {
        return Ok(Json::object());
    }
    if length > MAX_BODY_BYTES {
        return Err("body quá lớn".to_string());
    }
    let mut raw = vec![0u8; length];
    reader
        .read_exact(&mut raw)
        .map_err(|err| format!("không đọc được body: {err}"))?;
    let text = String::from_utf8_lossy(&raw);
    if text.trim().is_empty() {
        return Ok(Json::object());
    }
    match json::parse(&text) {
        Ok(value @ Json::Obj(_)) => Ok(value),
        Ok(_) => Ok(Json::object()),
        Err(err) => Err(format!("JSON không hợp lệ: {err}")),
    }
}

fn route(
    stream: &mut TcpStream,
    state: &Arc<State>,
    request: Request,
    body: Json,
) -> Result<(), String> {
    let method = request.method.as_str();
    let path = request.path.as_str();
    let segments: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();

    let last_event_id = request
        .headers
        .get("last-event-id")
        .and_then(|v| v.parse::<u64>().ok());
    match segments.as_slice() {
        ["api", "chat", rest @ ..] => {
            chat_route(stream, state, method, rest, &request.query, body, last_event_id)
        }
        ["api", "info"] if method == "GET" => write_json(
            stream,
            200,
            &info_payload(&state.settings, state.root.as_deref()),
        ),
        ["api", "settings"] => {
            if method == "GET" {
                write_json(stream, 200, &data(settings_payload(state)))
            } else if method == "POST" || method == "PATCH" {
                match update_settings(state, &body) {
                    Ok(payload) => write_json(stream, 200, &data(payload)),
                    Err(err) => write_json(stream, 400, &error_payload(400, &err)),
                }
            } else {
                write_json(
                    stream,
                    405,
                    &error_payload(405, &format!("không hỗ trợ {method} {path}")),
                )
            }
        }
        ["api", "event"] if method == "GET" => {
            stream_sse(
                stream,
                state,
                request.query.get("sessionID").map(String::as_str),
                last_event_id,
            )
        }
        ["api", "session"] if method == "GET" => {
            if request
                .query
                .get("parentID")
                .map(|value| value != "" && value != "null")
                .unwrap_or(false)
            {
                return write_json(stream, 200, &data_array(Vec::new()));
            }
            let archived = request
                .query
                .get("archived")
                .map(|value| value.eq_ignore_ascii_case("true"))
                .unwrap_or(false);
            let order = request
                .query
                .get("order")
                .map(String::as_str)
                .unwrap_or("desc");
            let limit = query_u64(&request.query, "limit", 100).clamp(1, 1000) as usize;
            let rows: Vec<_> = state
                .list(archived, order, limit)
                .iter()
                .map(|record| record.to_json(state))
                .collect();
            write_json(stream, 200, &data_array(rows))
        }
        ["api", "session"] if method == "POST" => {
            let directory = body
                .get("location")
                .and_then(|location| location.get("directory"))
                .and_then(Json::as_str)
                .or_else(|| request.query.get("directory").map(String::as_str))
                .unwrap_or_else(|| {
                    state
                        .settings
                        .workdir
                        .to_str()
                        .unwrap_or(".")
                });
            match state.create(
                directory,
                body.get("agent").and_then(Json::as_str).unwrap_or("build"),
            ) {
                Ok(record) => write_json(stream, 200, &data(record.to_json(state))),
                Err(err) => write_json(stream, 400, &error_payload(400, &err)),
            }
        }
        ["api", "session", "active"] if method == "GET" => {
            let mut map = BTreeMap::new();
            for record in state
                .records
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .values()
            {
                if record.busy() {
                    map.insert(
                        record.session.id.clone(),
                        session::object(vec![("running", Json::Bool(true))]),
                    );
                }
            }
            write_json(
                stream,
                200,
                &session::object(vec![("data", Json::Obj(map))]),
            )
        }
        ["api", "model"] if method == "GET" => {
            write_json(stream, 200, &model_payload(state, false))
        }
        ["api", "model", "default"] if method == "GET" => {
            write_json(stream, 200, &model_payload(state, true))
        }
        ["api", "agent"] if method == "GET" => write_json(stream, 200, &agents_payload()),
        ["api", "command"] | ["api", "skill"] if method == "GET" => {
            let kind = if segments[1] == "command" {
                "command"
            } else {
                "skill"
            };
            let directory = request
                .query
                .get("directory")
                .cloned()
                .unwrap_or_else(|| state.settings.workdir.display().to_string());
            write_json(
                stream,
                200,
                &data_array(discover_prompts(&directory, kind)),
            )
        }
        ["api", "permission", "request"] if method == "GET" => {
            let session_id = request
                .query
                .get("sessionID")
                .map(String::as_str)
                .unwrap_or("");
            write_json(
                stream,
                200,
                &data_array(state.pending_requests(true, session_id)),
            )
        }
        ["api", "form"] if method == "GET" => {
            let session_id = request
                .query
                .get("sessionID")
                .map(String::as_str)
                .unwrap_or("");
            write_json(
                stream,
                200,
                &data_array(state.pending_requests(false, session_id)),
            )
        }
        ["api", "fs", "find"] if method == "GET" => {
            match find_files(state, &request.query) {
                Ok(items) => write_json(stream, 200, &data_array(items)),
                Err(err) => write_json(stream, 400, &error_payload(400, &err)),
            }
        }
        ["api", "shell", id] if method == "GET" => write_shell(stream, state, None, id),
        ["api", "shell", _] => write_empty(stream, 204),
        ["api", "experimental", "session", id] if method == "GET" => {
            let Some(record) = state.get(id) else {
                return write_json(stream, 404, &error_payload(404, "không có phiên"));
            };
            write_json(
                stream,
                200,
                &data(session::object(vec![
                    ("session", record.to_json(state)),
                    (
                        "messages",
                        Json::Arr(record.session.ui_messages()),
                    ),
                ])),
            )
        }
        ["api", "session", id, rest @ ..] if !rest.is_empty() => {
            let Some(record) = state.get(id) else {
                return write_json(stream, 404, &error_payload(404, "không có phiên"));
            };
            session_route(stream, state, &record, method, rest, &request.query, body)
        }
        ["api", "session", id] => {
            let Some(record) = state.get(id) else {
                return write_json(stream, 404, &error_payload(404, "không có phiên"));
            };
            match method {
                "GET" => write_json(stream, 200, &data(record.to_json(state))),
                "PATCH" => {
                    {
                        let mut meta =
                            record.meta.lock().unwrap_or_else(|err| err.into_inner());
                        if let Some(title) = body.get("title").and_then(Json::as_str) {
                            meta.title = title.chars().take(200).collect();
                        }
                        if let Some(archived) = body.get("archived").and_then(Json::as_bool) {
                            meta.archived = archived;
                        }
                        meta.updated_ms = now_ms();
                    }
                    state.save();
                    state.publish(
                        "session.updated",
                        session::object(vec![(
                            "sessionID",
                            Json::Str(record.session.id.clone()),
                        )]),
                    );
                    write_json(stream, 200, &data(record.to_json(state)))
                }
                "DELETE" => {
                    state.delete(id);
                    write_empty(stream, 204)
                }
                _ => write_json(
                    stream,
                    404,
                    &error_payload(404, &format!("không hỗ trợ {method} {path}")),
                ),
            }
        }
        _ if method == "GET" => serve_static(stream, path),
        _ => write_json(
            stream,
            404,
            &error_payload(404, &format!("không hỗ trợ {method} {path}")),
        ),
    }
}

fn chat_route(
    stream: &mut TcpStream,
    state: &Arc<State>,
    method: &str,
    rest: &[&str],
    query: &BTreeMap<String, String>,
    body: Json,
    last_event_id: Option<u64>,
) -> Result<(), String> {
    match (rest, method) {
        (["health"], "GET") => {
            let (provider, model) = state.default_model();
            write_json(
                stream,
                200,
                &data(session::object(vec![
                    ("ok", Json::Bool(true)),
                    ("name", Json::Str("free-agent-harness".to_string())),
                    (
                        "version",
                        Json::Str(env!("CARGO_PKG_VERSION").to_string()),
                    ),
                    (
                        "workdir",
                        Json::Str(state.settings.workdir.display().to_string()),
                    ),
                    (
                        "root",
                        state
                            .root
                            .as_ref()
                            .map(|root| Json::Str(root.display().to_string()))
                            .unwrap_or(Json::Null),
                    ),
                    (
                        "model",
                        session::object(vec![
                            ("providerID", Json::Str(provider)),
                            ("modelID", Json::Str(model)),
                        ]),
                    ),
                    ("approval", Json::Str(state.user_approval())),
                    ("active", Json::Num(state.busy_count() as f64)),
                ])),
            )
        }
        (["events"], "GET") => {
            stream_sse(
                stream,
                state,
                query.get("sessionID").map(String::as_str),
                last_event_id,
            )
        }
        (["models"], "GET") => write_json(stream, 200, &model_payload(state, false)),
        (["agents"], "GET") => write_json(stream, 200, &agents_payload()),
        (["commands"], "GET") | (["skills"], "GET") => {
            let kind = if rest[0] == "commands" { "command" } else { "skill" };
            let directory = query
                .get("directory")
                .cloned()
                .unwrap_or_else(|| state.settings.workdir.display().to_string());
            write_json(
                stream,
                200,
                &data_array(discover_prompts(&directory, kind)),
            )
        }
        (["approvals"], "GET") => {
            let session_id = query.get("sessionID").map(String::as_str).unwrap_or("");
            write_json(stream, 200, &data_array(state.pending_requests(true, session_id)))
        }
        (["forms"], "GET") => {
            let session_id = query.get("sessionID").map(String::as_str).unwrap_or("");
            write_json(stream, 200, &data_array(state.pending_requests(false, session_id)))
        }
        (["sessions"], "GET") => {
            let archived_raw = query
                .get("archived")
                .map(String::as_str)
                .unwrap_or("false");
            let order = query.get("order").map(String::as_str).unwrap_or("desc");
            let limit = query_u64(query, "limit", 100).clamp(1, 1000) as usize;
            let mut rows = if archived_raw == "all" {
                let mut all = state.list(false, order, limit);
                all.extend(state.list(true, order, limit));
                all
            } else {
                state.list(archived_raw.eq_ignore_ascii_case("true"), order, limit)
            };
            rows.sort_by_key(|record| {
                record
                    .meta
                    .lock()
                    .unwrap_or_else(|err| err.into_inner())
                    .updated_ms
            });
            if order != "asc" {
                rows.reverse();
            }
            rows.truncate(limit);
            let out: Vec<Json> = rows.iter().map(|record| record.to_json(state)).collect();
            write_json(stream, 200, &data_array(out))
        }
        (["sessions"], "POST") => {
            let directory = body
                .get("location")
                .and_then(|location| location.get("directory"))
                .and_then(Json::as_str)
                .or_else(|| body.get("directory").and_then(Json::as_str))
                .unwrap_or_else(|| {
                    state.settings.workdir.to_str().unwrap_or(".")
                });
            match state.create(
                directory,
                body.get("agent").and_then(Json::as_str).unwrap_or("build"),
            ) {
                Ok(record) => {
                    if let Some(title) = body.get("title").and_then(Json::as_str) {
                        if !title.trim().is_empty() {
                            let mut meta =
                                record.meta.lock().unwrap_or_else(|err| err.into_inner());
                            meta.title = title.trim().chars().take(200).collect();
                            drop(meta);
                            state.save();
                        }
                    }
                    write_json(stream, 200, &data(record.to_json(state)))
                }
                Err(err) => write_json(stream, 400, &error_payload(400, &err)),
            }
        }
        (["shells", id], "GET") => write_shell(stream, state, None, id),
        (["sessions", id], method) => {
            let Some(record) = state.get(id) else {
                return write_json(stream, 404, &error_payload(404, "không có phiên"));
            };
            match method {
                "GET" => write_json(stream, 200, &data(record.to_json(state))),
                "PATCH" => {
                    {
                        let mut meta =
                            record.meta.lock().unwrap_or_else(|err| err.into_inner());
                        if let Some(title) = body.get("title").and_then(Json::as_str) {
                            meta.title = title.chars().take(200).collect();
                        }
                        if let Some(archived) = body.get("archived").and_then(Json::as_bool) {
                            meta.archived = archived;
                        }
                        meta.updated_ms = now_ms();
                    }
                    state.save();
                    state.publish(
                        "session.updated",
                        session::object(vec![(
                            "sessionID",
                            Json::Str(record.session.id.clone()),
                        )]),
                    );
                    write_json(stream, 200, &data(record.to_json(state)))
                }
                "DELETE" => {
                    state.delete(id);
                    write_empty(stream, 204)
                }
                _ => write_json(
                    stream,
                    404,
                    &error_payload(404, &format!("không hỗ trợ {method} /api/chat/sessions/{id}")),
                ),
            }
        }
        (["sessions", id, tail @ ..], method) if !tail.is_empty() => {
            let Some(record) = state.get(id) else {
                return write_json(stream, 404, &error_payload(404, "không có phiên"));
            };
            chat_session_route(stream, state, &record, method, tail, query, body)
        }
        _ => write_json(
            stream,
            404,
            &error_payload(404, &format!("không hỗ trợ {method} /api/chat/{}", rest.join("/"))),
        ),
    }
}

fn chat_session_route(
    stream: &mut TcpStream,
    state: &Arc<State>,
    record: &Arc<LiveSession>,
    method: &str,
    tail: &[&str],
    query: &BTreeMap<String, String>,
    body: Json,
) -> Result<(), String> {
    match (tail, method) {
        (["messages"], "GET") => {
            let mut rows = record.session.ui_messages();
            if query.get("order").map(String::as_str).unwrap_or("asc") == "desc" {
                rows.reverse();
            }
            let limit = query_u64(query, "limit", 200).clamp(1, 500) as usize;
            let cursor = query_u64(query, "cursor", 0) as usize;
            let page: Vec<Json> = rows.iter().skip(cursor).take(limit).cloned().collect();
            let mut payload = BTreeMap::from([("data".to_string(), Json::Arr(page))]);
            if cursor + limit < rows.len() {
                payload.insert(
                    "cursor".to_string(),
                    session::object(vec![(
                        "next",
                        Json::Str((cursor + limit).to_string()),
                    )]),
                );
            }
            write_json(stream, 200, &Json::Obj(payload))
        }
        (["messages"], "POST") => {
            let text = body
                .get("text")
                .or_else(|| body.get("prompt"))
                .map(|value| match value {
                    Json::Str(text) => text.clone(),
                    other => json::stringify(other),
                })
                .unwrap_or_default()
                .trim()
                .to_string();
            let mut images = extract_images(&body);
            // Also accept OpenAI-like content parts in `content`
            if let Some(parts) = body.get("content").and_then(Json::as_arr) {
                for p in parts {
                    let ptype = p.get("type").and_then(Json::as_str).unwrap_or("");
                    if ptype == "image_url" {
                        if let Some(url) = p.get("image_url").and_then(|v| v.get("url")).and_then(Json::as_str) {
                            if url.starts_with("data:image/") || url.starts_with("http") { images.push(url.to_string()); }
                        }
                    } else if ptype == "input_image" {
                        if let Some(url) = p.get("image_url").and_then(Json::as_str) {
                            if url.starts_with("data:image/") || url.starts_with("http") { images.push(url.to_string()); }
                        }
                    }
                }
            }
            if text.is_empty() && images.is_empty() {
                return write_json(stream, 400, &error_payload(400, "prompt rỗng"));
            }
            record.enqueue_job(state, build_prompt_job(text, images));
            write_json(
                stream,
                200,
                &data(session::object(vec![
                    ("id", Json::Str(format!("msg_{}", now_ms()))),
                    ("queued", Json::Bool(true)),
                ])),
            )
        }
        (["events"], "GET") => {
            let after = query_u64(query, "after", 0);
            let limit = query_u64(query, "limit", 1000).clamp(1, 5000) as usize;
            let rows: Vec<Json> = record
                .session
                .events()
                .into_iter()
                .filter(|event| {
                    event.get("seq").and_then(Json::as_u64).unwrap_or(0) > after
                })
                .take(limit)
                .collect();
            write_json(stream, 200, &data_array(rows))
        }
        (["interrupt"], "POST") => {
            record.interrupt();
            state.cancel_requests(&record.session.id);
            write_empty(stream, 204)
        }
        (["model"], "POST") => {
            let model = body.get("model").unwrap_or(&body);
            let provider = model
                .get("providerID")
                .and_then(Json::as_str)
                .unwrap_or("");
            let model_id = model
                .get("modelID")
                .and_then(Json::as_str)
                .or_else(|| model.get("id").and_then(Json::as_str))
                .unwrap_or("");
            if provider.is_empty() || model_id.is_empty() {
                return write_json(
                    stream,
                    400,
                    &error_payload(400, "thiếu providerID/modelID"),
                );
            }
            {
                let mut meta = record.meta.lock().unwrap_or_else(|err| err.into_inner());
                meta.provider_id = Some(provider.to_string());
                meta.model_id = Some(model_id.to_string());
                meta.updated_ms = now_ms();
            }
            state.save();
            state.publish(
                "session.updated",
                session::object(vec![(
                    "sessionID",
                    Json::Str(record.session.id.clone()),
                )]),
            );
            write_empty(stream, 204)
        }
        (["agent"], "POST") => {
            let agent = body
                .get("agent")
                .or_else(|| body.get("name"))
                .and_then(Json::as_str)
                .unwrap_or("")
                .trim();
            if agent.is_empty() {
                return write_json(stream, 400, &error_payload(400, "thiếu agent"));
            }
            {
                let mut meta = record.meta.lock().unwrap_or_else(|err| err.into_inner());
                meta.agent = agent.to_string();
                meta.updated_ms = now_ms();
            }
            state.save();
            state.publish(
                "session.updated",
                session::object(vec![(
                    "sessionID",
                    Json::Str(record.session.id.clone()),
                )]),
            );
            write_empty(stream, 204)
        }
        (["approvals", id], "POST") => {
            let approved = body
                .get("approved")
                .and_then(Json::as_bool)
                .unwrap_or(false);
            if state.decide_request(true, id, approved, Json::Null) {
                write_empty(stream, 204)
            } else {
                write_json(stream, 404, &error_payload(404, "không có yêu cầu phê duyệt"))
            }
        }
        (["forms", id], "POST") => {
            let answer = body.get("answer").cloned().unwrap_or(Json::Null);
            if state.decide_request(false, id, true, answer) {
                write_empty(stream, 204)
            } else {
                write_json(stream, 404, &error_payload(404, "không có form đang chờ"))
            }
        }
        (["command"], "POST") | (["skill"], "POST") => {
            let kind = tail[0];
            let name = body
                .get("name")
                .and_then(Json::as_str)
                .unwrap_or("")
                .trim();
            let text = body
                .get("text")
                .or_else(|| body.get("prompt"))
                .and_then(Json::as_str)
                .unwrap_or("")
                .trim();
            if name.is_empty() {
                return write_json(stream, 400, &error_payload(400, "tên rỗng"));
            }
            let content = prompt_content(&record.session.workdir, kind, name);
            let prompt = match content {
                Some(content) if text.is_empty() => content,
                Some(content) => format!("{content}\n\n{text}"),
                None => format!("/{name} {text}").trim().to_string(),
            };
            record.enqueue(state, prompt);
            write_json(
                stream,
                200,
                &data(session::object(vec![
                    ("id", Json::Str(format!("msg_{}", now_ms()))),
                    ("queued", Json::Bool(true)),
                ])),
            )
        }
        (["shells", id], "GET") => write_shell(stream, state, Some(record), id),
        _ => write_json(
            stream,
            404,
            &error_payload(404, &format!("không hỗ trợ {method} /{}", tail.join("/"))),
        ),
    }
}

fn write_shell(
    stream: &mut TcpStream,
    state: &Arc<State>,
    only: Option<&Arc<LiveSession>>,
    call_id: &str,
) -> Result<(), String> {
    let records: Vec<Arc<LiveSession>> = match only {
        Some(record) => vec![Arc::clone(record)],
        None => state
            .records
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .values()
            .cloned()
            .collect(),
    };
    for record in records {
        let mut call: Option<Json> = None;
        let mut result: Option<Json> = None;
        for event in record.session.events() {
            let data = event.get("data").unwrap_or(&Json::Null);
            if data.get("id").and_then(Json::as_str) != Some(call_id) {
                continue;
            }
            match event.get("type").and_then(Json::as_str) {
                Some("tool.call") => call = Some(data.clone()),
                Some("tool.result") => result = Some(data.clone()),
                _ => {}
            }
        }
        if call.is_none() && result.is_none() {
            continue;
        }
        let command = call
            .as_ref()
            .and_then(|call| call.get("arguments"))
            .and_then(|args| args.get("command"))
            .and_then(Json::as_str)
            .unwrap_or("");
        let output = result
            .as_ref()
            .and_then(|result| result.get("output"))
            .and_then(Json::as_str)
            .unwrap_or("");
        let status = match &result {
            None => "running",
            Some(result) if result.get("ok").and_then(Json::as_bool).unwrap_or(false) => {
                "completed"
            }
            Some(_) => "error",
        };
        let exit = result
            .as_ref()
            .and_then(|result| result.get("exit_code"))
            .cloned()
            .unwrap_or(Json::Null);
        return write_json(
            stream,
            200,
            &data(session::object(vec![
                ("id", Json::Str(call_id.to_string())),
                ("sessionID", Json::Str(record.session.id.clone())),
                ("command", Json::Str(command.to_string())),
                ("output", Json::Str(output.to_string())),
                ("cursor", Json::Num(output.len() as f64)),
                ("size", Json::Num(output.len() as f64)),
                ("status", Json::Str(status.to_string())),
                ("exit", exit),
            ])),
        );
    }
    write_json(stream, 404, &error_payload(404, &format!("không có shell {call_id}")))
}

fn discover_prompts(workdir: &str, kind: &str) -> Vec<Json> {
    let base = PathBuf::from(workdir);
    let mut rows: Vec<Json> = Vec::new();
    if kind == "command" {
        for (id, description) in [
            ("build", "Thực thi thay đổi trong workspace."),
            ("plan", "Chỉ phân tích và lập kế hoạch, không sửa file."),
        ] {
            rows.push(session::object(vec![
                ("id", Json::Str(id.to_string())),
                ("name", Json::Str(id.to_string())),
                ("title", Json::Str(id.to_string())),
                ("description", Json::Str(description.to_string())),
                ("kind", Json::Str(kind.to_string())),
                ("source", Json::Str("builtin".to_string())),
                ("path", Json::Null),
            ]));
        }
    }
    for directory in [base.join(".harness").join(kind), base.join(".harness").join(format!("{kind}s"))] {
        let Ok(entries) = fs::read_dir(&directory) else {
            continue;
        };
        let mut paths: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("md"))
            .collect();
        paths.sort();
        for path in paths {
            let stem = path
                .file_stem()
                .and_then(|name| name.to_str())
                .unwrap_or("")
                .to_string();
            let raw = fs::read_to_string(&path).unwrap_or_default();
            let mut title = String::new();
            let mut description = String::new();
            for line in raw.lines() {
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                if title.is_empty() && line.starts_with('#') {
                    title = line.trim_start_matches('#').trim().to_string();
                } else if !title.is_empty() && !line.starts_with('#') {
                    description = line.to_string();
                    break;
                }
            }
            rows.push(session::object(vec![
                ("id", Json::Str(stem.clone())),
                ("name", Json::Str(stem.clone())),
                ("title", Json::Str(if title.is_empty() { stem.clone() } else { title })),
                ("description", Json::Str(description)),
                ("kind", Json::Str(kind.to_string())),
                ("source", Json::Str("workspace".to_string())),
                ("path", Json::Str(path.display().to_string())),
            ]));
        }
    }
    rows
}

fn extract_images(body: &Json) -> Vec<String> {
    let mut out = Vec::new();
    let push_url = |out: &mut Vec<String>, raw: &str| {
        let raw = raw.trim();
        if raw.is_empty() { return; }
        if raw.starts_with("data:image/") || raw.starts_with("http://") || raw.starts_with("https://") {
            out.push(raw.to_string());
        }
    };
    if let Some(arr) = body.get("images").and_then(Json::as_arr) {
        for item in arr {
            match item {
                Json::Str(s) => push_url(&mut out, s),
                Json::Obj(_) => {
                    if let Some(s) = item.get("url").and_then(Json::as_str)
                        .or_else(|| item.get("dataUrl").and_then(Json::as_str))
                        .or_else(|| item.get("image_url").and_then(Json::as_str))
                    { push_url(&mut out, s); }
                    else if let Some(u) = item.get("image_url").and_then(|v| v.get("url")).and_then(Json::as_str) {
                        push_url(&mut out, u);
                    }
                }
                _ => {}
            }
        }
    }
    if let Some(arr) = body.get("attachments").and_then(Json::as_arr) {
        for item in arr {
            let mime = item.get("mime").and_then(Json::as_str)
                .or_else(|| item.get("mediaType").and_then(Json::as_str))
                .or_else(|| item.get("type").and_then(Json::as_str))
                .unwrap_or("");
            let url = item.get("url").and_then(Json::as_str)
                .or_else(|| item.get("dataUrl").and_then(Json::as_str))
                .or_else(|| item.get("data").and_then(Json::as_str));
            if let Some(url) = url {
                if mime.starts_with("image/") || url.starts_with("data:image/") {
                    push_url(&mut out, url);
                }
            }
        }
    }
    out
}

fn build_prompt_job(text: String, images: Vec<String>) -> PromptJob {
    if images.is_empty() {
        return PromptJob { text, content: None };
    }
    let mut parts: Vec<Json> = Vec::new();
    let label = if text.trim().is_empty() { "Mô tả ảnh này.".to_string() } else { text.clone() };
    parts.push(session::object(vec![
        ("type", Json::Str("text".to_string())),
        ("text", Json::Str(label)),
    ]));
    for url in images {
        parts.push(session::object(vec![
            ("type", Json::Str("image_url".to_string())),
            ("image_url", session::object(vec![("url", Json::Str(url))])),
        ]));
    }
    PromptJob { text, content: Some(Json::Arr(parts)) }
}

fn prompt_content(workdir: &Path, kind: &str, name: &str) -> Option<String> {
    if name.is_empty()
        || name.contains('/')
        || name.contains('\\')
        || name.contains("..")
    {
        return None;
    }
    for directory in [
        workdir.join(".harness").join(kind),
        workdir.join(".harness").join(format!("{kind}s")),
    ] {
        let path = directory.join(format!("{name}.md"));
        if let Ok(content) = fs::read_to_string(path) {
            return Some(content);
        }
    }
    None
}

fn session_route(
    stream: &mut TcpStream,
    state: &Arc<State>,
    record: &Arc<LiveSession>,
    method: &str,
    rest: &[&str],
    query: &BTreeMap<String, String>,
    body: Json,
) -> Result<(), String> {
    match (rest, method) {
        (["message"], "GET") => {
            let mut rows = record.session.ui_messages();
            if query.get("order").map(String::as_str).unwrap_or("desc") != "asc" {
                rows.reverse();
            }
            let limit = query_u64(query, "limit", 60).clamp(1, MAX_MESSAGES as u64) as usize;
            let cursor = query_u64(query, "cursor", 0) as usize;
            let page: Vec<Json> = rows.iter().skip(cursor).take(limit).cloned().collect();
            let mut payload = BTreeMap::from([("data".to_string(), Json::Arr(page))]);
            if cursor + limit < rows.len() {
                payload.insert(
                    "cursor".to_string(),
                    session::object(vec![(
                        "next",
                        Json::Str((cursor + limit).to_string()),
                    )]),
                );
            }
            write_json(stream, 200, &Json::Obj(payload))
        }
        (["prompt"], "POST") => {
            let text = body
                .get("text")
                .and_then(Json::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let images = extract_images(&body);
            if text.is_empty() && images.is_empty() {
                return write_json(stream, 400, &error_payload(400, "prompt rỗng"));
            }
            record.enqueue_job(state, build_prompt_job(text, images));
            write_json(
                stream,
                200,
                &data(session::object(vec![(
                    "id",
                    Json::Str(format!("msg_{}", now_ms())),
                )])),
            )
        }
        (["command"], "POST") => {
            let name = body
                .get("name")
                .and_then(Json::as_str)
                .unwrap_or("")
                .trim();
            let text = body
                .get("text")
                .and_then(Json::as_str)
                .unwrap_or("")
                .trim();
            let prompt = format!("/{name} {text}").trim().to_string();
            if prompt == "/" || prompt.is_empty() {
                return write_json(stream, 400, &error_payload(400, "command rỗng"));
            }
            record.enqueue(state, prompt);
            write_json(
                stream,
                200,
                &data(session::object(vec![(
                    "id",
                    Json::Str(format!("msg_{}", now_ms())),
                )])),
            )
        }
        (["interrupt"], "POST") => {
            record.interrupt();
            state.cancel_requests(&record.session.id);
            state.publish(
                "session.updated",
                session::object(vec![
                    ("sessionID", Json::Str(record.session.id.clone())),
                    ("interrupt", Json::Bool(true)),
                ]),
            );
            write_empty(stream, 204)
        }
        (["outcome"], "POST") => {
            if let Some(outcome) = body.get("outcome").and_then(Json::as_str) {
                let mut meta = record.meta.lock().unwrap_or_else(|err| err.into_inner());
                meta.outcome = outcome.to_string();
                meta.updated_ms = now_ms();
            }
            state.save();
            write_empty(stream, 204)
        }
        (["model"], "POST") => {
            let model = body.get("model").unwrap_or(&Json::Null);
            let provider = model
                .get("providerID")
                .and_then(Json::as_str)
                .unwrap_or("");
            let model_id = model
                .get("modelID")
                .and_then(Json::as_str)
                .or_else(|| model.get("id").and_then(Json::as_str))
                .unwrap_or("");
            if provider.is_empty() || model_id.is_empty() {
                return write_json(
                    stream,
                    400,
                    &error_payload(400, "thiếu providerID/modelID"),
                );
            }
            {
                let mut meta = record.meta.lock().unwrap_or_else(|err| err.into_inner());
                meta.provider_id = Some(provider.to_string());
                meta.model_id = Some(model_id.to_string());
                meta.updated_ms = now_ms();
            }
            state.save();
            state.publish(
                "session.updated",
                session::object(vec![(
                    "sessionID",
                    Json::Str(record.session.id.clone()),
                )]),
            );
            write_empty(stream, 204)
        }
        (["agent"], "POST") => {
            let agent = body
                .get("agent")
                .and_then(Json::as_str)
                .unwrap_or("")
                .trim();
            if agent.is_empty() {
                return write_json(stream, 400, &error_payload(400, "thiếu agent"));
            }
            {
                let mut meta = record.meta.lock().unwrap_or_else(|err| err.into_inner());
                meta.agent = agent.to_string();
                meta.updated_ms = now_ms();
            }
            state.save();
            write_empty(stream, 204)
        }
        (["compact"], "POST") => write_empty(stream, 204),
        (["inbox"], "GET") => write_json(stream, 200, &data_array(Vec::new())),
        (["inbox"], _) => write_empty(stream, 204),
        (["permission"], "POST") | (["permission", _], "POST") => {
            let id = body
                .get("id")
                .or_else(|| body.get("requestID"))
                .and_then(Json::as_str)
                .or_else(|| rest.get(1).copied())
                .unwrap_or("");
            let approved = body.get("approved").and_then(Json::as_bool).unwrap_or(false);
            if !id.is_empty() && state.decide_request(true, id, approved, Json::Null) {
                write_empty(stream, 204)
            } else {
                write_json(stream, 404, &error_payload(404, "không có yêu cầu phê duyệt"))
            }
        }
        (["permission", id, "reply"], _) => {
            let approved = body
                .get("approved")
                .and_then(Json::as_bool)
                .unwrap_or(false);
            if state.decide_request(true, id, approved, Json::Null) {
                write_empty(stream, 204)
            } else {
                write_json(stream, 404, &error_payload(404, "không có yêu cầu phê duyệt"))
            }
        }
        (["form"], "POST") | (["form", _], "POST") | (["form"], "DELETE") => {
            let id = body
                .get("id")
                .or_else(|| body.get("requestID"))
                .and_then(Json::as_str)
                .or_else(|| rest.get(1).copied())
                .unwrap_or("");
            let answer = body.get("answer").or_else(|| body.get("value")).cloned();
            if !id.is_empty()
                && state.decide_request(false, id, true, answer.unwrap_or(Json::Null))
            {
                write_empty(stream, 204)
            } else {
                write_json(stream, 404, &error_payload(404, "không có form đang chờ"))
            }
        }
        (["form", id, "reply"], _) => {
            let answer = body.get("answer").or_else(|| body.get("value")).cloned();
            if state.decide_request(false, id, true, answer.unwrap_or(Json::Null)) {
                write_empty(stream, 204)
            } else {
                write_json(stream, 404, &error_payload(404, "không có form đang chờ"))
            }
        }
        _ => write_json(
            stream,
            404,
            &error_payload(404, &format!("không hỗ trợ {method} /{}", rest.join("/"))),
        ),
    }
}

// -- payloads ----------------------------------------------------------

fn settings_payload(state: &State) -> Json {
    let user = state
        .user
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .clone();
    let (provider, model) = user.provider_model(&state.catalog, &state.settings);
    let pinned = !user.provider.is_empty();
    let mut providers = Vec::new();
    for spec in &state.catalog.providers {
        let models = spec
            .models
            .iter()
            .map(|model| Json::Str(model.id.clone()))
            .collect::<Vec<_>>();
        providers.push(session::object(vec![
            ("id", Json::Str(spec.id.clone())),
            ("base_url", Json::Str(spec.base_url.clone())),
            ("auth", Json::Str(spec.auth.clone())),
            ("needs_key", Json::Bool(spec.auth != "none")),
            ("has_key", Json::Bool(state.catalog.has_key(&spec.id))),
            (
                "key_env",
                state
                    .catalog
                    .key_env(&spec.id)
                    .map(Json::Str)
                    .unwrap_or(Json::Null),
            ),
            ("models", Json::Arr(models)),
        ]));
    }
    session::object(vec![
        (
            "workdir",
            Json::Str(state.settings.workdir.display().to_string()),
        ),
        (
            "root",
            state
                .root
                .as_ref()
                .map(|root| Json::Str(root.display().to_string()))
                .unwrap_or(Json::Null),
        ),
        ("provider", Json::Str(provider)),
        ("model", Json::Str(model)),
        ("pinned", Json::Bool(pinned)),
        ("approval", Json::Str(user.approval_or(&state.settings.approval))),
        (
            "approval_modes",
            Json::Arr(
                APPROVAL_MODES
                    .iter()
                    .map(|mode| Json::Str(mode.to_string()))
                    .collect(),
            ),
        ),
        ("stream", Json::Bool(user.stream)),
        ("reasoning", Json::Bool(user.reasoning)),
        ("route", Json::Str("coding-free".to_string())),
        ("providers", Json::Arr(providers)),
        (
            "settings_path",
            Json::Str(UserConfig::path(&state.home).display().to_string()),
        ),
    ])
}

fn update_settings(state: &State, body: &Json) -> Result<Json, String> {
    let previous = state
        .user
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .clone();
    let mut user = previous.clone();
    if let Some(keys) = body.get("api_keys").and_then(Json::as_obj) {
        for (provider, value) in keys {
            if state.catalog.provider(provider).is_none() {
                continue;
            }
            match value.as_str() {
                Some(raw) if !raw.trim().is_empty() => {
                    user.api_keys
                        .insert(provider.clone(), raw.trim().to_string());
                }
                _ => {
                    user.api_keys.remove(provider);
                }
            }
        }
    }
    if let Some(list) = body.get("clear_api_keys").and_then(Json::as_arr) {
        for item in list {
            if let Some(provider) = item.as_str() {
                user.api_keys.remove(provider);
            }
        }
    }
    if let Some(value) = body.get("provider").and_then(Json::as_str) {
        user.provider = value.trim().to_string();
    }
    if let Some(value) = body.get("model").and_then(Json::as_str) {
        user.model = value.trim().to_string();
    }
    if user.provider.is_empty() {
        user.model.clear();
    } else {
        let spec = state
            .catalog
            .provider(&user.provider)
            .ok_or_else(|| format!("provider không có trong catalog: {}", user.provider))?;
        if !spec.models.is_empty() && !spec.models.iter().any(|model| model.id == user.model) {
            user.model = spec.models[0].id.clone();
        }
        user.apply_env(&state.catalog);
        if !state.catalog.has_key(&user.provider) {
            previous.apply_env(&state.catalog);
            return Err(format!(
                "provider '{}' cần token. Nhập token trong tab AI & Token rồi lưu lại.",
                user.provider
            ));
        }
    }
    if let Some(value) = body.get("approval").and_then(Json::as_str) {
        let mode = value.trim();
        if !mode.is_empty() && !APPROVAL_MODES.contains(&mode) {
            previous.apply_env(&state.catalog);
            return Err(format!("approval không hợp lệ: {mode}"));
        }
        user.approval = mode.to_string();
    }
    if let Some(value) = body.get("stream").and_then(Json::as_bool) {
        user.stream = value;
    }
    if let Some(value) = body.get("reasoning").and_then(Json::as_bool) {
        user.reasoning = value;
    }
    user.clone().save(&state.home)?;
    user.apply_env(&state.catalog);
    *state.user.lock().unwrap_or_else(|err| err.into_inner()) = user;
    Ok(settings_payload(state))
}

fn info_payload(settings: &Settings, root: Option<&Path>) -> Json {
    data(session::object(vec![
        (
            "name",
            Json::Str("free-agent-harness".to_string()),
        ),
        ("version", Json::Str(env!("CARGO_PKG_VERSION").to_string())),
        (
            "workdir",
            Json::Str(settings.workdir.display().to_string()),
        ),
        (
            "root",
            match root {
                Some(root) => Json::Str(root.display().to_string()),
                None => Json::Null,
            },
        ),
    ]))
}

fn data(value: Json) -> Json {
    session::object(vec![("data", value)])
}

fn data_array(items: Vec<Json>) -> Json {
    data(Json::Arr(items))
}

fn error_payload(code: u16, message: &str) -> Json {
    session::object(vec![
        ("message", Json::Str(message.to_string())),
        ("code", Json::Num(code as f64)),
    ])
}

fn agents_payload() -> Json {
    data_array(vec![
        session::object(vec![
            ("id", Json::Str("build".to_string())),
            ("name", Json::Str("build".to_string())),
            ("mode", Json::Str("primary".to_string())),
        ]),
        session::object(vec![
            ("id", Json::Str("plan".to_string())),
            ("name", Json::Str("plan".to_string())),
            ("mode", Json::Str("primary".to_string())),
        ]),
    ])
}

fn model_payload(state: &State, default: bool) -> Json {
    let mut items = Vec::new();
    for provider in &state.catalog.providers {
        for model in &provider.models {
            if !state.settings.allow_paid && !is_free_model(&model.id) {
                continue;
            }
            items.push(session::object(vec![
                ("id", Json::Str(model.id.clone())),
                ("modelID", Json::Str(model.id.clone())),
                ("providerID", Json::Str(provider.id.clone())),
                ("name", Json::Str(model.id.clone())),
                ("enabled", Json::Bool(true)),
                ("status", Json::Str("active".to_string())),
                ("variants", Json::Arr(Vec::new())),
            ]));
        }
    }
    if default {
        let (provider_id, model_id) = state.default_model();
        let chosen = items
            .iter()
            .find(|item| {
                item.get("providerID").and_then(Json::as_str) == Some(&provider_id)
                    && item.get("modelID").and_then(Json::as_str) == Some(&model_id)
            })
            .or_else(|| items.first())
            .cloned()
            .unwrap_or_else(Json::object);
        return data(chosen);
    }
    data_array(items)
}

fn find_files(state: &State, query: &BTreeMap<String, String>) -> Result<Vec<Json>, String> {
    let directory = query
        .get("location[directory]")
        .or_else(|| query.get("directory"))
        .cloned()
        .unwrap_or_else(|| state.settings.workdir.display().to_string());
    let needle = query
        .get("query")
        .map(|value| value.to_lowercase())
        .unwrap_or_default();
    let limit = query_u64(query, "limit", 20).clamp(1, 100) as usize;
    let root = PathBuf::from(&directory);
    if !root.is_dir() {
        return Err(format!("thư mục không tồn tại: {}", root.display()));
    }
    let mut out = Vec::new();
    walk_find(&root, &root, &needle, limit, &mut out)?;
    Ok(out
        .into_iter()
        .map(|path| session::object(vec![("path", Json::Str(path))]))
        .collect())
}

fn walk_find(
    root: &Path,
    dir: &Path,
    needle: &str,
    limit: usize,
    out: &mut Vec<String>,
) -> Result<(), String> {
    if out.len() >= limit {
        return Ok(());
    }
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return Ok(()),
    };
    let mut items: Vec<_> = entries.flatten().map(|entry| entry.path()).collect();
    items.sort();
    for path in items {
        if out.len() >= limit {
            break;
        }
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        if path.is_dir() {
            if WALK_SKIP.contains(&name) || name.starts_with('.') {
                continue;
            }
            walk_find(root, &path, needle, limit, out)?;
            continue;
        }
        if !path.is_file() {
            continue;
        }
        let relative = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        if needle.is_empty() || name.to_lowercase().contains(needle) || relative.to_lowercase().contains(needle) {
            out.push(relative);
        }
    }
    Ok(())
}

// -- HTTP helpers ------------------------------------------------------

fn authorized(state: &State, headers: &BTreeMap<String, String>, query: &BTreeMap<String, String>) -> bool {
    let Some(secret) = &state.secret else {
        return true;
    };
    let expected = format!(
        "Basic {}",
        base64_encode(format!("harness:{secret}").as_bytes())
    );
    if headers
        .get("authorization")
        .map(|value| value == &expected)
        .unwrap_or(false)
    {
        return true;
    }
    // Cho phép link dạng /?token=... (tránh popup Basic Auth của trình duyệt).
    if let Some(token) = query.get("token").or_else(|| query.get("secret")) {
        if token == secret {
            return true;
        }
    }
    // Header tiện cho client tự quản lý.
    if headers.get("x-harness-token").map(String::as_str) == Some(secret.as_str()) {
        return true;
    }
    false
}

fn unauthorized(stream: &mut TcpStream, path: &str) -> Result<(), String> {
    if path.starts_with("/api") {
        return write_json(
            stream,
            401,
            &error_payload(401, "unauthorized"),
        );
    }
    let body = b"<h1>401 Unauthorized</h1><p>Mo link co ?token=... (hoac dung Basic auth harness:&lt;secret&gt;).</p>";
    // Không gửi WWW-Authenticate để tránh popup Basic Auth của trình duyệt.
    // Dùng link có ?token=... hoặc header Authorization/X-Harness-Token.
    write_http(
        stream,
        401,
        "text/html; charset=utf-8",
        body,
        &[],
    )
}

fn write_json(stream: &mut TcpStream, status: u16, payload: &Json) -> Result<(), String> {
    write_http(
        stream,
        status,
        "application/json; charset=utf-8",
        json::stringify(payload).as_bytes(),
        &[],
    )
}

fn write_empty(stream: &mut TcpStream, status: u16) -> Result<(), String> {
    write_http(stream, status, "application/json", b"", &[])
}

fn write_http(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
    body: &[u8],
    extra: &[(&str, &str)],
) -> Result<(), String> {
    let reason = match status {
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        500 => "Internal Server Error",
        _ => "Error",
    };
    let mut header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Headers: Authorization, Content-Type, X-Harness-Token\r\nAccess-Control-Allow-Methods: GET, POST, PATCH, DELETE, OPTIONS\r\n",
        body.len()
    );
    for (name, value) in extra {
        header.push_str(name);
        header.push_str(": ");
        header.push_str(value);
        header.push_str("\r\n");
    }
    header.push_str("\r\n");
    stream
        .write_all(header.as_bytes())
        .and_then(|_| stream.write_all(body))
        .and_then(|_| stream.flush())
        .map_err(|err| err.to_string())
}

fn write_sse_event(stream: &mut TcpStream, payload: &Json, id: Option<u64>) -> Result<(), String> {
    let mut frame = String::new();
    if let Some(id) = id {
        frame.push_str(&format!("id: {id}\n"));
    }
    frame.push_str("data: ");
    frame.push_str(&json::stringify(payload));
    frame.push_str("\n\n");
    stream
        .write_all(frame.as_bytes())
        .map_err(|err| err.to_string())
}

/// Các sự kiện approval/form đang chờ, phát lại khi SSE mở hoặc reconnect.
fn pending_sse_events(state: &State, session_id: Option<&str>) -> Vec<Json> {
    let pending_session = session_id.unwrap_or("");
    let mut out = Vec::new();
    for (kind, approval) in [("approval.requested", true), ("form.requested", false)] {
        for pending in state.pending_requests(approval, pending_session) {
            out.push(session::object(vec![
                ("type", Json::Str(kind.to_string())),
                ("data", pending),
            ]));
        }
    }
    out
}

fn stream_sse(
    stream: &mut TcpStream,
    state: &Arc<State>,
    session_id: Option<&str>,
    last_event_id: Option<u64>,
) -> Result<(), String> {
    let headers = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nCache-Control: no-cache, no-transform\r\nConnection: close\r\nX-Accel-Buffering: no\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Headers: Authorization, Content-Type, X-Harness-Token, Last-Event-ID\r\n\r\n";
    stream
        .write_all(headers.as_bytes())
        .and_then(|_| stream.write_all(b"retry: 2000\n\n"))
        .and_then(|_| stream.flush())
        .map_err(|err| err.to_string())?;

    // Replay stored session events after Last-Event-ID (resume).
    let mut last_sent = last_event_id.unwrap_or(0);
    if let Some(id) = session_id {
        if let Some(record) = state.get(id) {
            for event in record.session.events() {
                let seq = event.get("seq").and_then(Json::as_u64).unwrap_or(0);
                if seq <= last_sent {
                    continue;
                }
                let kind = event.get("type").and_then(Json::as_str).unwrap_or("");
                let mut data = event.get("data").cloned().unwrap_or(Json::Null);
                if let Json::Obj(map) = &mut data {
                    // đảm bảo client lọc theo sessionID khi resume
                    map.entry("sessionID".to_string())
                        .or_insert_with(|| Json::Str(id.to_string()));
                }
                let payload = session::object(vec![
                    ("type", Json::Str(kind.to_string())),
                    ("data", data),
                    ("seq", Json::Num(seq as f64)),
                ]);
                write_sse_event(stream, &payload, Some(seq))?;
                last_sent = seq;
            }
            stream.flush().map_err(|err| err.to_string())?;
        }
    }

    let channel = state.bus.subscribe();
    let mut connected = vec![("type", Json::Str("server.connected".to_string()))];
    let connected_data = match session_id {
        Some(id) => session::object(vec![("sessionID", Json::Str(id.to_string()))]),
        None => Json::object(),
    };
    connected.push(("data", connected_data));
    write_sse_event(stream, &session::object(connected), None)?;
    // Gửi lại các yêu cầu đang chờ để client mở/reconnect muộn vẫn thấy hộp hỏi.
    for pending in pending_sse_events(state, session_id) {
        write_sse_event(stream, &pending, None)?;
    }
    stream.flush().map_err(|err| err.to_string())?;

    loop {
        match channel.recv_timeout(Duration::from_secs(15)) {
            Ok(payload) => {
                if let Some(id) = session_id {
                    let matches = payload
                        .get("data")
                        .and_then(|data| data.get("sessionID"))
                        .and_then(Json::as_str)
                        .map(|value| value == id)
                        .unwrap_or(false);
                    if !matches {
                        continue;
                    }
                }
                // Chỉ dùng seq của session JSONL làm SSE id để Last-Event-ID resume
                // khớp với replay. Bus event thuần (không có seq JSONL) không gắn id.
                let seq = payload.get("seq").and_then(Json::as_u64);
                if let Some(seq) = seq {
                    if seq <= last_sent {
                        continue;
                    }
                    last_sent = seq;
                }
                write_sse_event(stream, &payload, seq)?;
            }
            Err(RecvTimeoutError::Timeout) => {
                stream
                    .write_all(b": ping\n\n")
                    .map_err(|err| err.to_string())?;
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if stream.flush().is_err() {
            break;
        }
    }
    Ok(())
}

// -- static UI ---------------------------------------------------------

/// UI nhúng sẵn để binary tải về chạy được một mình, không cần thư mục `web/`.
const EMBEDDED_INDEX: &str = include_str!("../../../../web/index.html");
const EMBEDDED_APP: &str = include_str!("../../../../web/app.js");
const EMBEDDED_STYLE: &str = include_str!("../../../../web/style.css");

fn embedded_icon(relative: &str) -> Option<(&'static str, &'static [u8])> {
    let (content_type, bytes): (&str, &[u8]) = match relative {
        "icons/favicon.svg" => ("image/svg+xml", include_bytes!("../../../../web/icons/favicon.svg")),
        "icons/icon-agent.svg" => ("image/svg+xml", include_bytes!("../../../../web/icons/icon-agent.svg")),
        "icons/icon-attach.svg" => ("image/svg+xml", include_bytes!("../../../../web/icons/icon-attach.svg")),
        "icons/icon-delete.svg" => ("image/svg+xml", include_bytes!("../../../../web/icons/icon-delete.svg")),
        "icons/icon-folder.svg" => ("image/svg+xml", include_bytes!("../../../../web/icons/icon-folder.svg")),
        "icons/icon-main.svg" => ("image/svg+xml", include_bytes!("../../../../web/icons/icon-main.svg")),
        "icons/icon-model.svg" => ("image/svg+xml", include_bytes!("../../../../web/icons/icon-model.svg")),
        "icons/icon-new.svg" => ("image/svg+xml", include_bytes!("../../../../web/icons/icon-new.svg")),
        "icons/icon-refresh.svg" => ("image/svg+xml", include_bytes!("../../../../web/icons/icon-refresh.svg")),
        "icons/icon-rename.svg" => ("image/svg+xml", include_bytes!("../../../../web/icons/icon-rename.svg")),
        "icons/icon-send.svg" => ("image/svg+xml", include_bytes!("../../../../web/icons/icon-send.svg")),
        "icons/icon-settings.svg" => ("image/svg+xml", include_bytes!("../../../../web/icons/icon-settings.svg")),
        "icons/icon-stop.svg" => ("image/svg+xml", include_bytes!("../../../../web/icons/icon-stop.svg")),
        "icons/icon-theme.svg" => ("image/svg+xml", include_bytes!("../../../../web/icons/icon-theme.svg")),
        "icons/icon-tool-bash.svg" => ("image/svg+xml", include_bytes!("../../../../web/icons/icon-tool-bash.svg")),
        "icons/icon-tool-default.svg" => ("image/svg+xml", include_bytes!("../../../../web/icons/icon-tool-default.svg")),
        "icons/icon-tool-edit.svg" => ("image/svg+xml", include_bytes!("../../../../web/icons/icon-tool-edit.svg")),
        "icons/icon-tool-glob.svg" => ("image/svg+xml", include_bytes!("../../../../web/icons/icon-tool-glob.svg")),
        "icons/icon-tool-patch.svg" => ("image/svg+xml", include_bytes!("../../../../web/icons/icon-tool-patch.svg")),
        "icons/icon-tool-plan.svg" => ("image/svg+xml", include_bytes!("../../../../web/icons/icon-tool-plan.svg")),
        "icons/icon-tool-question.svg" => ("image/svg+xml", include_bytes!("../../../../web/icons/icon-tool-question.svg")),
        "icons/icon-tool-read.svg" => ("image/svg+xml", include_bytes!("../../../../web/icons/icon-tool-read.svg")),
        "icons/icon-tool-search.svg" => ("image/svg+xml", include_bytes!("../../../../web/icons/icon-tool-search.svg")),
        "icons/icon-tool-task.svg" => ("image/svg+xml", include_bytes!("../../../../web/icons/icon-tool-task.svg")),
        "icons/icon-tool-todo.svg" => ("image/svg+xml", include_bytes!("../../../../web/icons/icon-tool-todo.svg")),
        "icons/icon-tool-web.svg" => ("image/svg+xml", include_bytes!("../../../../web/icons/icon-tool-web.svg")),
        "icons/icon-tool-write.svg" => ("image/svg+xml", include_bytes!("../../../../web/icons/icon-tool-write.svg")),
        _ => return None,
    };
    Some((content_type, bytes))
}

fn web_root() -> PathBuf {
    if let Ok(value) = std::env::var("HARNESS_WEB") {
        let path = PathBuf::from(value);
        if path.is_dir() {
            return fs::canonicalize(&path).unwrap_or(path);
        }
    }
    let mut candidates = vec![
        PathBuf::from("web"),
        PathBuf::from("../web"),
        PathBuf::from("../../web"),
    ];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("web"));
            candidates.push(dir.join("../../../web"));
        }
    }
    for candidate in &candidates {
        if candidate.join("index.html").is_file() {
            return fs::canonicalize(candidate).unwrap_or_else(|_| candidate.clone());
        }
    }
    candidates[0].clone()
}

fn serve_static(stream: &mut TcpStream, path: &str) -> Result<(), String> {
    let root = web_root();
    let relative = if path == "/" || path == "/ui" || path == "/index.html" {
        "index.html".to_string()
    } else if let Some(rest) = path
        .strip_prefix("/web/")
        .or_else(|| path.strip_prefix("/assets/"))
        .or_else(|| path.strip_prefix("/static/"))
    {
        rest.to_string()
    } else {
        return write_json(
            stream,
            404,
            &error_payload(404, &format!("không hỗ trợ GET {path}")),
        );
    };
    let candidate = Path::new(&relative);
    if candidate
        .components()
        .any(|part| matches!(part, Component::ParentDir | Component::RootDir))
    {
        return write_json(stream, 404, &error_payload(404, "path không hợp lệ"));
    }
    let file = root.join(candidate);
    let Ok(bytes) = fs::read(&file) else {
        if relative == "index.html" {
            return write_http(
                stream,
                200,
                "text/html; charset=utf-8",
                EMBEDDED_INDEX.as_bytes(),
                &[],
            );
        }
        if relative == "app.js" {
            return write_http(
                stream,
                200,
                "text/javascript; charset=utf-8",
                EMBEDDED_APP.as_bytes(),
                &[],
            );
        }
        if relative == "style.css" {
            return write_http(
                stream,
                200,
                "text/css; charset=utf-8",
                EMBEDDED_STYLE.as_bytes(),
                &[],
            );
        }
        if let Some((content_type, bytes)) = embedded_icon(&relative) {
            return write_http(stream, 200, content_type, bytes, &[]);
        }
        return write_json(
            stream,
            404,
            &error_payload(404, &format!("không thấy {}", file.display())),
        );
    };
    let content_type = match file
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
    {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "webmanifest" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    };
    write_http(stream, 200, content_type, &bytes, &[])
}

// -- query/url ---------------------------------------------------------

fn parse_query(raw: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for pair in raw.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        out.insert(percent_decode(key), percent_decode(value));
    }
    out
}

fn query_u64(query: &BTreeMap<String, String>, key: &str, default: u64) -> u64 {
    query
        .get(key)
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(default)
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let (Some(high), Some(low)) = (hex_value(bytes[index + 1]), hex_value(bytes[index + 2])) {
                out.push(high * 16 + low);
                index += 3;
                continue;
            }
        }
        if bytes[index] == b'+' {
            out.push(b' ');
        } else {
            out.push(bytes[index]);
        }
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Chuẩn hoá thư mục phiên: trim, mở `~`, và tính đường dẫn tương đối từ
/// workspace mặc định (không phải cwd, vì `serve -C DIR` có thể khác cwd).
fn resolve_session_dir(default_workdir: &Path, raw: &str) -> PathBuf {
    let raw = raw.trim();
    if raw.is_empty() {
        return default_workdir.to_path_buf();
    }
    let expanded = expand_tilde(raw);
    let path = PathBuf::from(expanded);
    if path.is_absolute() {
        path
    } else {
        default_workdir.join(path)
    }
}

fn expand_tilde(raw: &str) -> String {
    let rest = if raw == "~" {
        Some("")
    } else {
        raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\"))
    };
    let Some(rest) = rest else {
        return raw.to_string();
    };
    match std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        Some(home) => PathBuf::from(home).join(rest).to_string_lossy().into_owned(),
        None => raw.to_string(),
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

fn new_request_id(prefix: &str) -> String {
    let session = session::new_session_id();
    format!("{prefix}_{}", session.trim_start_matches("ses_"))
}

/// Percent-encode phần userinfo của URL (RFC 3986 unreserved).
fn userinfo_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Percent-encode cho query param.
fn url_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((input.len() + 2) / 3 * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let value = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((value >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((value >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((value >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(value & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_rfc_examples() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn basic_auth_token() {
        assert_eq!(base64_encode(b"harness:secret"), "aGFybmVzczpzZWNyZXQ=");
    }

    #[test]
    fn session_dir_trims_and_resolves_relative() {
        let base = PathBuf::from("/tmp/workspace");
        assert_eq!(resolve_session_dir(&base, "  "), base);
        assert_eq!(resolve_session_dir(&base, " sub "), base.join("sub"));
        assert_eq!(resolve_session_dir(&base, "/tmp"), PathBuf::from("/tmp"));
        if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
            assert_eq!(resolve_session_dir(&base, "~/x"), PathBuf::from(home).join("x"));
        }
    }

    #[test]
    fn embedded_ui_is_bundled() {
        assert!(EMBEDDED_INDEX.contains("Harness Chat"));
        assert!(EMBEDDED_INDEX.contains("/web/app.js"));
        assert!(EMBEDDED_INDEX.contains("askDialog"));
        assert!(EMBEDDED_INDEX.contains("modeBadge"));
        assert!(EMBEDDED_APP.contains("/api/session"));
        assert!(EMBEDDED_APP.contains("syncAsks"));
        assert!(EMBEDDED_APP.contains("refreshStatus"));
    }

    #[test]
    fn client_disconnect_errors_are_not_logged_as_failures() {
        assert!(client_disconnected("Broken pipe (os error 32)"));
        assert!(client_disconnected("Connection reset by peer (os error 104)"));
        assert!(!client_disconnected("không bind được 127.0.0.1:8787"));
    }

    #[test]
    fn previous_model_does_not_pin_session_route() {
        let mut settings = Settings {
            workdir: std::env::temp_dir(),
            session_home: std::env::temp_dir(),
            health_path: std::env::temp_dir().join("health.json"),
            provider: "kilo".to_string(),
            model: crate::config::DEFAULT_MODEL.to_string(),
            base_url: None,
            pinned: false,
            allow_paid: false,
            approval: "full-auto".to_string(),
        };
        apply_session_route(
            &mut settings,
            Some("kilo"),
            Some("kilo-auto/free"),
            "openrouter".to_string(),
            "other/free".to_string(),
            false,
        );
        assert!(!settings.pinned, "model lượt trước không được ghim");
        assert_eq!(settings.provider, "kilo");
        assert_eq!(settings.model, "kilo-auto/free");
    }

    #[test]
    fn explicit_user_model_pins_session_route() {
        let mut settings = Settings {
            workdir: std::env::temp_dir(),
            session_home: std::env::temp_dir(),
            health_path: std::env::temp_dir().join("health.json"),
            provider: "kilo".to_string(),
            model: crate::config::DEFAULT_MODEL.to_string(),
            base_url: None,
            pinned: false,
            allow_paid: false,
            approval: "full-auto".to_string(),
        };
        apply_session_route(
            &mut settings,
            Some("kilo"),
            Some("kilo-auto/free"),
            "openrouter".to_string(),
            "other/free".to_string(),
            true,
        );
        assert!(settings.pinned, "lựa chọn của người dùng phải được ghim");
        assert_eq!(settings.provider, "openrouter");
        assert_eq!(settings.model, "other/free");
    }

    #[test]
    fn env_pinned_route_survives_turn() {
        let mut settings = Settings {
            workdir: std::env::temp_dir(),
            session_home: std::env::temp_dir(),
            health_path: std::env::temp_dir().join("health.json"),
            provider: "openrouter".to_string(),
            model: "pinned/free".to_string(),
            base_url: None,
            pinned: true,
            allow_paid: false,
            approval: "full-auto".to_string(),
        };
        apply_session_route(
            &mut settings,
            Some("kilo"),
            Some("kilo-auto/free"),
            "".to_string(),
            "".to_string(),
            false,
        );
        assert!(settings.pinned, "ghim từ HARNESS_PROVIDER không bị mất");
        assert_eq!(settings.provider, "openrouter");
        assert_eq!(settings.model, "pinned/free");
    }

    #[test]
    fn failed_turn_clears_busy_and_publishes_idle() {
        let home = std::env::temp_dir().join(format!(
            "harness-serve-idle-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(&home).unwrap();
        let workdir = home.join("repo");
        fs::create_dir_all(&workdir).unwrap();
        let settings = Settings {
            workdir: workdir.clone(),
            session_home: home.clone(),
            health_path: home.join("health.json"),
            provider: "local".to_string(),
            model: "test".to_string(),
            base_url: Some("http://127.0.0.1:9".to_string()),
            pinned: true,
            allow_paid: false,
            approval: "suggest".to_string(),
        };
        let catalog = Catalog {
            providers: vec![crate::config::ProviderSpec {
                id: "local".to_string(),
                base_url: "http://127.0.0.1:9".to_string(),
                auth: "none".to_string(),
                api_key_env: None,
                train_on_prompts: false,
                models: vec![crate::config::ModelSpec {
                    id: "test".to_string(),
                    free: Some(true),
                    context: 8_192,
                    max_output: 1_024,
                }],
            }],
            routes: vec![crate::config::RouteSpec {
                name: "local".to_string(),
                chain: vec![("local".to_string(), "test".to_string())],
            }],
            defaults: BTreeMap::new(),
        };
        let state = Arc::new(load_state(settings, catalog, None, None, home.clone()).unwrap());
        let record = state.create(workdir.to_str().unwrap(), "build").unwrap();
        let rx = state.bus.subscribe();
        record.enqueue(&state, "chào".to_string());
        let deadline = Instant::now() + Duration::from_secs(20);
        while record.busy() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(!record.busy(), "pending chưa về 0 sau khi lượt thất bại");
        let mut saw_idle = false;
        while let Ok(event) = rx.try_recv() {
            if event.get("type").and_then(Json::as_str) != Some("session.updated") {
                continue;
            }
            let data = event.get("data").unwrap_or(&Json::Null);
            if data.get("running").and_then(Json::as_bool) == Some(false) {
                saw_idle = true;
            }
        }
        assert!(saw_idle, "thiếu session.updated running=false khi lượt xong");
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn pending_requests_are_filtered_by_session() {
        let home = std::env::temp_dir().join(format!(
            "harness-serve-pending-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(&home).unwrap();
        let workdir = home.join("repo");
        fs::create_dir_all(&workdir).unwrap();
        let settings = Settings {
            workdir: workdir.clone(),
            session_home: home.clone(),
            health_path: home.join("health.json"),
            provider: "kilo".to_string(),
            model: crate::config::DEFAULT_MODEL.to_string(),
            base_url: None,
            pinned: false,
            allow_paid: false,
            approval: "full-auto".to_string(),
        };
        let state = load_state(settings, Catalog::builtin(), None, None, home.clone()).unwrap();
        let (tx, _rx) = mpsc::channel();
        state.requests.lock().unwrap().insert(
            "apr-test".to_string(),
            PendingRequest {
                kind: "approval".to_string(),
                payload: session::object(vec![
                    ("id", Json::Str("apr-test".to_string())),
                    ("sessionID", Json::Str("s-a".to_string())),
                    ("action", Json::Str("exec".to_string())),
                ]),
                created_ms: 1,
                tx,
            },
        );
        assert_eq!(state.pending_requests(true, "s-a").len(), 1);
        assert_eq!(state.pending_requests(true, "s-b").len(), 0);
        assert_eq!(state.pending_requests(false, "").len(), 0);
        let events = pending_sse_events(&state, None);
        assert_eq!(events.len(), 1);
        assert_eq!(
            events[0].get("type").and_then(Json::as_str),
            Some("approval.requested")
        );
        assert_eq!(
            events[0]
                .get("data")
                .and_then(|data| data.get("id"))
                .and_then(Json::as_str),
            Some("apr-test")
        );
        assert!(pending_sse_events(&state, Some("s-b")).is_empty());
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn userinfo_encodes_url_specials() {
        assert_eq!(userinfo_encode("abc-_.~123"), "abc-_.~123");
        assert_eq!(userinfo_encode("a@b:c/d?e"), "a%40b%3Ac%2Fd%3Fe");
    }

    #[test]
    fn query_and_percent_decode() {
        let query = parse_query("order=asc&q=xin+ch%C3%A0o&limit=5");
        assert_eq!(query.get("order").map(String::as_str), Some("asc"));
        assert_eq!(query.get("q").map(String::as_str), Some("xin chào"));
        assert_eq!(query_u64(&query, "limit", 1), 5);
    }

    #[test]
    fn state_roundtrip_creates_and_lists_session() {
        let home = std::env::temp_dir().join(format!("harness-serve-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(&home).unwrap();
        let workdir = home.join("repo");
        fs::create_dir_all(&workdir).unwrap();
        let settings = Settings {
            workdir: workdir.clone(),
            session_home: home.clone(),
            health_path: home.join("health.json"),
            provider: "kilo".to_string(),
            model: crate::config::DEFAULT_MODEL.to_string(),
            base_url: None,
            pinned: false,
            allow_paid: false,
            approval: "full-auto".to_string(),
        };
        let state = load_state(settings, Catalog::builtin(), None, None, home.clone()).unwrap();
        let record = state.create(workdir.to_str().unwrap(), "plan").unwrap();
        assert_eq!(state.list(false, "desc", 10).len(), 1);
        let payload = record.to_json(&state);
        assert_eq!(payload.get("id").and_then(Json::as_str), Some(record.session.id.as_str()));
        assert_eq!(payload.get("agent").and_then(Json::as_str), Some("plan"));
        assert!(home.join("serve.json").is_file());

        let reloaded =
            load_state(state.settings.clone(), Catalog::builtin(), None, None, home.clone())
                .unwrap();
        assert_eq!(reloaded.list(false, "desc", 10).len(), 1);
        let reloaded_record = reloaded.list(false, "desc", 10).remove(0);
        assert_eq!(
            reloaded_record.to_json(&reloaded).get("agent").and_then(Json::as_str),
            Some("plan")
        );
        let _ = fs::remove_dir_all(&home);
    }
}
