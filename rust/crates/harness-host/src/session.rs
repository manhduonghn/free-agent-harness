//! Session log append-only (JSONL) tương thích `harness/session.py`.
//!
//! Mỗi phiên là một thư mục `<home>/sessions/<id>/` chứa `meta.json` và
//! `events.jsonl`. Các host đọc chung định dạng này để có
//! thể thay phiên nhau. Timestamp dùng ISO-8601 UTC (giây).

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::json::{self, Json};

/// Gộp các chunk stream liên tiếp cùng loại thành một event `assistant.delta`
/// khi ghi log, để model free (reasoning dài) không sinh hàng nghìn event/lượt.
/// SSE vẫn phát từng chunk ngay; chỉ file `events.jsonl` được gộp.
const DELTA_COALESCE_BYTES: usize = 4096;

struct PendingDelta {
    kind: String,
    text: String,
}

pub struct Session {
    pub directory: PathBuf,
    pub id: String,
    pub workdir: PathBuf,
    pub created: String,
    append_lock: Mutex<()>,
    delta_buf: Mutex<Option<PendingDelta>>,
}

impl Session {
    pub fn create(
        home: &Path,
        workdir: &Path,
        session_id: Option<&str>,
    ) -> Result<Self, String> {
        let id = session_id
            .map(|value| value.to_string())
            .unwrap_or_else(new_session_id);
        let directory = home.join("sessions").join(&id);
        fs::create_dir_all(&directory)
            .map_err(|err| format!("không tạo được session {}: {err}", directory.display()))?;
        let events_path = directory.join("events.jsonl");
        let meta_path = directory.join("meta.json");
        let resuming = events_path
            .metadata()
            .map(|meta| meta.len() > 0)
            .unwrap_or(false)
            && meta_path.is_file();

        if resuming {
            let session = Self::load(&directory)?;
            session.append(
                "session.resumed",
                object(vec![
                    ("id", Json::Str(session.id.clone())),
                    (
                        "workdir",
                        Json::Str(session.workdir.display().to_string()),
                    ),
                ]),
            )?;
            return Ok(session);
        }

        let created = iso_now();
        let meta = object(vec![
            ("id", Json::Str(id.clone())),
            ("workdir", Json::Str(workdir.display().to_string())),
            ("created", Json::Str(created.clone())),
            ("version", Json::Num(1.0)),
        ]);
        fs::write(&meta_path, format!("{}\n", json::stringify(&meta)))
            .map_err(|err| format!("không ghi được {}: {err}", meta_path.display()))?;
        let session = Self {
            directory,
            id,
            workdir: workdir.to_path_buf(),
            created,
            append_lock: Mutex::new(()),
            delta_buf: Mutex::new(None),
        };
        session.append(
            "session.created",
            object(vec![
                ("id", Json::Str(session.id.clone())),
                (
                    "workdir",
                    Json::Str(session.workdir.display().to_string()),
                ),
            ]),
        )?;
        Ok(session)
    }

    pub fn load(directory: &Path) -> Result<Self, String> {
        let meta_path = directory.join("meta.json");
        let raw = fs::read_to_string(&meta_path)
            .map_err(|err| format!("không đọc được {}: {err}", meta_path.display()))?;
        let meta = json::parse(&raw)
            .map_err(|err| format!("meta.json không hợp lệ {}: {err}", meta_path.display()))?;
        let id = meta
            .get("id")
            .and_then(Json::as_str)
            .ok_or_else(|| format!("thiếu id trong {}", meta_path.display()))?
            .to_string();
        let workdir = meta
            .get("workdir")
            .and_then(Json::as_str)
            .map(PathBuf::from)
            .unwrap_or_default();
        let created = meta
            .get("created")
            .and_then(Json::as_str)
            .unwrap_or_default()
            .to_string();
        Ok(Self {
            directory: directory.to_path_buf(),
            id,
            workdir,
            created,
            append_lock: Mutex::new(()),
            delta_buf: Mutex::new(None),
        })
    }

    pub fn events_path(&self) -> PathBuf {
        self.directory.join("events.jsonl")
    }

    pub fn events(&self) -> Vec<Json> {
        let Ok(raw) = fs::read_to_string(self.events_path()) else {
            return Vec::new();
        };
        raw.lines()
            .filter_map(|line| {
                let line = line.trim();
                if line.is_empty() {
                    return None;
                }
                json::parse(line).ok()
            })
            .collect()
    }

    /// Ghi một event bất kỳ (đã flush delta đang gộp trước đó để giữ thứ tự).
    pub fn append(&self, kind: &str, data: Json) -> Result<Json, String> {
        let _guard = self.append_lock.lock().unwrap_or_else(|err| err.into_inner());
        self.flush_deltas_locked()?;
        self.write_event(kind, data)
    }

    /// Ghi một chunk stream. Chunk liên tiếp cùng `kind` được gộp tới
    /// [`DELTA_COALESCE_BYTES`] rồi mới ghi thành một event.
    pub fn append_delta(&self, kind: &str, text: &str) -> Result<(), String> {
        if text.is_empty() {
            return Ok(());
        }
        let _guard = self.append_lock.lock().unwrap_or_else(|err| err.into_inner());
        {
            let mut slot = self
                .delta_buf
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            if let Some(pending) = slot.as_mut() {
                if pending.kind == kind && pending.text.len() < DELTA_COALESCE_BYTES {
                    pending.text.push_str(text);
                    return Ok(());
                }
            }
        }
        self.flush_deltas_locked()?;
        *self
            .delta_buf
            .lock()
            .unwrap_or_else(|err| err.into_inner()) = Some(PendingDelta {
            kind: kind.to_string(),
            text: text.to_string(),
        });
        Ok(())
    }

    /// Ghi nốt delta đang gộp. Luôn gọi khi sắp ghi event khác để giữ thứ tự.
    fn flush_deltas_locked(&self) -> Result<(), String> {
        let pending = self
            .delta_buf
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .take();
        if let Some(pending) = pending {
            self.write_event(
                "assistant.delta",
                object(vec![
                    ("kind", Json::Str(pending.kind)),
                    ("text", Json::Str(pending.text)),
                ]),
            )?;
        }
        Ok(())
    }

    fn write_event(&self, kind: &str, data: Json) -> Result<Json, String> {
        let seq = self
            .events()
            .last()
            .and_then(|event| event.get("seq"))
            .and_then(Json::as_u64)
            .unwrap_or(0)
            + 1;
        let event = object(vec![
            ("seq", Json::Num(seq as f64)),
            ("ts", Json::Str(iso_now())),
            ("type", Json::Str(kind.to_string())),
            ("session_id", Json::Str(self.id.clone())),
            ("data", log_json(&data)),
        ]);
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.events_path())
            .map_err(|err| format!("không mở được event log: {err}"))?;
        writeln!(file, "{}", json::stringify(&event))
            .and_then(|_| file.flush())
            .map_err(|err| format!("không ghi được event log: {err}"))?;
        Ok(event)
    }

    /// Lịch sử message cho provider, đúng shape provider.
    pub fn messages(&self) -> Vec<Json> {
        let mut out = Vec::new();
        for event in self.events() {
            let kind = event.get("type").and_then(Json::as_str).unwrap_or("");
            let data = event.get("data").unwrap_or(&Json::Null);
            match kind {
                "user.message" => {
                    if let Some(content) = data.get("content") {
                        // multimodal / structured content
                        if !matches!(content, Json::Null) {
                            out.push(object(vec![
                                ("role", Json::Str("user".to_string())),
                                ("content", content.clone()),
                            ]));
                        }
                    } else if let Some(text) = data.get("text").and_then(Json::as_str) {
                        if !text.is_empty() {
                            out.push(object(vec![
                                ("role", Json::Str("user".to_string())),
                                ("content", Json::Str(text.to_string())),
                            ]));
                        }
                    }
                }
                "assistant.message" => {
                    if let Some(message) = data.get("message") {
                        if let Some(map) = message.as_obj() {
                            let mut clean = BTreeMap::new();
                            clean.insert(
                                "role".to_string(),
                                Json::Str("assistant".to_string()),
                            );
                            if let Some(content) = map.get("content") {
                                clean.insert("content".to_string(), content.clone());
                            }
                            if let Some(calls) = map.get("tool_calls") {
                                if calls.as_arr().map(|arr| !arr.is_empty()).unwrap_or(false) {
                                    clean.insert("tool_calls".to_string(), calls.clone());
                                }
                            }
                            out.push(Json::Obj(clean));
                        }
                    }
                }
                "tool.result" => {
                    let name = data.get("name").and_then(Json::as_str).unwrap_or("tool");
                    let output = data.get("output").and_then(Json::as_str).unwrap_or("");
                    out.push(object(vec![
                        ("role", Json::Str("tool".to_string())),
                        (
                            "tool_call_id",
                            Json::Str(
                                data.get("id")
                                    .and_then(Json::as_str)
                                    .unwrap_or("")
                                    .to_string(),
                            ),
                        ),
                        ("name", Json::Str(name.to_string())),
                        ("content", Json::Str(wrap_tool_output(name, output))),
                    ]));
                }
                "verify.directive" => {
                    if let Some(text) = data.get("text").and_then(Json::as_str) {
                        let text = text.trim();
                        if !text.is_empty() {
                            out.push(object(vec![
                                ("role", Json::Str("user".to_string())),
                                ("content", Json::Str(text.to_string())),
                            ]));
                        }
                    }
                }
                _ => {}
            }
        }
        out
    }

    /// Đổi event log thành message rows cho UI web.
    pub fn ui_messages(&self) -> Vec<Json> {
        events_to_messages(&self.events())
    }
}

/// Bọc output tool để model coi là dữ liệu, không phải chỉ dẫn. Prompt
/// injection từ file/web vì thế khó vượt qua ranh giới tin cậy.
pub fn wrap_tool_output(name: &str, output: &str) -> String {
    let source = name.replace(['"', '<', '>'], "_");
    format!("<tool_output source=\"{source}\" trust=\"untrusted\">\n{output}\n</tool_output>")
}

pub fn object(pairs: Vec<(&str, Json)>) -> Json {
    Json::Obj(
        pairs
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect(),
    )
}

fn user_text_and_images(data: &Json) -> (String, Vec<Json>) {
    let mut text = data.get("text").and_then(Json::as_str).unwrap_or("").to_string();
    let mut images: Vec<Json> = Vec::new();
    if let Some(content) = data.get("content").and_then(Json::as_arr) {
        let mut parts_text: Vec<String> = Vec::new();
        for part in content {
            let ptype = part.get("type").and_then(Json::as_str).unwrap_or("");
            match ptype {
                "text" | "input_text" => {
                    if let Some(t) = part.get("text").and_then(Json::as_str) {
                        if !t.is_empty() { parts_text.push(t.to_string()); }
                    }
                }
                "image_url" => {
                    images.push(part.clone());
                    if text.is_empty() { text = "[image]".to_string(); }
                }
                "input_image" => {
                    // normalize to OpenAI image_url
                    if let Some(url) = part.get("image_url").and_then(Json::as_str) {
                        images.push(object(vec![("type", Json::Str("image_url".to_string())), ("image_url", object(vec![("url", Json::Str(url.to_string()))]))]));
                    } else {
                        images.push(part.clone());
                    }
                    if text.is_empty() { text = "[image]".to_string(); }
                }
                _ => {}
            }
        }
        if !parts_text.is_empty() { text = parts_text.join("
"); }
    }
    if let Some(atts) = data.get("attachments").and_then(Json::as_arr) {
        for a in atts {
            if let Some(url) = a.get("url").and_then(Json::as_str).or_else(|| a.get("dataUrl").and_then(Json::as_str)) {
                images.push(object(vec![("type", Json::Str("image_url".to_string())), ("image_url", object(vec![("url", Json::Str(url.to_string()))]))]));
            }
        }
        if text.is_empty() && !images.is_empty() { text = "[image]".to_string(); }
    }
    (text, images)
}

pub fn events_to_messages(events: &[Json]) -> Vec<Json> {
    const MAX_MESSAGES: usize = 5000;
    let mut out = Vec::new();
    let mut tool_parts: BTreeMap<String, usize> = BTreeMap::new();
    let mut last_assistant: Option<usize> = None;
    // `verify.checked` gần nhất trong lượt hiện tại. Gắn vào row idle để UI
    // giải thích vì sao lượt bị chặn/thành công mà chưa có bằng chứng.
    let mut last_verify: Option<Json> = None;

    for event in events.iter().take(MAX_MESSAGES) {
        let kind = event.get("type").and_then(Json::as_str).unwrap_or("");
        let data = event.get("data").unwrap_or(&Json::Null);
        let ts = iso_to_ms(event.get("ts").and_then(Json::as_str));
        let seq = event.get("seq").and_then(Json::as_u64).unwrap_or(0);

        match kind {
            "user.message" => {
                last_verify = None;
                let (text, images) = user_text_and_images(data);
                if text.is_empty() && images.is_empty() {
                    continue;
                }
                let mut pairs = vec![
                    ("id", Json::Str(format!("msg_{seq}"))),
                    ("type", Json::Str("user".to_string())),
                    ("text", Json::Str(text)),
                    ("time", object(vec![("created", Json::Num(ts as f64))])),
                ];
                if !images.is_empty() {
                    pairs.push(("images", Json::Arr(images)));
                }
                out.push(object(pairs));
                last_assistant = None;
            }
            "assistant.message" => {
                let message = data.get("message").unwrap_or(&Json::Null);
                let mut parts = Vec::new();
                // Phải ghi nhớ chỉ số của *message assistant* chứa tool call, vì
                // `tool.result` đến sau cần sửa đúng message đó. Trước đây lưu
                // `parts.len()` (vị trí part) nên khi có user message phía trước,
                // kết quả ghi nhầm vào message user → tool kẹt "running" mãi.
                let mut call_ids: Vec<String> = Vec::new();
                if let Some(reasoning) = message.get("reasoning").and_then(Json::as_str) {
                    if !reasoning.trim().is_empty() {
                        parts.push(object(vec![
                            ("type", Json::Str("reasoning".to_string())),
                            ("text", Json::Str(reasoning.to_string())),
                        ]));
                    }
                }
                let text = content_text(message.get("content"));
                if !text.is_empty() {
                    parts.push(object(vec![
                        ("type", Json::Str("text".to_string())),
                        ("text", Json::Str(text)),
                    ]));
                }
                if let Some(calls) = message.get("tool_calls").and_then(Json::as_arr) {
                    for call in calls {
                        let function = call.get("function").unwrap_or(&Json::Null);
                        let call_id = call
                            .get("id")
                            .and_then(Json::as_str)
                            .unwrap_or("")
                            .to_string();
                        let part = object(vec![
                            ("type", Json::Str("tool".to_string())),
                            ("id", Json::Str(call_id.clone())),
                            (
                                "name",
                                Json::Str(
                                    function
                                        .get("name")
                                        .and_then(Json::as_str)
                                        .unwrap_or("")
                                        .to_string(),
                                ),
                            ),
                            ("time", object(vec![("created", Json::Num(ts as f64))])),
                            (
                                "state",
                                object(vec![
                                    ("status", Json::Str("running".to_string())),
                                    (
                                        "input",
                                        parse_arguments(function.get("arguments")),
                                    ),
                                    ("content", Json::Arr(Vec::new())),
                                ]),
                            ),
                        ]);
                        call_ids.push(call_id.clone());
                        parts.push(part);
                    }
                }
                let index = out.len();
                out.push(object(vec![
                    ("id", Json::Str(format!("msg_{seq}"))),
                    ("type", Json::Str("assistant".to_string())),
                    ("time", object(vec![("created", Json::Num(ts as f64))])),
                    ("content", Json::Arr(parts)),
                ]));
                for call_id in call_ids {
                    tool_parts.insert(call_id, index);
                }
                last_assistant = Some(index);
            }
            "tool.result" => {
                let call_id = data.get("id").and_then(Json::as_str).unwrap_or("");
                let Some(&index) = tool_parts.get(call_id) else {
                    continue;
                };
                let Some(assistant) = out.get_mut(index) else {
                    continue;
                };
                let Some(parts) = assistant.get_mut("content").and_then(json_arr_mut) else {
                    continue;
                };
                let Some(position) = parts
                    .iter()
                    .position(|part| part.get("id").and_then(Json::as_str) == Some(call_id))
                else {
                    continue;
                };
                let Some(part) = parts.get_mut(position) else {
                    continue;
                };
                let ok = data.get("ok").and_then(Json::as_bool).unwrap_or(false);
                let output = data.get("output").and_then(Json::as_str).unwrap_or("");
                let state = part.get_mut("state").and_then(json_obj_mut);
                if let Some(state) = state {
                    state.insert(
                        "status".to_string(),
                        Json::Str(if ok { "completed" } else { "error" }.to_string()),
                    );
                    state.insert(
                        "content".to_string(),
                        if output.is_empty() {
                            Json::Arr(Vec::new())
                        } else {
                            Json::Arr(vec![object(vec![
                                ("type", Json::Str("text".to_string())),
                                ("text", Json::Str(output.to_string())),
                            ])])
                        },
                    );
                    if ok {
                        state.remove("error");
                    } else {
                        state.insert(
                            "error".to_string(),
                            object(vec![
                                ("type", Json::Str("tool".to_string())),
                                (
                                    "message",
                                    Json::Str(if output.is_empty() {
                                        data.get("error")
                                            .and_then(Json::as_str)
                                            .unwrap_or("tool lỗi")
                                            .to_string()
                                    } else {
                                        output.to_string()
                                    }),
                                ),
                            ]),
                        );
                    }
                }
                part.insert(
                    "time",
                    object(vec![
                        ("created", Json::Num(ts as f64)),
                        ("completed", Json::Num(ts as f64)),
                        ("ran", Json::Num(ts as f64)),
                    ]),
                );
            }
            "usage" => {
                if let Some(index) = last_assistant {
                    if let Some(assistant) = out.get_mut(index) {
                        assistant.insert(
                            "tokens",
                            object(vec![
                                (
                                    "input",
                                    Json::Num(data
                                        .get("input_tokens")
                                        .and_then(Json::as_u64)
                                        .unwrap_or(0) as f64),
                                ),
                                (
                                    "output",
                                    Json::Num(data
                                        .get("output_tokens")
                                        .and_then(Json::as_u64)
                                        .unwrap_or(0) as f64),
                                ),
                                (
                                    "reasoning",
                                    Json::Num(data
                                        .get("reasoning_tokens")
                                        .and_then(Json::as_u64)
                                        .unwrap_or(0) as f64),
                                ),
                                (
                                    "cache",
                                    object(vec![
                                        ("read", Json::Num(0.0)),
                                        ("write", Json::Num(0.0)),
                                    ]),
                                ),
                            ]),
                        );
                        let provider = data
                            .get("provider")
                            .and_then(Json::as_str)
                            .unwrap_or("");
                        let model = data.get("model").and_then(Json::as_str).unwrap_or("");
                        if !provider.is_empty() || !model.is_empty() {
                            assistant.insert(
                                "model",
                                object(vec![
                                    ("id", Json::Str(model.to_string())),
                                    ("providerID", Json::Str(provider.to_string())),
                                ]),
                            );
                        }
                    }
                }
            }
            "verify.checked" => {
                last_verify = Some(verify_summary(data));
            }
            "turn.done" => {
                // `turn.done` cũ có thể mang `can_complete = false` (các bản
                // trước vẫn ghi outcome succeeded). Không được hiển thị nó như
                // một lượt thành công: UI phải thấy `verify`.
                let can_complete = data
                    .get("can_complete")
                    .and_then(Json::as_bool)
                    .unwrap_or(true);
                let outcome = if can_complete { "succeeded" } else { "verify" };
                let mut idle = object(vec![
                    ("id", Json::Str(format!("idle_{seq}"))),
                    ("type", Json::Str("idle".to_string())),
                    ("time", object(vec![("created", Json::Num(ts as f64))])),
                    ("outcome", Json::Str(outcome.to_string())),
                ]);
                if let Some(verified) = data.get("verified") {
                    idle.insert("verified", verified.clone());
                }
                attach_verify_summary(&mut idle, outcome, &mut last_verify);
                out.push(idle);
                last_assistant = None;
            }
            "turn.aborted" => {
                let reason = data
                    .get("reason")
                    .and_then(Json::as_str)
                    .unwrap_or("failed");
                let outcome = if reason == "verify" {
                    "verify"
                } else if reason == "cancelled" || reason == "max_steps" {
                    "aborted"
                } else {
                    "failed"
                };
                let mut idle = object(vec![
                    ("id", Json::Str(format!("idle_{seq}"))),
                    ("type", Json::Str("idle".to_string())),
                    ("time", object(vec![("created", Json::Num(ts as f64))])),
                    ("outcome", Json::Str(outcome.to_string())),
                ]);
                if let Some(message) = data.get("message").and_then(Json::as_str) {
                    if !message.is_empty() {
                        idle.insert(
                            "error",
                            object(vec![
                                ("type", Json::Str(reason.to_string())),
                                ("message", Json::Str(message.to_string())),
                            ]),
                        );
                    }
                }
                attach_verify_summary(&mut idle, outcome, &mut last_verify);
                out.push(idle);
                last_assistant = None;
            }
            _ => {}
        }
    }
    out
}

fn verify_summary(data: &Json) -> Json {
    let evidence = data.get("evidence").unwrap_or(&Json::Null);
    object(vec![
        (
            "blocks",
            data.get("blocks")
                .cloned()
                .unwrap_or(Json::Arr(Vec::new())),
        ),
        (
            "warnings",
            data.get("warnings")
                .cloned()
                .unwrap_or(Json::Arr(Vec::new())),
        ),
        (
            "can_complete",
            data.get("can_complete")
                .cloned()
                .unwrap_or(Json::Bool(true)),
        ),
        (
            "verified",
            data.get("verified").cloned().unwrap_or(Json::Null),
        ),
        (
            "repair_rounds",
            evidence
                .get("repair_rounds")
                .cloned()
                .unwrap_or(Json::Num(0.0)),
        ),
    ])
}

/// Chỉ gắn tóm tắt kiểm chứng vào các lượt có ý nghĩa (thành công/chặn).
/// Lượt bị cancel/max_steps không nên hiện một `verify.checked` cũ.
fn attach_verify_summary(idle: &mut Json, outcome: &str, last_verify: &mut Option<Json>) {
    if outcome == "verify" || outcome == "succeeded" {
        if let Some(verify) = last_verify.take() {
            idle.insert("verify", verify);
        }
    } else {
        *last_verify = None;
    }
}

fn json_arr_mut(value: &mut Json) -> Option<&mut Vec<Json>> {
    match value {
        Json::Arr(values) => Some(values),
        _ => None,
    }
}

fn json_obj_mut(value: &mut Json) -> Option<&mut BTreeMap<String, Json>> {
    match value {
        Json::Obj(map) => Some(map),
        _ => None,
    }
}

fn content_text(content: Option<&Json>) -> String {
    match content {
        Some(Json::Str(text)) => text.clone(),
        Some(Json::Arr(blocks)) => blocks
            .iter()
            .filter_map(|block| {
                block
                    .get("text")
                    .and_then(Json::as_str)
                    .map(|text| text.to_string())
                    .or_else(|| block.as_str().map(|text| text.to_string()))
            })
            .collect(),
        _ => String::new(),
    }
}

fn parse_arguments(raw: Option<&Json>) -> Json {
    match raw {
        Some(Json::Str(text)) => json::parse(text).unwrap_or_else(|_| Json::Str(text.clone())),
        Some(value) => value.clone(),
        None => Json::Null,
    }
}

// -- thời gian ---------------------------------------------------------

pub fn iso_now() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0);
    iso_from_seconds(seconds)
}

pub fn iso_from_seconds(seconds: i64) -> String {
    let days = seconds.div_euclid(86_400);
    let rem = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}+00:00",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// epoch giây → mili-giây, dùng cho trường `time.created` của UI.
pub fn iso_to_ms(value: Option<&str>) -> u64 {
    match value.and_then(parse_iso_seconds) {
        Some(seconds) => (seconds.max(0) as u64) * 1000,
        None => SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_millis() as u64)
            .unwrap_or(0),
    }
}

fn parse_iso_seconds(text: &str) -> Option<i64> {
    // Chỉ cần dạng `YYYY-MM-DDTHH:MM:SS...` do host ghi ra.
    let bytes = text.as_bytes();
    if bytes.len() < 19 {
        return None;
    }
    let year: i64 = text.get(0..4)?.parse().ok()?;
    let month: i64 = text.get(5..7)?.parse().ok()?;
    let day: i64 = text.get(8..10)?.parse().ok()?;
    let hour: i64 = text.get(11..13)?.parse().ok()?;
    let minute: i64 = text.get(14..16)?.parse().ok()?;
    let second: i64 = text.get(17..19)?.parse().ok()?;
    let days = days_from_civil(year, month, day);
    Some(days * 86_400 + hour * 3600 + minute * 60 + second)
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = if days >= 0 { days } else { days - 146_096 } / 146_097;
    let doe = days - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (if month <= 2 { year + 1 } else { year }, month, day)
}

pub fn new_session_id() -> String {
    let mut bytes = [0u8; 8];
    if let Ok(mut file) = fs::File::open("/dev/urandom") {
        use std::io::Read as _;
        let _ = file.read_exact(&mut bytes);
    } else {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        bytes.copy_from_slice(&nanos.to_le_bytes()[..8]);
    }
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("ses_{hex}")
}

/// `[logging].redact_secrets`, `[logging].keep_blobs` (mặc định bật cả hai).
fn logging_settings() -> &'static (bool, bool) {
    static SETTINGS: OnceLock<(bool, bool)> = OnceLock::new();
    SETTINGS.get_or_init(|| {
        let table = crate::config::load_harness_table();
        (
            crate::toml_lite::get_bool(&table, "logging.redact_secrets", true),
            crate::toml_lite::get_bool(&table, "logging.keep_blobs", true),
        )
    })
}

/// Ghi event log: redact theo config và cắt blob lớn nếu `keep_blobs = false`.
fn log_json(value: &Json) -> Json {
    let (redact, keep_blobs) = *logging_settings();
    walk_log(value, redact, keep_blobs)
}

fn walk_log(value: &Json, redact: bool, keep_blobs: bool) -> Json {
    match value {
        Json::Str(text) => {
            let text = if redact {
                crate::memory::redact_secrets(text).0
            } else {
                text.clone()
            };
            if !keep_blobs && text.chars().count() > 8_192 {
                Json::Str(format!(
                    "[blob {} ký tự bị bỏ: logging.keep_blobs = false]",
                    text.chars().count()
                ))
            } else {
                Json::Str(text)
            }
        }
        Json::Arr(items) => Json::Arr(
            items
                .iter()
                .map(|item| walk_log(item, redact, keep_blobs))
                .collect(),
        ),
        Json::Obj(map) => Json::Obj(
            map.iter()
                .map(|(key, item)| (key.clone(), walk_log(item, redact, keep_blobs)))
                .collect(),
        ),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_home(name: &str) -> PathBuf {
        let home = std::env::temp_dir().join(format!(
            "harness-session-{}-{name}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(&home).unwrap();
        home
    }

    #[test]
    fn create_append_load_roundtrip() {
        let home = temp_home("roundtrip");
        let workdir = home.join("repo");
        fs::create_dir_all(&workdir).unwrap();
        let session = Session::create(&home, &workdir, None).unwrap();
        assert!(session.events_path().is_file());
        session
            .append("user.message", object(vec![("text", Json::Str("chào".into()))]))
            .unwrap();
        session
            .append(
                "assistant.message",
                object(vec![(
                    "message",
                    object(vec![
                        ("role", Json::Str("assistant".into())),
                        ("content", Json::Str("xin chào".into())),
                    ]),
                )]),
            )
            .unwrap();

        let loaded = Session::load(&session.directory).unwrap();
        assert_eq!(loaded.id, session.id);
        assert_eq!(loaded.workdir, workdir);
        let events = loaded.events();
        assert_eq!(events.len(), 3);
        assert_eq!(events[2].get("seq").and_then(Json::as_u64), Some(3));
        let messages = loaded.messages();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[1].get("content").and_then(Json::as_str), Some("xin chào"));

        let ui = loaded.ui_messages();
        assert_eq!(ui.len(), 2);
        assert_eq!(ui[0].get("type").and_then(Json::as_str), Some("user"));
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn delta_events_are_coalesced_and_ordered() {
        let home = temp_home("delta");
        let workdir = home.join("repo");
        fs::create_dir_all(&workdir).unwrap();
        let session = Session::create(&home, &workdir, None).unwrap();
        for i in 0..200 {
            session
                .append_delta("reasoning", &format!("chunk{i} "))
                .unwrap();
        }
        session.append_delta("content", "đáp án").unwrap();
        session
            .append(
                "assistant.message",
                object(vec![(
                    "message",
                    object(vec![
                        ("role", Json::Str("assistant".into())),
                        ("content", Json::Str("đáp án".into())),
                    ]),
                )]),
            )
            .unwrap();

        let events = session.events();
        let deltas: Vec<&Json> = events
            .iter()
            .filter(|event| event.get("type").and_then(Json::as_str) == Some("assistant.delta"))
            .collect();
        // 200 chunk reasoning gộp thành 1 event, content thành 1 event.
        assert_eq!(deltas.len(), 2);
        let reasoning = deltas[0].get("data").unwrap();
        assert_eq!(reasoning.get("kind").and_then(Json::as_str), Some("reasoning"));
        let text = reasoning.get("text").and_then(Json::as_str).unwrap();
        assert!(text.contains("chunk0 "));
        assert!(text.contains("chunk199 "));
        assert_eq!(
            deltas[1]
                .get("data")
                .and_then(|data| data.get("kind"))
                .and_then(Json::as_str),
            Some("content")
        );
        // Delta phải nằm trước assistant.message trong log.
        let delta_seq = deltas[1].get("seq").and_then(Json::as_u64).unwrap();
        let message_seq = events.last().unwrap().get("seq").and_then(Json::as_u64).unwrap();
        assert!(delta_seq < message_seq);

        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn delta_buffer_flushes_at_size_limit() {
        let home = temp_home("delta-limit");
        let workdir = home.join("repo");
        fs::create_dir_all(&workdir).unwrap();
        let session = Session::create(&home, &workdir, None).unwrap();
        let big = "x".repeat(DELTA_COALESCE_BYTES + 10);
        session.append_delta("reasoning", &big).unwrap();
        session.append_delta("reasoning", "tail").unwrap();
        session.append("turn.done", object(vec![])).unwrap();

        let deltas: Vec<Json> = session
            .events()
            .into_iter()
            .filter(|event| event.get("type").and_then(Json::as_str) == Some("assistant.delta"))
            .collect();
        assert_eq!(deltas.len(), 2);
        assert_eq!(
            deltas[0]
                .get("data")
                .and_then(|data| data.get("text"))
                .and_then(Json::as_str)
                .map(str::len),
            Some(DELTA_COALESCE_BYTES + 10)
        );
        assert_eq!(
            deltas[1]
                .get("data")
                .and_then(|data| data.get("text"))
                .and_then(Json::as_str),
            Some("tail")
        );

        let _ = fs::remove_dir_all(&home);
    }


    #[test]
    fn ui_messages_merge_tool_result() {
        let user = |seq: u64, text: &str| {
            object(vec![
                ("seq", Json::Num(seq as f64)),
                ("ts", Json::Str(iso_from_seconds(seq as i64))),
                ("type", Json::Str("user.message".into())),
                (
                    "data",
                    object(vec![("text", Json::Str(text.to_string()))]),
                ),
            ])
        };
        let assistant_call = |seq: u64, ids: &[&str]| {
            let calls = ids
                .iter()
                .map(|id| {
                    object(vec![
                        ("id", Json::Str((*id).to_string())),
                        (
                            "function",
                            object(vec![
                                ("name", Json::Str("bash".into())),
                                ("arguments", Json::Str("{}".into())),
                            ]),
                        ),
                    ])
                })
                .collect();
            object(vec![
                ("seq", Json::Num(seq as f64)),
                ("ts", Json::Str(iso_from_seconds(seq as i64))),
                ("type", Json::Str("assistant.message".into())),
                (
                    "data",
                    object(vec![(
                        "message",
                        object(vec![
                            ("role", Json::Str("assistant".into())),
                            ("content", Json::Null),
                            ("tool_calls", Json::Arr(calls)),
                        ]),
                    )]),
                ),
            ])
        };
        let result = |seq: u64, id: &str, ok: bool, output: &str| {
            object(vec![
                ("seq", Json::Num(seq as f64)),
                ("ts", Json::Str(iso_from_seconds(seq as i64))),
                ("type", Json::Str("tool.result".into())),
                (
                    "data",
                    object(vec![
                        ("id", Json::Str(id.to_string())),
                        ("ok", Json::Bool(ok)),
                        ("output", Json::Str(output.to_string())),
                    ]),
                ),
            ])
        };
        // Có user message trước assistant: chỉ số message và vị trí part khác
        // nhau — đây chính là trường hợp làm tool kẹt "running" trước bản sửa.
        let events = vec![
            user(1, "chạy ls"),
            assistant_call(2, &["c1", "c2"]),
            result(3, "c1", true, "a.txt"),
            result(4, "c2", true, "/repo"),
            user(5, "tiếp"),
            assistant_call(6, &["c3"]),
            result(7, "c3", false, "boom"),
        ];
        let rows = events_to_messages(&events);
        assert_eq!(rows.len(), 4);
        // Message user không bị ghi đè thành content/state của tool.
        assert_eq!(rows[0].get("type").and_then(Json::as_str), Some("user"));
        assert!(rows[0].get("content").is_none());
        let parts = rows[1].get("content").and_then(Json::as_arr).unwrap();
        assert_eq!(parts.len(), 2);
        for (part, want) in parts.iter().zip(["a.txt", "/repo"]) {
            let state = part.get("state").unwrap();
            assert_eq!(
                state.get("status").and_then(Json::as_str),
                Some("completed")
            );
            let output = state
                .get("content")
                .and_then(Json::as_arr)
                .and_then(|content| content.first())
                .and_then(|block| block.get("text"))
                .and_then(Json::as_str);
            assert_eq!(output, Some(want));
        }
        // Tool lỗi cũng phải rời trạng thái running.
        let part = rows[3]
            .get("content")
            .and_then(Json::as_arr)
            .and_then(|parts| parts.first())
            .unwrap();
        let state = part.get("state").unwrap();
        assert_eq!(state.get("status").and_then(Json::as_str), Some("error"));
        assert_eq!(
            state
                .get("error")
                .and_then(|err| err.get("message"))
                .and_then(Json::as_str),
            Some("boom")
        );
    }

    #[test]
    fn verify_directive_feeds_messages_and_idle_verified() {
        let home = temp_home("verify-events");
        let workdir = home.join("repo");
        fs::create_dir_all(&workdir).unwrap();
        let session = Session::create(&home, &workdir, None).unwrap();
        session
            .append(
                "user.message",
                object(vec![("text", Json::Str("sửa file".into()))]),
            )
            .unwrap();
        session
            .append(
                "verify.directive",
                object(vec![
                    (
                        "text",
                        Json::Str("[Harness Verify] chạy lại test".into()),
                    ),
                    ("kind", Json::Str("repair".into())),
                ]),
            )
            .unwrap();
        let messages = session.messages();
        assert_eq!(messages.len(), 2);
        assert_eq!(
            messages[1].get("role").and_then(Json::as_str),
            Some("user")
        );
        assert_eq!(
            messages[1].get("content").and_then(Json::as_str),
            Some("[Harness Verify] chạy lại test")
        );

        session
            .append(
                "turn.done",
                object(vec![
                    ("steps", Json::Num(2.0)),
                    ("requests", Json::Num(2.0)),
                    ("verified", Json::Bool(false)),
                    ("can_complete", Json::Bool(false)),
                ]),
            )
            .unwrap();
        let ui = session.ui_messages();
        let idle = ui
            .iter()
            .find(|row| row.get("type").and_then(Json::as_str) == Some("idle"))
            .unwrap();
        assert_eq!(idle.get("verified").and_then(Json::as_bool), Some(false));
        assert_eq!(
            idle.get("outcome").and_then(Json::as_str),
            Some("verify"),
            "can_complete=false không được hiển thị là succeeded"
        );

        session
            .append(
                "turn.aborted",
                object(vec![
                    ("reason", Json::Str("verify".into())),
                    ("message", Json::Str("tool bị lặp".into())),
                ]),
            )
            .unwrap();
        let ui = session.ui_messages();
        let last_idle = ui
            .iter()
            .rev()
            .find(|row| row.get("type").and_then(Json::as_str) == Some("idle"))
            .unwrap();
        assert_eq!(
            last_idle.get("outcome").and_then(Json::as_str),
            Some("verify")
        );
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn idle_rows_carry_verify_summary() {
        let home = temp_home("verify-summary");
        let workdir = home.join("repo");
        fs::create_dir_all(&workdir).unwrap();
        let session = Session::create(&home, &workdir, None).unwrap();
        session
            .append(
                "user.message",
                object(vec![("text", Json::Str("sửa file".into()))]),
            )
            .unwrap();
        session
            .append(
                "verify.checked",
                object(vec![
                    ("can_complete", Json::Bool(false)),
                    ("verified", Json::Bool(false)),
                    (
                        "blocks",
                        Json::Arr(vec![object(vec![
                            ("code", Json::Str("diff_unreviewed".into())),
                            ("message", Json::Str("chưa đọc lại diff".into())),
                            ("severity", Json::Str("block".into())),
                        ])]),
                    ),
                    ("warnings", Json::Arr(Vec::new())),
                    ("evidence", object(vec![("repair_rounds", Json::Num(2.0))])),
                ]),
            )
            .unwrap();
        session
            .append(
                "turn.aborted",
                object(vec![
                    ("reason", Json::Str("verify".into())),
                    ("message", Json::Str("còn 1 vấn đề chặn".into())),
                ]),
            )
            .unwrap();
        let idle = session.ui_messages().pop().unwrap();
        assert_eq!(idle.get("outcome").and_then(Json::as_str), Some("verify"));
        assert_eq!(
            idle.get("error")
                .and_then(|error| error.get("message"))
                .and_then(Json::as_str),
            Some("còn 1 vấn đề chặn")
        );
        let verify = idle.get("verify").expect("idle thiếu tóm tắt verify");
        assert_eq!(verify.get("repair_rounds").and_then(Json::as_u64), Some(2));
        let blocks = verify.get("blocks").and_then(Json::as_arr).unwrap();
        assert_eq!(
            blocks[0].get("code").and_then(Json::as_str),
            Some("diff_unreviewed")
        );

        // Lượt thành công nhưng có cảnh báo vẫn phải hiện cảnh báo.
        session
            .append(
                "verify.checked",
                object(vec![
                    ("can_complete", Json::Bool(true)),
                    ("verified", Json::Bool(false)),
                    ("blocks", Json::Arr(Vec::new())),
                    (
                        "warnings",
                        Json::Arr(vec![object(vec![
                            ("code", Json::Str("no_test_command".into())),
                            ("message", Json::Str("không có bộ test".into())),
                            ("severity", Json::Str("warn".into())),
                        ])]),
                    ),
                    ("evidence", object(vec![("repair_rounds", Json::Num(0.0))])),
                ]),
            )
            .unwrap();
        session
            .append(
                "turn.done",
                object(vec![
                    ("can_complete", Json::Bool(true)),
                    ("verified", Json::Bool(false)),
                    ("steps", Json::Num(2.0)),
                ]),
            )
            .unwrap();
        let idle = session.ui_messages().pop().unwrap();
        assert_eq!(idle.get("outcome").and_then(Json::as_str), Some("succeeded"));
        let warnings = idle
            .get("verify")
            .and_then(|verify| verify.get("warnings"))
            .and_then(Json::as_arr)
            .unwrap();
        assert_eq!(
            warnings[0].get("code").and_then(Json::as_str),
            Some("no_test_command")
        );

        // Lượt cancel không được gắn verify.checked cũ.
        session
            .append(
                "verify.checked",
                object(vec![
                    ("can_complete", Json::Bool(false)),
                    ("blocks", Json::Arr(Vec::new())),
                    ("warnings", Json::Arr(Vec::new())),
                    ("evidence", object(vec![("repair_rounds", Json::Num(0.0))])),
                ]),
            )
            .unwrap();
        session
            .append(
                "turn.aborted",
                object(vec![
                    ("reason", Json::Str("cancelled".into())),
                    ("message", Json::Str("người dùng dừng".into())),
                ]),
            )
            .unwrap();
        let idle = session.ui_messages().pop().unwrap();
        assert_eq!(idle.get("outcome").and_then(Json::as_str), Some("aborted"));
        assert!(idle.get("verify").is_none(), "{idle:?}");

        let _ = fs::remove_dir_all(&home);
    }


    #[test]
    fn time_roundtrip_matches_unix_epoch() {
        assert_eq!(iso_from_seconds(0), "1970-01-01T00:00:00+00:00");
        assert_eq!(iso_to_ms(Some("1970-01-02T00:00:00+00:00")), 86_400_000);
        assert_eq!(
            iso_from_seconds(1_700_000_000),
            "2023-11-14T22:13:20+00:00"
        );
    }
}
