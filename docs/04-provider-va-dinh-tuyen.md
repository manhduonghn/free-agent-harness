# 04 — Provider và định tuyến

Mục tiêu: thêm một provider/model chỉ bằng **một entry cấu hình**, không sửa lõi.

---

## 1. Hợp đồng Provider

```
trait Provider {
    fn id() -> String
    fn capabilities(model) -> Capability
    fn stream(req: ChatRequest) -> Stream<ProviderEvent>
    fn models() -> Vec<ModelInfo>          // từ /models, cache TTL
}
```

### 1.1 ChatRequest (chuẩn hoá nội bộ)

```jsonc
{
  "model": "nvidia/nemotron-3-ultra-550b-a55b:free",
  "messages": [
    {"role":"system","content":"..."},
    {"role":"user","content":"..."},
    {"role":"assistant","content":"...","tool_calls":[...]},
    {"role":"tool","tool_call_id":"call_1","content":"..."}
  ],
  "tools": [ /* JSON Schema */ ],
  "tool_choice": "auto",
  "stream": true,
  "temperature": 0.2,
  "max_tokens": 8192,
  "reasoning": {"effort": "low"}        // tuỳ chọn, có thể bị model từ chối
}
```

### 1.2 ProviderEvent

```
Delta { text }
ReasoningDelta { text }
ToolCallDelta { index, id?, name?, arguments_delta }
Usage { input, output, cached, reasoning }
Done { finish_reason }
Error { kind, status, retry_after_ms?, message }
```

---

## 2. Adapter OpenAI-compatible

Hầu hết provider free đều dùng chung wire format này.

### 2.1 Request

```
POST {base_url}/chat/completions
Authorization: Bearer {key}        # bỏ nếu provider cho anonymous
Content-Type: application/json
```

```jsonc
{
  "model": "...",
  "messages": [...],
  "tools": [...],
  "tool_choice": "auto",
  "stream": true,
  "stream_options": {"include_usage": true},
  "max_tokens": 8192,
  "temperature": 0.2
}
```

### 2.2 Response streaming (SSE)

```
data: {"id":"...","choices":[{"index":0,"delta":{"role":"assistant","content":"Xin"}}]}
data: {"id":"...","choices":[{"index":0,"delta":{"content":" chào"}}]}
data: {"id":"...","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"read","arguments":""}}]}}]}
data: {"id":"...","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"path\":"}}]}}]}
data: {"id":"...","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"a.ts\"}"}}]}}]}
data: {"id":"...","choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}
data: {"id":"...","choices":[],"usage":{"prompt_tokens":123,"completion_tokens":45}}
data: [DONE]
```

Parser phải:

- Ghép `tool_calls` theo `index`, không theo thứ tự xuất hiện.
- Chấp nhận `arguments` đến từng mảnh (có thể rỗng ở chunk đầu).
- Bỏ qua `data:` không phải JSON, giữ `[DONE]` làm tín hiệu kết thúc.
- Xử lý `content` dạng string **hoặc** mảng `[{type:"text",text:"..."}]`.
- Đọc `reasoning` / `reasoning_content` nếu có, nhưng không đưa vào `content`.
- Timeout theo **khoảng lặng** (ví dụ 60s không có chunk), không chỉ tổng thời gian.

### 2.3 Chuẩn hoá khác biệt

| Khác biệt | Cách xử lý |
| --- | --- |
| `reasoning` vs `reasoning_content` | Đọc cả hai, gộp vào `Thinking` |
| `content` là mảng | Nối các `text` |
| `tool_calls` thiếu `id` | Tự sinh `call_<n>` |
| `arguments` không phải JSON hợp lệ | Repair (xem §5) |
| Provider trả tool call trong `content` | Parse fallback (thẻ XML/JSON) |
| `usage` không có | Ước lượng bằng tokenizer |
| `finish_reason` lạ | Coi là `stop`, log lại |

---

## 3. Capability và model catalog

Mỗi model có metadata:

```jsonc
{
  "id": "nvidia/nemotron-3-ultra-550b-a55b:free",
  "provider": "kilo",
  "context": 1000000,
  "max_output": 65536,
  "tools": true,
  "vision": false,
  "reasoning": true,
  "strict_schema": false,
  "cost": {"input": 0, "output": 0},
  "free": true,
  "train_on_prompts": true,
  "updated_at": "2026-12-08T00:00:00Z"
}
```

Nguồn:

1. `GET /models` của provider (chuẩn hoá field).
2. Override trong `config/providers.toml`.
3. Kết quả probe thực tế (health).

---

## 4. Router

### 4.1 Đầu vào

```
needs = {
  tools: bool,
  vision: bool,
  min_context: int,
  max_output: int,
  privacy: "no-train" | "any",
  budget: free_only | allow_paid
}
```

### 4.2 Thuật toán chọn

```
candidates = catalog
  .filter(m => m.free || allow_paid)
  .filter(m => !needs.tools   || m.tools)
  .filter(m => !needs.vision  || m.vision)
  .filter(m => m.context >= needs.min_context)
  .filter(m => m.max_output >= needs.max_output)
  .filter(m => needs.privacy != "no-train" || !m.train_on_prompts)
  .filter(m => breaker.closed(m.provider))
  .filter(m => limiter.available(m))

sort by: score(health, latency, quality_tier, cost)
return first
```

### 4.3 Fallback chain (ví dụ)

```toml
[[route]]
name = "coding-free"
chain = [
  "kilo/nvidia/nemotron-3-ultra-550b-a55b:free",
  "kilo/nvidia/nemotron-3.5-lightning:free",
  "kilo/recursive/flint-v1.1:free",
  "openrouter/meta/muse-ember-1.1:free",
  "openrouter/nvidia/nemotron-3-ultra-550b-a55b:free",
  "kilo/kilo-auto/free",
]
```

Quy tắc:

- **Không** đặt model trả phí sau model free nếu `free_only = true` (tránh bị tính tiền).
- Mỗi lần fallback phát event `provider.fallback` để UI biết.
- Nếu tất cả fail: trả lỗi rõ ràng, không treo.

### 4.4 Chấm điểm model

```
score = w1 * quality_tier
      - w2 * error_rate
      - w3 * p95_latency
      - w4 * rate_limit_pressure
      - w5 * (train_on_prompts ? 1 : 0)
```

Trọng số cấu hình được; mặc định ưu tiên chất lượng cho coding, tốc độ cho tool
router.

---

## 5. Tool call repair

Model free thường trả JSON hỏng. Thứ tự xử lý:

1. **Parse trực tiếp** bằng JSON parser nghiêm ngặt.
2. **Cắt phần thừa**: bỏ text trước `{` đầu tiên và sau `}` cuối cùng.
3. **Sửa lỗi phổ biến**: dấu phẩy cuối, nháy đơn, `True/False/None`,
   escape xuống dòng.
4. **Schema-guided repair**: nếu thiếu field bắt buộc, thử điền từ ngữ cảnh
   (ví dụ `path` lấy từ câu nói của model) — nhưng **đánh dấu `repaired: true`**.
5. **Thử lại**: gửi lại cho model kèm lỗi schema, tối đa `max_repair_attempts = 2`.
6. **Từ chối**: trả `tool_result` lỗi có cấu trúc để model tự sửa ở lượt sau.

Không bao giờ "đoán" tham số nguy hiểm (`bash.command`, `write.content`). Nếu thiếu,
trả lỗi.

---

## 6. Rate limit và circuit breaker

### 6.1 Rate limiter

- Token bucket theo `provider` và `provider/model`.
- Mặc định đồng bộ với giới hạn công bố:
  - Kilo: 200/giờ/IP → ~0,055 req/s, burst 5.
  - OpenRouter free: 20/phút, 50/ngày.
- Tôn trọng header `Retry-After`, `X-RateLimit-Remaining`, `X-RateLimit-Reset`.
- Khi 429: backoff exponential + jitter, tối đa 3 lần, rồi fallback.

### 6.2 Circuit breaker

```
CLOSED ──(5 lỗi liên tiếp / 60s)──► OPEN
  ▲                                    │
  │                              (sau 60s)
  └────(probe OK)──── HALF_OPEN ◄──────┘
```

- `OPEN`: bỏ qua provider, chọn candidate kế tiếp.
- `HALF_OPEN`: cho 1 request probe.
- Phân biệt lỗi **retryable** (429, 500, 502, 503, 504, timeout) và **fatal**
  (400 schema, 401, 403, 404 model).

### 6.3 Phân loại lỗi

| Lỗi | Hành động |
| --- | --- |
| 400 `tool schema` | Repair request; không retry y nguyên |
| 401/403 | Vô hiệu hoá key/provider, báo user |
| 404 model | Bỏ model khỏi catalog tạm thời |
| 413 context | Compaction rồi retry 1 lần |
| 429 | Backoff + fallback |
| 5xx | Retry 2 lần + fallback |
| Timeout | Retry 1 lần + fallback |
| Stream đứt giữa chừng | Nếu đã có tool call đủ → dùng; nếu không → retry |

---

## 7. Config mẫu

Xem [`../config/providers.toml`](../config/providers.toml).

Điểm cần lưu ý:

- `base_url` có thể có hoặc không `/v1` — adapter chuẩn hoá.
- `auth = "none"` cho Kilo free.
- `extra_headers` cho các gateway cần header riêng.
- `quirks` đánh dấu provider cần streaming bắt buộc, cấm `reasoning_effort`, v.v.

---

## 8. Kiểm thử provider

Mỗi adapter cần bộ test:

1. Parse SSE mẫu (có/không `usage`, tool call nhiều mảnh).
2. Tool call JSON hỏng → repair đúng.
3. 429 → backoff, không spam.
4. Stream đứt → không treo.
5. Model trả `content` rỗng + `reasoning` → vẫn xử lý được.
6. Fallback giữ nguyên `tool_call_id` và lịch sử.

> Nguyên tắc: **provider chỉ là adapter, không chứa logic agent**. Mọi quyết định
> "thử model nào" nằm ở router; mọi quyết định "làm gì" nằm ở loop.
