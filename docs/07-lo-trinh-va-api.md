# 07 — Lộ trình và API cho chat app native

> Mục tiêu: một agent runtime độc lập, chạy được bằng CLI và cung cấp HTTP/SSE đủ
> ổn định để viết chat app native (Android, desktop, web) mà không phụ thuộc vào
> bất kỳ runtime bên ngoài nào.

---

## 1. Hiện trạng

```
┌────────────────────── client ──────────────────────┐
│ CLI (harness run)      Native app / Web UI          │
│        │                    │                       │
│        │              HTTP + SSE                    │
│        ▼                    ▼                       │
│  ┌─────────────────────────────────────────────┐    │
│  │ harness serve () · harness-host serve │    │
│  │  session JSONL · worker tuần tự · event bus │    │
│  └─────────────────────────────────────────────┘    │
│        │                                            │
│        ▼                                            │
│  router → provider OpenAI-compatible                │
└─────────────────────────────────────────────────────┘
```

- Host (`harness/`) là bản tham chiếu, chạy mọi nơi có .
- Host Rust (`rust/crates/harness-host/`) là bản triển khai cho binary/Android.
- Hai host dùng **cùng định dạng session JSONL** trong `$HARNESS_HOME/sessions`.
- Không có dependency runtime ngoài; chỉ thư viện chuẩn.

---

## 2. API native chat

Prefix chính: `/api/chat`. Các endpoint cũ `/api/session/*`, `/api/model`,
`/api/agent`, `/api/event` vẫn được giữ làm alias để client đời đầu không phải đổi.

### 2.1 Meta

| Method | Path | Mô tả |
| --- | --- | --- |
| GET | `/api/chat/health` | trạng thái server, model mặc định, approval mode |
| GET | `/api/chat/models` | danh sách model free/đang bật |
| GET | `/api/chat/agents` | danh sách agent (`build`, `plan`) |
| GET | `/api/chat/commands` | command builtin + `.harness/command(s)/*.md` |
| GET | `/api/chat/skills` | skill trong `.harness/skill(s)/*.md` |
| GET | `/api/chat/approvals?sessionID=` | yêu cầu phê duyệt đang chờ |
| GET | `/api/chat/forms?sessionID=` | câu hỏi đang chờ người dùng trả lời |
| GET | `/api/settings` | cài đặt harness + danh sách provider/token (không trả token) |
| POST | `/api/settings` | lưu provider/model/approval/stream/reasoning và `api_keys` |

### 2.2 Session

| Method | Path | Mô tả |
| --- | --- | --- |
| GET | `/api/chat/sessions?archived=&order=&limit=` | danh sách phiên |
| POST | `/api/chat/sessions` | tạo phiên (`{directory}` hoặc `{location:{directory}}`, tuỳ chọn `{agent,title}`) |
| GET | `/api/chat/sessions/:id` | metadata phiên |
| PATCH | `/api/chat/sessions/:id` | đổi `title`, `archived` |
| DELETE | `/api/chat/sessions/:id` | xoá phiên |
| GET | `/api/chat/sessions/:id/messages?order=&limit=&cursor=` | transcript phân trang |
| POST | `/api/chat/sessions/:id/messages` | gửi prompt (xếp hàng, trả ngay) |
| GET | `/api/chat/sessions/:id/events?after=&limit=` | event thô để replay/audit |
| POST | `/api/chat/sessions/:id/interrupt` | huỷ lượt đang chạy + huỷ approval chờ |
| POST | `/api/chat/sessions/:id/model` | đổi model (`{providerID, modelID}`) |
| POST | `/api/chat/sessions/:id/agent` | đổi agent (`{agent}`) |
| POST | `/api/chat/sessions/:id/command` | chạy command (`{name, text}`) |
| POST | `/api/chat/sessions/:id/skill` | chạy skill (`{name, text}`) |
| POST | `/api/chat/sessions/:id/approvals/:requestID` | trả lời phê duyệt (`{approved}`) |
| POST | `/api/chat/sessions/:id/forms/:requestID` | trả lời câu hỏi (`{answer}`) |
| GET | `/api/chat/sessions/:id/shells/:callID` | output/status của một lệnh bash |

SSE:

| Method | Path | Mô tả |
| --- | --- | --- |
| GET | `/api/chat/events?sessionID=` | stream sự kiện; lọc theo phiên nếu có |

### 2.3 Event stream

Mỗi dòng là `data: <json>`; server gửi `: ping` mỗi 15 giây.

```json
{"type": "server.connected", "data": {"sessionID": "ses_..."}}
{"type": "assistant.delta", "data": {"sessionID": "ses_...", "kind": "content", "text": "Xin"}}
{"type": "assistant.delta", "data": {"sessionID": "ses_...", "kind": "reasoning", "text": "..."}}
{"type": "approval.requested", "data": {"sessionID": "ses_...", "id": "apr_...", "action": "exec", "detail": "rm -rf build"}}
{"type": "approval.decided", "data": {"sessionID": "ses_...", "id": "apr_...", "approved": true, "timeout": false}}
{"type": "form.requested", "data": {"sessionID": "ses_...", "id": "frm_...", "question": "...", "options": ["..."]}}
{"type": "session.updated", "data": {"sessionID": "ses_...", "queued": true}}
```

- `assistant.delta` chỉ phát khi provider hỗ trợ stream; client nên nối text
  theo `sessionID` + `kind`.
- SSE phát từng chunk, nhưng `events.jsonl` gộp các chunk liên tiếp cùng `kind`
  thành event ~4 KB (`Session::append_delta`) để reasoning dài không làm phình
  log; thứ tự với event khác vẫn được giữ vì delta luôn được flush trước.
- `approval.requested` chặn tool cho tới khi client trả lời hoặc timeout 10 phút.
- Khi phiên bị interrupt, mọi approval/form đang chờ tự động bị huỷ.

### 2.4 Xác thực

Basic auth: user `harness`, password là secret do `serve` sinh hoặc truyền vào.
`--no-auth` chỉ nên dùng khi bind loopback và đã hiểu rủi ro.

```bash
harness serve -C . --port 8787
# link : http://harness:<secret>@127.0.0.1:8787/
```

Client native nên gửi header `Authorization: Basic ...` cho mọi request API.
SSE qua `EventSource` không gửi được header tuỳ biến; client native nên dùng
HTTP client có stream (OkHttp, `URLSession`, `fetch` + `ReadableStream`, v.v.)
hoặc dựa vào polling `/messages` khi chỉ có `EventSource`.

---

## 3. Lộ trình

### Phase 0 — Nền tảng (xong)

- [x] Session JSONL + replay + event schema.
- [x] Router provider OpenAI-compatible, fallback, health/cooldown.
- [x] Tool read/write/edit/bash/exec/glob/grep/ls/todo/question.
- [x] Path jail, secret scanner, approval CLI.
- [x] CLI `run`, `serve`, `replay`, `health`, `models`.

### Phase 1 — API native (xong)

- [x] `/api/chat/*` cho session, message, prompt, model, event.
- [x] SSE lọc theo `sessionID`, heartbeat.
- [x] Stream token `assistant.delta` ở cả host và Rust.
- [x] Approval/form chờ thật, endpoint trả lời, huỷ khi interrupt.
- [x] Command/skill đọc từ `.harness/`.
- [x] Shell follower đọc từ event `tool.call` + `tool.result`.

### Phase 2 — Ổn định (đang làm)

- [ ] Compaction bằng model + tokenizer thật (hiện cắt thô theo ngân sách ký tự).
- [ ] Nối lại stream bị đứt (retry có `Last-Event-ID`).
- [ ] Rate limit theo cửa sổ + quota ngày cho mọi provider (đã có cho provider
      khai báo `daily`).
- [ ] Đo trên 20–30 task thật; ghi tỉ lệ thành công và chi phí request.
- [~] Fault injection qua HTTP thật (429, timeout, JSON hỏng, stream đứt): đã có
      test offline cho parse/fallback/health.

### Phase 3 — Tính năng agent (sau MVP)

- [ ] Subagent/task song song có budget riêng.
- [ ] Attachment ảnh/file cho model đa phương thức.
- [ ] Skill/command có biến và frontmatter.
- [ ] Export/import session giữa các máy.
- [ ] Tuỳ chọn OAuth cho provider cần tài khoản.

### Phase 4 — Đóng gói và phát hành

- [ ] Binary Rust tĩnh cho Android/Termux, kèm UI web nhúng.
- [ ] Ký và phát hành; script cập nhật.
- [ ] Tài liệu vận hành, backup session, xoay secret.
- [ ] Benchmark cùng một máy giữa host cũ và Rust host.

---

## 4. Khoảng trống đã biết

| Tính năng | Trạng thái | Ghi chú |
| --- | :---: | --- |
| Chat streaming | ✅ | `assistant.delta` |
| Tool card / diff | ✅ | event `tool.call` / `tool.result` |
| Session list / resume | ✅ | JSONL |
| Permission UI | ✅ | approval + form qua SSE/HTTP |
| Command/skill | ✅ | đọc `.harness/` |
| Auto-compaction | ❌ | cần tokenizer/model |
| LSP diagnostics | ❌ | có thể gọi qua `bash` |
| MCP servers | ❌ | phase sau |
| Plugin ecosystem | ❌ | không nằm trong mục tiêu |
| Multi-agent `task` | ❌ | phase sau |
| Attachment (ảnh) | ❌ | phase sau |

---

## 5. Tiêu chí chấp nhận

| Chỉ số | Ngưỡng MVP | Ngưỡng tốt |
| --- | ---: | ---: |
| Task đơn giản hoàn thành | 60% | 80% |
| Tool call hợp lệ lần đầu | 80% | 95% |
| Crash/treo | 0 | 0 |
| Thời gian phản hồi đầu (free) | < 20s | < 8s |
| Request/task trung bình | < 30 | < 15 |
| Rò secret | 0 | 0 |
| Replay khớp | 100% | 100% |

Đo trên bộ 20–30 task cố định (bug fix nhỏ, thêm test, refactor, đọc hiểu code).

---

## 6. Rủi ro

| Rủi ro | Xác suất | Ảnh hưởng | Giảm thiểu |
| --- | :---: | :---: | --- |
| Free tier đổi chính sách | Cao | Cao | Config provider, nhiều fallback, local model |
| Model free tool call kém | Cao | Cao | Repair, chọn model theo task, thử nhiều model |
| Rate limit hết giữa task | Cao | Trung bình | Budget, cache, fallback, báo user |
| Android exec/loader phức tạp | Trung bình | Cao | Host Rust tĩnh, không phụ thuộc glibc lạ |
| Cross-compile Android | Thấp | Thấp | Rust target aarch64-linux-android |
| Prompt injection | Trung bình | Cao | Sandbox, approval, taint |
| Vi phạm ToS provider | Thấp | Cao | Đọc kỹ điều khoản, không dùng thương mại |

---

## 7. Việc nên làm ngay

1. Chạy `harness serve` và thử toàn bộ `/api/chat/*` bằng `curl`.
2. Viết client native tối thiểu: tạo phiên → gửi prompt → đọc SSE → render
   `assistant.delta`.
3. Bổ sung compaction + tokenizer trước khi dùng cho repo lớn.
4. Đo trên 5 task thật trước khi mở rộng tính năng.

> Ưu tiên vòng lặp agent và hợp đồng HTTP/SSE. UI chỉ nên phụ thuộc vào tài liệu
> API trong file này, không phụ thuộc vào chi tiết triển khai /Rust.
