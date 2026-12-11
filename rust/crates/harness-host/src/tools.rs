//! Tool runtime của Rust host: read/write/edit/bash/glob/ls/grep/todo.
//!
//! Không dùng crate ngoài nên glob và kiểm tra lệnh nguy hiểm được viết tay.
//! Mọi đường dẫn đi qua path jail giống `harness/security.py`: resolve symlink
//! rồi bắt buộc nằm trong workspace, chặn `.git` và file nhạy cảm.

use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::json::{self, Json};

pub const MAX_FILE_BYTES: u64 = 2_000_000;
pub const MAX_OUTPUT_BYTES: usize = 40_000;
const MAX_GREP_MATCHES: usize = 200;
const MAX_LINE_CHARS: usize = 2_000;
const WALK_SKIP: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    "build",
    "dist",
    ".venv",
    "__pycache__",
];

#[derive(Debug, Clone)]
pub struct ToolResult {
    pub ok: bool,
    pub output: String,
    pub duration_ms: u64,
    /// Mã thoát của lệnh shell; `None` với tool không chạy tiến trình.
    pub exit_code: Option<i32>,
}

impl ToolResult {
    pub fn ok(output: impl Into<String>) -> Self {
        Self {
            ok: true,
            output: output.into(),
            duration_ms: 0,
            exit_code: None,
        }
    }

    pub fn error(message: impl Into<String>) -> Self {
        Self {
            ok: false,
            output: message.into(),
            duration_ms: 0,
            exit_code: None,
        }
    }

    /// Nội dung đưa vào message `role=tool`.
    pub fn content(&self) -> String {
        if self.ok {
            self.output.clone()
        } else {
            format!("ERROR: {}", self.output)
        }
    }
}

pub struct ToolRuntime {
    pub root: PathBuf,
    pub allow_shell: bool,
    pub timeout: Duration,
    /// Chế độ phê duyệt: plan | suggest | auto-edit | full-auto.
    pub approval_mode: String,
    approval_handler: Option<Box<dyn FnMut(&str, &str) -> bool + Send>>,
    form_handler: Option<Box<dyn FnMut(&str, &[String]) -> Option<String> + Send>>,
    todos: Vec<(String, String)>,
}

impl ToolRuntime {
    pub fn new(root: impl AsRef<Path>, allow_shell: bool) -> Result<Self, String> {
        let root = root.as_ref();
        let root = fs::canonicalize(root)
            .map_err(|err| format!("workspace không dùng được {}: {err}", root.display()))?;
        if !root.is_dir() {
            return Err(format!("workspace không phải thư mục: {}", root.display()));
        }
        Ok(Self {
            root,
            allow_shell,
            timeout: Duration::from_secs(120),
            approval_mode: "full-auto".to_string(),
            approval_handler: None,
            form_handler: None,
            todos: Vec::new(),
        })
    }

    /// Gắn handler hỏi người dùng (serve dùng HTTP + SSE).
    pub fn set_approval(
        &mut self,
        mode: &str,
        handler: Option<Box<dyn FnMut(&str, &str) -> bool + Send>>,
    ) {
        self.approval_mode = mode.to_string();
        self.approval_handler = handler;
    }

    /// Gắn handler hỏi người dùng (tool `question`).
    pub fn set_form(
        &mut self,
        handler: Option<Box<dyn FnMut(&str, &[String]) -> Option<String> + Send>>,
    ) {
        self.form_handler = handler;
    }

    pub fn root_display(&self) -> String {
        self.root.display().to_string()
    }

    /// Schema tool theo đúng shape OpenAI `tools`.
    pub fn specs() -> Json {
        json::parse(TOOL_SCHEMAS_JSON).expect("TOOL_SCHEMAS_JSON phải hợp lệ")
    }

    pub fn execute(&mut self, name: &str, args: &Json) -> ToolResult {
        let started = Instant::now();
        if let Some(error) = self.check_approval(name, args) {
            return ToolResult {
                duration_ms: started.elapsed().as_millis() as u64,
                ..ToolResult::error(error)
            };
        }
        let result = match name {
            "read" => self.tool_read(args),
            "write" => self.tool_write(args),
            "edit" => self.tool_edit(args),
            "bash" => self.tool_bash(args),
            "glob" => self.tool_glob(args),
            "ls" => self.tool_ls(args),
            "grep" => self.tool_grep(args),
            "todo" => self.tool_todo(args),
            "question" => self.tool_question(args),
            other => Err(format!("tool không hỗ trợ: {other}")),
        };
        let duration_ms = started.elapsed().as_millis() as u64;
        match result {
            Ok(output) => ToolResult {
                exit_code: if name == "bash" {
                    parse_exit_code(&output)
                } else {
                    None
                },
                duration_ms,
                ..ToolResult::ok(output)
            },
            Err(message) => ToolResult {
                duration_ms,
                ..ToolResult::error(message)
            },
        }
    }

    // -- path jail -----------------------------------------------------

    /// Trả lỗi nếu tool cần phê duyệt và người dùng từ chối.
    fn check_approval(&mut self, name: &str, args: &Json) -> Option<String> {
        let (action, detail) = match name {
            "read" | "glob" | "ls" | "grep" | "todo" => return None,
            "write" | "edit" => {
                let path = args.get("path").and_then(Json::as_str).unwrap_or("");
                ("write", format!("{name} {path}"))
            }
            "bash" => {
                let command = args.get("command").and_then(Json::as_str).unwrap_or("");
                ("exec", command.to_string())
            }
            _ => return None,
        };
        let allowed = match self.approval_mode.as_str() {
            "plan" => {
                return Some(format!("mode=plan: không cho phép {action}"));
            }
            "full-auto" => true,
            "auto-edit" if action == "write" => true,
            _ => false,
        };
        if allowed {
            return None;
        }
        let handler = self.approval_handler.as_mut()?;
        if handler(action, &detail) {
            None
        } else {
            Some(format!("người dùng từ chối {action}"))
        }
    }

    pub fn resolve(&self, raw: &str) -> Result<PathBuf, String> {
        if raw.trim().is_empty() {
            return Err("path rỗng".to_string());
        }
        if raw.contains('\0') {
            return Err("path chứa NUL".to_string());
        }
        let joined = if Path::new(raw).is_absolute() {
            PathBuf::from(raw)
        } else {
            self.root.join(raw)
        };
        let resolved = match fs::canonicalize(&joined) {
            Ok(path) => path,
            Err(_) => {
                // File chưa tồn tại (write): resolve thư mục cha gần nhất rồi
                // ghép lại đuôi chưa tồn tại.
                let mut tail: Vec<&std::ffi::OsStr> = Vec::new();
                let mut probe = joined.as_path();
                loop {
                    if let Some(name) = probe.file_name() {
                        tail.push(name);
                    }
                    match probe.parent() {
                        Some(parent) => match fs::canonicalize(parent) {
                            Ok(mut base) => {
                                for part in tail.iter().rev() {
                                    base.push(part);
                                }
                                break base;
                            }
                            Err(_) => probe = parent,
                        },
                        None => break joined.clone(),
                    }
                }
            }
        };
        if resolved != self.root && !resolved.starts_with(&self.root) {
            return Err(format!("path nằm ngoài workspace: {}", resolved.display()));
        }
        let relative = resolved
            .strip_prefix(&self.root)
            .unwrap_or(Path::new(""));
        for component in relative.components() {
            if let Component::Normal(name) = component {
                if WALK_SKIP.contains(&name.to_string_lossy().as_ref()) {
                    return Err(format!("path bị chặn: {}", relative.display()));
                }
            }
        }
        let denied_name = matches!(
            resolved.file_name().and_then(|name| name.to_str()),
            Some(".env") | Some("id_rsa") | Some("id_ed25519")
        );
        let denied_suffix = matches!(
            resolved.extension().and_then(|ext| ext.to_str()),
            Some("pem") | Some("key") | Some("p12") | Some("pfx")
        );
        if denied_name || denied_suffix {
            return Err(format!("file nhạy cảm bị chặn: {}", relative.display()));
        }
        Ok(resolved)
    }

    fn relative(&self, path: &Path) -> String {
        path.strip_prefix(&self.root)
            .map(|rel| rel.to_string_lossy().into_owned())
            .unwrap_or_else(|_| path.display().to_string())
    }

    // -- tools ---------------------------------------------------------

    fn tool_read(&self, args: &Json) -> Result<String, String> {
        let path = self.resolve(required_str(args, "path")?)?;
        let offset = optional_u64(args, "offset").unwrap_or(1).max(1) as usize;
        let limit = optional_u64(args, "limit").unwrap_or(2000).clamp(1, 2000) as usize;
        let size = fs::metadata(&path)
            .map_err(|err| format!("không đọc được {}: {err}", path.display()))?
            .len();
        if size > MAX_FILE_BYTES {
            return Err(format!(
                "file quá lớn ({size} byte > {MAX_FILE_BYTES}); dùng grep thay vì read"
            ));
        }
        let text = fs::read_to_string(&path)
            .map_err(|err| format!("không đọc được {}: {err}", path.display()))?;
        let mut out = String::new();
        let mut shown = 0usize;
        for (index, line) in text.lines().enumerate() {
            let number = index + 1;
            if number < offset {
                continue;
            }
            if shown >= limit {
                out.push_str("… (còn dòng nữa, tăng limit hoặc dùng offset)\n");
                break;
            }
            let line = truncate_chars(line, MAX_LINE_CHARS);
            out.push_str(&format!("{number}: {line}\n"));
            shown += 1;
        }
        if out.is_empty() {
            out.push_str("(file rỗng hoặc offset vượt số dòng)\n");
        }
        Ok(out)
    }

    fn tool_write(&self, args: &Json) -> Result<String, String> {
        let path = self.resolve(required_str(args, "path")?)?;
        let content = args
            .get("content")
            .and_then(Json::as_str)
            .ok_or_else(|| "thiếu content".to_string())?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| format!("không tạo được {}: {err}", parent.display()))?;
        }
        fs::write(&path, content)
            .map_err(|err| format!("không ghi được {}: {err}", path.display()))?;
        Ok(format!(
            "đã ghi {} ({} byte)",
            self.relative(&path),
            content.len()
        ))
    }

    fn tool_edit(&self, args: &Json) -> Result<String, String> {
        let path = self.resolve(required_str(args, "path")?)?;
        let old = required_str(args, "oldString")?;
        let new = args
            .get("newString")
            .and_then(Json::as_str)
            .ok_or_else(|| "thiếu newString".to_string())?;
        if old.is_empty() {
            return Err("oldString rỗng".to_string());
        }
        let text = fs::read_to_string(&path)
            .map_err(|err| format!("không đọc được {}: {err}", path.display()))?;
        let count = text.matches(old).count();
        if count == 0 {
            return Err(format!(
                "không thấy oldString trong {}; đọc lại file rồi thử lại",
                self.relative(&path)
            ));
        }
        let replace_all = optional_bool(args, "replaceAll").unwrap_or(false);
        if count > 1 && !replace_all {
            return Err(format!(
                "oldString xuất hiện {count} lần trong {}; thêm ngữ cảnh hoặc đặt replaceAll=true",
                self.relative(&path)
            ));
        }
        let updated = if replace_all {
            text.replace(old, new)
        } else {
            text.replacen(old, new, 1)
        };
        fs::write(&path, updated)
            .map_err(|err| format!("không ghi được {}: {err}", path.display()))?;
        Ok(format!(
            "đã thay {} lần trong {}",
            if replace_all { count } else { 1 },
            self.relative(&path)
        ))
    }

    fn tool_bash(&self, args: &Json) -> Result<String, String> {
        if !self.allow_shell {
            return Err("bash bị tắt (--no-tools hoặc HARNESS_SHELL=0)".to_string());
        }
        let command = required_str(args, "command")?;
        if let Some(label) = dangerous_command(command) {
            return Err(format!("lệnh bị chặn vì nguy hiểm: {label}"));
        }
        let cwd = match args.get("cwd").and_then(Json::as_str) {
            Some(raw) if !raw.trim().is_empty() => self.resolve(raw)?,
            _ => self.root.clone(),
        };
        let timeout_ms = optional_u64(args, "timeoutMs")
            .unwrap_or(self.timeout.as_millis() as u64)
            .clamp(1_000, 600_000);
        let (stdout, stderr, code, timed_out) =
            run_shell(command, &cwd, Duration::from_millis(timeout_ms))?;
        let mut out = String::new();
        if !stdout.is_empty() {
            out.push_str(&stdout);
        }
        if !stderr.is_empty() {
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str("[stderr]\n");
            out.push_str(&stderr);
        }
        if timed_out {
            out.push_str(&format!("\n[timeout sau {timeout_ms}ms, đã kill]\n"));
        }
        out.push_str(&format!(
            "\n[exit {}]",
            code.map(|value| value.to_string())
                .unwrap_or_else(|| "?".to_string())
        ));
        Ok(out)
    }

    fn tool_glob(&self, args: &Json) -> Result<String, String> {
        let pattern = required_str(args, "pattern")?;
        let base = match args.get("path").and_then(Json::as_str) {
            Some(raw) if !raw.trim().is_empty() => self.resolve(raw)?,
            _ => self.root.clone(),
        };
        let mut files = Vec::new();
        walk_files(&base, 0, &mut files)?;
        let mut matches: Vec<String> = files
            .iter()
            .filter_map(|path| {
                let relative = path.strip_prefix(&self.root).ok()?;
                let text = relative.to_string_lossy().replace('\\', "/");
                glob_match(pattern, &text).then_some(text)
            })
            .collect();
        matches.sort();
        matches.truncate(500);
        if matches.is_empty() {
            return Ok(format!("(không có file khớp {pattern})"));
        }
        Ok(matches.join("\n"))
    }

    fn tool_ls(&self, args: &Json) -> Result<String, String> {
        let base = match args.get("path").and_then(Json::as_str) {
            Some(raw) if !raw.trim().is_empty() => self.resolve(raw)?,
            _ => self.root.clone(),
        };
        let mut entries = Vec::new();
        for entry in
            fs::read_dir(&base).map_err(|err| format!("không đọc được {}: {err}", base.display()))?
        {
            let entry = entry.map_err(|err| err.to_string())?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if WALK_SKIP.contains(&name.as_str()) {
                continue;
            }
            let suffix = if entry.path().is_dir() { "/" } else { "" };
            entries.push(format!("{name}{suffix}"));
        }
        entries.sort();
        if entries.is_empty() {
            return Ok("(thư mục rỗng)".to_string());
        }
        Ok(entries.join("\n"))
    }

    fn tool_grep(&self, args: &Json) -> Result<String, String> {
        let needle = required_str(args, "pattern")?;
        let base = match args.get("path").and_then(Json::as_str) {
            Some(raw) if !raw.trim().is_empty() => self.resolve(raw)?,
            _ => self.root.clone(),
        };
        let include = args.get("include").and_then(Json::as_str);
        let case_sensitive = optional_bool(args, "caseSensitive").unwrap_or(false);
        let limit = optional_u64(args, "limit")
            .unwrap_or(MAX_GREP_MATCHES as u64)
            .clamp(1, MAX_GREP_MATCHES as u64) as usize;
        let needle_cmp = if case_sensitive {
            needle.to_string()
        } else {
            needle.to_lowercase()
        };

        let mut files = Vec::new();
        if base.is_file() {
            files.push(base.clone());
        } else {
            walk_files(&base, 0, &mut files)?;
        }
        files.sort();

        let mut out = String::new();
        let mut found = 0usize;
        for file in files {
            if let Some(pattern) = include {
                let name = file.file_name().and_then(|name| name.to_str()).unwrap_or("");
                let relative = self.relative(&file);
                if !glob_match(pattern, name) && !glob_match(pattern, &relative) {
                    continue;
                }
            }
            let Ok(metadata) = fs::metadata(&file) else {
                continue;
            };
            if metadata.len() > MAX_FILE_BYTES {
                continue;
            }
            let Ok(bytes) = fs::read(&file) else {
                continue;
            };
            if bytes.contains(&0) {
                continue; // binary
            }
            let text = String::from_utf8_lossy(&bytes);
            for (index, line) in text.lines().enumerate() {
                let haystack = if case_sensitive {
                    line.to_string()
                } else {
                    line.to_lowercase()
                };
                if haystack.contains(&needle_cmp) {
                    out.push_str(&format!(
                        "{}:{}:{}\n",
                        self.relative(&file),
                        index + 1,
                        truncate_chars(line.trim(), 200)
                    ));
                    found += 1;
                    if found >= limit {
                        out.push_str(&format!("… (đã đạt giới hạn {limit} kết quả)\n"));
                        return Ok(out);
                    }
                }
            }
        }
        if out.is_empty() {
            return Ok(format!("(không thấy {needle})"));
        }
        Ok(out)
    }

    fn tool_todo(&mut self, args: &Json) -> Result<String, String> {
        let Some(items) = args.get("items").and_then(Json::as_arr) else {
            return Err("thiếu items".to_string());
        };
        self.todos = items
            .iter()
            .filter_map(|item| {
                let text = item.get("text").and_then(Json::as_str)?.to_string();
                let status = item
                    .get("status")
                    .and_then(Json::as_str)
                    .unwrap_or("pending")
                    .to_string();
                Some((status, text))
            })
            .collect();
        let mut out = String::from("todo:\n");
        for (status, text) in &self.todos {
            out.push_str(&format!("- [{status}] {text}\n"));
        }
        Ok(out)
    }

    fn tool_question(&mut self, args: &Json) -> Result<String, String> {
        let question = args
            .get("question")
            .and_then(Json::as_str)
            .unwrap_or("")
            .trim();
        if question.is_empty() {
            return Err("question rỗng".to_string());
        }
        let options: Vec<String> = match args.get("options") {
            None => Vec::new(),
            Some(Json::Arr(items)) => items
                .iter()
                .filter_map(|item| item.as_str())
                .map(str::to_string)
                .collect(),
            Some(_) => return Err("options phải là array".to_string()),
        };
        let Some(handler) = self.form_handler.as_mut() else {
            return Err("không có kênh hỏi người dùng trong chế độ này".to_string());
        };
        handler(question, &options).ok_or_else(|| "người dùng không trả lời".to_string())
    }

    #[allow(dead_code)]
    pub fn todos(&self) -> &[(String, String)] {
        &self.todos
    }
}

// -- helpers -----------------------------------------------------------

fn required_str<'a>(args: &'a Json, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(Json::as_str)
        .ok_or_else(|| format!("thiếu {key}"))
}

fn optional_u64(args: &Json, key: &str) -> Option<u64> {
    args.get(key).and_then(Json::as_u64)
}

fn optional_bool(args: &Json, key: &str) -> Option<bool> {
    args.get(key).and_then(Json::as_bool)
}

fn truncate_chars(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let head: String = text.chars().take(limit).collect();
    format!("{head}…")
}

fn walk_files(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) -> Result<(), String> {
    if depth > 12 {
        return Ok(());
    }
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return Ok(()),
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if WALK_SKIP.contains(&name.as_str()) {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            walk_files(&path, depth + 1, out)?;
        } else if path.is_file() {
            out.push(path);
        }
    }
    Ok(())
}

/// Glob hỗ trợ `**`, `*`, `?` trên path tương đối dạng `/`.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    // Windows dùng `\` làm phân cách; chuẩn hoá để cùng một pattern chạy mọi nơi.
    let pattern = pattern.replace('\\', "/");
    let text = text.replace('\\', "/");
    let pattern: Vec<&str> = pattern.split('/').filter(|part| !part.is_empty()).collect();
    let text: Vec<&str> = text.split('/').filter(|part| !part.is_empty()).collect();
    match_segments(&pattern, &text)
}

fn match_segments(pattern: &[&str], text: &[&str]) -> bool {
    match pattern.first() {
        None => text.is_empty(),
        Some(&"**") => {
            if match_segments(&pattern[1..], text) {
                return true;
            }
            if text.is_empty() {
                return false;
            }
            match_segments(pattern, &text[1..])
        }
        Some(segment) => match text.first() {
            None => false,
            Some(candidate) => {
                match_wildcards(segment, candidate) && match_segments(&pattern[1..], &text[1..])
            }
        },
    }
}

fn match_wildcards(pattern: &str, text: &str) -> bool {
    fn go(pattern: &[char], text: &[char]) -> bool {
        match pattern.first() {
            None => text.is_empty(),
            Some('*') => (0..=text.len()).any(|skip| go(&pattern[1..], &text[skip..])),
            Some('?') => !text.is_empty() && go(&pattern[1..], &text[1..]),
            Some(ch) => match text.first() {
                Some(candidate) if candidate == ch => go(&pattern[1..], &text[1..]),
                _ => false,
            },
        }
    }
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    go(&pattern, &text)
}

/// Heuristic cho lệnh phá hoại; không dùng regex nên chỉ bắt mẫu rõ ràng.
pub fn dangerous_command(command: &str) -> Option<&'static str> {
    let normalized = command.split_whitespace().collect::<Vec<_>>().join(" ");
    let lower = normalized.to_lowercase();
    let tokens: Vec<&str> = lower.split_whitespace().collect();
    let has = |needle: &str| tokens.contains(&needle);

    if lower.contains("rm -rf /") || lower.contains("rm -fr /") || lower.contains("rm -r /") {
        return Some("wipe-root");
    }
    if tokens
        .iter()
        .any(|token| *token == "mkfs" || token.starts_with("mkfs."))
    {
        return Some("format");
    }
    if has("dd") && lower.contains("of=/dev/") {
        return Some("raw-disk");
    }
    if has("shutdown") || has("reboot") || has("halt") || has("poweroff") {
        return Some("power");
    }
    if has("sudo") || has("su") || has("doas") {
        return Some("privilege");
    }
    if lower.contains("chmod -R 777 /") {
        return Some("chmod-root");
    }
    if lower.contains(":(){") || lower.contains(": () {") {
        return Some("fork-bomb");
    }
    if (has("curl") || has("wget"))
        && lower
            .split('|')
            .skip(1)
            .any(|part| matches!(part.split_whitespace().next(), Some("sh" | "bash" | "zsh")))
    {
        return Some("pipe-shell");
    }
    None
}

#[cfg(not(windows))]
fn shell_command(command: &str) -> Command {
    let mut shell = Command::new("sh");
    shell.arg("-c").arg(command);
    shell
}

#[cfg(windows)]
fn shell_command(command: &str) -> Command {
    let mut shell = Command::new("cmd");
    // Ép codepage UTF-8 để output tiếng Việt không bị mojibake.
    shell
        .arg("/C")
        .arg(format!("chcp 65001>nul & {command}"));
    shell
}

/// Đọc mã thoát từ dòng `[exit N]` do `tool_bash` thêm vào output.
fn parse_exit_code(output: &str) -> Option<i32> {
    let mut code = None;
    for line in output.lines().rev() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("[exit ") {
            code = rest.trim_end_matches(']').trim().parse::<i32>().ok();
            break;
        }
    }
    code.or(if output.contains("[timeout ") {
        Some(124)
    } else {
        None
    })
}

fn run_shell(
    command: &str,
    cwd: &Path,
    timeout: Duration,
) -> Result<(String, String, Option<i32>, bool), String> {
    let mut shell = shell_command(command);
    let mut child = shell
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("không chạy được shell: {err}"))?;

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let (tx, rx) = mpsc::channel();
    if let Some(pipe) = stdout {
        spawn_reader(tx.clone(), "out", pipe);
    }
    if let Some(pipe) = stderr {
        spawn_reader(tx.clone(), "err", pipe);
    }
    drop(tx);

    let deadline = Instant::now() + timeout;
    let mut timed_out = false;
    let status = loop {
        match child.try_wait().map_err(|err| err.to_string())? {
            Some(status) => break Some(status),
            None if Instant::now() >= deadline => {
                let _ = child.kill();
                timed_out = true;
                break child.wait().ok();
            }
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    };

    let mut stdout_text = String::new();
    let mut stderr_text = String::new();
    for (index, buffer) in rx.iter() {
        let text = String::from_utf8_lossy(&buffer).into_owned();
        if index == "out" {
            stdout_text.push_str(&text);
        } else {
            stderr_text.push_str(&text);
        }
    }
    Ok((
        stdout_text,
        stderr_text,
        status.and_then(|status| status.code()),
        timed_out,
    ))
}

fn spawn_reader<R: Read + Send + 'static>(
    tx: mpsc::Sender<(&'static str, Vec<u8>)>,
    label: &'static str,
    mut pipe: R,
) {
    std::thread::spawn(move || {
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            match pipe.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    if buffer.len() < MAX_OUTPUT_BYTES {
                        let take = read.min(MAX_OUTPUT_BYTES - buffer.len());
                        buffer.extend_from_slice(&chunk[..take]);
                    }
                }
            }
        }
        let _ = tx.send((label, buffer));
    });
}

const TOOL_SCHEMAS_JSON: &str = r#"[
  {"type":"function","function":{"name":"read","description":"Đọc file UTF-8 trong workspace. Trả về các dòng có số dòng.","parameters":{"type":"object","properties":{"path":{"type":"string"},"offset":{"type":"integer","minimum":1},"limit":{"type":"integer","minimum":1,"maximum":2000}},"required":["path"],"additionalProperties":false}}},
  {"type":"function","function":{"name":"write","description":"Ghi toàn bộ nội dung vào file, tạo thư mục nếu cần.","parameters":{"type":"object","properties":{"path":{"type":"string"},"content":{"type":"string"}},"required":["path","content"],"additionalProperties":false}}},
  {"type":"function","function":{"name":"edit","description":"Thay thế chính xác oldString bằng newString trong file đã đọc.","parameters":{"type":"object","properties":{"path":{"type":"string"},"oldString":{"type":"string"},"newString":{"type":"string"},"replaceAll":{"type":"boolean"}},"required":["path","oldString","newString"],"additionalProperties":false}}},
  {"type":"function","function":{"name":"bash","description":"Chạy lệnh shell trong workspace. Trả stdout, stderr, exit code.","parameters":{"type":"object","properties":{"command":{"type":"string"},"cwd":{"type":"string"},"timeoutMs":{"type":"integer","minimum":1000,"maximum":600000}},"required":["command"],"additionalProperties":false}}},
  {"type":"function","function":{"name":"glob","description":"Tìm file theo pattern (hỗ trợ **). Trả đường dẫn tương đối.","parameters":{"type":"object","properties":{"pattern":{"type":"string"},"path":{"type":"string"}},"required":["pattern"],"additionalProperties":false}}},
  {"type":"function","function":{"name":"ls","description":"Liệt kê file/thư mục trong một thư mục của workspace.","parameters":{"type":"object","properties":{"path":{"type":"string"}},"additionalProperties":false}}},
  {"type":"function","function":{"name":"grep","description":"Tìm nội dung trong file (literal, không regex). Trả file:line:preview.","parameters":{"type":"object","properties":{"pattern":{"type":"string"},"path":{"type":"string"},"include":{"type":"string"},"literal":{"type":"boolean"},"caseSensitive":{"type":"boolean"},"limit":{"type":"integer","minimum":1,"maximum":200}},"required":["pattern"],"additionalProperties":false}}},
  {"type":"function","function":{"name":"todo","description":"Cập nhật danh sách việc cần làm của phiên.","parameters":{"type":"object","properties":{"items":{"type":"array","items":{"type":"object","properties":{"text":{"type":"string"},"status":{"type":"string","enum":["pending","in_progress","done","blocked"]}},"required":["text","status"],"additionalProperties":false}}},"required":["items"],"additionalProperties":false}}},
  {"type":"function","function":{"name":"question","description":"Hỏi người dùng khi thật sự cần quyết định hoặc thông tin còn thiếu.","parameters":{"type":"object","properties":{"question":{"type":"string"},"options":{"type":"array","items":{"type":"string"},"maxItems":6}},"required":["question"],"additionalProperties":false}}},
  {"type":"function","function":{"name":"task","description":"Chạy subagent (agent con) để xử lý tác vụ con. Hỗ trợ song song khi truyền tasks[]. Mỗi task có prompt riêng và dùng cùng workspace.","parameters":{"type":"object","properties":{"prompt":{"type":"string","description":"Prompt cho 1 task"},"description":{"type":"string","description":"Mô tả ngắn"},"agent":{"type":"string","description":"build hoặc plan","enum":["build","plan"]},"tasks":{"type":"array","description":"Danh sách task chạy song song","items":{"type":"object","properties":{"prompt":{"type":"string"},"description":{"type":"string"},"agent":{"type":"string","enum":["build","plan"]}},"required":["prompt"],"additionalProperties":false}}},"additionalProperties":false}}}
]"#;

#[cfg(test)]
mod tests {
    use super::*;

    fn runtime(name: &str) -> ToolRuntime {
        let root = std::env::temp_dir().join(format!("harness-tools-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        ToolRuntime::new(&root, true).unwrap()
    }

    fn args(pairs: &[(&str, Json)]) -> Json {
        Json::Obj(
            pairs
                .iter()
                .map(|(key, value)| (key.to_string(), value.clone()))
                .collect(),
        )
    }

    fn s(value: &str) -> Json {
        Json::Str(value.to_string())
    }

    #[test]
    fn write_read_edit_roundtrip() {
        let mut tools = runtime("roundtrip");
        let written = tools.execute(
            "write",
            &args(&[("path", s("src/a.txt")), ("content", s("một\nhai\nba\n"))]),
        );
        assert!(written.ok, "{}", written.output);

        let read = tools.execute("read", &args(&[("path", s("src/a.txt"))]));
        assert!(read.ok);
        assert!(read.output.contains("1: một"), "{}", read.output);
        assert!(read.output.contains("3: ba"), "{}", read.output);

        let edited = tools.execute(
            "edit",
            &args(&[
                ("path", s("src/a.txt")),
                ("oldString", s("hai")),
                ("newString", s("HAI")),
            ]),
        );
        assert!(edited.ok, "{}", edited.output);
        let text = fs::read_to_string(tools.root.join("src/a.txt")).unwrap();
        assert_eq!(text, "một\nHAI\nba\n");

        let missing = tools.execute(
            "edit",
            &args(&[
                ("path", s("src/a.txt")),
                ("oldString", s("không có")),
                ("newString", s("x")),
            ]),
        );
        assert!(!missing.ok);
        assert!(missing.output.contains("không thấy oldString"));
    }

    #[test]
    fn rejects_paths_outside_workspace_and_secrets() {
        let tools = runtime("jail");
        let error = tools.resolve("../ngoài.txt").unwrap_err();
        assert!(error.contains("ngoài workspace"), "{error}");
        let error = tools.resolve("/etc/passwd").unwrap_err();
        assert!(error.contains("ngoài workspace"), "{error}");
        let error = tools.resolve(".git/config").unwrap_err();
        assert!(error.contains("bị chặn"), "{error}");
        let error = tools.resolve(".env").unwrap_err();
        assert!(error.contains("nhạy cảm"), "{error}");
        assert!(tools.resolve("src/ok.txt").is_ok());
    }

    #[test]
    fn glob_and_grep_find_files() {
        let mut tools = runtime("search");
        for path in ["src/a.rs", "src/b.rs", "src/nested/c.txt"] {
            let result = tools.execute(
                "write",
                &args(&[("path", s(path)), ("content", s("fn main() {}\nneedle ở đây\n"))]),
            );
            assert!(result.ok, "{}", result.output);
        }
        let globbed = tools.execute("glob", &args(&[("pattern", s("src/**/*.rs"))]));
        assert!(globbed.ok);
        assert!(globbed.output.contains("src/a.rs"), "{}", globbed.output);
        assert!(!globbed.output.contains("c.txt"), "{}", globbed.output);

        let grepped = tools.execute("grep", &args(&[("pattern", s("NEEDLE"))]));
        assert!(grepped.ok);
        assert_eq!(
            grepped.output.matches("needle ở đây").count(),
            3,
            "{}",
            grepped.output
        );
    }

    #[test]
    fn bash_runs_and_blocks_dangerous() {
        let mut tools = runtime("bash");
        let result = tools.execute("bash", &args(&[("command", s("echo xin chào"))]));
        assert!(result.ok, "{}", result.output);
        assert!(result.output.contains("xin chào"), "{}", result.output);
        assert!(result.output.contains("[exit 0]"), "{}", result.output);
        assert_eq!(result.exit_code, Some(0));

        let blocked = tools.execute("bash", &args(&[("command", s("sudo rm -rf /"))]));
        assert!(!blocked.ok);
        assert!(blocked.output.contains("bị chặn"), "{}", blocked.output);

        let failed = tools.execute("bash", &args(&[("command", s("exit 3"))]));
        assert!(failed.ok, "exit code khác 0 vẫn là kết quả hợp lệ");
        assert!(failed.output.contains("[exit 3]"), "{}", failed.output);
        assert_eq!(failed.exit_code, Some(3));
    }

    #[test]
    fn parses_exit_code_and_timeout() {
        assert_eq!(parse_exit_code("x\n[exit 0]"), Some(0));
        assert_eq!(parse_exit_code("[stderr]\nboom\n[exit 2]"), Some(2));
        assert_eq!(
            parse_exit_code("[timeout sau 10ms, đã kill]\n[exit ?]"),
            Some(124)
        );
        assert_eq!(parse_exit_code("không có marker"), None);
    }

    #[test]
    fn glob_matcher_supports_double_star() {
        assert!(glob_match("src/**/*.rs", "src/a.rs"));
        assert!(glob_match("src/**/*.rs", "src/deep/x/a.rs"));
        assert!(glob_match("**/*.md", "README.md"));
        assert!(glob_match("*.rs", "main.rs"));
        assert!(!glob_match("*.rs", "src/main.rs"));
        assert!(glob_match("a?c.txt", "abc.txt"));
        assert!(!glob_match("a?c.txt", "ac.txt"));
        assert!(glob_match("src/**/*.rs", "src\\deep\\a.rs"));
        assert!(glob_match("src\\**\\*.rs", "src/deep/a.rs"));
    }

    #[test]
    fn todo_list_is_replaced() {
        let mut tools = runtime("todo");
        let first = tools.execute(
            "todo",
            &args(&[(
                "items",
                Json::Arr(vec![args(&[
                    ("text", s("việc 1")),
                    ("status", s("pending")),
                ])]),
            )]),
        );
        assert!(first.ok, "{}", first.output);
        assert_eq!(tools.todos().len(), 1);
        let second = tools.execute(
            "todo",
            &args(&[(
                "items",
                Json::Arr(vec![
                    args(&[("text", s("việc 2")), ("status", s("done"))]),
                    args(&[("text", s("việc 3")), ("status", s("in_progress"))]),
                ]),
            )]),
        );
        assert!(second.output.contains("việc 3"), "{}", second.output);
        assert_eq!(tools.todos().len(), 2);
    }
}
