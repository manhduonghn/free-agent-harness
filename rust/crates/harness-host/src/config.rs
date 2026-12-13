//! Catalog + settings cho Rust host.
//!
//! Bản skeleton giữ catalog builtin trong code để build offline. Khi có
//! `toml`/`serde`, phần đọc `config/providers.toml` sẽ thay thế hàm
//! [`Catalog::builtin`] mà không đổi phần còn lại.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::json::{self, Json};
use crate::toml_lite::{self, Table};

pub const DEFAULT_BASE_URL: &str = "https://ai-gateway.kilo.ai/api/v1";
pub const DEFAULT_MODEL: &str = "nvidia/nemotron-3.5-lightning:free";

/// Biến môi trường do `settings.json` đặt; chỉ xoá những biến này khi người
/// dùng bỏ token, tránh xoá token người dùng tự export từ shell.
static MANAGED_KEY_ENVS: Mutex<Vec<String>> = Mutex::new(Vec::new());

#[derive(Clone, Debug)]
#[allow(dead_code)] // `free`/`new` giữ để đọc catalog TOML ở bước sau.
pub struct ModelSpec {
    pub id: String,
    pub free: Option<bool>,
    pub context: usize,
    pub max_output: usize,
}

#[allow(dead_code)] // `new` dùng khi đọc catalog TOML ở bước sau.
impl ModelSpec {
    fn new(id: &str) -> Self {
        Self {
            id: id.to_string(),
            free: None,
            context: 131_072,
            max_output: 8_192,
        }
    }

    fn free(id: &str) -> Self {
        Self {
            id: id.to_string(),
            free: Some(true),
            context: 1_000_000,
            max_output: 65_536,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ProviderSpec {
    pub id: String,
    pub base_url: String,
    pub auth: String,
    pub api_key_env: Option<String>,
    pub train_on_prompts: bool,
    pub models: Vec<ModelSpec>,
}

#[derive(Clone, Debug)]
pub struct RouteSpec {
    pub name: String,
    pub chain: Vec<(String, String)>,
}

#[derive(Clone, Debug)]
pub struct Catalog {
    pub providers: Vec<ProviderSpec>,
    pub routes: Vec<RouteSpec>,
    pub defaults: BTreeMap<String, String>,
}

impl Catalog {
    pub fn builtin() -> Self {
        Self {
            providers: vec![
                ProviderSpec {
                    id: "kilo".to_string(),
                    base_url: DEFAULT_BASE_URL.to_string(),
                    auth: "none".to_string(),
                    api_key_env: None,
                    train_on_prompts: true,
                    models: vec![
                        ModelSpec::free(DEFAULT_MODEL),
                        ModelSpec::free("recursive/flint-v1.1:free"),
                        ModelSpec::free("meta/muse-ember-1.1:free"),
                        ModelSpec::free("kilo-auto/free"),
                    ],
                },
                ProviderSpec {
                    id: "openrouter".to_string(),
                    base_url: "https://openrouter.ai/api/v1".to_string(),
                    auth: "bearer".to_string(),
                    api_key_env: Some("OPENROUTER_API_KEY".to_string()),
                    train_on_prompts: true,
                    models: vec![
                        ModelSpec::free("meta/muse-ember-1.1:free"),
                        ModelSpec::free(DEFAULT_MODEL),
                        ModelSpec::free("recursive/flint-v1.1:free"),
                        ModelSpec::free("particle-ai/particle-1:free"),
                    ],
                },
            ],
            routes: vec![RouteSpec {
                name: "coding-free".to_string(),
                chain: vec![
                    ("kilo".to_string(), DEFAULT_MODEL.to_string()),
                    (
                        "kilo".to_string(),
                        "nvidia/nemotron-3.5-lightning:free".to_string(),
                    ),
                    ("kilo".to_string(), "recursive/flint-v1.1:free".to_string()),
                    ("kilo".to_string(), "meta/muse-ember-1.1:free".to_string()),
                    (
                        "openrouter".to_string(),
                        "meta/muse-ember-1.1:free".to_string(),
                    ),
                    ("kilo".to_string(), "kilo-auto/free".to_string()),
                ],
            }],
            defaults: BTreeMap::from([
                ("route".to_string(), "coding-free".to_string()),
                ("free_only".to_string(), "true".to_string()),
            ]),
        }
    }

    /// Đọc `config/providers.toml`. Nếu file thiếu/hỏng, dùng builtin để host
    /// vẫn chạy offline.
    pub fn load(path: Option<&Path>) -> Self {
        let path = path.map(PathBuf::from).or_else(providers_config_path);
        let Some(path) = path else {
            return Self::builtin();
        };
        let Ok(text) = fs::read_to_string(&path) else {
            return Self::builtin();
        };
        parse_providers_toml(&text).unwrap_or_else(|_| Self::builtin())
    }

    pub fn route(&self, name: &str) -> Option<&RouteSpec> {
        self.routes.iter().find(|route| route.name == name)
    }

    pub fn key_env(&self, id: &str) -> Option<String> {
        let spec = self.provider(id)?;
        if spec.auth == "none" {
            return None;
        }
        Some(
            spec.api_key_env
                .clone()
                .unwrap_or_else(|| "HARNESS_API_KEY".to_string()),
        )
    }

    pub fn has_key(&self, id: &str) -> bool {
        match self.key_env(id) {
            None => true,
            Some(env_name) => {
                std::env::var("HARNESS_API_KEY").is_ok() || std::env::var(env_name).is_ok()
            }
        }
    }

    pub fn provider(&self, id: &str) -> Option<&ProviderSpec> {
        self.providers.iter().find(|spec| spec.id == id)
    }
}

pub fn is_free_model(model: &str) -> bool {
    let lower = model.trim().to_ascii_lowercase();
    lower.ends_with(":free")
        || lower.ends_with("-free")
        || lower.ends_with("/free")
        || lower
            .replace(':', "/")
            .split('/')
            .any(|part| part == "free")
}

#[derive(Clone, Debug)]
pub struct Settings {
    pub workdir: PathBuf,
    /// Dành cho session JSONL ở bước sau; hiện `serve` dùng workdir.
    #[allow(dead_code)]
    pub session_home: PathBuf,
    pub health_path: PathBuf,
    pub provider: String,
    pub model: String,
    /// Ghi đè base URL cho mọi provider (`HARNESS_BASE_URL`), giống prototype.
    pub base_url: Option<String>,
    pub pinned: bool,
    pub allow_paid: bool,
    /// Chế độ phê duyệt: plan | suggest | auto-edit | full-auto | yolo.
    pub approval: String,
}

impl Settings {
    pub fn from_env() -> Result<Self, String> {
        let workdir = env::current_dir().map_err(|err| format!("không đọc được cwd: {err}"))?;
        let home = match env::var("HARNESS_HOME") {
            Ok(value) => PathBuf::from(value),
            Err(_) => default_home()?,
        };
        let health_path = match env::var("HARNESS_HEALTH") {
            Ok(value) => PathBuf::from(value),
            Err(_) => home.join("health.json"),
        };
        let provider = env::var("HARNESS_PROVIDER").unwrap_or_else(|_| "kilo".to_string());
        let model = env::var("HARNESS_MODEL").unwrap_or_else(|_| DEFAULT_MODEL.to_string());
        let base_url = env::var("HARNESS_BASE_URL")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .map(|value| value.trim_end_matches('/').to_string());
        let pinned = env::var("HARNESS_PROVIDER").is_ok()
            || env::var("HARNESS_MODEL").is_ok()
            || base_url.is_some();
        let harness = load_harness_table();
        let file_approval = toml_lite::get_str(&harness, "permissions.mode", "suggest");
        Ok(Self {
            workdir,
            session_home: home,
            health_path,
            provider,
            model,
            base_url,
            pinned,
            allow_paid: env::var("HARNESS_ALLOW_PAID").is_ok_and(|value| value == "1"),
            approval: env::var("HARNESS_APPROVAL").unwrap_or(file_approval),
        })
    }

    pub fn ensure_workdir(&self) -> Result<(), String> {
        if self.workdir.is_dir() {
            Ok(())
        } else {
            Err(format!("workdir không tồn tại: {}", self.workdir.display()))
        }
    }

    pub fn route_from_catalog(&self, catalog: &Catalog) -> Vec<(String, String)> {
        if self.pinned {
            return vec![(self.provider.clone(), self.model.clone())];
        }
        let route_name = catalog
            .defaults
            .get("route")
            .cloned()
            .unwrap_or_else(|| "coding-free".to_string());
        if let Some(route) = catalog.route(&route_name) {
            if !route.chain.is_empty() {
                return route.chain.clone();
            }
        }
        if let Some(route) = catalog.routes.first() {
            if !route.chain.is_empty() {
                return route.chain.clone();
            }
        }
        vec![
            ("kilo".to_string(), DEFAULT_MODEL.to_string()),
            ("kilo".to_string(), "recursive/flint-v1.1:free".to_string()),
            ("kilo".to_string(), "meta/muse-ember-1.1:free".to_string()),
            (
                "openrouter".to_string(),
                "meta/muse-ember-1.1:free".to_string(),
            ),
            ("kilo".to_string(), "kilo-auto/free".to_string()),
        ]
    }
}

pub const APPROVAL_MODES: &[&str] = &["plan", "suggest", "auto-edit", "full-auto", "yolo"];

fn config_home_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(value) = env::var("XDG_CONFIG_HOME") {
        let value = value.trim();
        if !value.is_empty() {
            out.push(Path::new(value).join("free-harness"));
        }
    }
    if let Ok(home) = env::var("HOME").or_else(|_| env::var("USERPROFILE")) {
        let home = home.trim();
        if !home.is_empty() {
            out.push(Path::new(home).join(".config").join("free-harness"));
        }
    }
    out
}

/// Các vị trí có thể chứa file cấu hình, theo thứ tự ưu tiên.
///
/// Trước đây chỉ tìm ngược từ cwd, nên binary đã cài (chạy `harness serve -C
/// /du-an` từ `$HOME`) không thấy `config/harness.toml` và rơi về mặc định
/// `approval = "suggest"` — mọi thao tác ghi/chạy đều hỏi lại. Bổ sung các vị
/// trí ổn định: cạnh binary, `$HARNESS_HOME/config`, `~/.config/free-harness`.
fn config_search_paths(file_name: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    // Layout repo: tìm ngược từ cwd để bản chạy trong source vẫn thắng.
    if let Ok(mut dir) = env::current_dir() {
        loop {
            out.push(dir.join("config").join(file_name));
            if !dir.pop() {
                break;
            }
        }
    }
    // Layout cài đặt: <bin>/config, <bin>/../config, <bin>/../../config.
    if let Ok(exe) = env::current_exe() {
        if let Some(parent) = exe.parent() {
            let mut dir = parent.to_path_buf();
            for _ in 0..3 {
                out.push(dir.join("config").join(file_name));
                if !dir.pop() {
                    break;
                }
            }
        }
    }
    // $HARNESS_HOME (dữ liệu) và ~/.config/free-harness (cấu hình người dùng).
    let data_home = env::var("HARNESS_HOME")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| default_home().ok());
    if let Some(home) = data_home {
        out.push(home.join("config").join(file_name));
        out.push(home.join(file_name));
    }
    for base in config_home_candidates() {
        out.push(base.join(file_name));
        out.push(base.join("config").join(file_name));
    }
    out
}

fn first_existing(paths: Vec<PathBuf>) -> Option<PathBuf> {
    paths.into_iter().find(|path| path.is_file())
}

/// Chọn đường dẫn cấu hình: biến môi trường (nếu có) thắng, sau đó tới danh
/// sách vị trí chuẩn. Tách khỏi `env` để test được không cần sửa biến toàn cục.
fn resolve_config_path(explicit: Option<&str>, search: Vec<PathBuf>) -> Option<PathBuf> {
    if let Some(value) = explicit {
        let value = value.trim();
        if !value.is_empty() {
            return Some(PathBuf::from(value));
        }
    }
    first_existing(search)
}

/// Đường dẫn `config/harness.toml`: `HARNESS_CONFIG` hoặc vị trí chuẩn.
pub fn harness_config_path() -> Option<PathBuf> {
    let explicit = env::var("HARNESS_CONFIG").ok();
    resolve_config_path(explicit.as_deref(), config_search_paths("harness.toml"))
}

/// Đọc `config/harness.toml`; file thiếu/hỏng trả bảng rỗng để host vẫn chạy.
pub fn load_harness_table() -> Table {
    let Some(path) = harness_config_path() else {
        return Table::new();
    };
    let Ok(text) = fs::read_to_string(&path) else {
        return Table::new();
    };
    toml_lite::parse(&text).unwrap_or_default()
}

/// Đường dẫn `config/providers.toml`: `HARNESS_PROVIDERS` hoặc vị trí chuẩn.
pub fn providers_config_path() -> Option<PathBuf> {
    let explicit = env::var("HARNESS_PROVIDERS").ok();
    resolve_config_path(explicit.as_deref(), config_search_paths("providers.toml"))
}

fn parse_providers_toml(text: &str) -> Result<Catalog, String> {
    #[derive(Clone, Copy, PartialEq)]
    enum Section {
        None,
        Defaults,
        Provider,
        ProviderModel,
        Route,
    }
    let mut section = Section::None;
    let mut defaults: BTreeMap<String, String> = BTreeMap::new();
    let mut providers: Vec<ProviderSpec> = Vec::new();
    let mut routes: Vec<RouteSpec> = Vec::new();
    let mut cur_provider: Option<ProviderSpec> = None;
    let mut cur_model: Option<ModelSpec> = None;
    let mut cur_route: Option<RouteSpec> = None;
    let mut pending: Option<String> = None;

    let flush_model = |cur_provider: &mut Option<ProviderSpec>, cur_model: &mut Option<ModelSpec>| {
        if let (Some(provider), Some(model)) = (cur_provider.as_mut(), cur_model.take()) {
            provider.models.push(model);
        }
    };
    let flush_provider = |providers: &mut Vec<ProviderSpec>, cur_provider: &mut Option<ProviderSpec>, cur_model: &mut Option<ModelSpec>| {
        if let (Some(provider), Some(model)) = (cur_provider.as_mut(), cur_model.take()) {
            provider.models.push(model);
        }
        if let Some(provider) = cur_provider.take() {
            if !provider.id.is_empty() {
                providers.push(provider);
            }
        }
    };
    let flush_route = |routes: &mut Vec<RouteSpec>, cur_route: &mut Option<RouteSpec>| {
        if let Some(route) = cur_route.take() {
            if !route.name.is_empty() && !route.chain.is_empty() {
                routes.push(route);
            }
        }
    };

    for raw in text.lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(buf) = pending.as_mut() {
            buf.push(' ');
            buf.push_str(trimmed);
            if toml_bracket_balance(buf) == 0 {
                let joined = pending.take().unwrap_or_default();
                // xử lý joined ở vòng lặp tiếp bằng cách "tiếp tục" với line giả
                // (đơn giản: parse trực tiếp ở đây)
                let line = joined.trim().to_string();
                // fallthrough xử lý line bên dưới bằng cách gán tạm
                // => dùng block xử lý chung
                // (đưa vào xử lý ngay)
                let Some((key, value)) = split_toml_kv(&line) else { continue; };
                match section {
                    Section::Route => {
                        if let Some(route) = cur_route.as_mut() {
                            if key == "chain" { route.chain = parse_route_chain(value)?; }
                        }
                    }
                    Section::Defaults => { defaults.insert(key.to_string(), scalar_to_string(value)); }
                    _ => {}
                }
            }
            continue;
        }
        // ghép dòng khi mảng/bảng inline chưa đóng (vd chain nhiều dòng)
        if let Some((_, value)) = split_toml_kv(trimmed) {
            let v = value.trim();
            if (v.starts_with('[') || v.starts_with('{')) && toml_bracket_balance(v) > 0 {
                pending = Some(trimmed.to_string());
                continue;
            }
        }

        let line = trimmed;
        match line {
            "[defaults]" => {
                flush_model(&mut cur_provider, &mut cur_model);
                flush_provider(&mut providers, &mut cur_provider, &mut cur_model);
                flush_route(&mut routes, &mut cur_route);
                section = Section::Defaults;
                continue;
            }
            "[[providers]]" => {
                flush_model(&mut cur_provider, &mut cur_model);
                flush_provider(&mut providers, &mut cur_provider, &mut cur_model);
                flush_route(&mut routes, &mut cur_route);
                cur_provider = Some(ProviderSpec { id: String::new(), base_url: String::new(), auth: "none".to_string(), api_key_env: None, train_on_prompts: false, models: Vec::new() });
                section = Section::Provider;
                continue;
            }
            "[[providers.models]]" => {
                flush_model(&mut cur_provider, &mut cur_model);
                cur_model = Some(ModelSpec { id: String::new(), free: None, context: 131_072, max_output: 8_192 });
                section = Section::ProviderModel;
                continue;
            }
            "[[routes]]" => {
                flush_model(&mut cur_provider, &mut cur_model);
                flush_provider(&mut providers, &mut cur_provider, &mut cur_model);
                flush_route(&mut routes, &mut cur_route);
                cur_route = Some(RouteSpec { name: String::new(), chain: Vec::new() });
                section = Section::Route;
                continue;
            }
            _ => {}
        }

        let Some((key, value)) = split_toml_kv(line) else { continue; };
        match section {
            Section::Defaults => { defaults.insert(key.to_string(), scalar_to_string(value)); }
            Section::Provider => {
                if let Some(provider) = cur_provider.as_mut() {
                    match key {
                        "id" => provider.id = scalar_to_string(value),
                        "base_url" => provider.base_url = scalar_to_string(value),
                        "auth" => provider.auth = scalar_to_string(value),
                        "api_key_env" => provider.api_key_env = Some(scalar_to_string(value)),
                        "train_on_prompts" => provider.train_on_prompts = scalar_to_string(value) == "true",
                        _ => {}
                    }
                }
            }
            Section::ProviderModel => {
                if let Some(model) = cur_model.as_mut() {
                    match key {
                        "id" => model.id = scalar_to_string(value),
                        "free" => {
                            let v = scalar_to_string(value);
                            if v == "true" { model.free = Some(true); }
                            else if v == "false" { model.free = Some(false); }
                        }
                        "context" => {
                            if let Ok(n) = scalar_to_string(value).parse::<usize>() { model.context = n.max(4096); }
                        }
                        "max_output" => {
                            if let Ok(n) = scalar_to_string(value).parse::<usize>() { model.max_output = n.max(256); }
                        }
                        _ => {}
                    }
                }
            }
            Section::Route => {
                if let Some(route) = cur_route.as_mut() {
                    match key {
                        "name" => route.name = scalar_to_string(value),
                        "chain" => { route.chain = parse_route_chain(value)?; }
                        _ => {}
                    }
                }
            }
            Section::None => {}
        }
    }
    if let Some(buf) = pending {
        if let Some((key, value)) = split_toml_kv(buf.trim()) {
            if let (Section::Route, Some(route)) = (section, cur_route.as_mut()) {
                if key == "chain" { route.chain = parse_route_chain(value).unwrap_or_default(); }
            }
        }
    }
    flush_model(&mut cur_provider, &mut cur_model);
    flush_provider(&mut providers, &mut cur_provider, &mut cur_model);
    flush_route(&mut routes, &mut cur_route);

    if providers.is_empty() {
        return Err("providers.toml không có provider hợp lệ".to_string());
    }
    if routes.is_empty() {
        routes.push(RouteSpec {
            name: "coding-free".to_string(),
            chain: providers.first().map(|p| p.models.iter().take(1).map(|m| (p.id.clone(), m.id.clone())).collect()).unwrap_or_default(),
        });
    }
    if !defaults.contains_key("route") {
        defaults.insert("route".to_string(), routes[0].name.clone());
    }
    Ok(Catalog { providers, routes, defaults })
}

fn toml_bracket_balance(text: &str) -> i32 {
    let mut depth = 0i32;
    let mut in_string = false;
    let mut escaped = false;
    for ch in text.chars() {
        if in_string {
            if escaped { escaped = false; }
            else if ch == '\\' { escaped = true; }
            else if ch == '"' { in_string = false; }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '[' | '{' => depth += 1,
            ']' | '}' => depth -= 1,
            _ => {}
        }
    }
    depth
}

fn split_toml_kv(line: &str) -> Option<(&str, &str)> {
    let mut in_string = false;
    let mut escaped = false;
    for (i, ch) in line.char_indices() {
        if in_string {
            if escaped { escaped = false; }
            else if ch == '\\' { escaped = true; }
            else if ch == '"' { in_string = false; }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '#' => return split_toml_kv(line[..i].trim_end()),
            '=' => return Some((line[..i].trim(), line[i + 1..].trim())),
            _ => {}
        }
    }
    None
}

fn scalar_to_string(value: &str) -> String {
    let value = value.trim();
    if let Some(inner) = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
        return inner.replace("\\\"", "\"").replace("\\\\", "\\");
    }
    if let Some(inner) = value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')) {
        return inner.to_string();
    }
    value.to_string()
}

fn parse_route_chain(value: &str) -> Result<Vec<(String, String)>, String> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start: Option<usize> = None;
    let mut in_string = false;
    let mut escaped = false;
    for (i, ch) in value.char_indices() {
        if in_string {
            if escaped { escaped = false; }
            else if ch == '\\' { escaped = true; }
            else if ch == '"' { in_string = false; }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '{' => { if depth == 0 { start = Some(i); } depth += 1; }
            '}' => {
                depth -= 1;
                if depth == 0 {
                    if let Some(s) = start.take() {
                        let item = &value[s + 1..i];
                        let mut provider = String::new();
                        let mut model = String::new();
                        for part in split_top_level_commas(item) {
                            if let Some((k, v)) = split_toml_kv(part.trim()) {
                                match k {
                                    "provider" => provider = scalar_to_string(v),
                                    "model" => model = scalar_to_string(v),
                                    _ => {}
                                }
                            }
                        }
                        if !provider.is_empty() && !model.is_empty() {
                            out.push((provider, model));
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

fn split_top_level_commas(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut in_string = false;
    let mut escaped = false;
    for (i, ch) in text.char_indices() {
        if in_string {
            if escaped { escaped = false; }
            else if ch == '\\' { escaped = true; }
            else if ch == '"' { in_string = false; }
            continue;
        }
        match ch {
            '"' => in_string = true,
            ',' => {
                parts.push(&text[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&text[start..]);
    parts
}

/// Cấu hình người dùng trong `settings.json`, dùng chung .
#[derive(Clone, Debug)]
pub struct UserConfig {
    pub provider: String,
    pub model: String,
    pub approval: String,
    pub stream: bool,
    pub reasoning: bool,
    pub api_keys: BTreeMap<String, String>,
}

impl Default for UserConfig {
    fn default() -> Self {
        Self {
            provider: String::new(),
            model: String::new(),
            approval: String::new(),
            stream: true,
            reasoning: true,
            api_keys: BTreeMap::new(),
        }
    }
}

impl UserConfig {
    pub fn path(home: &Path) -> PathBuf {
        home.join("settings.json")
    }

    pub fn load(home: &Path) -> Self {
        let Ok(text) = fs::read_to_string(Self::path(home)) else {
            return Self::default();
        };
        let Ok(raw) = json::parse(&text) else {
            return Self::default();
        };
        let mut user = Self::default();
        if let Some(value) = raw.get("provider").and_then(Json::as_str) {
            user.provider = value.trim().to_string();
        }
        if let Some(value) = raw.get("model").and_then(Json::as_str) {
            user.model = value.trim().to_string();
        }
        if let Some(value) = raw.get("approval").and_then(Json::as_str) {
            user.approval = value.trim().to_string();
        }
        if let Some(value) = raw.get("stream").and_then(Json::as_bool) {
            user.stream = value;
        }
        if let Some(value) = raw.get("reasoning").and_then(Json::as_bool) {
            user.reasoning = value;
        }
        if let Some(keys) = raw.get("api_keys").and_then(Json::as_obj) {
            for (provider, value) in keys {
                if let Some(key) = value.as_str() {
                    if !key.trim().is_empty() {
                        user.api_keys
                            .insert(provider.clone(), key.trim().to_string());
                    }
                }
            }
        }
        user
    }

    pub fn save(&self, home: &Path) -> Result<(), String> {
        let mut keys = BTreeMap::new();
        for (provider, value) in &self.api_keys {
            keys.insert(provider.clone(), Json::Str(value.clone()));
        }
        let payload = session_object(vec![
            ("version", Json::Num(1.0)),
            ("provider", Json::Str(self.provider.clone())),
            ("model", Json::Str(self.model.clone())),
            ("approval", Json::Str(self.approval.clone())),
            ("stream", Json::Bool(self.stream)),
            ("reasoning", Json::Bool(self.reasoning)),
            ("api_keys", Json::Obj(keys)),
        ]);
        fs::create_dir_all(home).map_err(|err| format!("không tạo được {home:?}: {err}"))?;
        let path = Self::path(home);
        let tmp = home.join("settings.tmp");
        fs::write(&tmp, json::stringify(&payload))
            .map_err(|err| format!("không ghi được cài đặt: {err}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        }
        fs::rename(&tmp, &path).map_err(|err| format!("không lưu được cài đặt: {err}"))?;
        Ok(())
    }

    pub fn apply_env(&self, catalog: &Catalog) {
        let mut managed = MANAGED_KEY_ENVS
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        for spec in &catalog.providers {
            let Some(env_name) = catalog.key_env(&spec.id) else {
                continue;
            };
            if env_name == "HARNESS_API_KEY" {
                if let Some(value) = self.api_keys.get(&spec.id) {
                    if !value.trim().is_empty() {
                        env::set_var("HARNESS_API_KEY", value);
                        if !managed
                            .iter()
                            .any(|name| name.as_str() == "HARNESS_API_KEY")
                        {
                            managed.push("HARNESS_API_KEY".to_string());
                        }
                    }
                }
                continue;
            }
            match self.api_keys.get(&spec.id) {
                Some(value) if !value.trim().is_empty() => {
                    env::set_var(&env_name, value);
                    if !managed.iter().any(|name| name == &env_name) {
                        managed.push(env_name);
                    }
                }
                _ => {
                    if let Some(index) = managed.iter().position(|name| name == &env_name) {
                        env::remove_var(&env_name);
                        managed.remove(index);
                    }
                }
            }
        }
    }

    #[allow(dead_code)] // Giữ cho host đọc settings ở bước sau; serve dùng helper runtime.
    pub fn apply(&self, catalog: &Catalog, settings: &mut Settings) {
        self.apply_env(catalog);
        if !self.provider.is_empty() {
            if let Some(spec) = catalog.provider(&self.provider) {
                settings.provider = spec.id.clone();
                let model = if self.model.is_empty() {
                    spec.models
                        .first()
                        .map(|model| model.id.clone())
                        .unwrap_or_default()
                } else {
                    self.model.clone()
                };
                if !model.is_empty() {
                    settings.model = model;
                    settings.pinned = true;
                }
            }
        }
        if !self.approval.is_empty() && APPROVAL_MODES.contains(&self.approval.as_str()) {
            settings.approval = self.approval.clone();
        }
    }

    pub fn provider_model(&self, catalog: &Catalog, fallback: &Settings) -> (String, String) {
        if self.provider.is_empty() {
            return (fallback.provider.clone(), fallback.model.clone());
        }
        let model = if self.model.is_empty() {
            catalog
                .provider(&self.provider)
                .and_then(|spec| spec.models.first())
                .map(|model| model.id.clone())
                .unwrap_or_else(|| fallback.model.clone())
        } else {
            self.model.clone()
        };
        (self.provider.clone(), model)
    }

    pub fn approval_or(&self, fallback: &str) -> String {
        if APPROVAL_MODES.contains(&self.approval.as_str()) {
            self.approval.clone()
        } else {
            fallback.to_string()
        }
    }
}

fn session_object(fields: Vec<(&str, Json)>) -> Json {
    let mut map = BTreeMap::new();
    for (key, value) in fields {
        map.insert(key.to_string(), value);
    }
    Json::Obj(map)
}

/// `$XDG_DATA_HOME/free-harness` hoặc `~/.local/share/free-harness`.
pub fn default_home() -> Result<PathBuf, String> {
    if let Ok(value) = env::var("XDG_DATA_HOME") {
        if !value.trim().is_empty() {
            return Ok(Path::new(&value).join("free-harness"));
        }
    }
    #[cfg(windows)]
    if let Ok(value) = env::var("LOCALAPPDATA") {
        if !value.trim().is_empty() {
            return Ok(Path::new(&value).join("free-harness"));
        }
    }
    let home = env::var("HOME")
        .or_else(|_| env::var("USERPROFILE"))
        .map_err(|_| "thiếu HOME/USERPROFILE để xác định thư mục dữ liệu")?;
    Ok(Path::new(&home)
        .join(".local")
        .join("share")
        .join("free-harness"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_detection() {
        assert!(is_free_model("a/b:free"));
        assert!(is_free_model("kilo-auto/free"));
        assert!(!is_free_model("anthropic/claude-sonnet-4"));
    }

    #[test]
    fn catalog_has_free_route_models() {
        let catalog = Catalog::builtin();
        assert!(catalog.provider("kilo").is_some());
        assert!(catalog
            .provider("kilo")
            .unwrap()
            .models
            .iter()
            .all(|model| is_free_model(&model.id)));
    }

    #[test]
    fn first_existing_config_wins_over_missing_candidates() {
        let dir = std::env::temp_dir().join(format!(
            "harness-config-first-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let present = dir.join("harness.toml");
        fs::write(&present, "[permissions]\nmode = \"yolo\"\n").unwrap();
        let missing = dir.join("missing.toml");
        assert_eq!(first_existing(vec![missing, present.clone()]), Some(present));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn explicit_config_path_is_honoured() {
        // Không sửa biến môi trường toàn cục (tránh race với test song song):
        // kiểm tra nhánh "explicit thắng" qua helper thuần.
        assert_eq!(
            resolve_config_path(Some(" /x/y/harness.toml "), Vec::new()),
            Some(PathBuf::from("/x/y/harness.toml"))
        );
        assert_eq!(resolve_config_path(Some("   "), Vec::new()), None);
        let dir = std::env::temp_dir().join(format!(
            "harness-config-env-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("custom.toml");
        fs::write(&path, "[permissions]\nmode = \"yolo\"\n").unwrap();
        assert_eq!(
            resolve_config_path(Some(path.to_str().unwrap()), Vec::new()),
            Some(path)
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
