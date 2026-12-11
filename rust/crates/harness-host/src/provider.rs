//! Provider OpenAI-compatible: dựng request, đọc JSON và SSE.
//!
//! Bám hợp đồng của `harness/providers.py`: cùng payload, cùng cách gộp
//! `tool_calls` theo `index`, cùng fallback một lần sang non-stream khi provider
//! từ chối stream. Khác biệt duy nhất là transport do [`crate::http`] quyết
//! định, nên test offline không cần mạng.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::config::ProviderSpec;
use crate::http::{Request, Response, Transport};
use crate::json::{self, Json};

#[derive(Debug, Clone)]
pub struct ProviderError {
    pub message: String,
    pub status: Option<u16>,
    pub retryable: bool,
    pub retry_after_s: Option<f64>,
}

impl ProviderError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            status: None,
            retryable: false,
            retry_after_s: None,
        }
    }

    pub fn network(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            status: None,
            retryable: true,
            retry_after_s: None,
        }
    }
}

impl std::fmt::Display for ProviderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for ProviderError {}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
    pub requests: u64,
}

#[derive(Debug, Clone)]
pub struct ChatReply {
    pub content: Option<String>,
    /// Giữ để hiển thị khi `--show-reasoning`; agent hiện chỉ dùng content.
    #[allow(dead_code)]
    pub reasoning: Option<String>,
    pub tool_calls: Vec<ToolCall>,
    pub model: String,
    pub usage: Usage,
}

impl ChatReply {
    #[allow(dead_code)]
    pub fn text(&self) -> String {
        self.content.clone().unwrap_or_default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeltaKind {
    Content,
    Reasoning,
}

impl DeltaKind {
    #[allow(dead_code)]
    pub fn label(self) -> &'static str {
        match self {
            DeltaKind::Content => "content",
            DeltaKind::Reasoning => "reasoning",
        }
    }
}

pub trait ChatClient: Send + Sync {
    fn chat(
        &self,
        model: &str,
        messages: &[Json],
        tools: Option<&Json>,
        stream: bool,
        on_delta: &mut dyn FnMut(DeltaKind, &str),
    ) -> Result<ChatReply, ProviderError>;
}

pub struct OpenAiClient {
    pub provider: String,
    pub base_url: String,
    pub api_key: Option<String>,
    pub transport: Arc<dyn Transport>,
    pub max_tokens: u64,
    pub temperature: f64,
}

impl OpenAiClient {
    pub fn new(
        provider: &str,
        base_url: &str,
        api_key: Option<String>,
        transport: Arc<dyn Transport>,
    ) -> Self {
        Self {
            provider: provider.to_string(),
            base_url: base_url.trim_end_matches('/').to_string(),
            api_key,
            transport,
            max_tokens: 8192,
            temperature: 0.2,
        }
    }

    /// Trả `None` nếu provider cần API key mà môi trường không có.
    pub fn from_spec(spec: &ProviderSpec, transport: Arc<dyn Transport>) -> Option<Self> {
        Self::from_spec_with_base(spec, &spec.base_url, transport)
    }

    /// Như [`Self::from_spec`] nhưng cho phép ghi đè base URL (`HARNESS_BASE_URL`),
    /// dùng cho provider tự dựng hoặc model server nội bộ `http://`.
    pub fn from_spec_with_base(
        spec: &ProviderSpec,
        base_url: &str,
        transport: Arc<dyn Transport>,
    ) -> Option<Self> {
        let api_key = if spec.auth == "bearer" {
            let env_name = spec
                .api_key_env
                .clone()
                .unwrap_or_else(|| "HARNESS_API_KEY".to_string());
            let key = std::env::var("HARNESS_API_KEY")
                .ok()
                .or_else(|| std::env::var(env_name).ok())?;
            if key.trim().is_empty() {
                return None;
            }
            Some(key)
        } else {
            std::env::var("HARNESS_API_KEY").ok()
        };
        Some(Self::new(&spec.id, base_url, api_key, transport))
    }

    fn headers(&self, stream: bool) -> Vec<(String, String)> {
        let mut headers = vec![
            ("Content-Type".to_string(), "application/json".to_string()),
            (
                "Accept".to_string(),
                if stream {
                    "text/event-stream".to_string()
                } else {
                    "application/json".to_string()
                },
            ),
            (
                "User-Agent".to_string(),
                format!("free-agent-harness/{}", env!("CARGO_PKG_VERSION")),
            ),
        ];
        if let Some(key) = &self.api_key {
            headers.push(("Authorization".to_string(), format!("Bearer {key}")));
        }
        if self.provider == "openrouter" {
            headers.push((
                "HTTP-Referer".to_string(),
                "https://example.invalid/free-agent-harness".to_string(),
            ));
            headers.push(("X-Title".to_string(), "free-agent-harness".to_string()));
        }
        headers
    }

    fn payload(
        &self,
        model: &str,
        messages: &[Json],
        tools: Option<&Json>,
        stream: bool,
    ) -> String {
        let mut map = BTreeMap::new();
        map.insert("model".to_string(), Json::Str(model.to_string()));
        map.insert("messages".to_string(), Json::Arr(messages.to_vec()));
        map.insert("stream".to_string(), Json::Bool(stream));
        map.insert("max_tokens".to_string(), Json::Num(self.max_tokens as f64));
        map.insert("temperature".to_string(), Json::Num(self.temperature));
        if stream {
            map.insert(
                "stream_options".to_string(),
                Json::Obj(BTreeMap::from([(
                    "include_usage".to_string(),
                    Json::Bool(true),
                )])),
            );
        }
        if let Some(tools) = tools {
            map.insert("tools".to_string(), tools.clone());
            map.insert("tool_choice".to_string(), Json::Str("auto".to_string()));
        }
        json::stringify(&Json::Obj(map))
    }

    fn execute(
        &self,
        model: &str,
        messages: &[Json],
        tools: Option<&Json>,
        stream: bool,
    ) -> Result<Response, ProviderError> {
        let body = self.payload(model, messages, tools, stream);
        let mut request = Request::new("POST", &format!("{}/chat/completions", self.base_url))
            .body(body.into_bytes());
        for (name, value) in self.headers(stream) {
            request = request.header(&name, &value);
        }
        let mut response = self
            .transport
            .execute(&request)
            .map_err(ProviderError::network)?;
        if !(200..300).contains(&response.status) {
            let detail = response
                .read_text()
                .map(|text| error_detail(&text))
                .unwrap_or_default();
            let retry_after_s = response
                .header("retry-after")
                .and_then(|value| value.trim().parse::<f64>().ok());
            return Err(ProviderError {
                message: format!("HTTP {}: {detail}", response.status),
                status: Some(response.status),
                retryable: retryable_status(response.status),
                retry_after_s,
            });
        }
        Ok(response)
    }

    pub fn chat(
        &self,
        model: &str,
        messages: &[Json],
        tools: Option<&Json>,
        stream: bool,
        on_delta: &mut dyn FnMut(DeltaKind, &str),
    ) -> Result<ChatReply, ProviderError> {
        let mut response = match self.execute(model, messages, tools, stream) {
            Ok(response) => response,
            Err(error) => {
                // Provider không nhận stream/stream_options: thử lại một lần không stream.
                let rejected = matches!(error.status, Some(400 | 404 | 422));
                if stream && rejected {
                    return self.chat(model, messages, tools, false, on_delta);
                }
                return Err(error);
            }
        };
        if stream {
            self.read_stream(&mut response, model, on_delta)
        } else {
            self.read_json(&mut response, model)
        }
    }

    fn read_json(&self, response: &mut Response, model: &str) -> Result<ChatReply, ProviderError> {
        let body = response.read_text().map_err(ProviderError::network)?;
        let data = json::parse(&body).map_err(|err| {
            ProviderError::new(format!("response không phải JSON ({err}): {}", truncate(&body, 300)))
        })?;
        if let Some(error) = data.get("error") {
            if !matches!(error, Json::Null) {
                return Err(ProviderError::new(format!(
                    "provider trả lỗi: {}",
                    json_detail(error)
                )));
            }
        }
        let choices = data
            .get("choices")
            .and_then(Json::as_arr)
            .filter(|choices| !choices.is_empty())
            .ok_or_else(|| {
                ProviderError::new(format!(
                    "response thiếu choices: {}",
                    truncate(&body, 400)
                ))
            })?;
        let message = choices[0]
            .get("message")
            .ok_or_else(|| ProviderError::new("response thiếu message"))?;
        Ok(ChatReply {
            content: normalize_content(message.get("content")),
            reasoning: message
                .get("reasoning")
                .or_else(|| message.get("reasoning_content"))
                .and_then(Json::as_str)
                .map(str::to_string),
            tool_calls: normalize_tool_calls(message.get("tool_calls")),
            model: data
                .get("model")
                .and_then(Json::as_str)
                .unwrap_or(model)
                .to_string(),
            usage: normalize_usage(data.get("usage")),
        })
    }

    fn read_stream(
        &self,
        response: &mut Response,
        model: &str,
        on_delta: &mut dyn FnMut(DeltaKind, &str),
    ) -> Result<ChatReply, ProviderError> {
        let mut content = String::new();
        let mut reasoning = String::new();
        let mut calls: BTreeMap<usize, ToolCall> = BTreeMap::new();
        let mut usage = Usage::default();
        let mut seen_model = model.to_string();
        let mut line = String::new();

        loop {
            line.clear();
            match response.read_line(&mut line) {
                Ok(0) => break,
                Ok(_) => {}
                Err(err) => return Err(ProviderError::network(format!("stream bị ngắt: {err}"))),
            }
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with(':') {
                continue;
            }
            let Some(payload) = trimmed.strip_prefix("data:") else {
                continue;
            };
            let payload = payload.trim();
            if payload == "[DONE]" {
                break;
            }
            let Ok(event) = json::parse(payload) else {
                continue;
            };
            if let Some(error) = event.get("error") {
                if !matches!(error, Json::Null) {
                    return Err(ProviderError::new(format!(
                        "stream trả lỗi: {}",
                        json_detail(error)
                    )));
                }
            }
            if let Some(value) = event.get("usage").filter(|value| value.as_obj().is_some()) {
                usage = normalize_usage(Some(value));
            }
            if let Some(name) = event.get("model").and_then(Json::as_str) {
                seen_model = name.to_string();
            }
            let Some(choice) = event
                .get("choices")
                .and_then(Json::as_arr)
                .and_then(|choices| choices.first())
            else {
                continue;
            };
            let Some(delta) = choice.get("delta") else {
                continue;
            };
            if let Some(text) = delta.get("content").and_then(Json::as_str) {
                if !text.is_empty() {
                    content.push_str(text);
                    on_delta(DeltaKind::Content, text);
                }
            }
            if let Some(think) = delta
                .get("reasoning")
                .or_else(|| delta.get("reasoning_content"))
                .and_then(Json::as_str)
            {
                if !think.is_empty() {
                    reasoning.push_str(think);
                    on_delta(DeltaKind::Reasoning, think);
                }
            }
            merge_tool_delta(&mut calls, delta.get("tool_calls"));
        }

        if content.is_empty() && reasoning.is_empty() && calls.is_empty() {
            return Err(ProviderError::network("stream rỗng"));
        }
        Ok(ChatReply {
            content: (!content.is_empty()).then_some(content),
            reasoning: (!reasoning.is_empty()).then_some(reasoning),
            tool_calls: calls.into_values().collect(),
            model: seen_model,
            usage,
        })
    }

    #[allow(dead_code)]
    pub fn list_models(&self) -> Result<Vec<Json>, ProviderError> {
        let mut request = Request::new("GET", &format!("{}/models", self.base_url));
        for (name, value) in self.headers(false) {
            request = request.header(&name, &value);
        }
        let mut response = self
            .transport
            .execute(&request)
            .map_err(ProviderError::network)?;
        if !(200..300).contains(&response.status) {
            let status = response.status;
            let detail = response
                .read_text()
                .map(|text| error_detail(&text))
                .unwrap_or_default();
            return Err(ProviderError::new(format!("HTTP {status}: {detail}")));
        }
        let body = response.read_text().map_err(ProviderError::network)?;
        let data = json::parse(&body)
            .map_err(|err| ProviderError::new(format!("JSON /models hỏng: {err}")))?;
        Ok(data
            .get("data")
            .and_then(Json::as_arr)
            .map(|items| items.to_vec())
            .unwrap_or_default())
    }
}

impl ChatClient for OpenAiClient {
    fn chat(
        &self,
        model: &str,
        messages: &[Json],
        tools: Option<&Json>,
        stream: bool,
        on_delta: &mut dyn FnMut(DeltaKind, &str),
    ) -> Result<ChatReply, ProviderError> {
        OpenAiClient::chat(self, model, messages, tools, stream, on_delta)
    }
}

// -- normalize ---------------------------------------------------------

fn retryable_status(status: u16) -> bool {
    matches!(status, 408 | 409 | 425 | 429 | 500 | 502 | 503 | 504)
}

fn truncate(text: &str, limit: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let head: String = text.chars().take(limit).collect();
    format!("{head}…")
}

fn json_detail(value: &Json) -> String {
    if let Some(text) = value.as_str() {
        return truncate(text, 800);
    }
    if let Some(message) = value.get("message").and_then(Json::as_str) {
        return truncate(message, 800);
    }
    truncate(&json::stringify(value), 800)
}

fn error_detail(body: &str) -> String {
    match json::parse(body) {
        Ok(data) => match data.get("error") {
            Some(error) => json_detail(error),
            None => data
                .get("message")
                .and_then(Json::as_str)
                .map(|text| truncate(text, 800))
                .unwrap_or_else(|| truncate(body, 800)),
        },
        Err(_) => truncate(body, 800),
    }
}

fn normalize_content(value: Option<&Json>) -> Option<String> {
    match value {
        Some(Json::Str(text)) if !text.is_empty() => Some(text.clone()),
        Some(Json::Arr(blocks)) => {
            let mut out = String::new();
            for block in blocks {
                match block {
                    Json::Str(text) => out.push_str(text),
                    Json::Obj(_) => {
                        let kind = block.get("type").and_then(Json::as_str).unwrap_or("");
                        if matches!(kind, "text" | "output_text") {
                            if let Some(text) = block.get("text").and_then(Json::as_str) {
                                out.push_str(text);
                            }
                        } else if let Some(text) = block.get("text").and_then(Json::as_str) {
                            out.push_str(text);
                        }
                    }
                    _ => {}
                }
            }
            (!out.is_empty()).then_some(out)
        }
        _ => None,
    }
}

fn normalize_tool_calls(value: Option<&Json>) -> Vec<ToolCall> {
    let Some(items) = value.and_then(Json::as_arr) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (index, call) in items.iter().enumerate() {
        let function = call.get("function");
        let name = function
            .and_then(|f| f.get("name"))
            .or_else(|| call.get("name"))
            .and_then(Json::as_str)
            .unwrap_or("");
        let arguments = function
            .and_then(|f| f.get("arguments"))
            .or_else(|| call.get("arguments"));
        let arguments = match arguments {
            Some(Json::Str(text)) => text.clone(),
            Some(Json::Null) | None => String::new(),
            Some(other) => json::stringify(other),
        };
        out.push(ToolCall {
            id: call
                .get("id")
                .and_then(Json::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| format!("call_{index}")),
            name: name.to_string(),
            arguments,
        });
    }
    out
}

fn merge_tool_delta(calls: &mut BTreeMap<usize, ToolCall>, deltas: Option<&Json>) {
    let Some(items) = deltas.and_then(Json::as_arr) else {
        return;
    };
    for (position, raw) in items.iter().enumerate() {
        let index = raw
            .get("index")
            .and_then(Json::as_u64)
            .map(|value| value as usize)
            .unwrap_or(position);
        let slot = calls.entry(index).or_insert_with(|| ToolCall {
            id: String::new(),
            name: String::new(),
            arguments: String::new(),
        });
        if let Some(id) = raw.get("id").and_then(Json::as_str) {
            if !id.is_empty() {
                slot.id = id.to_string();
            }
        }
        if let Some(function) = raw.get("function") {
            if let Some(name) = function.get("name").and_then(Json::as_str) {
                if !name.is_empty() && !slot.name.ends_with(name) {
                    slot.name.push_str(name);
                }
            }
            if let Some(arguments) = function.get("arguments").and_then(Json::as_str) {
                slot.arguments.push_str(arguments);
            }
        }
    }
}

fn normalize_usage(value: Option<&Json>) -> Usage {
    let Some(usage) = value else {
        return Usage {
            requests: 1,
            ..Usage::default()
        };
    };
    let reasoning_tokens = usage
        .get("completion_tokens_details")
        .and_then(|details| details.get("reasoning_tokens"))
        .and_then(Json::as_u64)
        .unwrap_or(0);
    Usage {
        input_tokens: usage
            .get("prompt_tokens")
            .and_then(Json::as_u64)
            .unwrap_or(0),
        output_tokens: usage
            .get("completion_tokens")
            .and_then(Json::as_u64)
            .unwrap_or(0),
        reasoning_tokens,
        requests: 1,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Cursor;
    use std::sync::Mutex;

    #[derive(Default)]
    pub struct FakeTransport {
        pub responses: Mutex<Vec<(u16, Vec<(String, String)>, String)>>,
        pub requests: Mutex<Vec<Request>>,
    }

    impl FakeTransport {
        pub fn push(&self, status: u16, body: &str) {
            self.responses
                .lock()
                .unwrap()
                .push((status, Vec::new(), body.to_string()));
        }

        pub fn push_with_headers(&self, status: u16, headers: &[(&str, &str)], body: &str) {
            self.responses.lock().unwrap().push((
                status,
                headers
                    .iter()
                    .map(|(name, value)| (name.to_string(), value.to_string()))
                    .collect(),
                body.to_string(),
            ));
        }
    }

    impl Transport for FakeTransport {
        fn name(&self) -> &'static str {
            "fake"
        }

        fn execute(&self, request: &Request) -> Result<Response, String> {
            self.requests.lock().unwrap().push(request.clone());
            let mut queue = self.responses.lock().unwrap();
            if queue.is_empty() {
                return Err("FakeTransport hết response".to_string());
            }
            let (status, headers, body) = queue.remove(0);
            Ok(Response::new(
                status,
                headers.into_iter().collect(),
                Box::new(Cursor::new(body.into_bytes())),
            ))
        }
    }

    fn client(transport: Arc<FakeTransport>) -> OpenAiClient {
        OpenAiClient::new("kilo", "https://example.invalid/api/v1", None, transport)
    }

    fn message(text: &str) -> Json {
        Json::Obj(BTreeMap::from([
            ("role".to_string(), Json::Str("user".to_string())),
            ("content".to_string(), Json::Str(text.to_string())),
        ]))
    }

    #[test]
    fn reads_json_reply_and_tool_call() {
        let transport = Arc::new(FakeTransport::default());
        transport.push(
            200,
            r#"{"model":"m","choices":[{"message":{"role":"assistant","content":"xin chào",
            "tool_calls":[{"id":"c1","type":"function","function":{"name":"read",
            "arguments":"{\"path\":\"a.txt\"}"}}]}}],
            "usage":{"prompt_tokens":10,"completion_tokens":5}}"#,
        );
        let reply = client(Arc::clone(&transport))
            .chat(
                "m",
                &[message("hi")],
                None,
                false,
                &mut |_, _| {},
            )
            .unwrap();
        assert_eq!(reply.content.as_deref(), Some("xin chào"));
        assert_eq!(reply.tool_calls.len(), 1);
        assert_eq!(reply.tool_calls[0].name, "read");
        assert_eq!(reply.tool_calls[0].arguments, r#"{"path":"a.txt"}"#);
        assert_eq!(reply.usage.input_tokens, 10);
        assert_eq!(reply.usage.output_tokens, 5);

        let requests = transport.requests.lock().unwrap();
        let body = String::from_utf8(requests[0].body.clone().unwrap()).unwrap();
        assert!(body.contains(r#""model":"m""#), "{body}");
        assert!(!body.contains("stream_options"), "{body}");
    }

    #[test]
    fn reads_sse_stream_and_merges_tool_deltas() {
        let transport = Arc::new(FakeTransport::default());
        transport.push(
            200,
            concat!(
                "data: {\"model\":\"m2\",\"choices\":[{\"delta\":{\"content\":\"Xin \"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"chào\"}}]}\n\n",
                ": keep-alive\n\n",
                "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c1\",",
                "\"function\":{\"name\":\"re\",\"arguments\":\"{\\\"pa\"}}]}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,",
                "\"function\":{\"name\":\"ad\",\"arguments\":\"th\\\":\\\"a.txt\\\"}\"}}]}}]}\n\n",
                "data: {\"usage\":{\"prompt_tokens\":7,\"completion_tokens\":3}}\n\n",
                "data: [DONE]\n\n"
            ),
        );
        let mut deltas = Vec::new();
        let reply = client(Arc::clone(&transport))
            .chat("m", &[message("hi")], None, true, &mut |kind, text| {
                deltas.push(format!("{}:{text}", kind.label()));
            })
            .unwrap();
        assert_eq!(reply.content.as_deref(), Some("Xin chào"));
        assert_eq!(reply.model, "m2");
        assert_eq!(reply.tool_calls.len(), 1);
        assert_eq!(reply.tool_calls[0].id, "c1");
        assert_eq!(reply.tool_calls[0].name, "read");
        assert_eq!(reply.tool_calls[0].arguments, r#"{"path":"a.txt"}"#);
        assert_eq!(reply.usage.input_tokens, 7);
        assert_eq!(
            deltas,
            vec!["content:Xin ", "content:chào"],
            "delta reasoning không được lẫn vào content"
        );

        let requests = transport.requests.lock().unwrap();
        let body = String::from_utf8(requests[0].body.clone().unwrap()).unwrap();
        assert!(body.contains(r#""stream":true"#), "{body}");
        assert!(body.contains("include_usage"), "{body}");
    }

    #[test]
    fn stream_rejected_falls_back_to_json() {
        let transport = Arc::new(FakeTransport::default());
        transport.push(422, r#"{"error":{"message":"stream not supported"}}"#);
        transport.push(
            200,
            r#"{"choices":[{"message":{"role":"assistant","content":"ok"}}]}"#,
        );
        let reply = client(Arc::clone(&transport))
            .chat("m", &[message("hi")], None, true, &mut |_, _| {})
            .unwrap();
        assert_eq!(reply.content.as_deref(), Some("ok"));
        let requests = transport.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        let first = String::from_utf8(requests[0].body.clone().unwrap()).unwrap();
        let second = String::from_utf8(requests[1].body.clone().unwrap()).unwrap();
        assert!(first.contains(r#""stream":true"#));
        assert!(second.contains(r#""stream":false"#));
    }

    #[test]
    fn http_error_keeps_status_and_retry_after() {
        let transport = Arc::new(FakeTransport::default());
        transport.push_with_headers(
            429,
            &[("Retry-After", "42")],
            r#"{"error":{"message":"rate limited"}}"#,
        );
        let error = client(Arc::clone(&transport))
            .chat("m", &[message("hi")], None, false, &mut |_, _| {})
            .unwrap_err();
        assert_eq!(error.status, Some(429));
        assert!(error.retryable);
        assert_eq!(error.retry_after_s, Some(42.0));
        assert!(error.message.contains("rate limited"), "{}", error.message);
    }

    #[test]
    fn empty_stream_is_retryable() {
        let transport = Arc::new(FakeTransport::default());
        transport.push(200, "data: [DONE]\n\n");
        let error = client(Arc::clone(&transport))
            .chat("m", &[message("hi")], None, true, &mut |_, _| {})
            .unwrap_err();
        assert!(error.retryable);
        assert!(error.message.contains("rỗng"), "{}", error.message);
    }

    #[test]
    fn tcp_stream_end_to_end() {
        use crate::http::{TcpTransport, Transport};
        use std::io::{BufRead, BufReader, Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut length = 0usize;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                    break;
                }
                if let Some((name, value)) = line.split_once(':') {
                    if name.eq_ignore_ascii_case("content-length") {
                        length = value.trim().parse().unwrap_or(0);
                    }
                }
            }
            let mut body = vec![0u8; length];
            reader.read_exact(&mut body).unwrap();
            assert!(String::from_utf8_lossy(&body).contains(r#""stream":true"#));
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n\
                  data: {\"choices\":[{\"delta\":{\"content\":\"qua TCP\"}}]}\n\n\
                  data: [DONE]\n\n",
            );
            let _ = stream.flush();
        });

        let transport: Arc<dyn Transport> = Arc::new(TcpTransport::default());
        let client = OpenAiClient::new("kilo", &format!("http://{address}"), None, transport);
        let mut deltas = Vec::new();
        let reply = client
            .chat("m", &[message("hi")], None, true, &mut |_, text| {
                deltas.push(text.to_string());
            })
            .unwrap();
        assert_eq!(reply.text(), "qua TCP");
        assert_eq!(deltas, vec!["qua TCP"]);
        server.join().unwrap();
    }
}
