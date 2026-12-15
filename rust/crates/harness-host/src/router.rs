//! Router: chọn provider/model free, fallback, ghi health.
//!
//! Giữ nguyên hợp đồng router (free-only, bỏ trùng, model đang
//! cooldown xuống cuối, tôn trọng `Retry-After`) nhưng lần này gọi provider
//! thật qua [`crate::provider::OpenAiClient`]. Không fallback sau khi đã stream
//! được nội dung, vì người dùng đã thấy chữ trên màn hình.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::config::{is_free_model, Catalog, Settings};
use crate::health::HealthStore;
use crate::http::{self, Transport};
use crate::json::Json;
use crate::provider::{ChatClient, ChatReply, DeltaKind, OpenAiClient};

#[derive(Debug, Clone)]
pub struct ChatOutcome {
    pub provider: String,
    pub model: String,
    pub reply: ChatReply,
    pub latency_s: f64,
}

#[derive(Debug)]
pub enum RouterError {
    NoCandidate,
    AllFailed(Vec<String>),
}

impl std::fmt::Display for RouterError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RouterError::NoCandidate => write!(f, "không có provider/model miễn phí khả dụng"),
            RouterError::AllFailed(errors) => {
                writeln!(f, "tất cả provider đều thất bại:")?;
                for error in errors {
                    writeln!(f, "  - {error}")?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for RouterError {}

pub struct Router<'a> {
    pub settings: &'a Settings,
    pub catalog: &'a Catalog,
    pub health: HealthStore,
    /// Tổng thời gian tối đa được phép chờ khi mọi model free đang bị rate
    /// limit/429. 0 = không chờ. Đọc từ `[agent].rate_limit_wait_s`.
    pub rate_wait_s: u64,
    transport: Arc<dyn Transport>,
    clients: HashMap<String, Arc<dyn ChatClient>>,
}

impl<'a> Router<'a> {
    pub fn new(settings: &'a Settings, catalog: &'a Catalog, health: HealthStore) -> Self {
        let (transport, name) = http::detect();
        eprintln!("[router] transport: {name}");
        Self::with_transport(settings, catalog, health, transport)
    }

    pub fn with_transport(
        settings: &'a Settings,
        catalog: &'a Catalog,
        health: HealthStore,
        transport: Arc<dyn Transport>,
    ) -> Self {
        let mut health = health;
        // Hạn mức đọc từ catalog thật khi có parser TOML; builtin giữ 200/giờ.
        health.configure_provider("kilo", 200, "hour", 0);
        if catalog.provider("openrouter").is_some() {
            health.configure_provider("openrouter", 20, "minute", 50);
        }
        // Model free thường xuyên trả 429 theo cửa sổ ngắn. Chờ rồi thử lại
        // rẻ hơn nhiều so với bỏ cả lượt (mất toàn bộ tiến độ đã làm).
        let table = crate::config::load_harness_table();
        let rate_wait_s =
            crate::toml_lite::get_i64(&table, "agent.rate_limit_wait_s", 900).clamp(0, 7_200) as u64;
        Self {
            settings,
            catalog,
            health,
            rate_wait_s,
            transport,
            clients: HashMap::new(),
        }
    }

    pub fn transport_name(&self) -> &'static str {
        self.transport.name()
    }

    fn client_for(&mut self, provider: &str) -> Option<Arc<dyn ChatClient>> {
        if let Some(client) = self.clients.get(provider) {
            return Some(Arc::clone(client));
        }
        let spec = self.catalog.provider(provider)?;
        let client = match self.settings.base_url.as_deref() {
            Some(base_url) => {
                OpenAiClient::from_spec_with_base(spec, base_url, Arc::clone(&self.transport))?
            }
            None => OpenAiClient::from_spec(spec, Arc::clone(&self.transport))?,
        };
        let client: Arc<dyn ChatClient> = Arc::new(client);
        self.clients.insert(provider.to_string(), Arc::clone(&client));
        Some(client)
    }

    pub fn candidates(&self) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = Vec::new();
        let mut seen: HashSet<(String, String)> = HashSet::new();

        for (provider, model) in self.settings.route_from_catalog(self.catalog) {
            let key = (provider.clone(), model.clone());
            if !seen.insert(key.clone()) {
                continue;
            }
            let Some(spec) = self.catalog.provider(&provider) else {
                continue;
            };
            if !self.settings.allow_paid && !is_free_model(&model) {
                continue;
            }
            if spec.auth == "bearer" && !has_api_key(spec.api_key_env.as_deref()) {
                continue;
            }
            out.push(key);
        }
        if out.is_empty() {
            out.push((self.settings.provider.clone(), self.settings.model.clone()));
        }

        let order: HashMap<(String, String), usize> = out
            .iter()
            .cloned()
            .enumerate()
            .map(|(index, key)| (key, index))
            .collect();
        // Giữ đúng thứ tự ưu tiên của route (config xếp theo chất lượng đã
        // kiểm chứng); chỉ đẩy model đang cooldown xuống cuối. Trước đây
        // điểm theo latency làm model nhanh nhưng yếu luôn chen lên trước,
        // khiến task dài bị giao sai model.
        out.sort_by(|a, b| {
            let a_available = self.health.available(&a.0, &a.1);
            let b_available = self.health.available(&b.0, &b.1);
            (!a_available)
                .cmp(&(!b_available))
                .then_with(|| order[a].cmp(&order[b]))
        });
        out
    }

    pub fn chat(
        &mut self,
        messages: &[Json],
        tools: Option<&Json>,
        stream: bool,
        on_delta: &mut dyn FnMut(DeltaKind, &str),
    ) -> Result<ChatOutcome, RouterError> {
        let mut waited_s = 0.0_f64;
        // Model free đôi khi trả 200 OK nhưng message rỗng (không content,
        // không tool call). Không coi đó là thành công: xoay vòng candidate
        // để thử model/provider khác trước khi trả lỗi cho agent.
        let mut empty_round = 0usize;
        loop {
            let mut candidates = self.candidates();
            if empty_round > 0 && candidates.len() > 1 {
                let shift = empty_round % candidates.len();
                candidates.rotate_left(shift);
            }
            if candidates.is_empty() {
                return Err(RouterError::NoCandidate);
            }
            let mut errors = Vec::new();
            // Cửa sổ rate limit ngắn nhất trong lượt này; dùng để quyết định
            // có đáng chờ rồi thử lại hay không.
            let mut min_wait = f64::INFINITY;
            let mut retryable_any = false;
            // Phản hồi rỗng được giữ lại để agent vẫn có đường retry/nhắc
            // model viết lại nếu mọi candidate đều hỏng theo kiểu này.
            let mut empty_replies: Vec<(String, String, ChatReply, f64)> = Vec::new();
            // Sự cố mạng (DNS, pipe, TLS) không phải lỗi model: thử lại vài
            // vòng thay vì bỏ cả lượt dài đang có tiến độ.
            let mut transport_retries: u32 = 0;
            for (provider, model) in candidates {
                let Some(client) = self.client_for(&provider) else {
                    errors.push(format!("{provider}/{model}: thiếu API key"));
                    continue;
                };
                let wait_s = self.health.reserve(&provider);
                if wait_s > 0.0 {
                    errors.push(format!(
                        "{provider}/{model}: rate limit nội bộ, phải chờ {wait_s:.0}s"
                    ));
                    min_wait = min_wait.min(wait_s);
                    retryable_any = true;
                    continue;
                }
                let started = std::time::Instant::now();
                let mut emitted = false;
                let result = client.chat(&model, messages, tools, stream, &mut |kind, text| {
                    if !text.is_empty() {
                        emitted = true;
                    }
                    on_delta(kind, text);
                });
                match result {
                    Ok(reply) => {
                        let latency_s = started.elapsed().as_secs_f64();
                        let content_empty = reply
                            .content
                            .as_deref()
                            .map(|text| text.trim().is_empty())
                            .unwrap_or(true);
                        if content_empty && reply.tool_calls.is_empty() && !emitted {
                            errors.push(format!(
                                "{provider}/{model}: phản hồi rỗng (không nội dung, không tool call)"
                            ));
                            empty_replies.push((provider.clone(), model.clone(), reply, latency_s));
                            continue;
                        }
                        self.health.record_success(&provider, &model, latency_s);
                        let _ = self.health.save();
                        return Ok(ChatOutcome {
                            provider,
                            model,
                            reply,
                            latency_s,
                        });
                    }
                    Err(error) => {
                        // Không bao giờ fallback sau khi đã stream nội dung: người
                        // dùng đã thấy chữ, thử provider khác sẽ lặp/đoạn.
                        let retryable = error.retryable && !emitted;
                        // Lỗi mạng tạm thời (DNS/pipe/TLS): không phải model
                        // hỏng, không nên ghi cooldown rồi đẩy model xuống.
                        let transport_flake = retryable
                            && error.status.is_none()
                            && is_transient_transport(&error.message)
                            && transport_retries < MAX_TRANSPORT_RETRIES;
                        if transport_flake {
                            transport_retries += 1;
                            retryable_any = true;
                            min_wait = min_wait.min(TRANSPORT_RETRY_WAIT_S);
                            errors.push(format!("{provider}/{model}: {}", error.message));
                            continue;
                        }
                        // Chỉ chờ khi lỗi thật sự mang tính tạm thời do quá tải
                        // (429/502/503/504 hoặc có Retry-After). Lỗi mạng kiểu
                        // "connection refused" mà chờ sẽ treo lượt vô ích.
                        let transient_limit = matches!(
                            error.status,
                            Some(429) | Some(502) | Some(503) | Some(504)
                        ) || error.retry_after_s.is_some();
                        let cooldown = self.health.record_failure(
                            &provider,
                            &model,
                            error.status.map(i64::from),
                            retryable,
                            error.retry_after_s,
                            Some(error.message.as_str()),
                        );
                        let _ = self.health.save();
                        errors.push(format!(
                            "{provider}/{model}: {} (cooldown {cooldown:.0}s)",
                            error.message
                        ));
                        if retryable && transient_limit {
                            retryable_any = true;
                            // 429/5xx: cooldown chính là thời gian đáng chờ.
                            // Kẹp 1..120s mỗi vòng để còn phản ứng khi mạng đổi.
                            min_wait = min_wait.min(cooldown.max(1.0).min(120.0));
                        }
                    }
                }
            }
            // Candidate trả 200 nhưng rỗng: thử các model/provider khác trước.
            if !empty_replies.is_empty() {
                if empty_round + 1 < MAX_EMPTY_REPLY_ROUNDS {
                    empty_round += 1;
                    eprintln!(
                        "[router] model trả phản hồi rỗng; thử model/provider khác (vòng {}/{MAX_EMPTY_REPLY_ROUNDS})",
                        empty_round + 1
                    );
                    continue;
                }
                let (provider, model, reply, latency_s) = empty_replies
                    .pop()
                    .expect("empty_replies không rỗng ở nhánh này");
                return Ok(ChatOutcome {
                    provider,
                    model,
                    reply,
                    latency_s,
                });
            }
            // Tất cả candidate đều thất bại. Nếu nguyên nhân là rate limit tạm
            // thời và còn ngân sách chờ, ngủ rồi thử lại thay vì bỏ cả lượt.
            if retryable_any && min_wait.is_finite() {
                let budget = self.rate_wait_s as f64;
                let sleep_s = min_wait.ceil().clamp(1.0, 120.0);
                if budget > 0.0 && waited_s + sleep_s <= budget {
                    let secs = sleep_s as u64;
                    eprintln!(
                        "[router] lỗi mạng tạm thời hoặc rate limit; chờ {secs}s rồi thử lại (đã chờ {waited_s:.0}s/{budget:.0}s)"
                    );
                    std::thread::sleep(std::time::Duration::from_secs(secs));
                    waited_s += sleep_s;
                    continue;
                }
            }
            return Err(RouterError::AllFailed(errors));
        }
    }
}

fn has_api_key(env_name: Option<&str>) -> bool {
    if std::env::var("HARNESS_API_KEY").is_ok() {
        return true;
    }
    match env_name {
        Some(name) => std::env::var(name).is_ok(),
        None => false,
    }
}

/// Số vòng xoay candidate khi model trả phản hồi rỗng (200 OK nhưng không
/// content/tool call). Mỗi vòng thử một model/provider khác nhau.
const MAX_EMPTY_REPLY_ROUNDS: usize = 4;
/// Số vòng thử lại khi lỗi mạng tạm thời; đủ để vượt một cú rớt mạng ngắn.
const MAX_TRANSPORT_RETRIES: u32 = 8;
/// Chờ giữa hai vòng thử lại lỗi mạng.
const TRANSPORT_RETRY_WAIT_S: f64 = 5.0;

/// Lỗi mạng có khả năng tự hết (DNS, pipe, TLS, timeout) — khác với "connection
/// refused"/"no route" là lỗi cấu hình/không thể hồi phục trong vài giây.
fn is_transient_transport(message: &str) -> bool {
    let text = message.to_ascii_lowercase();
    // Lỗi cấu hình/không thể hồi phục trong vài giây: không chờ.
    const FATAL: &[&str] = &[
        "connection refused",
        "từ chối kết nối",
        "no route to host",
        "network is unreachable",
    ];
    if FATAL.iter().any(|needle| text.contains(needle)) {
        return false;
    }
    const NEEDLES: &[&str] = &[
        "could not resolve",
        "cannot resolve",
        "resolve host",
        "broken pipe",
        "connection reset",
        "recv failure",
        "kết nối đóng",
        "unexpected eof",
        "timed out",
        "timeout",
        "tls",
        "handshake",
        "temporarily unavailable",
    ];
    NEEDLES.iter().any(|needle| text.contains(needle))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::tests::FakeTransport;

    fn settings(health_path: &str) -> Settings {
        Settings {
            workdir: std::env::current_dir().unwrap(),
            session_home: std::env::temp_dir(),
            health_path: std::path::PathBuf::from(health_path),
            provider: "kilo".to_string(),
            model: "nvidia/nemotron-3.5-lightning:free".to_string(),
            base_url: None,
            pinned: false,
            allow_paid: false,
            approval: "suggest".to_string(),
        }
    }

    fn message(text: &str) -> Json {
        Json::Obj(std::collections::BTreeMap::from([
            ("role".to_string(), Json::Str("user".to_string())),
            ("content".to_string(), Json::Str(text.to_string())),
        ]))
    }

    #[test]
    fn cooling_model_goes_last() {
        let settings = settings("/tmp/harness-router-test.json");
        let catalog = Catalog::builtin();
        let mut health = HealthStore::new(None);
        health.record_failure(
            "kilo",
            "nvidia/nemotron-3.5-lightning:free",
            Some(429),
            true,
            Some(120.0),
            None,
        );
        health.record_success("kilo", "recursive/flint-v1.1:free", 1.0);
        let router = Router::new(&settings, &catalog, health);
        let candidates = router.candidates();
        assert_eq!(
            candidates.last(),
            Some(&(
                "kilo".to_string(),
                "nvidia/nemotron-3.5-lightning:free".to_string()
            ))
        );
        let position = |model: &str| {
            candidates
                .iter()
                .position(|(_, id)| id == model)
                .unwrap_or(usize::MAX)
        };
        assert!(
            position("recursive/flint-v1.1:free")
                < position("nvidia/nemotron-3.5-lightning:free")
        );
    }

    #[test]
    fn falls_back_to_next_candidate_after_failure() {
        let path = std::env::temp_dir().join("harness-router-fallback.json");
        let _ = std::fs::remove_file(&path);
        let settings = settings(path.to_str().unwrap());
        let catalog = Catalog::builtin();
        let health = HealthStore::new(Some(path.clone()));
        let transport = Arc::new(FakeTransport::default());
        transport.push(500, r#"{"error":{"message":"boom"}}"#);
        transport.push(
            200,
            r#"{"choices":[{"message":{"role":"assistant","content":"ok"}}]}"#,
        );
        let mut router = Router::with_transport(
            &settings,
            &catalog,
            health,
            Arc::clone(&transport) as Arc<dyn Transport>,
        );
        let outcome = router
            .chat(&[message("hi")], None, false, &mut |_, _| {})
            .unwrap();
        assert_eq!(outcome.reply.text(), "ok");
        assert_eq!(outcome.provider, "kilo");
        // Candidate đầu (nemotron) lỗi 500 nên phải bị đẩy khỏi vị trí đầu.
        assert_ne!(outcome.model, "nvidia/nemotron-3.5-lightning:free");
        assert!(router
            .health
            .snapshot()
            .iter()
            .any(|row| row.health.errors == 1 && row.health.last_status == Some(500)));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn falls_back_to_next_candidate_after_empty_reply() {
        let path = std::env::temp_dir().join("harness-router-empty.json");
        let _ = std::fs::remove_file(&path);
        let settings = settings(path.to_str().unwrap());
        let catalog = Catalog::builtin();
        let health = HealthStore::new(Some(path.clone()));
        let transport = Arc::new(FakeTransport::default());
        // Candidate đầu trả 200 OK nhưng message rỗng; candidate sau trả lời tốt.
        transport.push(
            200,
            r#"{"choices":[{"message":{"role":"assistant","content":""}}]}"#,
        );
        transport.push(
            200,
            r#"{"choices":[{"message":{"role":"assistant","content":"ok"}}]}"#,
        );
        let mut router = Router::with_transport(
            &settings,
            &catalog,
            health,
            Arc::clone(&transport) as Arc<dyn Transport>,
        );
        let outcome = router
            .chat(&[message("hi")], None, false, &mut |_, _| {})
            .unwrap();
        assert_eq!(outcome.reply.text(), "ok");
        assert_ne!(outcome.model, "nvidia/nemotron-3.5-lightning:free");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn waits_through_rate_limit_then_succeeds() {
        let path = std::env::temp_dir().join("harness-router-429.json");
        let _ = std::fs::remove_file(&path);
        let settings = settings(path.to_str().unwrap());
        let catalog = Catalog::builtin();
        let health = HealthStore::new(Some(path.clone()));
        let transport = Arc::new(FakeTransport::default());
        // Lượt đầu: mọi candidate đều 429 kèm Retry-After 1s.
        for _ in 0..6 {
            transport.push_with_headers(
                429,
                &[("retry-after", "1")],
                r#"{"error":{"message":"rate limited"}}"#,
            );
        }
        // Sau khi chờ, model đầu tiên trả lời bình thường.
        transport.push(
            200,
            r#"{"choices":[{"message":{"role":"assistant","content":"ok"}}]}"#,
        );
        let mut router = Router::with_transport(
            &settings,
            &catalog,
            health,
            Arc::clone(&transport) as Arc<dyn Transport>,
        );
        router.rate_wait_s = 5;
        let outcome = router
            .chat(&[message("hi")], None, false, &mut |_, _| {})
            .unwrap();
        assert_eq!(outcome.reply.text(), "ok");
        assert!(
            transport.requests.lock().unwrap().len() >= 5,
            "phải thử lại sau khi chờ"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn rate_limit_wait_is_bounded() {
        let path = std::env::temp_dir().join("harness-router-429-bound.json");
        let _ = std::fs::remove_file(&path);
        let settings = settings(path.to_str().unwrap());
        let catalog = Catalog::builtin();
        let health = HealthStore::new(Some(path.clone()));
        let transport = Arc::new(FakeTransport::default());
        for _ in 0..6 {
            transport.push_with_headers(
                429,
                &[("retry-after", "120")],
                r#"{"error":{"message":"rate limited"}}"#,
            );
        }
        let mut router = Router::with_transport(
            &settings,
            &catalog,
            health,
            transport as Arc<dyn Transport>,
        );
        router.rate_wait_s = 2;
        let error = router
            .chat(&[message("hi")], None, false, &mut |_, _| {})
            .unwrap_err();
        assert!(error.to_string().contains("đều thất bại"));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn all_failed_reports_each_candidate() {
        let path = std::env::temp_dir().join("harness-router-allfail.json");
        let _ = std::fs::remove_file(&path);
        let settings = settings(path.to_str().unwrap());
        let catalog = Catalog::builtin();
        let health = HealthStore::new(Some(path.clone()));
        let transport = Arc::new(FakeTransport::default());
        for _ in 0..4 {
            transport.push(503, r#"{"error":{"message":"down"}}"#);
        }
        let mut router = Router::with_transport(&settings, &catalog, health, transport);
        // Test này kiểm tra đường báo lỗi, không kiểm tra chờ rate limit.
        router.rate_wait_s = 0;
        let error = router
            .chat(&[message("hi")], None, false, &mut |_, _| {})
            .unwrap_err();
        let text = error.to_string();
        assert!(text.contains("đều thất bại"), "{text}");
        assert!(text.contains("down"), "{text}");
        let _ = std::fs::remove_file(&path);
    }

    /// Transport lỗi mạng N lần đầu rồi trả lời bình thường.
    struct FlakyTransport {
        remaining_failures: std::sync::Mutex<u32>,
        calls: std::sync::Mutex<usize>,
        message: &'static str,
    }

    impl Transport for FlakyTransport {
        fn name(&self) -> &'static str {
            "flaky"
        }

        fn execute(&self, _request: &http::Request) -> Result<http::Response, String> {
            *self.calls.lock().unwrap() += 1;
            let mut left = self.remaining_failures.lock().unwrap();
            if *left > 0 {
                *left -= 1;
                return Err(self.message.to_string());
            }
            Ok(http::Response::new(
                200,
                std::collections::BTreeMap::new(),
                Box::new(std::io::Cursor::new(
                    br#"{"choices":[{"message":{"role":"assistant","content":"ok"}}]}"#
                        .to_vec(),
                )),
            ))
        }
    }

    #[test]
    fn retries_transient_transport_error_instead_of_aborting() {
        let path = std::env::temp_dir().join("harness-router-flaky.json");
        let _ = std::fs::remove_file(&path);
        let settings = settings(path.to_str().unwrap());
        let catalog = Catalog::builtin();
        let health = HealthStore::new(Some(path.clone()));
        // 6 candidate: vòng đầu hỏng hết, vòng sau model đầu trả lời.
        let transport = Arc::new(FlakyTransport {
            remaining_failures: std::sync::Mutex::new(6),
            calls: std::sync::Mutex::new(0),
            message: "curl: (6) Could not resolve host: ai-gateway.kilo.ai",
        });
        let mut router = Router::with_transport(
            &settings,
            &catalog,
            health,
            Arc::clone(&transport) as Arc<dyn Transport>,
        );
        router.rate_wait_s = 60;
        let outcome = router
            .chat(&[message("hi")], None, false, &mut |_, _| {})
            .unwrap();
        assert_eq!(outcome.reply.text(), "ok");
        assert!(
            *transport.calls.lock().unwrap() >= 7,
            "phải thử lại sau sự cố mạng"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn connection_refused_is_not_retried() {
        let path = std::env::temp_dir().join("harness-router-refused.json");
        let _ = std::fs::remove_file(&path);
        let settings = settings(path.to_str().unwrap());
        let catalog = Catalog::builtin();
        let health = HealthStore::new(Some(path.clone()));
        let transport = Arc::new(FlakyTransport {
            remaining_failures: std::sync::Mutex::new(1000),
            calls: std::sync::Mutex::new(0),
            message: "curl: (7) Failed to connect: Connection refused",
        });
        let mut router = Router::with_transport(
            &settings,
            &catalog,
            health,
            Arc::clone(&transport) as Arc<dyn Transport>,
        );
        router.rate_wait_s = 3600;
        let error = router
            .chat(&[message("hi")], None, false, &mut |_, _| {})
            .unwrap_err();
        assert!(error.to_string().contains("đều thất bại"));
        let calls = *transport.calls.lock().unwrap();
        assert!(calls <= 6, "không được thử lại connection refused: {calls}");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn transient_transport_classification() {
        assert!(is_transient_transport(
            "curl (sạch LD_LIBRARY_PATH): curl: (6) Could not resolve host: x"
        ));
        assert!(is_transient_transport("curl: ghi body cho curl lỗi: Broken pipe"));
        assert!(is_transient_transport("TLS handshake timeout"));
        assert!(!is_transient_transport("Connection refused"));
        assert!(!is_transient_transport(
            "curl: kết nối đóng trước khi có response: Connection refused"
        ));
        assert!(!is_transient_transport("No route to host"));
    }
}
