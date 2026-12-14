//! Trí nhớ nhiều tầng L1–L3 cho Rust host.
//!
//! Bản Rust bám `harness/memory.py` nhưng lưu bằng JSON thay vì SQLite để
//! không cần crate ngoài/SQLite trên Android:
//!
//! - **L1 — Working memory**: mục tiêu, kế hoạch, quyết định, TODO, lỗi, file.
//! - **L2 — Episodic memory**: tóm tắt phiên/đoạn lịch sử đã bị nén.
//! - **L3 — Semantic memory**: kiến thức dự án, quy tắc, sự kiện dài hạn.
//!
//! Tìm kiếm từ khoá trước rồi xếp lại bằng vector hashing cục bộ (64 chiều),
//! không gọi mạng và không phụ thuộc model embedding. Mọi thao tác an toàn khi
//! memory bị tắt. File được ghi nguyên tử và khoá bằng mutex tiến trình để
//! nhiều worker `serve` không ghi đè nhau.

use std::collections::BTreeMap;
use std::env;
use std::fs;
#[cfg(test)]
use std::path::Path;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::json::{self, Json};
use crate::session::{self, Session};

const VECTOR_DIM: usize = 64;
const LAYERS: &[&str] = &["L1", "L2", "L3"];
const STATUSES: &[&str] = &["active", "resolved", "stale", "deleted"];

/// Khoá toàn tiến trình: mỗi thao tác đọc → sửa → ghi file là một giao dịch.
static MEMORY_LOCK: Mutex<()> = Mutex::new(());

const STOPWORDS: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "by", "for", "from", "has", "in", "into", "is",
    "it", "not", "of", "on", "or", "that", "the", "this", "to", "was", "were", "will", "with",
    "va", "la", "cua", "cho", "khi", "thi", "mot", "cac", "nhung", "duoc", "trong", "voi", "de",
    "co", "khong", "nay", "do", "ra", "vao", "tu", "tren", "duoi", "bang", "cung", "nhu", "se",
    "da", "dang", "bi",
];

#[derive(Clone, Debug)]
pub struct MemoryConfig {
    pub enabled: bool,
    pub path: Option<PathBuf>,
    pub max_context_tokens: usize,
    pub prune_after_days: i64,
    pub chars_per_token: f64,
}

impl Default for MemoryConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            path: None,
            max_context_tokens: 1_600,
            prune_after_days: 30,
            chars_per_token: 3.5,
        }
    }
}

impl MemoryConfig {
    /// Đọc `[memory]`/`[context]` trong `config/harness.toml` + biến môi trường.
    pub fn load() -> Self {
        let table = crate::config::load_harness_table();
        let home = match env::var("HARNESS_HOME") {
            Ok(value) if !value.trim().is_empty() => PathBuf::from(value),
            _ => crate::config::default_home().unwrap_or_else(|_| PathBuf::from(".")),
        };
        let enabled_file = crate::toml_lite::get_bool(&table, "memory.enabled", true);
        let enabled = match env_bool("HARNESS_MEMORY") {
            Some(value) => value,
            None => enabled_file,
        };
        let file_path = crate::toml_lite::get_str(&table, "memory.path", "");
        let file_path = file_path.trim();
        let path = if let Ok(value) = env::var("HARNESS_MEMORY_PATH") {
            if value.trim().is_empty() {
                None
            } else {
                Some(PathBuf::from(value.trim()))
            }
        } else if file_path.is_empty() {
            Some(home.join("memory.json"))
        } else {
            Some(PathBuf::from(file_path))
        };
        Self {
            enabled: enabled && path.is_some(),
            path,
            max_context_tokens: crate::toml_lite::get_i64(
                &table,
                "memory.max_context_tokens",
                1_600,
            )
            .max(0) as usize,
            prune_after_days: crate::toml_lite::get_i64(&table, "memory.prune_after_days", 30)
                .max(1),
            chars_per_token: crate::toml_lite::get_f64(
                &table,
                "context.estimate_chars_per_token",
                3.5,
            )
            .max(1.0),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct MemoryItem {
    pub id: u64,
    pub layer: String,
    pub kind: String,
    pub title: String,
    pub content: String,
    pub status: String,
    pub priority: i64,
    pub session_id: String,
    pub workspace: String,
    pub source_seq: u64,
    pub tokens: usize,
    pub keywords: String,
    pub vector: Vec<f64>,
    pub created_at: String,
    pub updated_at: String,
    pub score: f64,
    pub dedupe_key: String,
}

impl MemoryItem {
    pub fn as_json(&self, preview: Option<usize>) -> Json {
        let content = match preview {
            Some(limit) => clip(&self.content, limit),
            None => self.content.clone(),
        };
        object(vec![
            ("id", Json::Num(self.id as f64)),
            ("layer", Json::Str(self.layer.clone())),
            ("kind", Json::Str(self.kind.clone())),
            ("title", Json::Str(self.title.clone())),
            ("content", Json::Str(content)),
            ("status", Json::Str(self.status.clone())),
            ("priority", Json::Num(self.priority as f64)),
            ("session_id", Json::Str(self.session_id.clone())),
            ("workspace", Json::Str(self.workspace.clone())),
            ("source_seq", Json::Num(self.source_seq as f64)),
            ("tokens", Json::Num(self.tokens as f64)),
            ("score", Json::Num((self.score * 1_000.0).round() / 1_000.0)),
            ("created_at", Json::Str(self.created_at.clone())),
            ("updated_at", Json::Str(self.updated_at.clone())),
        ])
    }

    fn from_json(value: &Json) -> Option<Self> {
        let text = |key: &str| {
            value
                .get(key)
                .and_then(Json::as_str)
                .unwrap_or("")
                .to_string()
        };
        let id = value.get("id").and_then(Json::as_u64)?;
        let layer = text("layer");
        if !LAYERS.contains(&layer.as_str()) {
            return None;
        }
        let title = text("title");
        let content = text("content");
        let blob = format!("{title}\n{content}");
        Some(Self {
            id,
            layer,
            kind: text("kind"),
            title,
            content,
            status: {
                let status = text("status");
                if STATUSES.contains(&status.as_str()) {
                    status
                } else {
                    "active".to_string()
                }
            },
            priority: value.get("priority").and_then(Json::as_i64).unwrap_or(0),
            session_id: text("session_id"),
            workspace: text("workspace"),
            source_seq: value.get("source_seq").and_then(Json::as_u64).unwrap_or(0),
            tokens: estimate_tokens(&blob, 3.5),
            keywords: keywords(&blob),
            vector: vector(&blob),
            created_at: text("created_at"),
            updated_at: text("updated_at"),
            score: 0.0,
            dedupe_key: text("dedupe_key"),
        })
    }

    fn to_json(&self) -> Json {
        object(vec![
            ("id", Json::Num(self.id as f64)),
            ("layer", Json::Str(self.layer.clone())),
            ("kind", Json::Str(self.kind.clone())),
            ("title", Json::Str(self.title.clone())),
            ("content", Json::Str(self.content.clone())),
            ("status", Json::Str(self.status.clone())),
            ("priority", Json::Num(self.priority as f64)),
            ("session_id", Json::Str(self.session_id.clone())),
            ("workspace", Json::Str(self.workspace.clone())),
            ("source_seq", Json::Num(self.source_seq as f64)),
            ("created_at", Json::Str(self.created_at.clone())),
            ("updated_at", Json::Str(self.updated_at.clone())),
            ("dedupe_key", Json::Str(self.dedupe_key.clone())),
        ])
    }
}

#[derive(Clone, Debug, Default)]
struct MemoryState {
    next_id: u64,
    items: Vec<MemoryItem>,
    sync: BTreeMap<String, u64>,
}

impl MemoryState {
    fn from_json(value: &Json) -> Self {
        let mut state = Self {
            next_id: value.get("next_id").and_then(Json::as_u64).unwrap_or(1),
            items: value
                .get("items")
                .and_then(Json::as_arr)
                .map(|items| items.iter().filter_map(MemoryItem::from_json).collect())
                .unwrap_or_default(),
            sync: BTreeMap::new(),
        };
        if let Some(sync) = value.get("sync").and_then(Json::as_obj) {
            for (session_id, seq) in sync {
                if let Some(seq) = seq.as_u64() {
                    state.sync.insert(session_id.clone(), seq);
                }
            }
        }
        if state.next_id == 0 {
            state.next_id = 1;
        }
        let max = state.items.iter().map(|item| item.id).max().unwrap_or(0);
        state.next_id = state.next_id.max(max + 1);
        state
    }

    fn to_json(&self) -> Json {
        let mut sync = BTreeMap::new();
        for (session_id, seq) in &self.sync {
            sync.insert(session_id.clone(), Json::Num(*seq as f64));
        }
        object(vec![
            ("version", Json::Num(1.0)),
            ("next_id", Json::Num(self.next_id as f64)),
            (
                "items",
                Json::Arr(self.items.iter().map(MemoryItem::to_json).collect()),
            ),
            ("sync", Json::Obj(sync)),
        ])
    }
}

pub struct MemoryStore {
    path: Option<PathBuf>,
    enabled: bool,
    chars_per_token: f64,
    max_context_tokens: usize,
    prune_after_days: i64,
}

impl MemoryStore {
    pub fn open(config: &MemoryConfig) -> Self {
        Self {
            path: config.path.clone(),
            enabled: config.enabled && config.path.is_some(),
            chars_per_token: config.chars_per_token.max(1.0),
            max_context_tokens: config.max_context_tokens,
            prune_after_days: config.prune_after_days.max(1),
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn max_context_tokens(&self) -> usize {
        self.max_context_tokens
    }

    fn load(&self) -> MemoryState {
        let Some(path) = &self.path else {
            return MemoryState::default();
        };
        let Ok(text) = fs::read_to_string(path) else {
            return MemoryState::default();
        };
        match json::parse(&text) {
            Ok(value) => MemoryState::from_json(&value),
            Err(_) => MemoryState::default(),
        }
    }

    fn save(&self, state: &MemoryState) -> Result<(), String> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| format!("không tạo được thư mục memory: {err}"))?;
        }
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, json::stringify(&state.to_json()))
            .map_err(|err| format!("không ghi được memory: {err}"))?;
        fs::rename(&tmp, path).map_err(|err| format!("không thay được memory: {err}"))?;
        Ok(())
    }

    // -- ghi ------------------------------------------------------------
    #[allow(clippy::too_many_arguments)]
    pub fn add(
        &self,
        layer: &str,
        kind: &str,
        title: &str,
        content: &str,
        dedupe_key: Option<&str>,
        status: &str,
        priority: i64,
        session_id: &str,
        workspace: &str,
        source_seq: u64,
    ) -> Option<MemoryItem> {
        if !self.enabled {
            return None;
        }
        let _guard = MEMORY_LOCK.lock().unwrap_or_else(|err| err.into_inner());
        let mut state = self.load();
        let id = upsert(
            &mut state,
            self.chars_per_token,
            layer,
            kind,
            title,
            content,
            dedupe_key,
            status,
            priority,
            session_id,
            workspace,
            source_seq,
        )?;
        self.save(&state).ok()?;
        state.items.into_iter().find(|item| item.id == id)
    }

    pub fn update(
        &self,
        item_id: u64,
        title: Option<&str>,
        content: Option<&str>,
        status: Option<&str>,
        priority: Option<i64>,
        kind: Option<&str>,
        layer: Option<&str>,
    ) -> Option<MemoryItem> {
        if !self.enabled {
            return None;
        }
        let _guard = MEMORY_LOCK.lock().unwrap_or_else(|err| err.into_inner());
        let mut state = self.load();
        let index = state.items.iter().position(|item| item.id == item_id)?;
        let item = &state.items[index];
        let new_title = clip(title.unwrap_or(&item.title), 300);
        let new_content = content.unwrap_or(&item.content).trim().to_string();
        let new_status = status.unwrap_or(&item.status).to_string();
        if !STATUSES.contains(&new_status.as_str()) {
            return None;
        }
        let new_layer = layer.unwrap_or(&item.layer).to_uppercase();
        if !LAYERS.contains(&new_layer.as_str()) {
            return None;
        }
        let new_kind = kind.unwrap_or(&item.kind).to_string();
        let blob = format!("{new_title}\n{new_content}");
        let now = session::iso_now();
        let item = &mut state.items[index];
        item.layer = new_layer;
        item.kind = new_kind;
        item.title = new_title;
        item.content = new_content;
        item.status = new_status;
        item.priority = priority.unwrap_or(item.priority);
        item.tokens = estimate_tokens(&blob, self.chars_per_token);
        item.keywords = keywords(&blob);
        item.vector = vector(&blob);
        item.updated_at = now;
        let result = item.clone();
        self.save(&state).ok()?;
        Some(result)
    }

    pub fn set_status(&self, item_id: u64, status: &str) -> Option<MemoryItem> {
        self.update(item_id, None, None, Some(status), None, None, None)
    }

    pub fn forget(&self, item_id: u64, hard: bool) -> bool {
        if !self.enabled {
            return false;
        }
        let _guard = MEMORY_LOCK.lock().unwrap_or_else(|err| err.into_inner());
        let mut state = self.load();
        let before = state.items.len();
        if hard {
            state.items.retain(|item| item.id != item_id);
        } else {
            let now = session::iso_now();
            for item in &mut state.items {
                if item.id == item_id {
                    item.status = "deleted".to_string();
                    item.updated_at = now.clone();
                }
            }
        }
        let changed = state.items.len() != before
            || state
                .items
                .iter()
                .any(|item| item.id == item_id && item.status == "deleted");
        if changed {
            let _ = self.save(&state);
        }
        changed
    }

    pub fn prune(&self, max_age_days: i64) -> usize {
        if !self.enabled {
            return 0;
        }
        let _guard = MEMORY_LOCK.lock().unwrap_or_else(|err| err.into_inner());
        let mut state = self.load();
        let now = now_secs();
        let cutoff = session::iso_from_seconds(now - max_age_days.max(1) * 86_400);
        let now_text = session::iso_now();
        let mut changed = 0;
        for item in &mut state.items {
            if item.status == "active"
                && item.updated_at < cutoff
                && !matches!(item.kind.as_str(), "goal" | "decision" | "rule")
            {
                item.status = "stale".to_string();
                item.updated_at = now_text.clone();
                changed += 1;
            }
        }
        if changed > 0 {
            let _ = self.save(&state);
        }
        changed
    }

    /// Prune theo `[memory] prune_after_days`; gọi đầu lượt để mục cũ không
    /// phình context. Trả số mục vừa chuyển stale.
    pub fn prune_default(&self) -> usize {
        self.prune(self.prune_after_days)
    }

    /// Lưu tóm tắt L1 thành L2 khi context bị nén.
    pub fn remember_working_summary(&self, workspace: &str, session_id: &str) -> bool {
        if !self.enabled {
            return false;
        }
        let summary = self.working_summary(workspace, session_id, 3_000);
        if summary.trim().is_empty() {
            return false;
        }
        let key = format!("l2:summary:{session_id}");
        self.add(
            "L2",
            "summary",
            &format!("Tóm tắt phiên {session_id}"),
            &summary,
            Some(&key),
            "active",
            7,
            session_id,
            workspace,
            0,
        )
        .is_some()
    }

    // -- đọc ------------------------------------------------------------
    pub fn get(&self, item_id: u64) -> Option<MemoryItem> {
        if !self.enabled {
            return None;
        }
        let _guard = MEMORY_LOCK.lock().unwrap_or_else(|err| err.into_inner());
        self.load()
            .items
            .into_iter()
            .find(|item| item.id == item_id)
    }

    pub fn get_by_key(&self, key: &str) -> Option<MemoryItem> {
        if !self.enabled {
            return None;
        }
        let _guard = MEMORY_LOCK.lock().unwrap_or_else(|err| err.into_inner());
        self.load()
            .items
            .into_iter()
            .find(|item| item.dedupe_key == key)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn list_items(
        &self,
        layers: Option<&[&str]>,
        kinds: Option<&[&str]>,
        status: Option<&str>,
        workspace: Option<&str>,
        session_id: Option<&str>,
        limit: usize,
        include_deleted: bool,
    ) -> Vec<MemoryItem> {
        if !self.enabled {
            return Vec::new();
        }
        let _guard = MEMORY_LOCK.lock().unwrap_or_else(|err| err.into_inner());
        let state = self.load();
        list_in(
            &state,
            layers,
            kinds,
            if include_deleted { None } else { status },
            workspace,
            session_id,
            limit,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn search(
        &self,
        query: &str,
        layers: Option<&[&str]>,
        kinds: Option<&[&str]>,
        status: Option<&str>,
        workspace: Option<&str>,
        session_id: Option<&str>,
        limit: usize,
    ) -> Vec<MemoryItem> {
        if !self.enabled {
            return Vec::new();
        }
        let _guard = MEMORY_LOCK.lock().unwrap_or_else(|err| err.into_inner());
        let state = self.load();
        search_in(
            &state, query, layers, kinds, status, workspace, session_id, limit,
        )
    }

    pub fn stats(&self) -> Json {
        if !self.enabled {
            return object(vec![
                ("enabled", Json::Bool(false)),
                ("total", Json::Num(0.0)),
                ("by_layer", Json::Obj(BTreeMap::new())),
                ("by_status", Json::Obj(BTreeMap::new())),
            ]);
        }
        let _guard = MEMORY_LOCK.lock().unwrap_or_else(|err| err.into_inner());
        let state = self.load();
        let mut by_layer: BTreeMap<String, Json> = BTreeMap::new();
        let mut by_status: BTreeMap<String, Json> = BTreeMap::new();
        for item in &state.items {
            let layer = by_layer.entry(item.layer.clone()).or_insert(Json::Num(0.0));
            if let Json::Num(value) = layer {
                *value += 1.0;
            }
            let status = by_status
                .entry(item.status.clone())
                .or_insert(Json::Num(0.0));
            if let Json::Num(value) = status {
                *value += 1.0;
            }
        }
        object(vec![
            ("enabled", Json::Bool(true)),
            (
                "path",
                Json::Str(
                    self.path
                        .as_ref()
                        .map(|path| path.display().to_string())
                        .unwrap_or_default(),
                ),
            ),
            ("total", Json::Num(state.items.len() as f64)),
            ("by_layer", Json::Obj(by_layer)),
            ("by_status", Json::Obj(by_status)),
        ])
    }

    // -- dựng context ---------------------------------------------------
    pub fn context_block(
        &self,
        query: &str,
        workspace: &str,
        session_id: &str,
        max_tokens: usize,
        exclude_id: Option<u64>,
    ) -> String {
        if !self.enabled || max_tokens == 0 {
            return String::new();
        }
        let _guard = MEMORY_LOCK.lock().unwrap_or_else(|err| err.into_inner());
        let state = self.load();
        context_block_in(
            &state,
            self.chars_per_token,
            query,
            workspace,
            session_id,
            max_tokens,
            exclude_id,
        )
    }

    pub fn working_summary(&self, workspace: &str, session_id: &str, max_chars: usize) -> String {
        if !self.enabled {
            return String::new();
        }
        let _guard = MEMORY_LOCK.lock().unwrap_or_else(|err| err.into_inner());
        let state = self.load();
        working_summary_in(&state, workspace, session_id, max_chars)
    }

    // -- đồng bộ từ event log ------------------------------------------
    pub fn sync_session(&self, session: &Session) -> Json {
        if !self.enabled {
            return object(vec![
                ("enabled", Json::Bool(false)),
                ("added", Json::Num(0.0)),
                ("updated", Json::Num(0.0)),
                ("last_seq", Json::Num(0.0)),
            ]);
        }
        let _guard = MEMORY_LOCK.lock().unwrap_or_else(|err| err.into_inner());
        let mut state = self.load();
        let session_id = session.id.clone();
        let workspace = session.workdir.display().to_string();
        let last = state.sync.get(&session_id).copied().unwrap_or(0);
        let events = session.events();
        let fresh: Vec<&Json> = events
            .iter()
            .filter(|event| event.get("seq").and_then(Json::as_u64).unwrap_or(0) > last)
            .collect();
        if fresh.is_empty() {
            return object(vec![
                ("enabled", Json::Bool(true)),
                ("added", Json::Num(0.0)),
                ("updated", Json::Num(0.0)),
                ("last_seq", Json::Num(last as f64)),
            ]);
        }

        let mut calls: BTreeMap<String, (String, Json)> = BTreeMap::new();
        let mut relevant = 0u64;
        let mut last_seq = last;
        for event in fresh {
            let kind = event.get("type").and_then(Json::as_str).unwrap_or("");
            let data = event.get("data").cloned().unwrap_or(Json::Null);
            let seq = event.get("seq").and_then(Json::as_u64).unwrap_or(0);
            if matches!(
                kind,
                "user.message" | "assistant.message" | "tool.call" | "tool.result"
            ) {
                relevant += 1;
            }
            match kind {
                "user.message" => {
                    let text = data
                        .get("text")
                        .and_then(Json::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    if !text.is_empty() {
                        remember_goal(
                            &mut state,
                            self.chars_per_token,
                            &text,
                            &session_id,
                            &workspace,
                            seq,
                        );
                        remember_todos(
                            &mut state,
                            self.chars_per_token,
                            &text,
                            &session_id,
                            &workspace,
                            seq,
                        );
                    }
                }
                "assistant.message" => {
                    let content = data
                        .get("message")
                        .and_then(|message| message.get("content"))
                        .and_then(Json::as_str)
                        .unwrap_or("")
                        .to_string();
                    remember_plans(
                        &mut state,
                        self.chars_per_token,
                        &content,
                        &session_id,
                        &workspace,
                        seq,
                    );
                    remember_decisions(
                        &mut state,
                        self.chars_per_token,
                        &content,
                        &session_id,
                        &workspace,
                        seq,
                    );
                    remember_todos(
                        &mut state,
                        self.chars_per_token,
                        &content,
                        &session_id,
                        &workspace,
                        seq,
                    );
                }
                "tool.call" => {
                    let call_id = data
                        .get("id")
                        .and_then(Json::as_str)
                        .unwrap_or("")
                        .to_string();
                    let name = data
                        .get("name")
                        .and_then(Json::as_str)
                        .unwrap_or("")
                        .to_string();
                    let args = event_arguments(&data);
                    if !call_id.is_empty() {
                        calls.insert(call_id, (name.clone(), args.clone()));
                    }
                    if name == "todo" {
                        remember_todo_items(
                            &mut state,
                            self.chars_per_token,
                            &args,
                            &session_id,
                            &workspace,
                            seq,
                        );
                    } else if name == "write" || name == "edit" {
                        remember_file(
                            &mut state,
                            self.chars_per_token,
                            &name,
                            &args,
                            &session_id,
                            &workspace,
                            seq,
                        );
                    }
                }
                "tool.result" => {
                    let call_id = data.get("id").and_then(Json::as_str).unwrap_or("");
                    let (fallback_name, fallback_args) = calls
                        .get(call_id)
                        .cloned()
                        .unwrap_or_else(|| (String::new(), Json::object()));
                    let name = data
                        .get("name")
                        .and_then(Json::as_str)
                        .unwrap_or(&fallback_name)
                        .to_string();
                    let args = if fallback_args.get("path").is_none()
                        && fallback_args.get("command").is_none()
                    {
                        event_arguments(&data)
                    } else {
                        fallback_args
                    };
                    remember_result(
                        &mut state,
                        self.chars_per_token,
                        &name,
                        &args,
                        &data,
                        &session_id,
                        &workspace,
                        seq,
                    );
                }
                _ => {}
            }
            last_seq = last_seq.max(seq);
        }
        state.sync.insert(session_id, last_seq);
        let _ = self.save(&state);
        object(vec![
            ("enabled", Json::Bool(true)),
            ("added", Json::Num(relevant as f64)),
            ("updated", Json::Num(0.0)),
            ("last_seq", Json::Num(last_seq as f64)),
        ])
    }
}

// -- ghi nội bộ ---------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn upsert(
    state: &mut MemoryState,
    chars_per_token: f64,
    layer: &str,
    kind: &str,
    title: &str,
    content: &str,
    dedupe_key: Option<&str>,
    status: &str,
    priority: i64,
    session_id: &str,
    workspace: &str,
    source_seq: u64,
) -> Option<u64> {
    let layer = layer.to_uppercase();
    if !LAYERS.contains(&layer.as_str()) || !STATUSES.contains(&status) {
        return None;
    }
    let title = clip(title, 300);
    let content = content.trim().to_string();
    if title.is_empty() && content.is_empty() {
        return None;
    }
    let (title, _) = redact_secrets(&title);
    let (content, _) = redact_secrets(&content);
    let blob = format!("{title}\n{content}");
    let kw = keywords(&blob);
    let tokens = estimate_tokens(&blob, chars_per_token);
    let vector = vector(&blob);
    let now = session::iso_now();
    let key = dedupe_key
        .map(str::to_string)
        .unwrap_or_else(|| format!("{layer}:{kind}:{}", &hash_hex(&blob)[..16]));

    if let Some(item) = state.items.iter_mut().find(|item| item.dedupe_key == key) {
        let id = item.id;
        item.layer = layer;
        item.kind = kind.to_string();
        item.title = title;
        item.content = content;
        item.keywords = kw;
        item.status = status.to_string();
        item.priority = item.priority.max(priority);
        if !session_id.is_empty() {
            item.session_id = session_id.to_string();
        }
        if !workspace.is_empty() {
            item.workspace = workspace.to_string();
        }
        item.source_seq = item.source_seq.max(source_seq);
        item.tokens = tokens;
        item.vector = vector;
        item.updated_at = now;
        return Some(id);
    }

    let id = state.next_id.max(1);
    state.next_id = id + 1;
    state.items.push(MemoryItem {
        id,
        layer,
        kind: kind.to_string(),
        title,
        content,
        status: status.to_string(),
        priority,
        session_id: session_id.to_string(),
        workspace: workspace.to_string(),
        source_seq,
        tokens,
        keywords: kw,
        vector,
        created_at: now.clone(),
        updated_at: now,
        score: 0.0,
        dedupe_key: key,
    });
    Some(id)
}

#[allow(clippy::too_many_arguments)]
fn remember_goal(
    state: &mut MemoryState,
    chars: f64,
    text: &str,
    session_id: &str,
    workspace: &str,
    seq: u64,
) {
    let key = format!("l1:goal:{session_id}");
    let explicit = extract_prefixed(text, &["muc tieu", "goal", "objective"], 800);
    let goal = if let Some(goal) = explicit.first() {
        goal.clone()
    } else {
        if let Some(item) = state.items.iter().find(|item| item.dedupe_key == key) {
            if item.content.trim().chars().count() >= 40 {
                // Giữ mục tiêu phiên qua các câu follow-up; L0 vẫn có yêu cầu mới.
                return;
            }
        }
        clip(text, 800)
    };
    let _ = upsert(
        state,
        chars,
        "L1",
        "goal",
        "Mục tiêu phiên",
        &goal,
        Some(&key),
        "active",
        10,
        session_id,
        workspace,
        seq,
    );
}

fn remember_todos(
    state: &mut MemoryState,
    chars: f64,
    text: &str,
    session_id: &str,
    workspace: &str,
    seq: u64,
) {
    for todo in extract_todos(text) {
        let key = format!("l1:todo:{session_id}:{}", &hash_hex(&fold(&todo))[..12]);
        let _ = upsert(
            state,
            chars,
            "L1",
            "todo",
            &todo,
            &todo,
            Some(&key),
            "active",
            6,
            session_id,
            workspace,
            seq,
        );
    }
}

fn remember_todo_items(
    state: &mut MemoryState,
    chars: f64,
    args: &Json,
    session_id: &str,
    workspace: &str,
    seq: u64,
) {
    let Some(items) = args.get("items").and_then(Json::as_arr) else {
        return;
    };
    for raw in items {
        let Some(text) = raw.get("text").and_then(Json::as_str) else {
            continue;
        };
        let text = clip(text, 300);
        if text.is_empty() {
            continue;
        }
        let status = raw
            .get("status")
            .and_then(Json::as_str)
            .unwrap_or("pending");
        let status = if matches!(status, "done" | "completed") {
            "resolved"
        } else {
            "active"
        };
        let key = format!("l1:todo:{session_id}:{}", &hash_hex(&fold(&text))[..12]);
        let content = format!("[{status}] {text}");
        let _ = upsert(
            state,
            chars,
            "L1",
            "todo",
            &text,
            &content,
            Some(&key),
            status,
            6,
            session_id,
            workspace,
            seq,
        );
    }
}

fn remember_decisions(
    state: &mut MemoryState,
    chars: f64,
    content: &str,
    session_id: &str,
    workspace: &str,
    seq: u64,
) {
    for decision in extract_prefixed(content, &["quyet dinh", "decision", "chot"], 500) {
        let key = format!(
            "l1:decision:{session_id}:{}",
            &hash_hex(&fold(&decision))[..12]
        );
        let _ = upsert(
            state,
            chars,
            "L1",
            "decision",
            &clip(&decision, 140),
            &decision,
            Some(&key),
            "active",
            9,
            session_id,
            workspace,
            seq,
        );
    }
}

fn remember_plans(
    state: &mut MemoryState,
    chars: f64,
    content: &str,
    session_id: &str,
    workspace: &str,
    seq: u64,
) {
    for plan in extract_prefixed(content, &["ke hoach", "plan"], 500) {
        let key = format!("l1:plan:{session_id}:{}", &hash_hex(&fold(&plan))[..12]);
        let _ = upsert(
            state,
            chars,
            "L1",
            "plan",
            &clip(&plan, 140),
            &plan,
            Some(&key),
            "active",
            7,
            session_id,
            workspace,
            seq,
        );
    }
}

fn remember_file(
    state: &mut MemoryState,
    chars: f64,
    name: &str,
    args: &Json,
    session_id: &str,
    workspace: &str,
    seq: u64,
) {
    let path = args.get("path").and_then(Json::as_str).unwrap_or("").trim();
    if path.is_empty() {
        return;
    }
    let verb = if name == "edit" { "sửa" } else { "ghi" };
    let key = format!("l1:file:{session_id}:{}", &hash_hex(path)[..12]);
    let _ = upsert(
        state,
        chars,
        "L1",
        "file",
        &format!("Đã {verb} {path}"),
        path,
        Some(&key),
        "active",
        5,
        session_id,
        workspace,
        seq,
    );
}

#[allow(clippy::too_many_arguments)]
fn remember_result(
    state: &mut MemoryState,
    chars: f64,
    name: &str,
    args: &Json,
    data: &Json,
    session_id: &str,
    workspace: &str,
    seq: u64,
) {
    let ok = data.get("ok").and_then(Json::as_bool).unwrap_or(false);
    let detail = args
        .get("path")
        .and_then(Json::as_str)
        .or_else(|| args.get("command").and_then(Json::as_str))
        .unwrap_or("")
        .to_string();
    let identity = if detail.is_empty() {
        json::stringify(args)
    } else {
        detail.clone()
    };
    let key = format!(
        "l1:error:{session_id}:{name}:{}",
        &hash_hex(&identity)[..12]
    );
    if ok {
        let now = session::iso_now();
        for item in &mut state.items {
            if item.dedupe_key == key && item.status == "active" {
                item.status = "resolved".to_string();
                item.updated_at = now.clone();
            }
        }
        if name == "bash" {
            let command = args
                .get("command")
                .and_then(Json::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if is_test_like(&command) {
                let command = clip(&command, 300);
                let command_key = format!("l1:command:{session_id}:{}", &hash_hex(&command)[..12]);
                let _ = upsert(
                    state,
                    chars,
                    "L1",
                    "command",
                    &format!("Đã chạy: {command}"),
                    "→ ok",
                    Some(&command_key),
                    "active",
                    4,
                    session_id,
                    workspace,
                    seq,
                );
            }
        }
        return;
    }
    let output = data
        .get("output")
        .and_then(Json::as_str)
        .or_else(|| data.get("error").and_then(Json::as_str))
        .unwrap_or("");
    let title = if detail.is_empty() {
        format!("Lỗi {name}")
    } else {
        format!("Lỗi {name} tại {detail}")
    };
    let _ = upsert(
        state,
        chars,
        "L1",
        "error",
        &clip(&title, 200),
        &clip(output, 1_200),
        Some(&key),
        "active",
        8,
        session_id,
        workspace,
        seq,
    );
}

// -- đọc nội bộ ---------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn list_in(
    state: &MemoryState,
    layers: Option<&[&str]>,
    kinds: Option<&[&str]>,
    status: Option<&str>,
    workspace: Option<&str>,
    session_id: Option<&str>,
    limit: usize,
) -> Vec<MemoryItem> {
    let mut items: Vec<MemoryItem> = state
        .items
        .iter()
        .filter(|item| matches_filters(item, layers, kinds, status, workspace, session_id))
        .cloned()
        .collect();
    items.sort_by(|left, right| {
        right
            .priority
            .cmp(&left.priority)
            .then_with(|| right.updated_at.cmp(&left.updated_at))
    });
    items.truncate(limit);
    items
}

#[allow(clippy::too_many_arguments)]
fn search_in(
    state: &MemoryState,
    query: &str,
    layers: Option<&[&str]>,
    kinds: Option<&[&str]>,
    status: Option<&str>,
    workspace: Option<&str>,
    session_id: Option<&str>,
    limit: usize,
) -> Vec<MemoryItem> {
    if query.trim().is_empty() {
        return list_in(state, layers, kinds, status, workspace, session_id, limit);
    }
    let terms: Vec<String> = tokens(query)
        .into_iter()
        .filter(|token| !is_stopword(token))
        .take(12)
        .collect();
    let query_vector = vector(query);
    let folded_query = fold(query);
    let mut scored: Vec<(MemoryItem, f64)> = Vec::new();
    for item in &state.items {
        if !matches_filters(item, layers, kinds, status, workspace, session_id) {
            continue;
        }
        let folded_hay = fold(&format!(
            "{} {} {}",
            item.title, item.content, item.keywords
        ));
        let mut keyword = 0.0;
        for term in &terms {
            if item.keywords.split_whitespace().any(|word| word == term)
                || folded_hay.contains(term)
            {
                keyword += 1.0;
            }
        }
        let substring = if !folded_query.is_empty() && folded_hay.contains(&folded_query) {
            0.5
        } else {
            0.0
        };
        let similarity = if terms.is_empty() {
            0.0
        } else {
            cosine(&query_vector, &item.vector)
        };
        if keyword == 0.0 && substring == 0.0 && similarity <= 0.1 {
            continue;
        }
        // Vector hashing là lexical: chỉ nhận ứng viên vector khi có token chung.
        if keyword == 0.0 && substring == 0.0 {
            let shared = terms
                .iter()
                .any(|term| item.keywords.split_whitespace().any(|word| word == term));
            if !shared {
                continue;
            }
        }
        let score = keyword + substring + similarity * 0.6;
        scored.push((item.clone(), score));
    }
    scored.sort_by(|left, right| {
        right
            .1
            .partial_cmp(&left.1)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    scored
        .into_iter()
        .take(limit)
        .map(|(mut item, score)| {
            item.score = score;
            item
        })
        .collect()
}

fn matches_filters(
    item: &MemoryItem,
    layers: Option<&[&str]>,
    kinds: Option<&[&str]>,
    status: Option<&str>,
    workspace: Option<&str>,
    session_id: Option<&str>,
) -> bool {
    if let Some(layers) = layers {
        if !layers.iter().any(|layer| *layer == item.layer) {
            return false;
        }
    }
    if let Some(kinds) = kinds {
        if !kinds.iter().any(|kind| *kind == item.kind) {
            return false;
        }
    }
    if let Some(status) = status {
        if item.status != status {
            return false;
        }
    }
    if let Some(workspace) = workspace {
        if !workspace.is_empty() && item.workspace != workspace {
            return false;
        }
    }
    if let Some(session_id) = session_id {
        if !session_id.is_empty() && item.session_id != session_id {
            return false;
        }
    }
    true
}

fn context_block_in(
    state: &MemoryState,
    chars: f64,
    query: &str,
    workspace: &str,
    session_id: &str,
    max_tokens: usize,
    exclude_id: Option<u64>,
) -> String {
    let mut sections: Vec<(&str, Vec<MemoryItem>)> = Vec::new();
    let mut l1_items = if !session_id.is_empty() {
        list_in(
            state,
            Some(&["L1"]),
            None,
            Some("active"),
            None,
            Some(session_id),
            40,
        )
    } else {
        list_in(
            state,
            Some(&["L1"]),
            None,
            Some("active"),
            Some(workspace),
            None,
            40,
        )
    };
    if !l1_items.is_empty() {
        let order = |kind: &str| match kind {
            "goal" => 0,
            "plan" => 1,
            "decision" => 2,
            "todo" => 3,
            "error" => 4,
            "file" => 5,
            _ => 9,
        };
        l1_items.sort_by(|left, right| {
            order(&left.kind)
                .cmp(&order(&right.kind))
                .then_with(|| right.priority.cmp(&left.priority))
        });
        l1_items.truncate(14);
        sections.push(("L1 — Trí nhớ làm việc", l1_items));
    }

    let mut l2_items = search_in(
        state,
        query,
        Some(&["L2"]),
        None,
        Some("active"),
        Some(workspace),
        None,
        3,
    );
    if l2_items.is_empty() {
        l2_items = list_in(
            state,
            Some(&["L2"]),
            None,
            Some("active"),
            Some(workspace),
            None,
            2,
        );
    }
    if let Some(exclude) = exclude_id {
        l2_items.retain(|item| item.id != exclude);
    }
    if !l2_items.is_empty() {
        sections.push(("L2 — Hồi ức phiên trước", l2_items));
    }

    let l3_items = if !query.trim().is_empty() {
        search_in(
            state,
            query,
            Some(&["L3"]),
            None,
            Some("active"),
            Some(workspace),
            None,
            4,
        )
    } else {
        list_in(
            state,
            Some(&["L3"]),
            None,
            Some("active"),
            Some(workspace),
            None,
            4,
        )
    };
    if !l3_items.is_empty() {
        sections.push(("L3 — Kiến thức dự án", l3_items));
    }

    if sections.is_empty() {
        return String::new();
    }
    let mut lines = vec!["## Trí nhớ nhiều tầng (tự động)".to_string()];
    let mut used = estimate_tokens(&lines[0], chars);
    for (heading, items) in sections {
        let mut block = vec![format!("### {heading}")];
        for item in items {
            let line = format_item(&item);
            let cost = estimate_tokens(&line, chars);
            if used + cost > max_tokens {
                break;
            }
            block.push(line);
            used += cost;
        }
        if block.len() > 1 {
            lines.extend(block);
        }
    }
    lines.join("\n")
}

fn working_summary_in(
    state: &MemoryState,
    workspace: &str,
    session_id: &str,
    max_chars: usize,
) -> String {
    let items = if !session_id.is_empty() {
        list_in(state, Some(&["L1"]), None, None, None, Some(session_id), 80)
    } else {
        list_in(state, Some(&["L1"]), None, None, Some(workspace), None, 80)
    };
    if items.is_empty() {
        return String::new();
    }
    let mut groups: BTreeMap<String, Vec<MemoryItem>> = BTreeMap::new();
    for item in items {
        if item.status != "active" && item.status != "resolved" {
            continue;
        }
        groups.entry(item.kind.clone()).or_default().push(item);
    }
    let labels = [
        ("goal", "Mục tiêu"),
        ("plan", "Kế hoạch"),
        ("decision", "Quyết định"),
        ("todo", "TODO"),
        ("error", "Lỗi"),
        ("file", "File đã sửa"),
        ("command", "Lệnh đã chạy"),
    ];
    let mut lines = Vec::new();
    for (kind, label) in labels {
        let Some(group) = groups.get(kind) else {
            continue;
        };
        if group.is_empty() {
            continue;
        }
        lines.push(format!("{label}:"));
        for item in group.iter().take(8) {
            let suffix = if item.status == "resolved" {
                " (đã xử lý)"
            } else {
                ""
            };
            lines.push(format!(
                "- {}: {}{}",
                item.title,
                clip(&item.content, 240),
                suffix
            ));
        }
    }
    clip(&lines.join("\n"), max_chars)
}

fn format_item(item: &MemoryItem) -> String {
    let detail = clip(&item.content, 420).replace('\n', " ");
    let label = format!("{}: {}", item.kind, item.title);
    if !detail.is_empty() && detail != item.title {
        format!("- [{}] {label} — {detail}", item.layer)
    } else {
        format!("- [{}] {label}", item.layer)
    }
}

// -- trích xuất văn bản -------------------------------------------------

fn extract_prefixed(text: &str, prefixes: &[&str], limit: usize) -> Vec<String> {
    let mut found = Vec::new();
    for raw in text.lines() {
        let line = raw
            .trim()
            .trim_start_matches(|ch: char| matches!(ch, '-' | '*' | '+'))
            .trim_start();
        if line.is_empty() {
            continue;
        }
        let folded = fold(line);
        for prefix in prefixes {
            if folded.starts_with(prefix) {
                let rest: String = line.chars().skip(prefix.chars().count()).collect();
                let value = rest
                    .trim_start_matches(|ch: char| {
                        ch == ':' || ch == '：' || ch == '-' || ch.is_whitespace()
                    })
                    .trim();
                if !value.is_empty() {
                    found.push(clip(value, limit));
                }
                break;
            }
        }
    }
    found
}

fn extract_todos(text: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    let line_values = extract_prefixed(text, &["todo", "fixme", "[ ]"], 300);
    for value in line_values {
        if !found.contains(&value) {
            found.push(value);
        }
    }
    // TODO/FIXME inline: "todo: việc cần làm" hoặc "FIXME - ...".
    let folded = fold(text);
    for keyword in ["todo", "fixme"] {
        let mut start = 0;
        while let Some(index) = folded[start..].find(keyword) {
            let at = start + index;
            let before_ok = at == 0
                || !folded[..at]
                    .chars()
                    .next_back()
                    .map(|ch| ch.is_ascii_alphanumeric() || ch == '_')
                    .unwrap_or(false);
            let after = &folded[at + keyword.len()..];
            if before_ok {
                let trimmed = after.trim_start();
                if trimmed.starts_with(':') || trimmed.starts_with('-') {
                    let char_at = folded[..at].chars().count();
                    let original_after: String = text
                        .chars()
                        .skip(char_at + keyword.chars().count())
                        .collect();
                    let value = original_after
                        .trim_start_matches(|ch: char| ch == ':' || ch == '-' || ch.is_whitespace())
                        .trim();
                    let value: String = value
                        .split(|ch| ch == '.' || ch == ';' || ch == '\n')
                        .next()
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    if !value.is_empty() {
                        let value = clip(&value, 300);
                        if !found.contains(&value) {
                            found.push(value);
                        }
                    }
                }
            }
            start = at + keyword.len();
        }
    }
    found
}

fn event_arguments(data: &Json) -> Json {
    match data.get("arguments") {
        Some(Json::Obj(_)) => data.get("arguments").cloned().unwrap_or(Json::object()),
        Some(Json::Str(text)) => json::parse(text).unwrap_or(Json::object()),
        _ => Json::object(),
    }
}

fn is_test_like(command: &str) -> bool {
    let folded = fold(command);
    [
        "test",
        "build",
        "lint",
        "typecheck",
        "cargo",
        "npm",
        "pnpm",
        "yarn",
        "make",
        "go test",
        "tsc",
        "mypy",
        "ruff",
        "clippy",
    ]
    .iter()
    .any(|word| contains_word(&folded, word))
}

// -- tiện ích -----------------------------------------------------------

fn object(pairs: Vec<(&str, Json)>) -> Json {
    Json::Obj(
        pairs
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect(),
    )
}

fn env_bool(name: &str) -> Option<bool> {
    let value = env::var(name).ok()?;
    match value.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_secs() as i64)
        .unwrap_or(0)
}

fn is_stopword(token: &str) -> bool {
    STOPWORDS.contains(&token)
}

fn fold(text: &str) -> String {
    let mut out = String::new();
    let mut space = false;
    for ch in text.chars() {
        let lowered = ch.to_lowercase().next().unwrap_or(ch);
        let mapped = fold_char(lowered);
        if mapped.is_whitespace() {
            space = true;
            continue;
        }
        if space && !out.is_empty() {
            out.push(' ');
        }
        space = false;
        out.push(mapped);
    }
    out.trim().to_string()
}

fn fold_char(ch: char) -> char {
    match ch {
        'à' | 'á' | 'ạ' | 'ả' | 'ã' | 'â' | 'ầ' | 'ấ' | 'ậ' | 'ẩ' | 'ẫ' | 'ă' | 'ằ' | 'ắ' | 'ặ'
        | 'ẳ' | 'ẵ' => 'a',
        'è' | 'é' | 'ẹ' | 'ẻ' | 'ẽ' | 'ê' | 'ề' | 'ế' | 'ệ' | 'ể' | 'ễ' => 'e',
        'ì' | 'í' | 'ị' | 'ỉ' | 'ĩ' => 'i',
        'ò' | 'ó' | 'ọ' | 'ỏ' | 'õ' | 'ô' | 'ồ' | 'ố' | 'ộ' | 'ổ' | 'ỗ' | 'ơ' | 'ờ' | 'ớ' | 'ợ'
        | 'ở' | 'ỡ' => 'o',
        'ù' | 'ú' | 'ụ' | 'ủ' | 'ũ' | 'ư' | 'ừ' | 'ứ' | 'ự' | 'ử' | 'ữ' => 'u',
        'ỳ' | 'ý' | 'ỵ' | 'ỷ' | 'ỹ' => 'y',
        'đ' => 'd',
        other => other,
    }
}

fn tokens(text: &str) -> Vec<String> {
    let folded = fold(text);
    let mut out = Vec::new();
    let mut current = String::new();
    let flush = |current: &mut String, out: &mut Vec<String>| {
        let token = current.trim_matches(|ch| matches!(ch, '.' | '_' | '/' | ':' | '-'));
        if token.chars().count() >= 2 {
            out.push(token.to_string());
        }
        current.clear();
    };
    for ch in folded.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | '/' | ':' | '-') {
            current.push(ch);
        } else {
            flush(&mut current, &mut out);
        }
    }
    flush(&mut current, &mut out);
    out
}

fn keywords(text: &str) -> String {
    let mut seen: Vec<String> = Vec::new();
    for token in tokens(text) {
        if is_stopword(&token) || seen.contains(&token) {
            continue;
        }
        seen.push(token);
        if seen.len() >= 40 {
            break;
        }
    }
    seen.join(" ")
}

fn estimate_tokens(text: &str, chars_per_token: f64) -> usize {
    let ratio = chars_per_token.max(1.0);
    ((text.chars().count() as f64) / ratio).max(1.0) as usize
}

fn clip(text: &str, limit: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut out: String = text.chars().take(limit.saturating_sub(1)).collect();
    out = out.trim_end().to_string();
    out.push('…');
    out
}

fn vector(text: &str) -> Vec<f64> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for token in tokens(text) {
        *counts.entry(token).or_insert(0) += 1;
    }
    let mut vec = vec![0.0; VECTOR_DIM];
    for (token, count) in counts {
        let digest = fnv1a64(token.as_bytes());
        let index = (digest % VECTOR_DIM as u64) as usize;
        let sign = if (digest >> 8) & 1 == 1 { 1.0 } else { -1.0 };
        vec[index] += sign * (1.0 + (count as f64).ln());
    }
    let norm = vec.iter().map(|value| value * value).sum::<f64>().sqrt();
    if norm > 0.0 {
        for value in &mut vec {
            *value /= norm;
        }
    }
    vec
}

fn cosine(left: &[f64], right: &[f64]) -> f64 {
    left.iter()
        .zip(right)
        .map(|(left, right)| left * right)
        .sum::<f64>()
}

fn contains_word(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(index, _)| {
        let before = text[..index].chars().next_back();
        let after = text[index + word.len()..].chars().next();
        let boundary = |value: Option<char>| {
            value
                .map(|ch| !ch.is_alphanumeric() && ch != '_')
                .unwrap_or(true)
        };
        boundary(before) && boundary(after)
    })
}

fn hash_hex(text: &str) -> String {
    format!("{:016x}", fnv1a64(text.as_bytes()))
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Giá trị là tham chiếu/biến, không phải secret thật:
/// `${{ secrets.X }}`, `${VAR}`, `$VAR`, `$(cmd)`, `<placeholder>`, `{{ var }}`,
/// hoặc một biểu thức code như `localStorage.getItem("fh.secret")`.
fn is_reference_value(value: &str) -> bool {
    let value = value
        .trim()
        .trim_matches(|ch| ch == '"' || ch == '\'' || ch == '`');
    // Giá trị là code/biểu thức, không phải literal secret. Che nó sẽ làm
    // hỏng nội dung file khi model đọc rồi `edit` (oldString không còn khớp).
    let code_like = value.contains('(')
        || value.contains(')')
        || value.contains('[')
        || value.contains(']')
        || value.ends_with(';')
        || [
            "localStorage.",
            "sessionStorage.",
            "process.env",
            "os.environ",
            "std::env",
            "env.",
            "config.",
            "state.",
            "self.",
        ]
        .iter()
        .any(|prefix| value.starts_with(prefix));
    code_like
        || value.starts_with('$')
        || value.starts_with("{{")
        || value.starts_with("<")
        || value.starts_with("%(")
        || value.contains("[REDACTED")
}

/// Thay secret bằng nhãn trước khi lưu memory.
pub fn redact_secrets(text: &str) -> (String, usize) {
    if text.is_empty() {
        return (String::new(), 0);
    }
    let mut ranges: Vec<(usize, usize, &'static str)> = Vec::new();

    // Token có tiền tố nhận dạng được: sk-..., ghp_..., AKIA...
    for (prefix, min_after, label) in [
        ("sk-", 20usize, "openai-key"),
        ("ghp_", 20usize, "github-token"),
        ("gho_", 20usize, "github-token"),
        ("ghu_", 20usize, "github-token"),
        ("ghs_", 20usize, "github-token"),
        ("ghr_", 20usize, "github-token"),
        ("AKIA", 16usize, "aws-key"),
    ] {
        let mut start = 0;
        while let Some(index) = text[start..].find(prefix) {
            let at = start + index;
            let before_ok = at == 0 || !text.as_bytes()[at - 1].is_ascii_alphanumeric();
            if before_ok {
                let mut end = at + prefix.len();
                while end < text.len() {
                    let ch = text[end..].chars().next().unwrap_or(' ');
                    if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
                        end += ch.len_utf8();
                    } else {
                        break;
                    }
                }
                if end.saturating_sub(at + prefix.len()) >= min_after {
                    ranges.push((at, end, label));
                }
            }
            start = at + prefix.len();
        }
    }

    for marker in [
        "-----BEGIN RSA PRIVATE KEY-----",
        "-----BEGIN OPENSSH PRIVATE KEY-----",
        "-----BEGIN EC PRIVATE KEY-----",
        "-----BEGIN DSA PRIVATE KEY-----",
    ] {
        let mut start = 0;
        while let Some(index) = text[start..].find(marker) {
            let at = start + index;
            ranges.push((at, at + marker.len(), "private-key"));
            start = at + marker.len();
        }
    }

    // Gán kiểu `api_key = ...`, `password: ...`.
    for keyword in [
        "api_key", "api-key", "apikey", "token", "secret", "password", "passwd",
    ] {
        let lower = text.to_ascii_lowercase();
        let mut start = 0;
        while let Some(index) = lower[start..].find(keyword) {
            let at = start + index;
            let before_ok = at == 0
                || !lower.as_bytes()[at - 1].is_ascii_alphanumeric()
                    && lower.as_bytes()[at - 1] != b'_';
            let after_keyword = at + keyword.len();
            let after_ok = after_keyword >= text.len()
                || !lower.as_bytes()[after_keyword].is_ascii_alphanumeric()
                    && lower.as_bytes()[after_keyword] != b'_';
            if before_ok && after_ok {
                let bytes = text.as_bytes();
                let mut cursor = after_keyword;
                while cursor < bytes.len() && (bytes[cursor] == b' ' || bytes[cursor] == b'\t') {
                    cursor += 1;
                }
                if cursor < bytes.len() && (bytes[cursor] == b':' || bytes[cursor] == b'=') {
                    cursor += 1;
                    while cursor < bytes.len() && (bytes[cursor] == b' ' || bytes[cursor] == b'\t')
                    {
                        cursor += 1;
                    }
                    if cursor < bytes.len() && (bytes[cursor] == b'"' || bytes[cursor] == b'\'') {
                        cursor += 1;
                    }
                    let value_start = cursor;
                    while cursor < bytes.len()
                        && !bytes[cursor].is_ascii_whitespace()
                        && bytes[cursor] != b'"'
                        && bytes[cursor] != b'\''
                        && bytes[cursor] != b'\n'
                    {
                        cursor += 1;
                    }
                    if cursor.saturating_sub(value_start) >= 8
                        && !text
                            .get(value_start..cursor)
                            .map(is_reference_value)
                            .unwrap_or(true)
                    {
                        ranges.push((value_start, cursor, "assignment"));
                    }
                }
            }
            start = after_keyword;
        }
    }

    if ranges.is_empty() {
        return crate::secret::redact_custom(text);
    }
    ranges.sort_by_key(|(start, _, _)| *start);
    let mut merged: Vec<(usize, usize, &'static str)> = Vec::new();
    for (start, end, label) in ranges {
        if let Some(last) = merged.last_mut() {
            if start <= last.1 {
                last.1 = last.1.max(end);
                continue;
            }
        }
        merged.push((start, end, label));
    }
    let mut out = String::new();
    let mut cursor = 0;
    let mut count = 0;
    for (start, end, label) in merged {
        if start > cursor {
            out.push_str(&text[cursor..start]);
        }
        out.push_str(&format!("[REDACTED:{label}]"));
        cursor = end;
        count += 1;
    }
    if cursor < text.len() {
        out.push_str(&text[cursor..]);
    }
    let (out, custom) = crate::secret::redact_custom(&out);
    (out, count + custom)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Session;

    fn workspace(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("harness-memory-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    fn store(root: &Path) -> MemoryStore {
        MemoryStore::open(&MemoryConfig {
            enabled: true,
            path: Some(root.join("memory.json")),
            max_context_tokens: 1_600,
            prune_after_days: 30,
            chars_per_token: 3.5,
        })
    }

    #[test]
    fn add_search_and_context_block() {
        let root = workspace("add");
        let memory = store(&root);
        memory.add(
            "L3",
            "rule",
            "Luật kiểm chứng",
            "Luôn chạy cargo test trước khi kết luận.",
            None,
            "active",
            5,
            "",
            root.to_str().unwrap_or(""),
            0,
        );
        memory.add(
            "L1",
            "goal",
            "Mục tiêu phiên",
            "Sửa lỗi memory Rust",
            Some("l1:goal:s1"),
            "active",
            10,
            "s1",
            root.to_str().unwrap(),
            1,
        );
        let found = memory.search("cargo test", None, None, Some("active"), None, None, 5);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].kind, "rule");

        let block = memory.context_block("cargo test", "", "s1", 400, None);
        assert!(block.contains("L1 — Trí nhớ làm việc"), "{block}");
        assert!(block.contains("L3 — Kiến thức dự án"), "{block}");
        assert!(block.contains("cargo test"), "{block}");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn sync_session_extracts_goal_todo_and_file() {
        let root = workspace("sync");
        let home = root.join("home");
        fs::create_dir_all(&home).unwrap();
        let session = Session::create(&home, &root, None).unwrap();
        let memory = store(&root);
        session
            .append(
                "user.message",
                session_object(vec![(
                    "text",
                    Json::Str("Mục tiêu: sửa memory\nTODO: viết test sync".into()),
                )]),
            )
            .unwrap();
        session
            .append(
                "tool.call",
                session_object(vec![
                    ("id", Json::Str("c1".into())),
                    ("name", Json::Str("write".into())),
                    (
                        "arguments",
                        json::parse(r#"{"path":"src/memory.rs","content":"x"}"#).unwrap(),
                    ),
                ]),
            )
            .unwrap();
        let report = memory.sync_session(&session);
        assert_eq!(
            report.get("added").and_then(Json::as_u64).unwrap_or(0) > 0,
            true
        );

        let goals = memory.list_items(
            Some(&["L1"]),
            Some(&["goal"]),
            Some("active"),
            None,
            Some(&session.id),
            10,
            false,
        );
        assert_eq!(goals.len(), 1);
        assert!(goals[0].content.contains("sửa memory"));
        let todos = memory.list_items(
            Some(&["L1"]),
            Some(&["todo"]),
            Some("active"),
            None,
            Some(&session.id),
            10,
            false,
        );
        assert!(todos
            .iter()
            .any(|item| item.content.contains("viết test sync")));
        let files = memory.list_items(
            Some(&["L1"]),
            Some(&["file"]),
            Some("active"),
            None,
            Some(&session.id),
            10,
            false,
        );
        assert!(files.iter().any(|item| item.content == "src/memory.rs"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn redacts_common_secrets() {
        let (text, count) = redact_secrets(
            "key sk-abcdefghijklmnopqrstuvwx token=supersecretvalue gh=ghp_abcdefghijklmnopqrst",
        );
        assert!(count >= 3, "{text}");
        assert!(!text.contains("sk-abcdef"), "{text}");
        assert!(!text.contains("supersecretvalue"), "{text}");
        assert!(!text.contains("ghp_abcdef"), "{text}");
        assert!(text.contains("[REDACTED:openai-key]"), "{text}");
        assert!(text.contains("[REDACTED:assignment]"), "{text}");
        assert!(text.contains("[REDACTED:github-token]"), "{text}");
    }

    #[test]
    fn keeps_workflow_template_references() {
        // `GITHUB_TOKEN: ${{ secrets.GITHUB_TOKEN }}` từng bị che thành
        // `GITHUB_[REDACTED:custom]`, làm hỏng workflow YAML khi ghi file.
        for text in [
            "GITHUB_TOKEN: ${{ secrets.GITHUB_TOKEN }}",
            "DATABASE_PASSWORD: ${DB_PASS}",
            "api_key=${{secrets.API_KEY}}",
            "password: <your-password>",
            // Biểu thức code không phải literal secret; che đi sẽ làm read
            // trả về nội dung sai và edit không khớp oldString.
            "const state = { secret: localStorage.getItem(\"fh.secret\") || \"\" };",
            "api_key: process.env.API_KEY",
            "password: get_password()",
            "token: config.get(\"token\")",
        ] {
            let (out, count) = redact_secrets(text);
            assert_eq!(count, 0, "không được che tham chiếu: {out}");
            assert_eq!(out, text);
        }
        let (out, count) = redact_secrets("password: hunter2hunter2");
        assert!(count >= 1, "{out}");
        assert!(!out.contains("hunter2hunter2"), "{out}");
    }

    fn session_object(pairs: Vec<(&str, Json)>) -> Json {
        Json::Obj(
            pairs
                .into_iter()
                .map(|(key, value)| (key.to_string(), value))
                .collect(),
        )
    }
}
