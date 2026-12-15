//! Vòng lặp agent: model → tool → model → ... → trả lời.
//!
//! Bản Rust bám `harness/agent.py`: in delta ra stdout khi stream, gọi tool,
//! gửi kết quả lại dưới dạng `role=tool`, dừng khi model trả lời không có
//! tool_calls hoặc hết `max_steps`. Context được cắt bớt thô theo số ký tự.

use std::collections::BTreeMap;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use crate::json::{self, Json};
use crate::memory::{MemoryConfig, MemoryStore};
use crate::provider::{DeltaKind, Usage};
use crate::router::Router;
use crate::session::{self, Session};
use crate::tools::ToolRuntime;
use crate::verify::{ExecutionVerifier, VerificationIssue, VerifyConfig};

#[derive(Debug, Clone)]
pub struct AgentConfig {
    pub max_steps: usize,
    /// 0 = không giới hạn.
    pub max_wall_time_s: u64,
    /// 0 = không giới hạn.
    pub max_requests_per_turn: u64,
    /// 0 = không giới hạn.
    pub max_tokens_per_turn: u64,
    pub stream: bool,
    pub tools: bool,
    pub show_reasoning: bool,
    pub verbose_tools: bool,
    pub max_tool_chars: usize,
    pub approval: String,
    /// build (được sửa) hoặc plan (chỉ đọc).
    pub agent: String,
    /// Execution Verification Engine.
    pub verify: VerifyConfig,
    /// Trí nhớ nhiều tầng L1–L3.
    pub memory: MemoryConfig,
    /// Ngân sách context theo model/token estimator.
    pub context_limit: usize,
    pub max_output_tokens: usize,
    pub safety_margin: f64,
    pub compact_at: f64,
    pub keep_recent_messages: usize,
    pub chars_per_token: f64,
    /// `[secrets].mode`: redact (mặc định) hoặc fail.
    pub secrets_mode: String,
    /// `[agent].max_parallel_tools`: số subagent `task` chạy song song tối đa.
    pub max_parallel_tools: usize,
    /// `[tools.task].max_depth`: độ sâu subagent tối đa.
    pub task_max_depth: usize,
    /// `[tools.task].max_steps`: trần số bước cho mỗi subagent.
    pub task_max_steps: usize,
    /// Độ sâu hiện tại của subagent (0 = agent gốc), không đọc từ config.
    pub depth: usize,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            max_steps: 24,
            max_wall_time_s: 0,
            max_requests_per_turn: 0,
            max_tokens_per_turn: 0,
            stream: true,
            tools: true,
            show_reasoning: false,
            verbose_tools: false,
            max_tool_chars: 24_000,
            approval: "suggest".to_string(),
            agent: "build".to_string(),
            verify: VerifyConfig::default(),
            memory: MemoryConfig::default(),
            context_limit: 131_072,
            max_output_tokens: 8_192,
            safety_margin: 0.05,
            compact_at: 0.75,
            keep_recent_messages: 8,
            chars_per_token: 3.5,
            secrets_mode: "redact".to_string(),
            max_parallel_tools: 1,
            task_max_depth: 1,
            task_max_steps: 15,
            depth: 0,
        }
    }
}

impl AgentConfig {
    /// Nạp `[agent]`/`[context]`/`[verify]`/`[memory]` từ `config/harness.toml`.
    pub fn from_harness() -> Self {
        let mut config = Self::default();
        let table = crate::config::load_harness_table();
        config.max_steps =
            crate::toml_lite::get_i64(&table, "agent.max_steps", 24).clamp(1, 500) as usize;
        config.max_wall_time_s =
            crate::toml_lite::get_i64(&table, "agent.max_wall_time_s", 0).clamp(0, 86_400) as u64;
        config.max_requests_per_turn =
            crate::toml_lite::get_i64(&table, "agent.max_requests_per_turn", 0).clamp(0, 10_000)
                as u64;
        config.max_tokens_per_turn =
            crate::toml_lite::get_i64(&table, "agent.max_tokens_per_turn", 0).clamp(0, 100_000_000)
                as u64;
        config.stream = crate::toml_lite::get_bool(&table, "agent.stream", true);
        config.max_tool_chars =
            crate::toml_lite::get_i64(&table, "context.max_tool_output_bytes", 24_000)
                .clamp(1_000, 2_000_000) as usize;
        config.compact_at = crate::toml_lite::get_f64(&table, "context.compact_at", 0.75).clamp(0.5, 0.95);
        config.keep_recent_messages =
            crate::toml_lite::get_i64(&table, "context.keep_recent_messages", 8).clamp(1, 200) as usize;
        config.chars_per_token =
            crate::toml_lite::get_f64(&table, "context.estimate_chars_per_token", 3.5).max(1.0);
        config.safety_margin =
            crate::toml_lite::get_f64(&table, "context.safety_margin", 0.05).clamp(0.0, 0.5);
        config.verify = VerifyConfig::load();
        config.memory = MemoryConfig::load();
        // Trước đây key này bị bỏ qua nên CLI/serve luôn chạy full-auto dù
        // config ghi `suggest`. Chỉ nhận giá trị hợp lệ.
        let mode = crate::toml_lite::get_str(&table, "permissions.mode", "suggest");
        config.approval = match mode.as_str() {
            "plan" | "suggest" | "auto-edit" | "full-auto" | "yolo" => mode,
            _ => "suggest".to_string(),
        };
        let secrets_mode = crate::toml_lite::get_str(&table, "secrets.mode", "redact");
        config.secrets_mode = match secrets_mode.as_str() {
            "fail" => "fail".to_string(),
            _ => "redact".to_string(),
        };
        config.max_parallel_tools =
            crate::toml_lite::get_i64(&table, "agent.max_parallel_tools", 1).clamp(1, 16) as usize;
        config.task_max_depth =
            crate::toml_lite::get_i64(&table, "tools.task.max_depth", 1).clamp(0, 8) as usize;
        config.task_max_steps =
            crate::toml_lite::get_i64(&table, "tools.task.max_steps", 15).clamp(1, 200) as usize;
        config.verbose_tools =
            crate::toml_lite::get_str(&table, "logging.level", "info").eq_ignore_ascii_case("debug");
        config
    }

    pub fn apply_model_budget(&mut self, provider: &str, model: &str, catalog: &crate::config::Catalog) {
        if let Some(spec) = catalog.provider(provider).and_then(|p| p.models.iter().find(|m| m.id == model)) {
            self.context_limit = spec.context.max(4096);
            self.max_output_tokens = spec.max_output.clamp(256, self.context_limit.saturating_sub(256).max(256));
        }
        // cũng tôn trọng env/override mềm qua defaults nếu có
        if let Some(raw) = catalog.defaults.get("max_output") {
            if let Ok(n) = raw.parse::<usize>() { self.max_output_tokens = n.max(256); }
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct AgentOutcome {
    pub text: String,
    pub steps: usize,
    pub requests: usize,
    pub tool_calls: usize,
    pub provider: String,
    pub model: String,
    pub stopped: String,
    pub usage: Usage,
    pub latency_s: f64,
    /// `Some(true)` khi có bằng chứng, `Some(false)` khi còn thiếu, `None` khi
    /// lượt không sửa file nào (hoặc engine bị tắt).
    pub verified: Option<bool>,
    pub verification: Option<Json>,
}

pub fn run(
    router: &mut Router,
    tools: &mut ToolRuntime,
    prompt: &str,
    config: &AgentConfig,
    out: &mut dyn Write,
) -> Result<AgentOutcome, String> {
    let env_note = format!(
        "- workspace: {}\n- host: Rust (free-agent-harness {})\n- shell: sh",
        tools.root_display(),
        env!("CARGO_PKG_VERSION")
    );
    let memory = MemoryStore::open(&config.memory);
    let _ = memory.prune_default();
    let system = with_memory(
        crate::brain::build_system_prompt(&tools.root, &config.agent, &env_note, None),
        &memory,
        prompt,
        &tools.root_display(),
        "",
    );
    let mut messages = vec![
        object(vec![
            ("role", Json::Str("system".to_string())),
            ("content", Json::Str(system)),
        ]),
        object(vec![
            ("role", Json::Str("user".to_string())),
            ("content", Json::Str(prompt.to_string())),
        ]),
    ];
    let tool_specs = if config.tools {
        Some(tools.specs_for())
    } else {
        None
    };

    let mut outcome = AgentOutcome {
        stopped: "max_steps".to_string(),
        ..AgentOutcome::default()
    };
    let mut verifier = ExecutionVerifier::new(&tools.root, &config.verify, &config.agent);
    verifier.begin_turn(prompt);
    let started = Instant::now();

    for step in 1..=config.max_steps {
        if config.max_wall_time_s > 0 && started.elapsed().as_secs() >= config.max_wall_time_s {
            outcome.stopped = "max_wall_time".to_string();
            break;
        }
        if config.max_requests_per_turn > 0
            && outcome.requests as u64 >= config.max_requests_per_turn
        {
            outcome.stopped = "max_requests".to_string();
            break;
        }
        verifier.begin_step(step);
        if trim_context(&mut messages, config) > 0 {
            let _ = memory.remember_working_summary(&tools.root_display(), "");
        }
        outcome.steps = step;
        let mut streamed = false;
        let result = {
            let out = &mut *out;
            if config.secrets_mode == "fail" && messages.iter().any(contains_secret) {
                return Err(
                    "phát hiện secret trong prompt/lịch sử; [secrets].mode = \"fail\" nên không gửi provider"
                        .to_string(),
                );
            }
            let provider_messages = redact_messages(&messages);
            router.chat(
                &provider_messages,
                tool_specs.as_ref(),
                config.stream,
                &mut |kind, chunk| match kind {
                    DeltaKind::Content => {
                        streamed = true;
                        let _ = out.write_all(chunk.as_bytes());
                        let _ = out.flush();
                    }
                    DeltaKind::Reasoning => {
                        if config.show_reasoning {
                            let _ = out.write_all(format!("\u{1b}[2m{chunk}\u{1b}[0m").as_bytes());
                            let _ = out.flush();
                        }
                    }
                },
            )
        };
        let choice = result.map_err(|err| err.to_string())?;
        outcome.requests += 1;
        outcome.provider = choice.provider.clone();
        outcome.model = if choice.reply.model.is_empty() {
            choice.model.clone()
        } else {
            choice.reply.model.clone()
        };
        outcome.latency_s = choice.latency_s;
        outcome.usage.input_tokens += choice.reply.usage.input_tokens;
        outcome.usage.output_tokens += choice.reply.usage.output_tokens;
        outcome.usage.reasoning_tokens += choice.reply.usage.reasoning_tokens;
        outcome.usage.requests += choice.reply.usage.requests;

        let reply = choice.reply;
        let empty_tool_calls = reply.tool_calls.is_empty();
        outcome.text = reply.content.clone().unwrap_or_default();

        messages.push(assistant_message(&reply));
        if empty_tool_calls {
            if streamed {
                let _ = writeln!(out);
            }
            if let Some(auto) = maybe_auto_verify(&mut verifier, tools, config) {
                let mark = if auto.ok { "✓" } else { "✗" };
                eprintln!("  {mark} tự kiểm chứng: {}", auto.command);
                for issue in &auto.issues {
                    eprintln!("  [verify] {}", issue.message);
                }
            }
            let decision = verifier.finalize(&outcome.text, step);
            let _ = verifier.take_events();
            if !decision.blocks.is_empty() && verifier.register_repair() {
                messages.push(object(vec![
                    ("role", Json::Str("user".to_string())),
                    ("content", Json::Str(decision.directive)),
                ]));
                continue;
            }
            let mut final_text = outcome.text.clone();
            if decision.verified == Some(false) {
                let note = unverified_note(&decision);
                final_text = format!("{}\n\n{}", final_text.trim_end(), note)
                    .trim()
                    .to_string();
                if streamed {
                    let _ = writeln!(out);
                    let _ = writeln!(out, "{note}");
                    let _ = out.flush();
                }
            }
            outcome.text = final_text;
            outcome.verified = decision.verified;
            outcome.verification = Some(decision.as_event());
            outcome.stopped = "answered".to_string();
            return Ok(outcome);
        }

        for call in &reply.tool_calls {
            outcome.tool_calls += 1;
            let (args, parse_error) = parse_tool_arguments(&call.arguments);
            let result = match &parse_error {
                Some(error) => crate::tools::ToolResult::error(error.clone()),
                None => tools.execute(&call.name, &args),
            };
            if parse_error.is_none() {
                let changes = take_workspace_changes(&call.name, tools);
                for issue in verifier.observe_fs_changes(&changes) {
                    eprintln!("  [verify] {}", issue.message);
                }
            }
            for issue in verifier.observe_tool(&call.name, &args, &result) {
                eprintln!("  [verify] {}", issue.message);
            }
            let _ = verifier.take_events();
            let _ = writeln!(
                out,
                "[tool] {} {} → {} ({}ms)",
                call.name,
                summarize_args(&args),
                if result.ok { "ok" } else { "lỗi" },
                result.duration_ms
            );
            if config.verbose_tools || !result.ok {
                for line in result.output.lines().take(12) {
                    let _ = writeln!(out, "  {line}");
                }
            }
            let content = session::wrap_tool_output(
                &call.name,
                &clamp_chars(&result.content(), config.max_tool_chars),
            );
            messages.push(object(vec![
                ("role", Json::Str("tool".to_string())),
                ("tool_call_id", Json::Str(call.id.clone())),
                ("name", Json::Str(call.name.clone())),
                ("content", Json::Str(content)),
            ]));
        }

        for issue in verifier.end_step() {
            eprintln!("  [verify] {}", issue.message);
        }
        let _ = verifier.take_events();
        if let Some(message) = verifier.take_stop() {
            eprintln!("[verify] {message}");
            outcome.stopped = "verify".to_string();
            return Ok(outcome);
        }
        let directive = verifier.take_directive();
        if !directive.is_empty() {
            messages.push(object(vec![
                ("role", Json::Str("user".to_string())),
                ("content", Json::Str(directive)),
            ]));
        }
    }

    Ok(outcome)
}

/// Một lượt chạy cho `serve`: ghi event vào session JSONL, không in stdout,
/// dừng khi `cancel` được bật. Trả outcome để HTTP layer phát `session.updated`.
#[derive(Debug, Clone, Default)]
pub struct TurnOutcome {
    /// succeeded | cancelled | max_steps | failed
    pub outcome: String,
    pub steps: usize,
    pub requests: usize,
    pub tool_calls: usize,
    pub provider: String,
    pub model: String,
    pub error: Option<String>,
    pub verified: Option<bool>,
    pub verification: Option<Json>,
}

pub fn run_session(
    router: &mut Router,
    tools: &mut ToolRuntime,
    session: &Session,
    prompt: &str,
    config: &AgentConfig,
    cancel: &AtomicBool,
    on_delta: &mut dyn FnMut(DeltaKind, &str),
) -> TurnOutcome {
    run_session_with_content(router, tools, session, prompt, None, config, cancel, on_delta)
}

pub fn run_session_with_content(
    router: &mut Router,
    tools: &mut ToolRuntime,
    session: &Session,
    prompt: &str,
    prompt_content: Option<Json>,
    config: &AgentConfig,
    cancel: &AtomicBool,
    on_delta: &mut dyn FnMut(DeltaKind, &str),
) -> TurnOutcome {
    let mut result = TurnOutcome::default();
    let prompt = prompt.trim();
    if prompt.is_empty() && prompt_content.is_none() {
        result.outcome = "failed".to_string();
        result.error = Some("prompt rỗng".to_string());
        return result;
    }
    let mut user_data = BTreeMap::new();
    user_data.insert("text".to_string(), Json::Str(prompt.to_string()));
    if let Some(content) = &prompt_content {
        user_data.insert("content".to_string(), content.clone());
    }
    if let Err(err) = session.append("user.message", Json::Obj(user_data.clone())) {
        result.outcome = "failed".to_string();
        result.error = Some(err);
        return result;
    }

    let mut verifier = ExecutionVerifier::new(&tools.root, &config.verify, &config.agent);
    verifier.begin_turn(prompt);
    verifier.restore_from_events(&session.events());

    let memory = MemoryStore::open(&config.memory);
    let _ = memory.sync_session(session);
    let _ = memory.prune_default();

    let tool_specs = if config.tools {
        Some(tools.specs_for())
    } else {
        None
    };
    let env_note = format!(
        "- workspace: {}\n- host: Rust (free-agent-harness {})\n- shell: sh",
        tools.root_display(),
        env!("CARGO_PKG_VERSION")
    );
    let mut messages = vec![object(vec![
        ("role", Json::Str("system".to_string())),
        (
            "content",
            Json::Str(with_memory(
                crate::brain::build_system_prompt(
                    &tools.root,
                    &config.agent,
                    &env_note,
                    Some(session),
                ),
                &memory,
                prompt,
                &tools.root_display(),
                &session.id,
            )),
        ),
    ])];
    messages.extend(session.messages());
    // Đảm bảo lượt hiện tại mang content multimodal (kể cả khi session cũ chưa hỗ trợ).
    if let Some(content) = prompt_content {
        if let Some(last) = messages.last_mut() {
            if last.get("role").and_then(Json::as_str) == Some("user") {
                if let Some(map) = last.as_obj().cloned() {
                    let mut map = map;
                    map.insert("content".to_string(), content);
                    *last = Json::Obj(map);
                }
            }
        }
    }

    let started = Instant::now();
    let mut empty_replies = 0usize;
    for step in 1..=config.max_steps {
        if cancel.load(Ordering::Relaxed) {
            return abort_session(session, result, "cancelled", "người dùng đã dừng lượt");
        }
        if config.max_wall_time_s > 0 && started.elapsed().as_secs() >= config.max_wall_time_s {
            return abort_session(
                session,
                result,
                "max_wall_time",
                "chạm giới hạn thời gian của lượt",
            );
        }
        if config.max_requests_per_turn > 0
            && result.requests as u64 >= config.max_requests_per_turn
        {
            return abort_session(
                session,
                result,
                "max_requests",
                "chạm giới hạn số request của lượt",
            );
        }
        verifier.begin_step(step);
        let _ = memory.sync_session(session);
        messages[0] = object(vec![
            ("role", Json::Str("system".to_string())),
            (
                "content",
                Json::Str(with_memory(
                    crate::brain::build_system_prompt(
                        &tools.root,
                        &config.agent,
                        &env_note,
                        Some(session),
                    ),
                    &memory,
                    prompt,
                    &tools.root_display(),
                    &session.id,
                )),
            ),
        ]);
        if trim_context(&mut messages, config) > 0 {
            let _ = memory.remember_working_summary(&tools.root_display(), &session.id);
        }
        result.steps = step;
        if config.secrets_mode == "fail" && messages.iter().any(contains_secret) {
            return abort_session(
                session,
                result,
                "secret",
                "phát hiện secret trong prompt/lịch sử; [secrets].mode = \"fail\" nên không gửi provider",
            );
        }
        let provider_messages = redact_messages(&messages);
        let choice = match router.chat(
            &provider_messages,
            tool_specs.as_ref(),
            config.stream,
            &mut |kind, chunk| {
                if !chunk.is_empty() {
                    let kind_name = match kind {
                        DeltaKind::Content => "content",
                        DeltaKind::Reasoning => "reasoning",
                    };
                    let _ = session.append_delta(kind_name, chunk);
                }
                on_delta(kind, chunk);
            },
        ) {
            Ok(choice) => choice,
            Err(err) => {
                let message = err.to_string();
                let _ = session.append(
                    "error",
                    session::object(vec![
                        ("message", Json::Str(message.clone())),
                        ("phase", Json::Str("provider".to_string())),
                    ]),
                );
                result.outcome = "failed".to_string();
                result.error = Some(message.clone());
                let _ = session.append(
                    "turn.aborted",
                    session::object(vec![
                        ("reason", Json::Str("error".to_string())),
                        ("message", Json::Str(message)),
                    ]),
                );
                return result;
            }
        };
        result.requests += 1;
        result.provider = choice.provider.clone();
        result.model = choice.model.clone();
        let reply = choice.reply;

        let _ = session.append(
            "assistant.message",
            session::object(vec![("message", assistant_message(&reply))]),
        );
        if let Some(reasoning) = &reply.reasoning {
            if !reasoning.trim().is_empty() {
                let _ = session.append(
                    "assistant.reasoning",
                    session::object(vec![("text", Json::Str(reasoning.clone()))]),
                );
            }
        }
        let _ = session.append(
            "usage",
            session::object(vec![
                ("input_tokens", Json::Num(reply.usage.input_tokens as f64)),
                ("output_tokens", Json::Num(reply.usage.output_tokens as f64)),
                (
                    "reasoning_tokens",
                    Json::Num(reply.usage.reasoning_tokens as f64),
                ),
                ("requests", Json::Num(reply.usage.requests.max(1) as f64)),
                ("provider", Json::Str(choice.provider.clone())),
                ("model", Json::Str(choice.model.clone())),
            ]),
        );

        messages.push(assistant_message(&reply));
        if reply.tool_calls.is_empty() {
            let answer = reply.content.clone().unwrap_or_default();
            if answer.trim().is_empty() {
                // Provider đôi khi trả về message rỗng (không tool call, không
                // nội dung). Không được coi là hoàn thành: thử lại vài lần rồi
                // báo lỗi rõ ràng thay vì kết thúc "succeeded" mà không có kết quả.
                empty_replies += 1;
                let max_empty_replies = 6usize;
                let message = format!(
                    "provider trả về phản hồi rỗng (không nội dung, không tool call), lần {empty_replies}/{max_empty_replies}"
                );
                let _ = session.append(
                    "error",
                    session::object(vec![
                        ("message", Json::Str(message.clone())),
                        ("phase", Json::Str("provider".to_string())),
                    ]),
                );
                if empty_replies < max_empty_replies {
                    messages.push(object(vec![
                        ("role", Json::Str("user".to_string())),
                        (
                            "content",
                            Json::Str(
                                "Phản hồi trước bị rỗng (có thể do model/provider lỗi tạm thời). Hãy tiếp tục công việc ngay: gọi tool nếu cần, hoặc trả lời cuối cùng bằng văn bản rõ ràng (kèm kết quả và phần chưa kiểm chứng). Không được trả về phản hồi rỗng."
                                    .to_string(),
                            ),
                        ),
                    ]));
                    continue;
                }
                return abort_session(session, result, "empty_reply", &message);
            }
            empty_replies = 0;
            if let Some(auto) = maybe_auto_verify(&mut verifier, tools, config) {
                let _ = session.append(
                    "verify.auto_test",
                    session::object(vec![
                        ("command", Json::Str(auto.command.clone())),
                        ("ok", Json::Bool(auto.ok)),
                        (
                            "exit_code",
                            auto.exit_code
                                .map(|code| Json::Num(code as f64))
                                .unwrap_or(Json::Null),
                        ),
                        ("output", Json::Str(clip_chars(&auto.output, 1_200))),
                    ]),
                );
                append_issues(session, &auto.issues);
            }
            let decision = verifier.finalize(&answer, step);
            append_verify_events(session, &mut verifier);
            let _ = session.append("verify.checked", decision.as_event());
            append_issues(session, &decision.warnings);
            if !decision.blocks.is_empty() && verifier.register_repair() {
                let _ = session.append(
                    "verify.directive",
                    session::object(vec![
                        ("text", Json::Str(decision.directive.clone())),
                        ("kind", Json::Str("repair".to_string())),
                    ]),
                );
                messages.push(object(vec![
                    ("role", Json::Str("user".to_string())),
                    ("content", Json::Str(decision.directive.clone())),
                ]));
                continue;
            }
            result.verified = decision.verified;
            result.verification = Some(decision.as_event());
            if !decision.can_complete() {
                // Hết lượt sửa mà vẫn còn vấn đề chặn: không được báo
                // "succeeded". UI/CLI phải thấy outcome `verify` và biết lượt
                // này chưa thể kết thúc, thay vì tưởng agent đã hoàn thành.
                let codes = decision
                    .blocks
                    .iter()
                    .map(|issue| issue.code.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                let message = format!(
                    "chưa thể kết thúc: còn {} vấn đề chặn ({codes})",
                    decision.blocks.len()
                );
                return abort_session(session, result, "verify", &message);
            }
            result.outcome = "succeeded".to_string();
            let _ = session.append("verify.completed", decision.as_event());
            let _ = session.append(
                "turn.done",
                session::object(vec![
                    ("steps", Json::Num(step as f64)),
                    ("requests", Json::Num(result.requests as f64)),
                    ("verified", option_bool_json(decision.verified)),
                    ("can_complete", Json::Bool(decision.can_complete())),
                ]),
            );
            return result;
        }

        for call in &reply.tool_calls {
            if cancel.load(Ordering::Relaxed) {
                return abort_session(session, result, "cancelled", "người dùng đã dừng lượt");
            }
            result.tool_calls += 1;
            let _ = session.append(
                "tool.call",
                session::object(vec![
                    ("id", Json::Str(call.id.clone())),
                    ("name", Json::Str(call.name.clone())),
                    ("arguments", Json::Str(call.arguments.clone())),
                ]),
            );
            let (args, parse_error) = parse_tool_arguments(&call.arguments);
            let (tool_result, content) = match &parse_error {
                Some(error) => (
                    crate::tools::ToolResult::error(error.clone()),
                    error.clone(),
                ),
                None => {
                    let output = if call.name == "task" {
                        if tools.tool_enabled("task") {
                            run_task_tool(
                                &args,
                                config,
                                &result.provider,
                                &result.model,
                                &tools.root,
                                cancel,
                            )
                        } else {
                            crate::tools::ToolResult::error(
                                "tool `task` bị tắt trong config ([tools.task].enabled = false)",
                            )
                        }
                    } else {
                        tools.execute(&call.name, &args)
                    };
                    let content = session::wrap_tool_output(
                        &call.name,
                        &clamp_chars(&output.content(), config.max_tool_chars),
                    );
                    (output, content)
                }
            };
            let mut data = vec![
                ("id", Json::Str(call.id.clone())),
                ("name", Json::Str(call.name.clone())),
                ("ok", Json::Bool(tool_result.ok)),
                ("output", Json::Str(tool_result.content())),
                ("duration_ms", Json::Num(tool_result.duration_ms as f64)),
                (
                    "exit_code",
                    tool_result
                        .exit_code
                        .map(|code| Json::Num(code as f64))
                        .unwrap_or(Json::Null),
                ),
            ];
            if !tool_result.ok {
                data.push(("error", Json::Str(tool_result.output.clone())));
            }
            let _ = session.append("tool.result", session::object(data));
            let changes = if parse_error.is_none() {
                take_workspace_changes(&call.name, tools)
            } else {
                Vec::new()
            };
            append_issues(session, &verifier.observe_fs_changes(&changes));
            append_issues(
                session,
                &verifier.observe_tool(&call.name, &args, &tool_result),
            );
            append_verify_events(session, &mut verifier);
            messages.push(object(vec![
                ("role", Json::Str("tool".to_string())),
                ("tool_call_id", Json::Str(call.id.clone())),
                ("name", Json::Str(call.name.clone())),
                ("content", Json::Str(content)),
            ]));
        }

        let step_issues = verifier.end_step();
        append_issues(session, &step_issues);
        append_verify_events(session, &mut verifier);
        if let Some(message) = verifier.take_stop() {
            return abort_session(session, result, "verify", &message);
        }
        let directive = verifier.take_directive();
        if !directive.is_empty() {
            let _ = session.append(
                "verify.directive",
                session::object(vec![
                    ("text", Json::Str(directive.clone())),
                    ("kind", Json::Str("guard".to_string())),
                ]),
            );
            messages.push(object(vec![
                ("role", Json::Str("user".to_string())),
                ("content", Json::Str(directive)),
            ]));
        }
    }

    abort_session(
        session,
        result,
        "max_steps",
        "chạm giới hạn số bước của phiên",
    )
}

fn abort_session(
    session: &Session,
    mut result: TurnOutcome,
    reason: &str,
    message: &str,
) -> TurnOutcome {
    let _ = session.append(
        "turn.aborted",
        session::object(vec![
            ("reason", Json::Str(reason.to_string())),
            ("message", Json::Str(message.to_string())),
        ]),
    );
    result.outcome = match reason {
        "cancelled" | "max_steps" | "max_wall_time" | "max_requests" => "aborted".to_string(),
        "verify" => "verify".to_string(),
        _ => "failed".to_string(),
    };
    result.error = Some(message.to_string());
    result
}

struct AutoTest {
    command: String,
    ok: bool,
    exit_code: Option<i32>,
    output: String,
    issues: Vec<VerificationIssue>,
}

/// Lấy thay đổi workspace do tool vừa chạy. `bash` đã cập nhật sẵn trong
/// runtime; `task` cần quét lại vì subagent dùng ToolRuntime riêng.
fn take_workspace_changes(name: &str, tools: &mut ToolRuntime) -> Vec<String> {
    match name {
        "bash" | "exec" => tools.take_fs_changes(),
        "task" => tools.rescan_fs_changes(),
        _ => Vec::new(),
    }
}

/// Tự chạy lệnh kiểm chứng khi có thay đổi mới và đang ở chế độ full-auto/yolo.
fn maybe_auto_verify(
    verifier: &mut ExecutionVerifier,
    tools: &mut ToolRuntime,
    config: &AgentConfig,
) -> Option<AutoTest> {
    // Chỉ full-auto/yolo mới tự chạy shell: auto-edit/suggest có thể phải hỏi phê
    // duyệt giữa lượt, tự chạy sẽ vượt quyền người dùng. Giữ đồng bộ
    // (`harness/agent.py::_auto_verify`).
    if !verifier.should_auto_verify()
        || !matches!(config.approval.as_str(), "full-auto" | "yolo")
        || !tools.allow_shell
    {
        return None;
    }
    let command = verifier.verify_command()?.to_string();
    let args = object(vec![
        ("command", Json::Str(command.clone())),
        ("timeoutMs", Json::Num(verifier.verify_timeout_ms() as f64)),
    ]);
    let result = tools.execute("bash", &args);
    let ok = result.ok && result.exit_code.map(|code| code == 0).unwrap_or(true);
    let issues = verifier.record_external_verify(&command, &result);
    Some(AutoTest {
        command,
        ok,
        exit_code: result.exit_code,
        output: result.output,
        issues,
    })
}

/// Ghép khối L1–L3 vào system prompt trong ngân sách riêng của memory.
fn with_memory(
    base: String,
    memory: &MemoryStore,
    query: &str,
    workspace: &str,
    session_id: &str,
) -> String {
    if !memory.enabled() {
        return base;
    }
    let block = memory.context_block(
        query,
        workspace,
        session_id,
        memory.max_context_tokens(),
        None,
    );
    if block.trim().is_empty() {
        base
    } else {
        format!("{base}\n\n{block}")
    }
}

fn append_issues(session: &Session, issues: &[VerificationIssue]) {
    for issue in issues {
        let _ = session.append("verify.issue", issue.as_json());
    }
}

fn append_verify_events(session: &Session, verifier: &mut ExecutionVerifier) {
    for (kind, data) in verifier.take_events() {
        let _ = session.append(&kind, data);
    }
}

fn option_bool_json(value: Option<bool>) -> Json {
    value.map(Json::Bool).unwrap_or(Json::Null)
}

fn unverified_note(decision: &crate::verify::CompletionDecision) -> String {
    let mut reasons: Vec<&str> = decision
        .blocks
        .iter()
        .map(|issue| issue.message.as_str())
        .collect();
    if reasons.is_empty() {
        reasons = decision
            .warnings
            .iter()
            .filter(|issue| issue.severity == "warn")
            .map(|issue| issue.message.as_str())
            .collect();
    }
    if reasons.is_empty() {
        reasons.push("Không có bằng chứng kiểm chứng cho thay đổi.");
    }
    let text = reasons
        .iter()
        .take(3)
        .copied()
        .collect::<Vec<_>>()
        .join(" ");
    format!("[chưa kiểm chứng] {}", clip_chars(&text, 600))
}

fn clip_chars(text: &str, limit: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut out: String = text.chars().take(limit.saturating_sub(1)).collect();
    out = out.trim_end().to_string();
    out.push('…');
    out
}

fn assistant_message(reply: &crate::provider::ChatReply) -> Json {
    let mut map = BTreeMap::new();
    map.insert("role".to_string(), Json::Str("assistant".to_string()));
    map.insert(
        "content".to_string(),
        reply.content.clone().map(Json::Str).unwrap_or(Json::Null),
    );
    if !reply.tool_calls.is_empty() {
        map.insert(
            "tool_calls".to_string(),
            Json::Arr(
                reply
                    .tool_calls
                    .iter()
                    .map(|call| {
                        object(vec![
                            ("id", Json::Str(call.id.clone())),
                            ("type", Json::Str("function".to_string())),
                            (
                                "function",
                                object(vec![
                                    ("name", Json::Str(call.name.clone())),
                                    ("arguments", Json::Str(call.arguments.clone())),
                                ]),
                            ),
                        ])
                    })
                    .collect(),
            ),
        );
    }
    Json::Obj(map)
}

fn object(pairs: Vec<(&str, Json)>) -> Json {
    Json::Obj(
        pairs
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect(),
    )
}

fn summarize_args(args: &Json) -> String {
    if args.get("tasks").and_then(Json::as_arr).is_some() {
        let n = args.get("tasks").and_then(Json::as_arr).map(|a| a.len()).unwrap_or(0);
        return format!("tasks={n}");
    }
    for key in ["path", "command", "pattern", "items", "prompt", "description"] {
        if let Some(value) = args.get(key) {
            let text = match value {
                Json::Str(text) => text.clone(),
                other => json::stringify(other),
            };
            return clamp_chars(&format!("{key}={text}"), 120);
        }
    }
    String::new()
}

#[derive(Clone)]
struct TaskSpec {
    prompt: String,
    description: String,
    agent: String,
}

fn parse_task_specs(args: &Json, default_agent: &str) -> Result<Vec<TaskSpec>, String> {
    let mut out = Vec::new();
    if let Some(tasks) = args.get("tasks").and_then(Json::as_arr) {
        for (i, task) in tasks.iter().enumerate() {
            let prompt = task.get("prompt").and_then(Json::as_str).unwrap_or("").trim().to_string();
            if prompt.is_empty() { return Err(format!("tasks[{i}] thiếu prompt")); }
            let description = task.get("description").and_then(Json::as_str).unwrap_or("task").to_string();
            let agent = task.get("agent").and_then(Json::as_str).unwrap_or(default_agent).to_string();
            out.push(TaskSpec { prompt, description, agent });
        }
    } else {
        let prompt = args.get("prompt").and_then(Json::as_str).unwrap_or("").trim().to_string();
        if prompt.is_empty() { return Err("task thiếu prompt".to_string()); }
        let description = args.get("description").and_then(Json::as_str).unwrap_or("task").to_string();
        let agent = args.get("agent").and_then(Json::as_str).unwrap_or(default_agent).to_string();
        out.push(TaskSpec { prompt, description, agent });
    }
    if out.is_empty() { return Err("task rỗng".to_string()); }
    Ok(out)
}

fn run_task_tool(
    args: &Json,
    parent: &AgentConfig,
    provider: &str,
    model: &str,
    workspace: &std::path::Path,
    cancel: &AtomicBool,
) -> crate::tools::ToolResult {
    let specs = match parse_task_specs(args, &parent.agent) {
        Ok(v) => v,
        Err(err) => return crate::tools::ToolResult::error(err),
    };
    if parent.depth >= parent.task_max_depth {
        return crate::tools::ToolResult::error(format!(
            "task vượt quá [tools.task].max_depth = {} (độ sâu hiện tại {})",
            parent.task_max_depth, parent.depth
        ));
    }
    let mut settings = match crate::config::Settings::from_env() {
        Ok(s) => s,
        Err(err) => return crate::tools::ToolResult::error(err),
    };
    settings.workdir = workspace.to_path_buf();
    settings.provider = provider.to_string();
    settings.model = model.to_string();
    settings.pinned = true;
    let catalog = crate::config::Catalog::load(None);

    let run_one = |spec: TaskSpec, settings: &crate::config::Settings, catalog: &crate::config::Catalog| -> Json {
        if cancel.load(Ordering::Relaxed) {
            return object(vec![("description", Json::Str(spec.description)), ("ok", Json::Bool(false)), ("error", Json::Str("cancelled".to_string()))]);
        }
        let mut cfg = parent.clone();
        cfg.agent = spec.agent.clone();
        cfg.stream = false;
        cfg.tools = true;
        cfg.max_steps = cfg.max_steps.min(parent.task_max_steps).clamp(1, parent.task_max_steps.max(1));
        cfg.depth = parent.depth + 1;
        cfg.verbose_tools = false;
        if cfg.agent == "plan" { cfg.approval = "plan".to_string(); }
        cfg.apply_model_budget(&settings.provider, &settings.model, catalog);
        let mut tools = match crate::tools::ToolRuntime::new(&settings.workdir, std::env::var("HARNESS_SHELL").map(|v| v != "0").unwrap_or(true)) {
            Ok(t) => t,
            Err(err) => return object(vec![("description", Json::Str(spec.description)), ("ok", Json::Bool(false)), ("error", Json::Str(err))]),
        };
        if cfg.agent == "plan" { tools.set_approval("plan", None); }
        // Lưu ý: subagent dùng runtime riêng; cờ hủy được kiểm ở vòng lặp agent.
        // (shell trong task sẽ dừng khi agent trả về giữa bước).
        let health = crate::health::HealthStore::new(Some(settings.health_path.clone()));
        let mut router = crate::router::Router::new(settings, catalog, health);
        let mut out = Vec::<u8>::new();
        match run(&mut router, &mut tools, &spec.prompt, &cfg, &mut out) {
            Ok(outcome) => object(vec![
                ("description", Json::Str(spec.description)),
                ("agent", Json::Str(cfg.agent)),
                ("ok", Json::Bool(outcome.stopped == "answered")),
                ("outcome", Json::Str(outcome.stopped)),
                ("text", Json::Str(outcome.text)),
                ("requests", Json::Num(outcome.requests as f64)),
                ("tool_calls", Json::Num(outcome.tool_calls as f64)),
            ]),
            Err(err) => object(vec![("description", Json::Str(spec.description)), ("ok", Json::Bool(false)), ("error", Json::Str(err))]),
        }
    };

    let mut results: Vec<Json> = Vec::new();
    let parallel = parent.max_parallel_tools.max(1).min(specs.len().max(1));
    if parallel <= 1 {
        for spec in specs {
            results.push(run_one(spec, &settings, &catalog));
        }
    } else {
        for chunk in specs.chunks(parallel) {
            std::thread::scope(|scope| {
                let mut handles = Vec::new();
                for spec in chunk {
                    let settings = &settings;
                    let catalog = &catalog;
                    handles.push(scope.spawn(move || run_one(spec.clone(), settings, catalog)));
                }
                for h in handles {
                    match h.join() {
                        Ok(v) => results.push(v),
                        Err(_) => results.push(object(vec!(
                            ("ok", Json::Bool(false)),
                            ("error", Json::Str("task thread panic".to_string()))
                        ))),
                    }
                }
            });
        }
    }
    let ok = !results.is_empty() && results.iter().all(|r| r.get("ok").and_then(Json::as_bool).unwrap_or(false));
    let body = json::stringify(&object(vec![("ok", Json::Bool(ok)), ("results", Json::Arr(results))]));
    if ok { crate::tools::ToolResult::ok(body) } else { crate::tools::ToolResult { ok: false, output: body, duration_ms: 0, exit_code: None } }
}

/// Parse arguments của tool call, thử sửa các lỗi phổ biến của model
/// (code fence, trailing comma) trước khi báo lỗi.
fn parse_tool_arguments(raw: &str) -> (Json, Option<String>) {
    let trimmed = raw.trim();
    let mut candidates = vec![trimmed.to_string()];
    if trimmed.starts_with("```") {
        let mut repaired = trimmed.to_string();
        if let Some(first_newline) = repaired.find('\n') {
            repaired = repaired[first_newline + 1..].to_string();
        }
        if let Some(end) = repaired.rfind("```") {
            repaired.truncate(end);
        }
        let repaired = repaired.trim().to_string();
        candidates.push(repaired.clone());
        if let Some(clean) = strip_trailing_commas(&repaired) {
            if clean != repaired {
                candidates.push(clean);
            }
        }
    }
    if let Some(clean) = strip_trailing_commas(trimmed) {
        if clean != trimmed {
            candidates.push(clean);
        }
    }
    for candidate in candidates {
        match json::parse(candidate.trim()) {
            Ok(value @ Json::Obj(_)) => return (value, None),
            Ok(_) => continue,
            Err(_) => continue,
        }
    }
    match json::parse(raw) {
        Ok(_) => (
            Json::object(),
            Some("arguments phải là JSON object".to_string()),
        ),
        Err(err) => (
            Json::object(),
            Some(format!("arguments không phải JSON: {err}")),
        ),
    }
}

/// Bỏ dấu phẩy trước `}`/`]` nhưng bỏ qua chuỗi JSON.
fn strip_trailing_commas(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut in_string = false;
    let mut escaped = false;
    let mut index = 0;
    while index < bytes.len() {
        let ch = bytes[index] as char;
        if in_string {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            index += 1;
            continue;
        }
        if ch == '"' {
            in_string = true;
            out.push(ch);
            index += 1;
            continue;
        }
        if ch == ',' {
            let mut lookahead = index + 1;
            while lookahead < bytes.len() && (bytes[lookahead] as char).is_whitespace() {
                lookahead += 1;
            }
            if lookahead < bytes.len() && matches!(bytes[lookahead] as char, '}' | ']') {
                index += 1;
                continue;
            }
        }
        out.push(ch);
        index += 1;
    }
    Some(out)
}

fn clamp_chars(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    // Giữ cả đầu và cuối: lỗi test, panic và exit code thường nằm ở cuối.
    let head_limit = limit.saturating_mul(70) / 100;
    let tail_limit = limit.saturating_sub(head_limit);
    let head: String = text.chars().take(head_limit).collect();
    let tail: String = text
        .chars()
        .rev()
        .take(tail_limit)
        .collect::<Vec<char>>()
        .into_iter()
        .rev()
        .collect();
    format!(
        "{head}\n[tool output truncated: {} ký tự ở giữa]\n{tail}",
        text.chars().count().saturating_sub(limit)
    )
}

/// Bản sao message đã che secret trước khi gửi provider. Session log cũng
/// được redact ở `Session::append`, nhưng content sống trong vòng lặp không
/// đi qua đó.
fn redact_messages(messages: &[Json]) -> Vec<Json> {
    messages.iter().map(redact_json_strings).collect()
}

/// `[secrets].mode = "fail"`: không gửi prompt nếu phát hiện secret.
fn contains_secret(value: &Json) -> bool {
    match value {
        Json::Str(text) => crate::memory::redact_secrets(text).1 > 0,
        Json::Arr(items) => items.iter().any(contains_secret),
        Json::Obj(map) => map.values().any(contains_secret),
        _ => false,
    }
}

fn redact_json_strings(value: &Json) -> Json {
    match value {
        Json::Str(text) => Json::Str(crate::memory::redact_secrets(text).0),
        Json::Arr(items) => Json::Arr(items.iter().map(redact_json_strings).collect()),
        Json::Obj(map) => Json::Obj(
            map.iter()
                .map(|(key, item)| (key.clone(), redact_json_strings(item)))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn message_tokens(message: &Json, chars_per_token: f64) -> usize {
    let mut total = message
        .get("content")
        .and_then(Json::as_str)
        .map(|text| text.chars().count())
        .unwrap_or(0);
    if let Some(calls) = message.get("tool_calls").and_then(Json::as_arr) {
        for call in calls {
            if let Some(function) = call.get("function") {
                total += function
                    .get("name")
                    .and_then(Json::as_str)
                    .map(|name| name.chars().count())
                    .unwrap_or(0);
                total += function
                    .get("arguments")
                    .and_then(Json::as_str)
                    .map(|args| args.chars().count())
                    .unwrap_or(0);
            }
        }
    }
    ((total as f64) / chars_per_token.max(1.0)).max(1.0) as usize
}

fn budget_tokens(config: &AgentConfig) -> (usize, usize) {
    let usable = config
        .context_limit
        .saturating_sub(config.max_output_tokens)
        .max(256);
    let budget = ((usable as f64) * (1.0 - config.safety_margin.clamp(0.0, 0.5))).max(256.0) as usize;
    let threshold = ((budget as f64) * config.compact_at.clamp(0.5, 0.95)).max(128.0) as usize;
    (budget, threshold)
}

fn summarize_for_compaction(messages: &[Json], max_chars: usize) -> String {
    let mut lines: Vec<String> = Vec::new();
    for msg in messages {
        let role = msg.get("role").and_then(Json::as_str).unwrap_or("");
        match role {
            "user" => {
                let text = msg.get("content").and_then(Json::as_str).unwrap_or("");
                if !text.trim().is_empty() {
                    lines.push(format!("- user: {}", clip_chars(text, 220)));
                }
            }
            "assistant" => {
                if let Some(text) = msg.get("content").and_then(Json::as_str) {
                    if !text.trim().is_empty() {
                        lines.push(format!("- assistant: {}", clip_chars(text, 220)));
                    }
                }
                if let Some(calls) = msg.get("tool_calls").and_then(Json::as_arr) {
                    for call in calls {
                        let name = call
                            .get("function")
                            .and_then(|f| f.get("name"))
                            .and_then(Json::as_str)
                            .unwrap_or("tool");
                        lines.push(format!("- assistant.tool_call: {name}"));
                    }
                }
            }
            "tool" => {
                let name = msg.get("name").and_then(Json::as_str).unwrap_or("tool");
                let text = msg.get("content").and_then(Json::as_str).unwrap_or("");
                let lower = text.to_lowercase();
                let marker = if lower.contains("error") || lower.contains("traceback") || lower.contains("lỗi") || lower.contains("failed") {
                    "error"
                } else {
                    "ok"
                };
                lines.push(format!("- tool.{name} ({marker}): {}", clip_chars(text, 180)));
            }
            _ => {}
        }
    }
    let mut out = String::from("[TÓM TẮT NGỮ CẢNH ĐÃ NÉN]\n");
    for line in lines.iter().rev().take(40).rev() {
        if out.chars().count() + line.chars().count() + 2 > max_chars { break; }
        out.push_str(line);
        out.push('\n');
    }
    if out.chars().count() > max_chars { return clip_chars(&out, max_chars); }
    out
}

/// Nén context theo ngân sách token ước lượng (model-aware) thay vì cắt thô theo ký tự.
/// Trả số message đã bỏ. Khi nén, chèn 1 message system tóm tắt để giữ dấu vết.
fn trim_context(messages: &mut Vec<Json>, config: &AgentConfig) -> usize {
    let (budget, threshold) = budget_tokens(config);
    let chars_per_token = config.chars_per_token.max(1.0);
    let mut total: usize = messages.iter().map(|m| message_tokens(m, chars_per_token)).sum();
    if total <= threshold || messages.len() <= 2 {
        return 0;
    }

    // Giữ system đầu tiên; chọn điểm cắt an toàn (không cắt giữa assistant tool_calls + tool results).
    let keep_recent = config.keep_recent_messages.max(2);
    let mut split = if messages.len() > 1 + keep_recent { messages.len() - keep_recent } else { 1 };
    // không bao giờ cắt system index 0
    if split < 1 { split = 1; }
    // lùi split nếu đang đứng trên tool result (để không mồ côi)
    while split < messages.len()
        && messages.get(split).and_then(|m| m.get("role")).and_then(Json::as_str) == Some("tool")
    {
        split += 1;
    }
    if split >= messages.len() - 1 {
        // fallback: bỏ dần từ sau system
        let mut dropped = 0usize;
        while total > budget && messages.len() > 2 {
            total -= message_tokens(&messages.remove(1), chars_per_token);
            dropped += 1;
            while messages
                .get(1)
                .and_then(|message| message.get("role"))
                .and_then(Json::as_str)
                == Some("tool")
                && messages.len() > 2
            {
                total -= message_tokens(&messages.remove(1), chars_per_token);
                dropped += 1;
            }
        }
        return dropped;
    }

    let old: Vec<Json> = messages.drain(1..split).collect();
    let dropped = old.len();
    let summary = summarize_for_compaction(&old, ((budget as f64 * chars_per_token * 0.25) as usize).clamp(600, 4000));
    // Gộp summary vào system prompt đầu tiên. Nhiều provider OpenAI-compatible
    // từ chối hoặc bỏ qua message `system` nằm giữa lịch sử.
    match messages.get_mut(0) {
        Some(first) if first.get("role").and_then(Json::as_str) == Some("system") => {
            let existing = first
                .get("content")
                .and_then(Json::as_str)
                .unwrap_or("")
                .to_string();
            first.insert("content", Json::Str(format!("{existing}\n\n{summary}")));
        }
        _ => {
            messages.insert(
                0,
                object(vec![
                    ("role", Json::Str("system".to_string())),
                    ("content", Json::Str(summary)),
                ]),
            );
        }
    }

    // hard trim nếu vẫn vượt budget
    let mut total2: usize = messages.iter().map(|m| message_tokens(m, chars_per_token)).sum();
    let mut extra = 0usize;
    while total2 > budget && messages.len() > 3 {
        // bỏ sau summary (index 2)
        let idx = 2;
        if idx >= messages.len() - 1 { break; }
        total2 -= message_tokens(&messages.remove(idx), chars_per_token);
        extra += 1;
        while messages
            .get(idx)
            .and_then(|message| message.get("role"))
            .and_then(Json::as_str)
            == Some("tool")
            && messages.len() > 3
        {
            if idx >= messages.len() - 1 { break; }
            total2 -= message_tokens(&messages.remove(idx), chars_per_token);
            extra += 1;
        }
    }
    dropped + extra
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Catalog, Settings};
    use crate::health::HealthStore;
    use crate::http::Transport;
    use crate::provider::tests::FakeTransport;
    use crate::router::Router;
    use crate::tools::ToolRuntime;
    use std::sync::Arc;

    fn setup(name: &str) -> (ToolRuntime, Settings, Catalog, Arc<FakeTransport>) {
        let root =
            std::env::temp_dir().join(format!("harness-agent-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let tools = ToolRuntime::new(&root, false).unwrap();
        let mut tools = tools;
        // Test chạy không có kênh phê duyệt; đặt full-auto tường minh thay vì
        // dựa vào default của config.
        tools.set_approval("full-auto", None);
        let health =
            std::env::temp_dir().join(format!("harness-agent-{}-{name}.json", std::process::id()));
        let _ = std::fs::remove_file(&health);
        let settings = Settings {
            workdir: root.clone(),
            session_home: root,
            health_path: health,
            provider: "kilo".to_string(),
            model: "nvidia/nemotron-3.5-lightning:free".to_string(),
            base_url: None,
            pinned: false,
            allow_paid: false,
            approval: "suggest".to_string(),
        };
        let transport = Arc::new(FakeTransport::default());
        (tools, settings, Catalog::builtin(), transport)
    }

    fn build_router<'a>(
        settings: &'a crate::config::Settings,
        catalog: &'a Catalog,
        transport: Arc<FakeTransport>,
    ) -> Router<'a> {
        let health = HealthStore::new(Some(settings.health_path.clone()));
        Router::with_transport(settings, catalog, health, transport as Arc<dyn Transport>)
    }

    #[test]
    fn executes_tool_then_answers() {
        let (mut tools, settings, catalog, transport) = setup("loop");
        transport.push(
            200,
            r#"{"choices":[{"message":{"role":"assistant","content":null,
            "tool_calls":[{"id":"c1","type":"function","function":{"name":"write",
            "arguments":"{\"path\":\"hello.txt\",\"content\":\"xin chào\"}"}}]}}]}"#,
        );
        transport.push(
            200,
            r#"{"choices":[{"message":{"role":"assistant","content":"đã tạo hello.txt"}}]}"#,
        );
        let mut router = build_router(&settings, &catalog, transport);
        let mut out = Vec::new();
        let outcome = run(
            &mut router,
            &mut tools,
            "tạo file",
            &AgentConfig {
                stream: false,
                verify: crate::verify::VerifyConfig {
                    enabled: false,
                    ..crate::verify::VerifyConfig::default()
                },
                ..AgentConfig::default()
            },
            &mut out,
        )
        .unwrap();
        assert_eq!(outcome.stopped, "answered");
        assert_eq!(outcome.steps, 2);
        assert_eq!(outcome.tool_calls, 1);
        assert_eq!(outcome.text, "đã tạo hello.txt");
        assert_eq!(
            std::fs::read_to_string(tools.root.join("hello.txt")).unwrap(),
            "xin chào"
        );
        let printed = String::from_utf8(out).unwrap();
        assert!(printed.contains("[tool] write"), "{printed}");
        assert!(printed.contains("ok"), "{printed}");
        let _ = std::fs::remove_dir_all(&tools.root);
    }

    #[test]
    fn streams_content_without_duplicating() {
        let (mut tools, settings, catalog, transport) = setup("stream");
        transport.push(
            200,
            concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"Xin \"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"chào\"}}]}\n\n",
                "data: [DONE]\n\n"
            ),
        );
        let mut router = build_router(&settings, &catalog, transport);
        let mut out = Vec::new();
        let outcome = run(
            &mut router,
            &mut tools,
            "chào",
            &AgentConfig::default(),
            &mut out,
        )
        .unwrap();
        let printed = String::from_utf8(out).unwrap();
        assert_eq!(printed.trim(), "Xin chào", "{printed}");
        assert_eq!(outcome.text, "Xin chào");
        let _ = std::fs::remove_dir_all(&tools.root);
    }

    #[test]
    fn task_depth_limit_blocks_nested_task() {
        let mut config = AgentConfig::default();
        config.task_max_depth = 1;
        config.depth = 1;
        let args = crate::json::parse(r#"{"prompt":"x"}"#).unwrap();
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let result = run_task_tool(
            &args,
            &config,
            "test",
            "test",
            std::path::Path::new("."),
            &cancel,
        );
        assert!(!result.ok, "{}", result.output);
        assert!(result.output.contains("max_depth"), "{}", result.output);
    }

    #[test]
    fn stops_at_max_steps() {
        let (mut tools, settings, catalog, transport) = setup("maxsteps");
        for _ in 0..2 {
            transport.push(
                200,
                r#"{"choices":[{"message":{"role":"assistant","content":null,
                "tool_calls":[{"id":"c1","type":"function","function":{"name":"ls",
                "arguments":"{}"}}]}}]}"#,
            );
        }
        let mut router = build_router(&settings, &catalog, transport);
        let mut out = Vec::new();
        let outcome = run(
            &mut router,
            &mut tools,
            "lặp",
            &AgentConfig {
                max_steps: 2,
                stream: false,
                ..AgentConfig::default()
            },
            &mut out,
        )
        .unwrap();
        assert_eq!(outcome.stopped, "max_steps");
        assert_eq!(outcome.steps, 2);
        assert_eq!(outcome.tool_calls, 2);
        let _ = std::fs::remove_dir_all(&tools.root);
    }

    #[test]
    fn run_session_writes_events_and_messages() {
        let (mut tools, settings, catalog, transport) = setup("session");
        transport.push(
            200,
            r#"{"choices":[{"message":{"role":"assistant","content":"chào từ session"}}],
            "usage":{"prompt_tokens":9,"completion_tokens":4}}"#,
        );
        let session =
            crate::session::Session::create(&settings.session_home, &settings.workdir, None)
                .unwrap();
        let mut router = build_router(&settings, &catalog, transport);
        let cancel = AtomicBool::new(false);
        let outcome = run_session(
            &mut router,
            &mut tools,
            &session,
            "xin chào",
            &AgentConfig {
                stream: false,
                ..AgentConfig::default()
            },
            &cancel,
            &mut |_, _| {},
        );
        assert_eq!(outcome.outcome, "succeeded");
        assert_eq!(outcome.requests, 1);
        let kinds: Vec<String> = session
            .events()
            .iter()
            .filter_map(|event| event.get("type").and_then(Json::as_str))
            .map(|kind| kind.to_string())
            .collect();
        for expected in ["user.message", "assistant.message", "usage", "turn.done"] {
            assert!(kinds.iter().any(|kind| kind == expected), "{kinds:?}");
        }
        assert_eq!(session.messages().len(), 2);
        let ui = session.ui_messages();
        assert_eq!(
            ui.iter()
                .map(|row| row.get("type").and_then(Json::as_str).unwrap_or(""))
                .collect::<Vec<_>>(),
            vec!["user", "assistant", "idle"]
        );
        let _ = std::fs::remove_dir_all(&tools.root);
    }

    #[test]
    fn run_session_honours_cancel_flag() {
        let (mut tools, settings, catalog, transport) = setup("cancel");
        let session =
            crate::session::Session::create(&settings.session_home, &settings.workdir, None)
                .unwrap();
        let mut router = build_router(&settings, &catalog, transport);
        let cancel = AtomicBool::new(true);
        let outcome = run_session(
            &mut router,
            &mut tools,
            &session,
            "dừng ngay",
            &AgentConfig {
                stream: false,
                ..AgentConfig::default()
            },
            &cancel,
            &mut |_, _| {},
        );
        assert_eq!(outcome.outcome, "aborted");
        let last = session.events().pop().unwrap();
        assert_eq!(
            last.get("type").and_then(Json::as_str),
            Some("turn.aborted")
        );
        assert_eq!(
            last.get("data")
                .and_then(|data| data.get("reason"))
                .and_then(Json::as_str),
            Some("cancelled")
        );
        let _ = std::fs::remove_dir_all(&tools.root);
    }

    #[test]
    fn auto_verifies_and_accepts_with_evidence() {
        if !crate::verify::have_binary("sh") {
            return;
        }
        let (mut tools, settings, catalog, transport) = setup("verify-agent");
        tools.allow_shell = true;
        std::fs::write(tools.root.join("test_ok.sh"), "exit 0\n").unwrap();
        transport.push(
            200,
            r#"{"choices":[{"message":{"role":"assistant","content":null,
            "tool_calls":[{"id":"c1","type":"function","function":{"name":"write",
            "arguments":"{\"path\":\"out.txt\",\"content\":\"hi\"}"}}]}}]}"#,
        );
        transport.push(
            200,
            r#"{"choices":[{"message":{"role":"assistant","content":null,
            "tool_calls":[{"id":"c2","type":"function","function":{"name":"read",
            "arguments":"{\"path\":\"out.txt\"}"}}]}}]}"#,
        );
        transport.push(
            200,
            r#"{"choices":[{"message":{"role":"assistant","content":"đã xong"}}]}"#,
        );
        let session =
            crate::session::Session::create(&settings.session_home, &settings.workdir, None)
                .unwrap();
        let mut router = build_router(&settings, &catalog, transport);
        let cancel = AtomicBool::new(false);
        let outcome = run_session(
            &mut router,
            &mut tools,
            &session,
            "tạo out.txt rồi kiểm chứng",
            &AgentConfig {
                stream: false,
                approval: "full-auto".to_string(),
                verify: crate::verify::VerifyConfig {
                    verify_command: Some("sh test_ok.sh".to_string()),
                    ..crate::verify::VerifyConfig::default()
                },
                ..AgentConfig::default()
            },
            &cancel,
            &mut |_, _| {},
        );
        assert_eq!(outcome.outcome, "succeeded");
        assert_eq!(outcome.verified, Some(true));
        let kinds: Vec<String> = session
            .events()
            .iter()
            .filter_map(|event| event.get("type").and_then(Json::as_str))
            .map(|kind| kind.to_string())
            .collect();
        assert!(
            kinds.iter().any(|kind| kind == "verify.auto_test"),
            "{kinds:?}"
        );
        assert!(
            kinds.iter().any(|kind| kind == "verify.completed"),
            "{kinds:?}"
        );
        assert_eq!(kinds.last().map(String::as_str), Some("turn.done"));
        let _ = std::fs::remove_dir_all(&tools.root);
    }

    #[test]
    fn tracks_bash_edits_and_requires_verification() {
        if !crate::verify::have_binary("sh") {
            return;
        }
        let (mut tools, settings, catalog, transport) = setup("verify-bash-edit");
        tools.allow_shell = true;
        std::fs::write(tools.root.join("test_ok.sh"), "exit 0\n").unwrap();
        transport.push(
            200,
            r#"{"choices":[{"message":{"role":"assistant","content":null,
            "tool_calls":[{"id":"c1","type":"function","function":{"name":"bash",
            "arguments":"{\"command\":\"printf hi > out.txt\"}"}}]}}]}"#,
        );
        transport.push(
            200,
            r#"{"choices":[{"message":{"role":"assistant","content":null,
            "tool_calls":[{"id":"c2","type":"function","function":{"name":"read",
            "arguments":"{\"path\":\"out.txt\"}"}}]}}]}"#,
        );
        transport.push(
            200,
            r#"{"choices":[{"message":{"role":"assistant","content":"đã xong"}}]}"#,
        );
        transport.push(
            200,
            r#"{"choices":[{"message":{"role":"assistant","content":"đã xong"}}]}"#,
        );
        let session =
            crate::session::Session::create(&settings.session_home, &settings.workdir, None)
                .unwrap();
        let mut router = build_router(&settings, &catalog, transport);
        let cancel = AtomicBool::new(false);
        let outcome = run_session(
            &mut router,
            &mut tools,
            &session,
            "sửa bằng bash rồi kiểm chứng",
            &AgentConfig {
                stream: false,
                approval: "full-auto".to_string(),
                verify: crate::verify::VerifyConfig {
                    verify_command: Some("sh test_ok.sh".to_string()),
                    ..crate::verify::VerifyConfig::default()
                },
                ..AgentConfig::default()
            },
            &cancel,
            &mut |_, _| {},
        );
        assert_eq!(
            outcome.outcome, "succeeded",
            "error={:?} steps={} requests={}",
            outcome.error, outcome.steps, outcome.requests
        );
        assert_eq!(outcome.verified, Some(true));
        let kinds: Vec<String> = session
            .events()
            .iter()
            .filter_map(|event| event.get("type").and_then(Json::as_str))
            .map(|kind| kind.to_string())
            .collect();
        assert!(
            kinds.iter().any(|kind| kind == "verify.auto_test"),
            "{kinds:?}"
        );
        assert_eq!(
            std::fs::read_to_string(tools.root.join("out.txt")).unwrap(),
            "hi"
        );
        let _ = std::fs::remove_dir_all(&tools.root);
    }

    #[test]
    fn marks_unverified_after_repair_rounds() {
        if !crate::verify::have_binary("sh") {
            return;
        }
        let (mut tools, settings, catalog, transport) = setup("verify-unverified");
        tools.allow_shell = true;
        transport.push(
            200,
            r#"{"choices":[{"message":{"role":"assistant","content":null,
            "tool_calls":[{"id":"c1","type":"function","function":{"name":"write",
            "arguments":"{\"path\":\"out.txt\",\"content\":\"hi\"}"}}]}}]}"#,
        );
        for _ in 0..3 {
            transport.push(
                200,
                r#"{"choices":[{"message":{"role":"assistant","content":"đã xong"}}]}"#,
            );
        }
        let mut router = build_router(&settings, &catalog, transport);
        let mut out = Vec::new();
        let outcome = run(
            &mut router,
            &mut tools,
            "tạo out.txt",
            &AgentConfig {
                stream: false,
                approval: "full-auto".to_string(),
                verify: crate::verify::VerifyConfig {
                    verify_command: Some("sh test_ok.sh".to_string()),
                    ..crate::verify::VerifyConfig::default()
                },
                ..AgentConfig::default()
            },
            &mut out,
        )
        .unwrap();
        assert_eq!(outcome.stopped, "answered");
        assert_eq!(outcome.verified, Some(false));
        assert!(
            outcome.text.contains("[chưa kiểm chứng]"),
            "{}",
            outcome.text
        );
        assert!(outcome.steps >= 3, "{}", outcome.steps);
        let _ = std::fs::remove_dir_all(&tools.root);
    }

    #[test]
    fn blocked_verify_does_not_report_session_success() {
        if !crate::verify::have_binary("sh") {
            return;
        }
        let (mut tools, settings, catalog, transport) = setup("session-blocked");
        tools.allow_shell = true;
        transport.push(
            200,
            r#"{"choices":[{"message":{"role":"assistant","content":null,
            "tool_calls":[{"id":"c1","type":"function","function":{"name":"write",
            "arguments":"{\"path\":\"out.txt\",\"content\":\"hi\"}"}}]}}]}"#,
        );
        for _ in 0..3 {
            transport.push(
                200,
                r#"{"choices":[{"message":{"role":"assistant","content":"đã xong"}}]}"#,
            );
        }
        let session =
            crate::session::Session::create(&settings.session_home, &settings.workdir, None)
                .unwrap();
        let mut router = build_router(&settings, &catalog, transport);
        let cancel = AtomicBool::new(false);
        let outcome = run_session(
            &mut router,
            &mut tools,
            &session,
            "tạo out.txt",
            &AgentConfig {
                stream: false,
                approval: "full-auto".to_string(),
                verify: crate::verify::VerifyConfig {
                    verify_command: Some("sh test_ok.sh".to_string()),
                    ..crate::verify::VerifyConfig::default()
                },
                ..AgentConfig::default()
            },
            &cancel,
            &mut |_, _| {},
        );
        assert_eq!(
            outcome.outcome, "verify",
            "error={:?} steps={} requests={}",
            outcome.error, outcome.steps, outcome.requests
        );
        assert_eq!(outcome.verified, Some(false));
        let kinds: Vec<String> = session
            .events()
            .iter()
            .filter_map(|event| event.get("type").and_then(Json::as_str))
            .map(|kind| kind.to_string())
            .collect();
        assert!(kinds.iter().any(|kind| kind == "turn.aborted"), "{kinds:?}");
        assert!(!kinds.iter().any(|kind| kind == "turn.done"), "{kinds:?}");
        let idle = session
            .ui_messages()
            .into_iter()
            .rev()
            .find(|row| row.get("type").and_then(Json::as_str) == Some("idle"))
            .unwrap();
        assert_eq!(
            idle.get("outcome").and_then(Json::as_str),
            Some("verify")
        );
        let _ = std::fs::remove_dir_all(&tools.root);
    }

    #[test]
    fn max_repair_rounds_then_aborts_verify() {
        let (mut tools, settings, catalog, transport) = setup("maxrepair");
        // Đánh dấu workspace là git để verify bắt buộc review diff: model ghi
        // file rồi kết luận luôn mà không đọc lại -> `diff_unreviewed` lặp lại
        // cho tới khi hết `max_repair_rounds`.
        std::fs::create_dir_all(tools.root.join(".git")).unwrap();
        transport.push(
            200,
            r#"{"choices":[{"message":{"role":"assistant","content":null,
            "tool_calls":[{"id":"c1","type":"function","function":{"name":"write",
            "arguments":"{\"path\":\"out.txt\",\"content\":\"hi\"}"}}]}}]}"#,
        );
        for _ in 0..3 {
            transport.push(
                200,
                r#"{"choices":[{"message":{"role":"assistant","content":"đã xong"}}]}"#,
            );
        }
        let session =
            crate::session::Session::create(&settings.session_home, &settings.workdir, None)
                .unwrap();
        let mut router = build_router(&settings, &catalog, transport);
        let cancel = AtomicBool::new(false);
        let outcome = run_session(
            &mut router,
            &mut tools,
            &session,
            "tạo out.txt",
            &AgentConfig {
                stream: false,
                approval: "full-auto".to_string(),
                verify: crate::verify::VerifyConfig {
                    max_repair_rounds: 2,
                    ..crate::verify::VerifyConfig::default()
                },
                ..AgentConfig::default()
            },
            &cancel,
            &mut |_, _| {},
        );
        assert_eq!(
            outcome.outcome, "verify",
            "steps={} requests={} error={:?}",
            outcome.steps, outcome.requests, outcome.error
        );
        let events = session.events();
        let count = |kind: &str| {
            events
                .iter()
                .filter(|event| event.get("type").and_then(Json::as_str) == Some(kind))
                .count()
        };
        // 1 lần chấm đầu + max_repair_rounds lần nhắc = 3; chỉ nhắc 2 lần.
        assert_eq!(count("verify.checked"), 3, "{:?}", count("verify.checked"));
        assert_eq!(count("verify.directive"), 2);
        assert_eq!(count("turn.aborted"), 1);
        assert_eq!(count("turn.done"), 0);
        let last = events.last().unwrap();
        assert_eq!(last.get("type").and_then(Json::as_str), Some("turn.aborted"));
        assert_eq!(
            last.get("data")
                .and_then(|data| data.get("reason"))
                .and_then(Json::as_str),
            Some("verify")
        );

        let idle = session
            .ui_messages()
            .into_iter()
            .rev()
            .find(|row| row.get("type").and_then(Json::as_str) == Some("idle"))
            .unwrap();
        assert_eq!(idle.get("outcome").and_then(Json::as_str), Some("verify"));
        let verify = idle.get("verify").expect("idle thiếu tóm tắt verify");
        let blocks = verify.get("blocks").and_then(Json::as_arr).unwrap();
        assert!(
            blocks
                .iter()
                .any(|block| block.get("code").and_then(Json::as_str) == Some("diff_unreviewed")),
            "{blocks:?}"
        );
        assert_eq!(verify.get("repair_rounds").and_then(Json::as_u64), Some(2));
        let _ = std::fs::remove_dir_all(&tools.root);
    }

    #[test]
    fn repairs_fenced_tool_arguments_with_trailing_comma() {
        let (args, error) =
            parse_tool_arguments("```json\n{\"path\":\"a.txt\",\"content\":\"x\",}\n```");
        assert_eq!(error, None);
        assert_eq!(args.get("path").and_then(Json::as_str), Some("a.txt"));

        let (_, error) = parse_tool_arguments("không phải json");
        assert!(error.is_some());
    }

    #[test]
    fn wraps_tool_output_as_untrusted() {
        let wrapped = session::wrap_tool_output("read", "nội dung");
        assert!(wrapped.contains("<tool_output source=\"read\" trust=\"untrusted\">"));
        assert!(wrapped.contains("nội dung"));
        assert!(wrapped.contains("</tool_output>"));
    }
}
