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
        out.sort_by(|a, b| {
            let a_available = self.health.available(&a.0, &a.1);
            let b_available = self.health.available(&b.0, &b.1);
            (!a_available)
                .cmp(&(!b_available))
                .then_with(|| {
                    self.health
                        .score(&a.0, &a.1)
                        .partial_cmp(&self.health.score(&b.0, &b.1))
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .then_with(|| {
                    self.health
                        .cooldown_left(&a.0, &a.1)
                        .partial_cmp(&self.health.cooldown_left(&b.0, &b.1))
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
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
        loop {
            let candidates = self.candidates();
            if candidates.is_empty() {
                return Err(RouterError::NoCandidate);
            }
            let mut errors = Vec::new();
            // Cửa sổ rate limit ngắn nhất trong lượt này; dùng để quyết định
            // có đáng chờ rồi thử lại hay không.
            let mut min_wait = f64::INFINITY;
            let mut retryable_any = false;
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
            // Tất cả candidate đều thất bại. Nếu nguyên nhân là rate limit tạm
            // thời và còn ngân sách chờ, ngủ rồi thử lại thay vì bỏ cả lượt.
            if retryable_any && min_wait.is_finite() {
                let budget = self.rate_wait_s as f64;
                let sleep_s = min_wait.ceil().clamp(1.0, 120.0);
                if budget > 0.0 && waited_s + sleep_s <= budget {
                    let secs = sleep_s as u64;
                    eprintln!(
                        "[router] mọi model free đang bận/rate limit; chờ {secs}s rồi thử lại (đã chờ {waited_s:.0}s/{budget:.0}s)"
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
            transport.requests.lock().unwrap().len() >= 7,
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
}
