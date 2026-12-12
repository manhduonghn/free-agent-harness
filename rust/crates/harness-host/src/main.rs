//! Rust host của Free Agent Harness.
//!
//! Đã có: chọn model free + fallback + health dùng chung file với prototype
//! OpenAI-compatible thật (JSON/SSE), vòng lặp agent với
//! tool runtime (read/write/edit/bash/exec/glob/ls/grep/todo, search/fetch có kiểm soát
//! mạng), CLI `run`/`serve`,
//! và compute core Rust (cosine top-k + softmax) tích hợp trong binary.
//!
//! Xem `rust/README.md`.

mod agent;
mod brain;
mod checkpoint;
mod config;
mod core;
mod health;
mod http;
mod json;
mod memory;
mod provider;
mod router;
mod secret;
mod serve;
mod session;
mod toml_lite;
mod tools;
mod verify;

use std::collections::BTreeMap;
use std::env;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use config::{Catalog, Settings};
use core::NativeCore;
use health::HealthStore;
use json::Json;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let code = match run(&args) {
        Ok(code) => code,
        Err(message) => {
            eprintln!("lỗi: {message}");
            2
        }
    };
    ExitCode::from(code)
}

fn run(args: &[String]) -> Result<u8, String> {
    // Dạng nhanh: `harness` / `harness --web` / `harness --web:8787` / `harness --web:8787 mypass`
    if args.is_empty() {
        return cmd_serve(&[]);
    }
    if let Some(spec) = parse_web_shorthand(args) {
        return cmd_serve(&spec);
    }

    // Cho phép `harness --port 8787 -C .` / `harness --no-auth` ... như dạng serve nhanh.
    let first = args[0].as_str();
    if matches!(first, "--host" | "--hostname" | "--port" | "-p" | "--secret" | "--pass" | "--password" | "--token" | "--no-auth" | "-C" | "--workdir" | "--dir" | "--cwd" | "--root") {
        return cmd_serve(args);
    }

    match first {
        "-h" | "--help" | "help" => {
            print_help();
            Ok(0)
        }
        "-V" | "--version" | "version" => {
            println!("harness {}", env!("CARGO_PKG_VERSION"));
            Ok(0)
        }
        "update" | "--update" | "upgrade" => cmd_update(&args[1..]),
        "models" => cmd_models(),
        "health" => cmd_health(&args[1..]),
        "memory" => cmd_memory(&args[1..]),
        "doctor" => cmd_doctor(&args[1..]),
        "replay" => cmd_replay(&args[1..]),
        "rollback" | "undo" => cmd_rollback(&args[1..]),
        "repair" | "fix" => cmd_repair(&args[1..]),
        "serve" | "web" | "app" | "ui" | "chat" => cmd_serve(&args[1..]),
        "run" => cmd_run(&args[1..]),
        "core" => cmd_core(&args[1..]),
        other => Err(format!("lệnh không hỗ trợ: {other} (chạy `harness --help`)")),
    }
}

/// Hỗ trợ:
///   --web
///   --web:PORT
///   --web:PORT:PASS
///   --web PORT [PASS] [cờ khác...]
///   --web PASS [cờ khác...]   (nếu PASS không phải số)
/// Các cờ khác (-C/--root/--host/--no-auth/...) được chuyển tiếp nguyên vẹn.
fn parse_web_shorthand(args: &[String]) -> Option<Vec<String>> {
    let first = args.first()?.as_str();
    if !(first == "--web" || first.starts_with("--web:")) {
        return None;
    }
    let mut out: Vec<String> = Vec::new();
    let mut i: usize = 1;
    let rest = &first["--web".len()..];

    if rest.is_empty() {
        // --web [PORT] [PASS] [...flags]
        if let Some(p) = args.get(i) {
            if !p.starts_with('-') && p.chars().all(|c| c.is_ascii_digit()) {
                out.push("--port".to_string());
                out.push(p.clone());
                i += 1;
                if let Some(pass) = args.get(i) {
                    if !pass.starts_with('-') {
                        out.push("--secret".to_string());
                        out.push(pass.clone());
                        i += 1;
                    }
                }
            } else if !p.starts_with('-') {
                // --web mypass [...]
                out.push("--secret".to_string());
                out.push(p.clone());
                i += 1;
            }
        }
    } else if let Some(spec) = rest.strip_prefix(':') {
        if !spec.is_empty() {
            let mut parts = spec.splitn(2, ':');
            let port_or_pass = parts.next().unwrap_or("");
            let pass_inline = parts.next();
            if port_or_pass.chars().all(|c| c.is_ascii_digit()) {
                out.push("--port".to_string());
                out.push(port_or_pass.to_string());
                if let Some(pass) = pass_inline {
                    if !pass.is_empty() {
                        out.push("--secret".to_string());
                        out.push(pass.to_string());
                    }
                } else if let Some(pass) = args.get(i) {
                    if !pass.starts_with('-') {
                        out.push("--secret".to_string());
                        out.push(pass.clone());
                        i += 1;
                    }
                }
            } else {
                // --web:password (hoặc --web:host? không hỗ trợ; coi là password)
                out.push("--secret".to_string());
                out.push(spec.to_string());
            }
        }
    } else {
        return None;
    }

    // chuyển tiếp các cờ còn lại (-C, --host, --root, --no-auth, ...)
    while i < args.len() {
        out.push(args[i].clone());
        i += 1;
    }
    Some(out)
}

fn cmd_models() -> Result<u8, String> {
    let catalog = Catalog::load(None);
    for provider in &catalog.providers {
        println!("{}  {}", provider.id, provider.base_url);
        for model in &provider.models {
            let tag = if config::is_free_model(&model.id) {
                "free"
            } else {
                "paid"
            };
            println!("  - {:<48} {tag}", model.id);
        }
        if provider.train_on_prompts {
            println!("    ! prompt có thể được dùng để huấn luyện");
        }
    }
    Ok(0)
}

fn cmd_health(args: &[String]) -> Result<u8, String> {
    let json_output = args.iter().any(|arg| arg == "--json");
    let reset = args.iter().any(|arg| arg == "--reset");
    let settings = Settings::from_env()?;
    let mut store = HealthStore::new(Some(settings.health_path.clone()));
    if reset {
        let removed = store.reset(None);
        store.save().map_err(|err| err.to_string())?;
        println!("đã xoá dữ liệu health của {removed} mục");
        return Ok(0);
    }
    let rows = store.snapshot();
    if json_output {
        let mut models = Vec::new();
        for row in &rows {
            models.push(Json::Obj(BTreeMap::from([
                ("provider".to_string(), Json::Str(row.provider.clone())),
                ("model".to_string(), Json::Str(row.model.clone())),
                (
                    "requests".to_string(),
                    Json::Num(row.health.requests as f64),
                ),
                ("errors".to_string(), Json::Num(row.health.errors as f64)),
                (
                    "consecutive_failures".to_string(),
                    Json::Num(row.health.consecutive_failures as f64),
                ),
                (
                    "error_rate".to_string(),
                    Json::Num((row.health.error_rate() * 1000.0).round() / 1000.0),
                ),
                (
                    "latency_ema_s".to_string(),
                    Json::Num((row.health.latency_ema_s * 1000.0).round() / 1000.0),
                ),
                (
                    "cooldown_left_s".to_string(),
                    Json::Num((row.cooldown_left_s * 10.0).round() / 10.0),
                ),
                (
                    "last_status".to_string(),
                    row.health
                        .last_status
                        .map(|status| Json::Num(status as f64))
                        .unwrap_or(Json::Null),
                ),
                (
                    "last_error".to_string(),
                    row.health
                        .last_error
                        .clone()
                        .map(Json::Str)
                        .unwrap_or(Json::Null),
                ),
                ("updated".to_string(), Json::Num(row.health.updated)),
            ])));
        }
        let payload = Json::Obj(BTreeMap::from([
            (
                "path".to_string(),
                Json::Str(settings.health_path.display().to_string()),
            ),
            ("models".to_string(), Json::Arr(models)),
        ]));
        println!("{}", json::stringify(&payload));
        return Ok(0);
    }
    println!("[health] {}", settings.health_path.display());
    if rows.is_empty() {
        println!("(chưa có dữ liệu; chạy vài request để router học)");
        return Ok(0);
    }
    for row in rows {
        let state = if row.cooldown_left_s > 0.0 {
            format!("cooldown {:.0}s", row.cooldown_left_s)
        } else {
            "sẵn sàng".to_string()
        };
        println!(
            "  {}/{}\n    request={} lỗi={} latency~{:.2}s • {}",
            row.provider,
            row.model,
            row.health.requests,
            row.health.errors,
            row.health.latency_ema_s,
            state
        );
    }
    Ok(0)
}

fn cmd_memory(args: &[String]) -> Result<u8, String> {
    let mut query: Vec<String> = Vec::new();
    let mut layer: Option<String> = None;
    let mut kind: Option<String> = None;
    let mut status: Option<String> = Some("active".to_string());
    let mut limit = 20usize;
    let mut json_output = false;
    let mut stats = false;
    let mut list = false;
    let mut forget: Option<u64> = None;
    let mut hard = false;
    let mut prune: Option<Option<i64>> = None;
    let mut add: Option<String> = None;
    let mut title = String::new();
    let mut key: Option<String> = None;
    let mut show: Option<u64> = None;
    let mut by_key: Option<String> = None;
    let mut set_status: Option<(u64, String)> = None;
    let mut workdir: Option<PathBuf> = None;
    let mut index = 0;

    while index < args.len() {
        match args[index].as_str() {
            "-h" | "--help" => {
                println!(
                    "harness-host memory [từ khoá] [cờ]\n\
                     \n\
                     Xem/tìm/ghi/xoá trí nhớ L1–L3 (JSON tại $HARNESS_HOME/memory.json).\n\
                       --layer L1|L2|L3   lọc theo tầng\n\
                       --kind KIND        lọc theo loại (goal, decision, todo, error, …)\n\
                       --status STATUS    active|resolved|stale|deleted|all (mặc định active)\n\
                       --limit N          số kết quả tối đa (mặc định 20)\n\
                     --stats            in thống kê\n\
                     --list             liệt kê thay vì tìm kiếm\n\
                       --show ID          in chi tiết một mục\n\
                       --by-key KEY       in mục theo dedupe key\n\
                       --set-status ID S  đổi trạng thái một mục\n\
                     --forget ID        xoá mềm (--hard để xoá vĩnh viễn)\n\
                     --prune [NGAY]     đánh dấu stale mục cũ (mặc định theo cấu hình)\n\
                     --add TEXT         ghi một mục (mặc định L3/fact)\n\
                     --title TEXT       tiêu đề khi --add\n\
                     --key KEY          dedupe key khi --add\n\
                     --json             xuất JSON\n\
                     -C/--workdir DIR   workspace để lọc/ghi"
                );
                return Ok(0);
            }
            "--layer" => {
                layer = Some(take_value(args, &mut index, "--layer")?);
            }
            "--kind" => {
                kind = Some(take_value(args, &mut index, "--kind")?);
            }
            "--status" => {
                status = Some(take_value(args, &mut index, "--status")?);
            }
            "--limit" => {
                limit = take_value(args, &mut index, "--limit")?
                    .parse()
                    .map_err(|_| "--limit phải là số nguyên dương".to_string())?;
            }
            "--json" => {
                json_output = true;
                index += 1;
            }
            "--stats" => {
                stats = true;
                index += 1;
            }
            "--list" => {
                list = true;
                index += 1;
            }
            "--show" => {
                show = Some(
                    take_value(args, &mut index, "--show")?
                        .parse()
                        .map_err(|_| "--show cần ID số".to_string())?,
                );
            }
            "--by-key" => {
                by_key = Some(take_value(args, &mut index, "--by-key")?);
            }
            "--set-status" => {
                let id = take_value(args, &mut index, "--set-status")?
                    .parse()
                    .map_err(|_| "--set-status cần ID số".to_string())?;
                let value = take_value(args, &mut index, "--set-status")?;
                set_status = Some((id, value));
            }
            "--forget" => {
                forget = Some(
                    take_value(args, &mut index, "--forget")?
                        .parse()
                        .map_err(|_| "--forget cần ID số".to_string())?,
                );
            }
            "--hard" => {
                hard = true;
                index += 1;
            }
            "--prune" => {
                let next = args.get(index + 1);
                if let Some(value) = next.filter(|value| !value.starts_with('-')) {
                    prune = Some(Some(
                        value
                            .parse()
                            .map_err(|_| "--prune cần số ngày".to_string())?,
                    ));
                    index += 2;
                } else {
                    prune = Some(None);
                    index += 1;
                }
            }
            "--add" => {
                add = Some(take_value(args, &mut index, "--add")?);
            }
            "--title" => {
                title = take_value(args, &mut index, "--title")?;
            }
            "--key" => {
                key = Some(take_value(args, &mut index, "--key")?);
            }
            "-C" | "--workdir" => {
                workdir = Some(PathBuf::from(take_value(args, &mut index, "--workdir")?));
            }
            other if other.starts_with('-') => {
                return Err(format!("cờ memory không hỗ trợ: {other}"));
            }
            other => {
                query.push(other.to_string());
                index += 1;
            }
        }
    }

    let config = memory::MemoryConfig::load();
    let store = memory::MemoryStore::open(&config);
    let workdir = match workdir {
        Some(dir) => dir,
        None => env::current_dir().map_err(|err| format!("không đọc được cwd: {err}"))?,
    };
    let workspace = std::fs::canonicalize(&workdir)
        .unwrap_or(workdir)
        .display()
        .to_string();

    if let Some(content) = add {
        let layer = layer.as_deref().unwrap_or("L3");
        let kind = kind.as_deref().unwrap_or("fact");
        let title = if title.trim().is_empty() {
            content.chars().take(120).collect::<String>()
        } else {
            title.clone()
        };
        let item = store.add(
            layer,
            kind,
            &title,
            &content,
            key.as_deref(),
            "active",
            3,
            "",
            &workspace,
            0,
        );
        match item {
            Some(item) => {
                if json_output {
                    println!("{}", json::stringify(&item.as_json(None)));
                } else {
                    println!(
                        "đã ghi {}/{} #{}: {}",
                        item.layer, item.kind, item.id, item.title
                    );
                }
                Ok(0)
            }
            None => Err("không ghi được memory (kiểm tra [memory] enabled/path)".to_string()),
        }
    } else if let Some(id) = show {
        match store.get(id) {
            Some(item) => {
                println!("{}", json::stringify(&item.as_json(None)));
                Ok(0)
            }
            None => Err(format!("không tìm thấy memory #{id}")),
        }
    } else if let Some(key) = by_key {
        match store.get_by_key(&key) {
            Some(item) => {
                println!("{}", json::stringify(&item.as_json(None)));
                Ok(0)
            }
            None => Err(format!("không tìm thấy memory với key {key}")),
        }
    } else if let Some((id, value)) = set_status {
        match store.set_status(id, &value) {
            Some(item) => {
                println!("đã đổi #{} sang {}", item.id, item.status);
                Ok(0)
            }
            None => Err(format!("không đổi được trạng thái memory #{id}")),
        }
    } else if let Some(id) = forget {
        let ok = store.forget(id, hard);
        println!(
            "{} memory #{id}",
            if ok {
                "đã xoá"
            } else {
                "không tìm thấy"
            }
        );
        Ok(if ok { 0 } else { 1 })
    } else if let Some(days) = prune {
        let days = days.unwrap_or(config.prune_after_days);
        let count = store.prune(days);
        println!("đã đánh dấu stale {count} memory cũ hơn {days} ngày");
        Ok(0)
    } else if stats || (!list && query.is_empty()) {
        let stats = store.stats();
        if json_output {
            println!("{}", json::stringify(&stats));
        } else {
            let path = stats.get("path").and_then(Json::as_str).unwrap_or("(tắt)");
            println!("memory       : {path}");
            println!(
                "tổng         : {}",
                stats.get("total").and_then(Json::as_u64).unwrap_or(0)
            );
            for key in ["by_layer", "by_status"] {
                if let Some(map) = stats.get(key).and_then(Json::as_obj) {
                    for (label, value) in map {
                        println!("  {label:<12}: {}", value.as_u64().unwrap_or(0));
                    }
                }
            }
        }
        Ok(0)
    } else {
        let text = query.join(" ");
        let layers = layer.as_deref().map(|value| vec![value]);
        let kinds = kind.as_deref().map(|value| vec![value]);
        let status_filter = match status.as_deref() {
            Some("all") | None => None,
            Some(value) => Some(value),
        };
        let items = if list {
            store.list_items(
                layers.as_deref(),
                kinds.as_deref(),
                status_filter,
                Some(&workspace),
                None,
                limit,
                status_filter.is_none(),
            )
        } else {
            store.search(
                &text,
                layers.as_deref(),
                kinds.as_deref(),
                status_filter,
                Some(&workspace),
                None,
                limit,
            )
        };
        if json_output {
            let values: Vec<Json> = items.iter().map(|item| item.as_json(None)).collect();
            println!("{}", json::stringify(&Json::Arr(values)));
            return Ok(0);
        }
        if items.is_empty() {
            println!("không tìm thấy memory phù hợp");
            return Ok(1);
        }
        for item in items {
            println!(
                "#{} [{}/{}/{}] {}  (score {:.2})",
                item.id, item.layer, item.kind, item.status, item.title, item.score
            );
            let preview = item.content.trim().replace('\n', " ");
            if !preview.is_empty() && preview != item.title {
                println!("   {}", preview.chars().take(300).collect::<String>());
            }
        }
        Ok(0)
    }
}

fn cmd_serve(args: &[String]) -> Result<u8, String> {
    let mut host = "127.0.0.1".to_string();
    let mut port = 8_787u16;
    let mut secret: Option<String> = env::var("HARNESS_SERVE_SECRET").ok();
    let mut no_auth = false;
    let mut root: Option<PathBuf> = None;
    let mut workdir: Option<PathBuf> = None;
    let mut approval: Option<String> = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--host" | "--hostname" => {
                let flag = args[index].clone();
                host = take_value(args, &mut index, &flag)?;
            }
            "--port" | "-p" => {
                let flag = args[index].clone();
                port = take_value(args, &mut index, &flag)?
                    .parse()
                    .map_err(|_| "port không hợp lệ".to_string())?;
            }
            "--secret" | "--pass" | "--password" | "--token" => {
                let flag = args[index].clone();
                secret = Some(take_value(args, &mut index, &flag)?);
            }
            "--no-auth" => {
                no_auth = true;
                index += 1;
            }
            "-C" | "--workdir" | "--dir" | "--cwd" => {
                let flag = args[index].clone();
                workdir = Some(PathBuf::from(take_value(args, &mut index, &flag)?));
            }
            "--root" => {
                root = Some(PathBuf::from(take_value(args, &mut index, "--root")?));
            }
            "--approval" => {
                let value = take_value(args, &mut index, "--approval")?;
                if !crate::config::APPROVAL_MODES.contains(&value.as_str()) {
                    return Err(format!(
                        "--approval không hợp lệ: {value} (plan, suggest, auto-edit, full-auto, yolo)"
                    ));
                }
                approval = Some(value);
            }
            "-h" | "--help" => {
                println!(
                    "harness serve|web [--web] [-C DIR] [--host 127.0.0.1] [--port 8787] [--secret PASS] [--no-auth] [--root DIR]\n\
                     \n\
                     Gọn:\n\
                       harness                         mở web UI (mặc định)\n\
                       harness --web:8888              chọn cổng\n\
                       harness --web:8888 mypass       đặt mật khẩu cố định\n\
                     \n\
                     Cờ:\n\
                       -C, --workdir DIR  workspace mặc định\n\
                       --host H           host bind (mặc định 127.0.0.1)\n\
                       --port P           cổng (mặc định 8787)\n\
                       --secret S         mật khẩu cố định (alias: --pass/--password/--token)\n\
                       --no-auth          tắt xác thực (chỉ local)\n\
                       --root DIR         chỉ cho tạo phiên trong DIR\n\
                       --approval MODE    plan|suggest|auto-edit|full-auto|yolo (đè config)"
                );
                return Ok(0);
            }
            other => return Err(format!("cờ serve không hỗ trợ: {other}")),
        }
    }
    let secret = if no_auth {
        None
    } else {
        Some(secret.unwrap_or_else(random_secret))
    };
    let mut settings = Settings::from_env()?;
    // Tôn trọng `[permissions].mode` (mặc định suggest). Trước đây serve ép
    // full-auto khi thiếu HARNESS_APPROVAL, trái với config và tài liệu.
    if let Ok(value) = std::env::var("HARNESS_APPROVAL") {
        if crate::config::APPROVAL_MODES.contains(&value.as_str()) {
            settings.approval = value;
        }
    }
    if let Some(mode) = approval {
        settings.approval = mode;
    }
    // -C thắng --root; nếu chỉ có --root thì dùng root làm workspace mặc định để
    // `serve --root DIR` chạy từ thư mục khác vẫn tạo được phiên.
    if let Some(dir) = workdir.or_else(|| root.clone()) {
        settings.workdir = std::fs::canonicalize(&dir)
            .map_err(|err| format!("workspace không dùng được {}: {err}", dir.display()))?;
    }
    let catalog = Catalog::load(None);
    serve::run(
        settings,
        catalog,
        serve::ServeConfig {
            host,
            port,
            secret,
            root,
        },
    )?;
    Ok(0)
}

/// Khoá config Rust thực sự đọc. Doctor dùng để cảnh báo các khoá còn "chết".
fn unsupported_config_keys(table: &toml_lite::Table) -> Vec<String> {
    const SUPPORTED: &[&str] = &[
        "agent.max_steps",
        "agent.max_wall_time_s",
        "agent.max_requests_per_turn",
        "agent.max_tokens_per_turn",
        "agent.max_parallel_tools",
        "agent.stream",
        "context.compact_at",
        "context.keep_recent_messages",
        "context.max_tool_output_bytes",
        "context.estimate_chars_per_token",
        "context.safety_margin",
        "memory.enabled",
        "memory.path",
        "memory.max_context_tokens",
        "memory.prune_after_days",
        "verify.enabled",
        "verify.auto_run_tests",
        "verify.require_diff_review",
        "verify.max_repair_rounds",
        "verify.repeat_tool_warn",
        "verify.repeat_tool_stop",
        "verify.no_progress_warn",
        "verify.no_progress_stop",
        "verify.auto_test_timeout_ms",
        "verify.command",
        "permissions.mode",
        "permissions.approval_timeout_s",
        "tools.read.enabled",
        "tools.read.max_lines",
        "tools.write.enabled",
        "tools.write.max_bytes",
        "tools.edit.enabled",
        "tools.edit.require_read_before_edit",
        "tools.glob.enabled",
        "tools.glob.max_results",
        "tools.grep.enabled",
        "tools.grep.max_results",
        "tools.ls.enabled",
        "tools.task.enabled",
        "tools.task.max_depth",
        "tools.task.max_steps",
        "tools.search.enabled",
        "tools.search.endpoint",
        "tools.search.max_results",
        "tools.search.timeout_ms",
        "tools.fetch.enabled",
        "tools.fetch.max_bytes",
        "tools.fetch.allow_private",
        "tools.fetch.timeout_ms",
        "tools.bash.enabled",
        "tools.bash.timeout_ms",
        "tools.bash.max_timeout_ms",
        "tools.bash.max_output_bytes",
        "tools.bash.deny",
        "tools.bash.network",
        "sandbox.workspace",
        "sandbox.follow_symlinks",
        "sandbox.exec_paths",
        "sandbox.deny_paths",
        "secrets.mode",
        "secrets.patterns",
        "logging.level",
        "logging.redact_secrets",
        "logging.keep_blobs",
    ];
    let mut unknown: Vec<String> = table
        .keys()
        .filter(|key| !SUPPORTED.contains(&key.as_str()))
        .cloned()
        .collect();
    unknown.sort();
    unknown
}

fn cmd_replay(args: &[String]) -> Result<u8, String> {
    let mut workdir: Option<PathBuf> = None;
    let mut json_out = false;
    let mut events_out = false;
    let mut limit: usize = 40;
    let mut id: Option<String> = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "-C" | "--workdir" | "--root" => {
                workdir = Some(PathBuf::from(take_value(args, &mut index, "--workdir")?));
            }
            "--json" => {
                json_out = true;
                index += 1;
            }
            "--events" => {
                events_out = true;
                index += 1;
            }
            "-n" | "--limit" => {
                let raw = take_value(args, &mut index, "--limit")?;
                limit = raw
                    .parse::<usize>()
                    .map_err(|_| format!("--limit không phải số: {raw}"))?
                    .clamp(1, 10_000);
            }
            "-h" | "--help" => {
                println!(
                    "harness-host replay [ID] [cờ]\n\
                     \n\
                     Dựng lại hội thoại từ event log JSONL của một phiên.\n\
                     Không có ID: liệt kê phiên gần nhất.\n\
                     \n\
                     Cờ:\n\
                       -C DIR          đổi workspace (không ảnh hưởng event log)\n\
                       -n, --limit N   số message/event cuối (mặc định 40)\n\
                       --events        in event thô thay vì message\n\
                       --json          in JSON một dòng để máy đọc\n\
                     \n\
                     Đọc từ $HARNESS_HOME/sessions/."
                );
                return Ok(0);
            }
            other if other.starts_with('-') => {
                return Err(format!("cờ replay không hỗ trợ: {other}"));
            }
            other => {
                id = Some(other.to_string());
                index += 1;
            }
        }
    }
    let mut settings = Settings::from_env()?;
    if let Some(dir) = workdir {
        settings.workdir = dir;
    }
    let sessions_dir = settings.session_home.join("sessions");
    let id = match id {
        Some(value) => value,
        None => {
            let mut rows: Vec<(String, String, String)> = Vec::new();
            if let Ok(entries) = std::fs::read_dir(&sessions_dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if !path.is_dir() {
                        continue;
                    }
                    let Ok(session) = crate::session::Session::load(&path) else {
                        continue;
                    };
                    rows.push((
                        session.created,
                        session.id,
                        session.workdir.display().to_string(),
                    ));
                }
            }
            rows.sort_by(|a, b| b.0.cmp(&a.0));
            rows.truncate(limit);
            if rows.is_empty() {
                println!("(chưa có phiên nào trong {})", sessions_dir.display());
                return Ok(0);
            }
            for (created, id, workdir) in rows {
                println!("{id}  {created}  {workdir}");
            }
            println!("\nXem chi tiết: harness replay <ID>");
            return Ok(0);
        }
    };
    let directory = if Path::new(&id).is_dir() {
        PathBuf::from(&id)
    } else {
        sessions_dir.join(&id)
    };
    let session = crate::session::Session::load(&directory)?;
    if events_out {
        let events = session.events();
        let start = events.len().saturating_sub(limit);
        if json_out {
            println!(
                "{}",
                json::stringify(&Json::Arr(events[start..].to_vec()))
            );
        } else {
            for event in &events[start..] {
                println!("{}", json::stringify(event));
            }
        }
        return Ok(0);
    }
    let messages = session.messages();
    let start = messages.len().saturating_sub(limit);
    if json_out {
        println!(
            "{}",
            json::stringify(&Json::Arr(messages[start..].to_vec()))
        );
        return Ok(0);
    }
    println!(
        "# {} · {} · {} message gần nhất\n",
        session.id,
        session.workdir.display(),
        messages.len().saturating_sub(start)
    );
    for message in &messages[start..] {
        let role = message.get("role").and_then(Json::as_str).unwrap_or("?");
        if let Some(calls) = message.get("tool_calls").and_then(Json::as_arr) {
            for call in calls {
                let name = call
                    .get("function")
                    .and_then(|function| function.get("name"))
                    .and_then(Json::as_str)
                    .unwrap_or("tool");
                let args = call
                    .get("function")
                    .and_then(|function| function.get("arguments"))
                    .and_then(Json::as_str)
                    .unwrap_or("");
                println!("[{role} -> {name}] {}", clip_text(args, 400));
            }
        }
        let content = message
            .get("content")
            .and_then(Json::as_str)
            .unwrap_or("")
            .trim();
        if !content.is_empty() {
            println!("[{role}] {}", clip_text(content, 4_000));
        }
        println!();
    }
    Ok(0)
}

fn clip_text(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut out: String = text.chars().take(limit).collect();
    out.push_str(&format!("… ({} ký tự bị cắt)", text.chars().count() - limit));
    out
}

fn cmd_rollback(args: &[String]) -> Result<u8, String> {
    let mut session_id: Option<String> = None;
    let mut limit: usize = 1;
    let mut list_only = false;
    let mut json_out = false;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--session" | "-s" => {
                session_id = Some(take_value(args, &mut index, "--session")?);
            }
            "-n" | "--last" => {
                let raw = take_value(args, &mut index, "--last")?;
                limit = raw
                    .parse::<usize>()
                    .map_err(|_| format!("--last không phải số: {raw}"))?
                    .clamp(1, 1_000);
            }
            "--list" => {
                list_only = true;
                index += 1;
            }
            "--json" => {
                json_out = true;
                index += 1;
            }
            "-h" | "--help" => {
                println!(
                    "harness-host rollback [cờ]\n\
                     \n\
                     Khôi phục file đã bị write/edit từ checkpoint của một phiên.\n\
                     \n\
                     Cờ:\n\
                       -s, --session ID   phiên cần rollback (bắt buộc khi không --list)\n\
                       -n, --last N       số checkpoint gần nhất cần khôi phục (mặc định 1)\n\
                       --list             liệt kê checkpoint, không sửa file\n\
                       --json             in JSON một dòng\n\
                     \n\
                     Checkpoint nằm trong $HARNESS_HOME/checkpoints/ và chỉ lưu file\n\
                     bị tool write/edit ghi đè. Rollback chạy từ mới đến cũ."
                );
                return Ok(0);
            }
            other => return Err(format!("cờ rollback không hỗ trợ: {other}")),
        }
    }
    let settings = Settings::from_env()?;
    let store = settings.session_home.join("checkpoints");
    if list_only {
        let items = crate::checkpoint::list(&store, session_id.as_deref());
        if json_out {
            let rows: Vec<Json> = items
                .iter()
                .map(|info| {
                    session::object(vec![
                        ("id", Json::Str(info.id.clone())),
                        ("session", Json::Str(info.session.clone())),
                        (
                            "created",
                            Json::Str(session::iso_from_seconds(
                                (info.created_ms / 1_000) as i64,
                            )),
                        ),
                        ("files", Json::Num(info.files as f64)),
                        ("restored", Json::Bool(info.restored)),
                    ])
                })
                .collect();
            println!("{}", json::stringify(&Json::Arr(rows)));
        } else if items.is_empty() {
            println!("(không có checkpoint trong {})", store.display());
        } else {
            for info in items {
                println!(
                    "{}  {}  {}  {} file{}",
                    info.id,
                    session::iso_from_seconds((info.created_ms / 1_000) as i64),
                    info.session,
                    info.files,
                    if info.restored { "  [đã rollback]" } else { "" }
                );
            }
        }
        return Ok(0);
    }
    let Some(session_id) = session_id else {
        return Err("thiếu --session ID (dùng --list để xem checkpoint)".to_string());
    };
    let (count, actions) = crate::checkpoint::restore(&store, &session_id, limit)?;
    if json_out {
        println!(
            "{}",
            json::stringify(&session::object(vec![
                ("session", Json::Str(session_id)),
                ("restored", Json::Num(count as f64)),
                (
                    "actions",
                    Json::Arr(actions.into_iter().map(Json::Str).collect()),
                ),
            ]))
        );
    } else {
        println!("đã rollback {count} checkpoint của `{session_id}`");
        for action in actions {
            println!("  - {action}");
        }
    }
    Ok(0)
}

fn cmd_doctor(args: &[String]) -> Result<u8, String> {
    let mut workdir: Option<PathBuf> = None;
    let mut network = false;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "-C" | "--workdir" | "--root" => {
                workdir = Some(PathBuf::from(take_value(args, &mut index, "--workdir")?));
            }
            "--network" | "--check-network" => {
                network = true;
                index += 1;
            }
            "-h" | "--help" => {
                println!(
                    "harness-host doctor [-C DIR] [--network]\n\
                     \n\
                     In phiên bản, workspace, model, approval và báo cáo toolchain:\n\
                     tool đã có/thiếu, package manager, lệnh cài gợi ý.\n\
                     --network: gửi request HTTPS thật để phát hiện curl hỏng lúc gọi.\n\
                     Không tự cài gì."
                );
                return Ok(0);
            }
            other => return Err(format!("cờ doctor không hỗ trợ: {other}")),
        }
    }
    let mut settings = Settings::from_env()?;
    if let Some(dir) = workdir {
        settings.workdir = dir;
    }
    settings.ensure_workdir()?;
    println!("harness-host  : {}", env!("CARGO_PKG_VERSION"));
    println!("workdir       : {}", settings.workdir.display());
    println!("model         : {}/{}", settings.provider, settings.model);
    println!("approval      : {}", settings.approval);
    let verify = verify::VerifyConfig::load();
    if verify.enabled {
        let auto = if verify.auto_run_tests {
            "tự chạy test"
        } else {
            "chỉ nhắc"
        };
        println!(
            "verify        : bật ({auto}, đọc diff: {}, tối đa {} lượt sửa)",
            if verify.require_diff_review {
                "có"
            } else {
                "không"
            },
            verify.max_repair_rounds
        );
    } else {
        println!("verify        : tắt");
    }
    let memory = memory::MemoryConfig::load();
    if memory.enabled {
        println!(
            "memory        : {} (ngân sách {} token, prune {} ngày)",
            memory
                .path
                .as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "(chưa có path)".to_string()),
            memory.max_context_tokens,
            memory.prune_after_days
        );
    } else {
        println!("memory        : tắt");
    }
    let table = config::load_harness_table();
    let unused = unsupported_config_keys(&table);
    if unused.is_empty() {
        println!("config        : mọi khoá đều được đọc");
    } else {
        println!("config        : {} khoá chưa được Rust đọc", unused.len());
        for key in unused {
            println!("  - {key}");
        }
    }
    let invalid_patterns = crate::secret::invalid_patterns();
    if !invalid_patterns.is_empty() {
        println!(
            "secrets       : {} pattern không hợp lệ (đã bỏ qua)",
            invalid_patterns.len()
        );
        for pattern in invalid_patterns {
            println!("  - {pattern}");
        }
    }
    if let Some(items) = crate::toml_lite::get_arr(&table, "sandbox.exec_paths") {
        let mut lines = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for item in items {
            let crate::toml_lite::Value::Str(raw) = item else {
                continue;
            };
            let raw = raw.trim();
            if raw.is_empty() {
                continue;
            }
            match std::fs::canonicalize(raw) {
                Ok(path) if path.is_dir() => {
                    if !seen.insert(path.clone()) {
                        // `/sdcard/Download` và `/storage/emulated/0/Download`
                        // canonicalize về cùng một thư mục.
                        continue;
                    }
                    if crate::tools::noexec_mount(&path) {
                        lines.push(format!(
                            "  - {} (noexec: script chạy qua interpreter, binary được copy)",
                            path.display()
                        ));
                    } else {
                        lines.push(format!("  - {}", path.display()));
                    }
                }
                _ => lines.push(format!("  - {raw} (không tồn tại, đã bỏ qua)")),
            }
        }
        if !lines.is_empty() {
            println!(
                "exec paths    : {} thư mục cho tool `exec`",
                seen.len()
            );
            for line in lines {
                println!("{line}");
            }
        }
    }
    println!("{}", crate::brain::environment_report(&settings.workdir));
    let probe_url = env::var("HARNESS_CHECK_URL")
        .unwrap_or_else(|_| "https://api.github.com/".to_string());
    println!("## Transport mạng");
    if network {
        println!("- kiểm tra thật tới {probe_url}");
    } else {
        println!("- kiểm tra cục bộ; dùng `harness doctor --network` để gửi request HTTPS thật");
    }
    let reports = http::transport_report(network, &probe_url);
    for line in transport_lines(&reports) {
        println!("{line}");
    }
    // Chỉ coi là "curl hỏng" khi curl thường thất bại. Curl sạch môi trường
    // lỗi trong khi curl thường chạy được chỉ nghĩa là máy cần LD_LIBRARY_PATH,
    // không phải lỗi cần sửa.
    let curl_bad = reports
        .iter()
        .any(|report| report.name == "curl" && !report.available);
    let any_ok = reports.iter().any(|report| report.available);
    if curl_bad || !any_ok {
        println!("- gợi ý: {}", http::repair_hint(true));
        if any_ok {
            println!("- có thể chạy `harness repair` để tự cập nhật bằng transport còn tốt");
        }
    }
    Ok(0)
}

fn transport_lines(reports: &[http::TransportReport]) -> Vec<String> {
    reports
        .iter()
        .map(|report| {
            format!(
                "- {} {}: {}",
                if report.available { "✓" } else { "✗" },
                report.name,
                report.detail
            )
        })
        .collect()
}

fn cmd_repair(args: &[String]) -> Result<u8, String> {
    let mut allow_update = true;
    let mut allow_packages = true;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--no-update" => {
                // Chỉ chẩn đoán: không cài gói, không cập nhật harness.
                allow_update = false;
                allow_packages = false;
                index += 1;
            }
            "--no-packages" => {
                allow_packages = false;
                index += 1;
            }
            "-h" | "--help" => {
                println!(
                    "harness repair [--no-update] [--no-packages]\n\
                     \n\
                     Kiểm tra transport HTTPS thật. Nếu không transport nào chạy được,\n\
                     tự chạy package manager để cài/nâng `openssl` và `curl` (kể cả\n\
                     trường hợp libcurl cần libssl mới hơn), rồi kiểm tra lại.\n\
                     Nếu curl hỏng nhưng còn transport tốt (openssl/curl sạch môi trường),\n\
                     tự chạy `harness update`.\n\
                     --no-update: chỉ chẩn đoán, không sửa gì.\n\
                     --no-packages: không tự cài gói, chỉ cập nhật harness nếu được.\n\
                     Đổi lệnh sửa gói bằng HARNESS_REPAIR_CMD nếu môi trường đặc biệt."
                );
                return Ok(0);
            }
            other => return Err(format!("cờ repair không hỗ trợ: {other}")),
        }
    }
    let probe_url = env::var("HARNESS_CHECK_URL")
        .unwrap_or_else(|_| "https://api.github.com/".to_string());
    println!("Kiểm tra transport tới {probe_url} ...");
    let mut reports = http::transport_report(true, &probe_url);
    for line in transport_lines(&reports) {
        println!("{line}");
    }

    if !reports.iter().any(|report| report.available) && allow_packages {
        println!("Không transport nào gọi được HTTPS; thử sửa gói (openssl/curl) ...");
        match http::repair_packages() {
            Ok(done) => println!("Đã chạy: {done}"),
            Err(err) => eprintln!("Không tự sửa được gói: {err}"),
        }
        // Package manager (nhất là pkg của Termux) dùng TLS riêng, nên vẫn tải
        // được gói dù libcurl hỏng; kiểm tra lại sau khi cài.
        reports = http::transport_report(true, &probe_url);
        println!("Sau khi sửa gói:");
        for line in transport_lines(&reports) {
            println!("{line}");
        }
    }

    let working: Vec<&str> = reports
        .iter()
        .filter(|report| report.available)
        .map(|report| report.name)
        .collect();
    if working.is_empty() {
        eprintln!("Không transport nào gọi được HTTPS.");
        eprintln!("Gợi ý: {}", http::repair_hint(true));
        return Ok(1);
    }
    let curl_bad = reports
        .iter()
        .any(|report| report.name == "curl" && !report.available);
    if !curl_bad {
        println!("Transport ổn ({}). Không cần sửa.", working.join(", "));
        return Ok(0);
    }
    if !allow_update {
        println!(
            "curl lỗi nhưng còn: {}. Chạy `harness update` để lấy bản mới.",
            working.join(", ")
        );
        return Ok(0);
    }
    println!(
        "curl lỗi; đang tự cập nhật qua: {} ...",
        working.join(", ")
    );
    cmd_update(&["--no-start".to_string()])?;
    println!("Đã cập nhật. Chạy lại lệnh vừa dùng để áp dụng bản mới.");
    Ok(0)
}

fn cmd_run(args: &[String]) -> Result<u8, String> {
    let mut config = agent::AgentConfig::from_harness();
    let mut model: Option<String> = None;
    let mut provider: Option<String> = None;
    let mut workdir: Option<PathBuf> = None;
    let mut allow_paid = false;
    let mut prompt: Vec<String> = Vec::new();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--no-stream" => {
                config.stream = false;
                index += 1;
            }
            "--stream" => {
                config.stream = true;
                index += 1;
            }
            "--no-tools" => {
                config.tools = false;
                index += 1;
            }
            "--show-reasoning" => {
                config.show_reasoning = true;
                index += 1;
            }
            "--verbose" | "-v" => {
                config.verbose_tools = true;
                index += 1;
            }
            "--allow-paid" => {
                allow_paid = true;
                index += 1;
            }
            "--yes" | "--full-auto" => {
                config.approval = "full-auto".to_string();
                index += 1;
            }
            "--yolo" => {
                config.approval = "yolo".to_string();
                index += 1;
            }
            "--approval" => {
                let value = take_value(args, &mut index, "--approval")?;
                match value.as_str() {
                    "plan" | "suggest" | "auto-edit" | "full-auto" | "yolo" => {
                        config.approval = value
                    }
                    other => {
                        return Err(format!(
                            "--approval không hợp lệ: {other} (plan, suggest, auto-edit, full-auto, yolo)"
                        ));
                    }
                }
            }
            "--max-steps" => {
                config.max_steps = take_value(args, &mut index, "--max-steps")?
                    .parse()
                    .map_err(|_| "--max-steps phải là số".to_string())?;
                if config.max_steps == 0 {
                    return Err("--max-steps phải > 0".to_string());
                }
            }
            "--model" => {
                model = Some(take_value(args, &mut index, "--model")?);
            }
            "--provider" => {
                provider = Some(take_value(args, &mut index, "--provider")?);
            }
            "--workdir" | "--root" | "-C" | "--dir" | "--cwd" => {
                let flag = args[index].clone();
                workdir = Some(PathBuf::from(take_value(args, &mut index, &flag)?));
            }
            "--agent" => {
                let value = take_value(args, &mut index, "--agent")?;
                match value.as_str() {
                    "build" | "plan" => config.agent = value,
                    other => {
                        return Err(format!("--agent không hợp lệ: {other} (chọn build, plan)"));
                    }
                }
            }
            "-h" | "--help" => {
                println!(
                    "harness-host run [cờ] \"prompt\"\n\
                     \n\
                     Cờ:\n\
                       --no-stream            tắt SSE, nhận JSON một lần\n\
                       --no-tools             không gửi tool schema, không cho bash\n\
                       --model M              ghim model (bỏ fallback)\n\
                       --provider P           ghim provider (bỏ fallback)\n\
                       --max-steps N          giới hạn vòng lặp (mặc định 24)\n\
                       --agent build|plan     build (sửa file) hoặc plan (chỉ đọc, lập kế hoạch)\n\
                       --workdir DIR          workspace cho tool\n\
                       --approval MODE        plan|suggest|auto-edit|full-auto|yolo (mặc định theo config)\n\
                       --yes, --full-auto     cho phép ghi file và chạy shell không hỏi\n\
                       --yolo                 không hỏi bất cứ quyền nào, kể cả mạng (cá nhân)\n\
                       --allow-paid           cho phép model không có nhãn free\n\
                       --show-reasoning       in reasoning của model\n\
                       --verbose              in đầy đủ output tool\n\
                     \n\
                     Biến môi trường: HARNESS_HOME, HARNESS_HEALTH, HARNESS_PROVIDER,\n\
                     HARNESS_MODEL, HARNESS_BASE_URL, HARNESS_ALLOW_PAID=1, HARNESS_SHELL=0, OPENROUTER_API_KEY."
                );
                return Ok(0);
            }
            other if other.starts_with('-') => {
                return Err(format!("cờ run không hỗ trợ: {other}"));
            }
            other => {
                prompt.push(other.to_string());
                index += 1;
            }
        }
    }
    let prompt = prompt.join(" ");
    if prompt.trim().is_empty() {
        return Err("thiếu prompt: harness-host run \"...\"".to_string());
    }

    let mut settings = Settings::from_env()?;
    if let Some(dir) = workdir {
        settings.workdir = dir;
    }
    if let Some(value) = model {
        settings.model = value;
        settings.pinned = true;
    }
    if let Some(value) = provider {
        settings.provider = value;
        settings.pinned = true;
    }
    if allow_paid {
        settings.allow_paid = true;
    }
    settings.ensure_workdir()?;

    let catalog = Catalog::load(None);
    if settings.pinned && catalog.provider(&settings.provider).is_none() {
        let known = catalog
            .providers
            .iter()
            .map(|spec| spec.id.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format!(
            "provider `{}` không có trong catalog ({known})",
            settings.provider
        ));
    }

    let shell_enabled = config.tools && env::var("HARNESS_SHELL").map(|v| v != "0").unwrap_or(true);
    let mut tools =
        tools::ToolRuntime::new(&settings.workdir, shell_enabled).map_err(|err| err.to_string())?;
    if config.agent == "plan" {
        tools.set_approval("plan", None);
        config.approval = "plan".to_string();
    } else {
        tools.set_approval(&config.approval, None);
    }
    let health = HealthStore::new(Some(settings.health_path.clone()));
    let mut router = router::Router::new(&settings, &catalog, health);
    config.apply_model_budget(&settings.provider, &settings.model, &catalog);

    eprintln!(
        "[run] {} · {}/{} · tools={} shell={} stream={} max_steps={} ctx={} out={} · transport={}",
        settings.workdir.display(),
        settings.provider,
        settings.model,
        config.tools,
        shell_enabled,
        config.stream,
        config.max_steps,
        config.context_limit,
        config.max_output_tokens,
        router.transport_name()
    );

    // Ghi session JSONL cho `run` (trước đây chỉ `serve` ghi).
    let session = session::Session::create(&settings.session_home, &settings.workdir, None)
        .map_err(|err| err.to_string())?;
    tools.set_checkpoint(
        settings.session_home.join("checkpoints"),
        session.id.clone(),
    );
    eprintln!("[run] session: {}", session.id);

    let stdout = io::stdout();
    let mut out = stdout.lock();
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let mut printed = false;
    let outcome = agent::run_session(&mut router, &mut tools, &session, &prompt, &config, &cancel, &mut |_kind, chunk| {
        printed = true;
        let _ = out.write_all(chunk.as_bytes());
        let _ = out.flush();
    });
    let _ = out.flush();
    drop(out);
    if printed {
        eprintln!();
    }

    eprintln!(
        "\n[run] {} · {} bước · {} request · {} tool · {}/{}",
        outcome.outcome,
        outcome.steps,
        outcome.requests,
        outcome.tool_calls,
        if outcome.provider.is_empty() { &settings.provider } else { &outcome.provider },
        if outcome.model.is_empty() { &settings.model } else { &outcome.model }
    );
    if let Some(verification) = outcome.verification.as_ref() {
        if let Some(evidence) = verification.get("evidence") {
            let changed = evidence
                .get("changed_files")
                .and_then(Json::as_arr)
                .map(|files| files.len())
                .unwrap_or(0);
            let state = match outcome.verified {
                Some(true) => "có bằng chứng kiểm chứng",
                Some(false) => "chưa đủ bằng chứng",
                None => "không có thay đổi cần kiểm chứng",
            };
            eprintln!("[verify] {state} • {changed} file đã sửa");
        }
    }
    if outcome.outcome == "max_steps" || outcome.outcome == "aborted" || outcome.outcome == "failed" || outcome.outcome == "verify" {
        if let Some(err) = &outcome.error { eprintln!("[run] {err}"); }
        return Ok(1);
    }
    Ok(0)
}

fn cmd_update(args: &[String]) -> Result<u8, String> {
    let mut version: Option<String> = None;
    let mut no_start = true;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--version" => {
                version = Some(take_value(args, &mut index, "--version")?);
            }
            "--start" => {
                no_start = false;
                index += 1;
            }
            "--no-start" => {
                no_start = true;
                index += 1;
            }
            "-h" | "--help" => {
                println!(
                    "harness update [--version vX.Y.Z] [--start|--no-start]\n\
                     \n\
                     Tải bản mới nhất (hoặc bản chỉ định) từ GitHub Releases và cài đè binary hiện tại.\n\
                     Mặc định: --no-start. Đặt HARNESS_INSTALL_DIR để đổi thư mục cài."
                );
                return Ok(0);
            }
            other => return Err(format!("cờ update không hỗ trợ: {other}")),
        }
    }

    let install_script = "https://raw.githubusercontent.com/manhduonghn/free-agent-harness/main/install.sh";
    let current = std::env::current_exe().map_err(|e| format!("không xác định được binary hiện tại: {e}"))?;
    // Ưu tiên HARNESS_INSTALL_DIR (giống install.sh); nếu không có thì cài cạnh binary.
    let install_dir = match std::env::var("HARNESS_INSTALL_DIR") {
        Ok(dir) if !dir.trim().is_empty() => PathBuf::from(dir),
        _ => current
            .parent()
            .map(PathBuf::from)
            .ok_or_else(|| "không xác định được thư mục cài đặt".to_string())?,
    };

    // Tải install.sh bằng transport của harness (curl → openssl → tcp) để update
    // vẫn chạy được khi `curl` của máy hỏng, ví dụ Termux lệch libcurl/libssl.
    let (transport, transport_name) = http::detect();
    let request = http::Request::new("GET", install_script)
        .header(
            "User-Agent",
            &format!("free-agent-harness/{}", env!("CARGO_PKG_VERSION")),
        )
        .timeout(std::time::Duration::from_secs(60));
    let script_text = match transport.execute(&request) {
        Ok(mut response) if (200..300).contains(&response.status) => {
            let bytes = response.read_all_capped(1_000_000)?;
            String::from_utf8(bytes).map_err(|_| "install.sh không phải UTF-8".to_string())?
        }
        Ok(response) => {
            return Err(format!(
                "tải install.sh thất bại: HTTP {} (transport {transport_name})",
                response.status
            ))
        }
        Err(message) => {
            return Err(format!(
                "tải install.sh thất bại qua {transport_name}: {message}\nGợi ý: {}",
                http::repair_hint(true)
            ))
        }
    };

    let tmp = std::env::temp_dir().join(format!("harness-install-{}.sh", std::process::id()));
    std::fs::write(&tmp, script_text)
        .map_err(|e| format!("không ghi được install.sh tạm: {e}"))?;

    let mut command = std::process::Command::new("bash");
    command.arg(&tmp).arg("--dir").arg(install_dir);
    if no_start {
        command.arg("--no-start");
    } else {
        command.arg("--start");
    }
    if let Some(v) = version.as_ref() {
        command.arg("--version").arg(v);
    }
    let status = command
        .status()
        .map_err(|e| format!("không chạy được bash để update: {e}"));
    let _ = std::fs::remove_file(&tmp);
    let status = status?;

    if status.success() {
        Ok(0)
    } else {
        Err(format!("update thất bại (exit code {:?})", status.code()))
    }
}

fn take_value(args: &[String], index: &mut usize, flag: &str) -> Result<String, String> {
    if *index + 1 >= args.len() {
        return Err(format!("thiếu giá trị cho {flag}"));
    }
    *index += 2;
    Ok(args[*index - 1].clone())
}
fn cmd_core(args: &[String]) -> Result<u8, String> {
    let mut json_output = false;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--json" => {
                json_output = true;
                index += 1;
            }
            "-h" | "--help" => {
                println!(
                    "harness core [--json]\n\
                     \n\
                     Tự kiểm tra compute core Rust (cosine top-k + softmax) tích hợp trong binary."
                );
                return Ok(0);
            }
            other => return Err(format!("cờ core không hỗ trợ: {other}")),
        }
    }
    let core = NativeCore::new();
    match core.self_test() {
        Ok(lines) => {
            if json_output {
                let payload = Json::Obj(BTreeMap::from([
                    ("ok".to_string(), Json::Bool(true)),
                    ("engine".to_string(), Json::Str("rust-native".to_string())),
                    ("abi_version".to_string(), Json::Num(core.version() as f64)),
                    (
                        "checks".to_string(),
                        Json::Arr(lines.iter().cloned().map(Json::Str).collect()),
                    ),
                ]));
                println!("{}", json::stringify(&payload));
            } else {
                println!("[core] rust-native (in-process)");
                for line in &lines {
                    println!("  {line}");
                }
                println!("[core] OK");
            }
            Ok(0)
        }
        Err(error) => {
            if json_output {
                let payload = Json::Obj(BTreeMap::from([
                    ("ok".to_string(), Json::Bool(false)),
                    ("engine".to_string(), Json::Str("rust-native".to_string())),
                    ("error".to_string(), Json::Str(error.clone())),
                ]));
                println!("{}", json::stringify(&payload));
            } else {
                eprintln!("[core] lỗi: {error}");
            }
            Ok(1)
        }
    }
}


fn random_secret() -> String {
    let mut bytes = [0u8; 16];
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        use std::io::Read;
        if f.read_exact(&mut bytes).is_ok() {
            return bytes.iter().map(|b| format!("{b:02x}")).collect();
        }
    }
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("{t:x}{:x}", std::process::id())
}
fn print_help() {
    println!(
        "harness {} — Free Agent Harness (binary)\n\
         \n\
         Dùng nhanh:\n\
           harness                          mở app/web UI (mặc định 127.0.0.1:8787)\n\
           harness --web                    mở web UI\n\
           harness --web:8888               mở web UI ở cổng 8888\n\
           harness --web:8888 mypass        mở web UI ở cổng 8888, mật khẩu cố định\n\
           harness --web:8888:mypass        (cách viết gọn tương đương)\n\
         \n\
         Lệnh:\n\
           harness serve|web [cờ]           mở web UI / API server\n\
           harness run \"prompt\" [cờ]      chạy agent (CLI)\n\
           harness models                   liệt kê provider/model free\n\
           harness health [--json] [--reset]\n\
           harness memory [từ khoá] [cờ]     xem/tìm/ghi/xoá trí nhớ L1–L3\n\
           harness doctor [-C DIR]          kiểm tra workspace + toolchain (+ --network)\n\
           harness replay [ID] [cờ]         dựng lại hội thoại từ event log JSONL\n\
           harness rollback --session ID   khôi phục file từ checkpoint write/edit\n\
           harness repair [--no-update]     chẩn đoán + tự sửa curl/openssl, tự update\n\
           harness update [--version vX]    cập nhật binary từ GitHub Releases\n\
           harness core [--json]             tự kiểm tra compute core (Rust)\n\
         \n\
         Cờ serve/web:\n\
           -C, --workdir DIR   workspace mặc định\n\
           --host H            host bind (mặc định 127.0.0.1)\n\
           --port P            cổng (mặc định 8787)\n\
           --secret S          mật khẩu cố định (mặc định: tự sinh)\n\
           --no-auth           tắt xác thực (chỉ nên dùng local)\n\
           --root DIR          chỉ cho tạo phiên trong DIR\n\
         \n\
         Biến môi trường: HARNESS_HOME, HARNESS_HEALTH, HARNESS_PROVIDER,\n\
         HARNESS_MODEL, HARNESS_BASE_URL, HARNESS_ALLOW_PAID=1, HARNESS_SHELL=0,\n\
         HARNESS_HTTP=auto|tcp|curl|openssl, HARNESS_CURL, HARNESS_OPENSSL,\n\
         HARNESS_CAFILE, HARNESS_SERVE_SECRET, OPENROUTER_API_KEY.",
        env!("CARGO_PKG_VERSION")
    );
}
