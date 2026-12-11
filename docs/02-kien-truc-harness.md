# 02 — Kiến trúc harness

Mục tiêu: một lõi nhỏ, hợp đồng rõ, có thể thay provider và tool mà không sửa vòng lặp.

---

## 1. Sơ đồ tổng thể

```
┌──────────────────────────────────────────────────────────────────────┐
│                         FRONTEND (CLI / TUI / HTTP / Android)        │
│  gửi Prompt · nhận Event stream · phê duyệt tool · huỷ               │
└───────────────────────────────┬──────────────────────────────────────┘
                                │ Event (JSON)
┌───────────────────────────────▼──────────────────────────────────────┐
│                         SESSION (append-only log)                    │
│  message · tool_call · tool_result · approval · usage · error        │
└───────────────────────────────┬──────────────────────────────────────┘
                                │
┌───────────────────────────────▼──────────────────────────────────────┐
│                       AGENT LOOP (orchestrator)                      │
│  build context → pick model → stream → parse → execute → repeat      │
│  ngân sách: max_steps · max_tokens · max_wall_time · max_cost        │
└───────┬───────────────────────────────┬──────────────────────────────┘
        │                               │
┌───────▼─────────────┐       ┌─────────▼────────────────────────────┐
│  CONTEXT MANAGER    │       │           PROVIDER ROUTER            │
│  token budget       │       │  catalog · capability · health       │
│  compaction         │       │  rate limit · circuit breaker        │
│  retrieval/rerank   │       │  fallback chain                      │
└───────┬─────────────┘       └─────────┬────────────────────────────┘
        │                               │
┌───────▼─────────────┐       ┌─────────▼────────────────────────────┐
│  COMPUTE CORE       │       │        PROVIDER ADAPTERS             │
│  Rust core: compute      │       │  openai-compat · anthropic · local   │
│  tokenizer, sample, │       │  SSE parse · retry · usage           │
│  embedding, rerank  │       └─────────┬────────────────────────────┘
└─────────────────────┘                 │ HTTPS
                                        ▼
┌──────────────────────────────────────────────────────────────────────┐
│                         TOOL RUNTIME                                 │
│  registry · JSON Schema validate · permission gate · sandbox         │
│  read · write · edit · bash · exec · glob · grep · todo · task        │
│  search · fetch (mạng, qua approval + SSRF guard)                    │
└───────────────────────────────┬──────────────────────────────────────┘
                                │
                    filesystem · shell · network
```

---

## 2. Các thành phần và hợp đồng

### 2.1 Session — nguồn chân lý duy nhất

Session là một **append-only event log** (JSONL). Không có state ẩn. Mọi thứ UI thấy
đều suy ra từ log.

```jsonc
{"seq":1,"ts":"...","type":"session.created","data":{"id":"ses_...","cwd":"/work"}}
{"seq":2,"ts":"...","type":"user.message","data":{"text":"sửa lỗi test"}}
{"seq":3,"ts":"...","type":"assistant.message","data":{"model":"...","content":"...","reasoning":"..."}}
{"seq":4,"ts":"...","type":"tool.call","data":{"id":"call_1","name":"read","args":{"path":"src/a.ts"}}}
{"seq":5,"ts":"...","type":"tool.result","data":{"id":"call_1","ok":true,"output":"...","truncated":false}}
{"seq":6,"ts":"...","type":"usage","data":{"input":1234,"output":56,"requests":1}}
```

Lợi ích: replay, audit, export, test, và UI không cần giữ state phức tạp.

Chi tiết event: [`../schemas/event.schema.json`](../schemas/event.schema.json).

### 2.2 Agent Loop

Pseudo-code (minh hoạ):

```text
fn run_turn(session: Session, prompt: String, cfg: Config) raises -> TurnResult:
    session.append(UserMessage(prompt))
    var step = 0
    var budget = Budget.from(cfg)

    while step < cfg.max_steps and not budget.exhausted():
        # 1. Dựng context trong ngân sách token
        #    Prompt hệ thống do brain dựng: quy trình 6 bước, luật workspace,
        #    gợi ý kiểm chứng và trạng thái làm việc từ event log.
        let ctx = ContextBuilder.build(session, cfg.context)

        # 2. Chọn model theo capability + health + rate limit
        let model = Router.pick(ctx.needs, cfg.routing)

        # 3. Gọi provider, stream về event
        let stream = Provider.stream(model, ctx.request)
        var msg = AssistantMessage.empty(model.id)
        for event in stream:
            match event:
                Delta(text):        msg.content += text; session.emit(AssistantDelta(text))
                Delta(reasoning):   msg.reasoning += text
                ToolCallDelta(d):   msg.merge_tool_call(d)
                Usage(u):           budget.charge(u)
                Error(e):           raise ProviderError(e)

        session.append(msg)

        # 4. Không có tool call → kết thúc lượt
        if msg.tool_calls.is_empty():
            return TurnResult.done(msg)

        # 5. Validate + thực thi từng tool call
        for call in msg.tool_calls:
            let result = Tools.execute(call, ctx.cwd, cfg.permissions)
            session.append(ToolResult(call.id, result))

        step += 1

    return TurnResult.aborted("max steps hoặc hết ngân sách")
```

Điểm quan trọng:

- **Không bao giờ** thực thi song song các tool ghi file nếu chưa kiểm tra xung đột.
- Tool call lỗi schema **không làm chết loop**: trả lỗi cho model để nó sửa.
- Mỗi lượt có trần cứng: số bước, token, thời gian, số request.

### 2.3 Provider Router

Hợp đồng:

```
Request  = { model, messages, tools, tool_choice, stream, max_tokens, temperature }
Response = stream<Delta | ToolCallDelta | Usage | Done | Error>
```

Router chịu trách nhiệm:

1. **Capability match**: model có `tools` không? context đủ không? modality?
2. **Health**: probe gần nhất, tỉ lệ lỗi, latency.
3. **Rate limit**: token bucket theo provider/model, tôn trọng header `Retry-After`.
4. **Fallback chain**: thử model kế tiếp khi 429/5xx/timeout.
5. **Circuit breaker**: provider lỗi liên tiếp → mở mạch N phút.

Chi tiết: [`04-provider-va-dinh-tuyen.md`](04-provider-va-dinh-tuyen.md).

### 2.4 Tool Runtime

Mỗi tool là một struct:

```
Tool {
  name: String
  description: String
  schema: JSONSchema          # tham số
  permission: Permission      # read / write / exec / network
  timeout: Duration
  execute(args, ctx) -> ToolResult
}
```

Luồng:

```
tool_call
   │
   ├─ parse JSON          → lỗi? trả tool_result lỗi
   ├─ validate schema     → lỗi? trả lỗi kèm schema
   ├─ permission gate     → ask / deny / allow
   ├─ sandbox             → resolve path, kiểm tra cwd, giới hạn output
   ├─ execute             → timeout, kill process tree
   └─ truncate + hash     → tool_result
```

Chi tiết: [`05-tools-va-an-toan.md`](05-tools-va-an-toan.md).

### 2.5 Context Manager

Context có ngân sách cứng:

```
budget = model.context_length - max_output - safety_margin
```

Thứ tự ưu tiên khi cắt:

1. System prompt + tool schema (không cắt).
2. Yêu cầu hiện tại của user (không cắt).
3. Kết quả tool gần nhất (giữ nguyên, có thể truncate).
4. Các lượt gần đây (giữ).
5. Lượt cũ (tóm tắt).
6. File/retrieval (bỏ theo điểm liên quan).

Chi tiết: [`06-context-va-session.md`](06-context-va-session.md). Cách dựng
prompt hệ thống, nạp luật workspace và chế độ `plan`/`build`:
[`12-bo-nao-lam-viec.md`](12-bo-nao-lam-viec.md).

### 2.6 Compute core (Rust)

Chịu trách nhiệm các phép tính "nặng" và có thể tách khỏi I/O:

- Tokenizer (BPE) và đếm token chính xác cho từng model.
- Embedding + cosine similarity để chọn file/đoạn liên quan.
- Rerank tool output / file chunk.
- Sampling (top-k, top-p, min-p) nếu chạy model local.
- Nén context bằng ma trận attention/score (tuỳ chọn).

Chi tiết: [`03-ngon-ngu-va-tensor-core.md`](03-ngon-ngu-va-tensor-core.md).

---

## 3. Luồng một request (sequence)

```
User        Frontend      Loop        Context      Router      Provider     Tools
 │             │            │            │            │            │           │
 │─ prompt ───►│            │            │            │            │           │
 │             │─ run ─────►│            │            │            │           │
 │             │            │─ build ───►│            │            │           │
 │             │            │◄─ ctx ─────│            │            │           │
 │             │            │─ pick ─────────────────►│            │           │
 │             │            │◄─ model ────────────────│            │           │
 │             │            │─ stream ────────────────────────────►│           │
 │             │◄─ delta ───│◄─ delta ────────────────────────────│           │
 │             │            │◄─ tool_call ────────────────────────│           │
 │             │            │─ execute ──────────────────────────────────────►│
 │             │            │◄─ result ───────────────────────────────────────│
 │             │            │─ append tool_result ──►│            │           │
 │             │            │─ loop lại (gửi tool result cho model) ─────────►│
 │             │◄─ done ────│◄─ text ─────────────────────────────│           │
```

---

## 4. Trạng thái và chuyển trạng thái

```
IDLE ──prompt──► RUNNING ──done──► IDLE
                    │
                    ├─tool call──► WAITING_APPROVAL ──allow──► RUNNING
                    │                    └──deny──► RUNNING (trả lỗi cho model)
                    │
                    ├─provider error──► RETRYING ──ok──► RUNNING
                    │                      └─hết──► FAILED
                    │
                    └─user cancel──► CANCELLED
```

Mọi chuyển trạng thái phát event; UI chỉ render event, không tự đoán.

---

## 5. Ranh giới module (để thay thế từng lớp)

| Module | Có thể thay bằng | Ghi chú |
| --- | --- | --- |
| Frontend | CLI → TUI → Android UI | Không chứa logic agent |
| Session | SQLite / JSONL / remote | Hợp đồng event ổn định |
| Provider | Kilo ↔ OpenRouter ↔ local | Chỉ cần adapter |
| Tool runtime | bộ tool tối giản → mở rộng | Sandbox là bắt buộc |
| Compute core | Rust ↔ | Qua C ABI/JSON |

---

## 6. Quyết định thiết kế (tóm tắt)

| Quyết định | Lý do |
| --- | --- |
| Event-sourced session | Audit, replay, UI đơn giản |
| Router tách khỏi adapter | Failover không làm bẩn logic gọi API |
| Tool schema chuẩn JSON Schema | Validate được, sinh docs được, model nào cũng hiểu |
| Sandbox ở tầng tool, không ở prompt | Model không thể "hứa" tuân thủ |
| Compute core riêng | Tận dụng Rust mà không kéo I/O vào |
| Ngân sách cứng | Free tier chết nếu không kiểm soát |
