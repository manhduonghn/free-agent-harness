# 06 — Context và session

> Context là tài nguyên khan hiếm nhất. Free model có context lớn (256K–1M) nhưng
> **output** và **rate limit** mới là thứ giết task. Quản lý context tốt = ít request
> hơn = sống lâu hơn với free tier.

---

## 1. Ngân sách token

```
context_window = model.context                 # lấy đúng ModelSpec.context
max_output     = min(cấu hình, model.max_output) # chừa vùng an toàn cho output
usable         = max(256, context_window - max_output)
input_budget   = usable * (1 - safety_margin)   # mặc định safety 5%
compact_at     = 0.65–0.75 * input_budget       # ngưỡng nén lịch sử
```

Ví dụ với Nemotron 3 Ultra free (1M context, 65K output, safety 5%):

```
usable       = 1.000.000 - 65.536 = 934.464 token
input_budget = 934.464 * 0.95     ≈ 887.741 token
compact_at   = 887.741 * 0.75     ≈ 665.805 token
```

Nhưng **không nên** nhồi đầy. Thực tế:

- Model free xử lý context dài chậm và dễ loãng.
- Mỗi token input vẫn tính vào rate limit (một số provider).
- Mục tiêu: giữ context **< 100K** cho task thường, chỉ mở rộng khi cần đọc file lớn.

Code: `harness/config.py` resolve `Settings.context_limit`/`max_tokens` theo model;
`harness/context.py::build_context` tính `budget_tokens` và `threshold_tokens`.

### 1.1 Ước lượng token

- MVP: `tokens ≈ chars / estimate_chars_per_token` (mặc định 3.5, hỗn hợp Việt/Anh/code).
- Chuẩn: tokenizer thật từ compute core.
- Luôn cộng thêm safety margin (mặc định 5%).

---

## 2. Thứ tự lắp context

```
1. System prompt (vai trò, quy tắc, môi trường, ngôn ngữ)
2. Tool definitions (JSON Schema)
3. Project instructions (`AGENTS.md` / `CLAUDE.md` / `.harness/...`) — do
   `brain.py` nạp và đặt ưu tiên cao; xem
   [`12-bo-nao-lam-viec.md`](12-bo-nao-lam-viec.md).
4. Tóm tắt các lượt cũ (nếu đã compaction)
5. Các lượt gần đây (user/assistant/tool) — theo thứ tự
6. Yêu cầu hiện tại của user
7. (tuỳ chọn) File/đoạn retrieval liên quan
```

Không bao giờ cắt mục 1, 2, 6. Cắt từ 5 lên 4 lên 7.

---

## 3. Message model nội bộ

```jsonc
{
  "role": "user" | "assistant" | "tool" | "system",
  "content": "string hoặc mảng block",
  "tool_calls": [ { "id": "...", "name": "...", "arguments": {...} } ],
  "tool_call_id": "...",       // cho role=tool
  "reasoning": "...",          // không gửi lại cho provider nếu không cần
  "meta": {
    "model": "...",
    "provider": "...",
    "tokens": 123,
    "ts": "..."
  }
}
```

Quy tắc:

- `reasoning` **không** đưa vào context lượt sau (trừ khi model yêu cầu), để tiết
  kiệm token và tránh rò rỉ.
- `tool_calls` của assistant phải giữ `id` khớp với `tool` message.
- Khi fallback sang model khác, giữ nguyên lịch sử đã chuẩn hoá.

---

## 4. Compaction và trí nhớ nhiều tầng

Code: `rust/crates/harness-host/src/memory.rs`. Memory lưu trong
`$HARNESS_HOME/memory.json` (mặc định
`~/.local/share/free-harness/memory.json`), bật/tắt bằng `[memory]` trong
`config/harness.toml`. Bản Rust dùng JSON thay vì SQLite để không cần crate
ngoài trên Android; tìm kiếm bằng từ khoá + vector hashing trong bộ nhớ.

### 4.1 Bốn tầng

| Tầng | Nội dung | Nơi lưu |
| --- | --- | --- |
| **L0 — Active context** | Yêu cầu hiện tại, tool result gần nhất, bước đang chạy | Dựng lại mỗi lượt từ session, không lưu file |
| **L1 — Working memory** | Mục tiêu, kế hoạch, quyết định, TODO, lỗi đang xử lý, file đã sửa | `memory.json`, cập nhật tăng dần từ event log |
| **L2 — Episodic memory** | Tóm tắt phần lịch sử đã nén, kinh nghiệm phiên trước | `memory.json` (mỗi phiên một summary, upsert) |
| **L3 — Semantic memory** | Kiến thức/quy tắc dự án, sự kiện dài hạn | `memory.json`, tìm kiếm từ khóa + vector |

L0–L3 được chèn vào system prompt trong mục "Trí nhớ nhiều tầng (tự động)",
giới hạn bởi `memory.max_context_tokens` (mặc định 1600) và tối đa 40% ngân sách
input.

### 4.2 Kích hoạt và thuật toán

Kích hoạt khi `used_tokens > compact_at * input_budget` (mặc định 75%; đặt
65–75% trong `[context] compact_at`).

```
1. Giữ nguyên: system prompt + yêu cầu hiện tại.
2. Giữ N message gần nhất (mặc định 8), không cắt vào giữa cụm
   assistant(tool_calls) + tool result.
3. Với phần cũ:
   a. Tóm tắt heuristic (không gọi thêm model): mục tiêu, quyết định, TODO,
      lỗi chưa xử lý, file đã sửa, diễn biến gần nhất.
   b. Ghi/cập nhật một bản ghi L2 cho phiên (dedupe theo session_id).
   c. Không xoá `events.jsonl` gốc; chỉ nén phần gửi model.
4. Nếu vẫn vượt ngân sách, cắt thêm message cũ từ đầu, giữ ít nhất 1 message.
5. Ghi event `context.compacted` + `memory.compacted`.
```

### 4.3 L1 được rút tự động

`MemoryStore.sync_session` đọc event mới (theo `seq`, lưu mốc trong bảng
`memory_sync`) và ghi:

- `user.message` → mục tiêu phiên (giữ câu đầu tiên; cập nhật khi có
  `Mục tiêu:`/`Goal:` rõ ràng) + TODO dạng `TODO: ...`, `- [ ] ...`.
- `assistant.message` → kế hoạch (`Kế hoạch: ...` / `Plan: ...`), quyết định
  (`Quyết định: ...` / `Decision: ...`), TODO.
- `tool.call` `todo` → TODO kèm trạng thái.
- `tool.call` `write`/`edit` → file đã sửa.
- `tool.result` lỗi → error đang xử lý; lần chạy lại cùng path/command thành
  công → tự đánh dấu `resolved`.

### 4.4 Tìm kiếm và làm sạch

- **Từ khóa trước**: FTS5 (`unicode61 remove_diacritics 2`), fallback `LIKE`.
- **Vector sau**: vector hashing cục bộ 64 chiều để xếp lại/ mở rộng ứng viên.
  Đây là vector từ vựng, không phải embedding ngữ nghĩa; không gọi mạng.
- **Cập nhật/xoá**: `MemoryStore.update`, `forget` (mềm/cứng), `prune` đánh dấu
  `stale` cho mục cũ không phải goal/decision/rule.
- CLI: `harness memory "từ khóa"`, `--stats`, `--forget ID`, `--prune [ngày]`,
  `--add "..."`.

### 4.5 Không compaction bằng cách "quên" tool result gần nhất

Tool result gần nhất thường là thứ model cần để bước tiếp. Nếu buộc phải cắt, cắt
theo **tuổi** và **kích thước**, không cắt theo vị trí.

### 4.6 Kết quả kiểm chứng trong context

Execution Verification Engine (`rust/crates/harness-host/src/verify.rs`) ghi event
riêng thay vì tạo tool result giả:

- `verify.directive` được `Session.messages()` chuyển thành message `user` để
  model thấy nhắc nhở ở lượt kế tiếp.
- `verify.auto_test` lưu lệnh, exit code và output rút gọn; không chen một
  `role=tool` mồ côi vào lịch sử.
- `verify.issue`, `verify.checked`, `verify.completed` phục vụ telemetry/UI và
  quyết định `verified` trong `TurnResult`.
- Hết `max_repair_rounds` mà vẫn còn block: ghi `turn.aborted` với
  `reason=verify`, outcome `verify`, **không** ghi `turn.done`.
- Row `idle` trong `/messages` mang `verify {blocks, warnings, repair_rounds,
  can_complete, verified}` để UI giải thích lượt dừng/chưa có bằng chứng.
- `read` file rỗng hoặc offset vượt EOF không tính là đã review nội dung; file
  rỗng hợp lệ dùng `git add -N` + `git diff`.

---

## 5. Cắt tool output

| Tool | Chiến lược |
| --- | --- |
| `read` | tối đa 2000 dòng; ưu tiên vùng quanh offset |
| `grep` | tối đa 100 match; kèm `... N more` |
| `bash` | head 16KB + tail 16KB, chèn `[...truncated...]` |
| `glob` | tối đa 200 path |
| `search` | tối đa 10 kết quả RSS (title + URL + snippet) |
| `fetch` | tối đa `max_bytes` (mặc định 32KB, trần 120KB), chuyển HTML → text |

Nếu output bị cắt, **nói rõ** trong text trả cho model:

```
[output truncated: 18234 bytes → 32768 bytes; dùng offset/limit để đọc tiếp]
```

---

## 6. Retrieval (tuỳ chọn)

Khi workspace lớn:

1. Chunk file (theo dòng/blank line, 200–500 token).
2. Embed bằng model embedding (local hoặc API free nếu có).
3. Lưu vector + metadata (path, hash, mtime).
4. Mỗi lượt: embed query → cosine top-k → rerank → chèn vào context.
5. Vô hiệu hoá chunk khi file đổi hash.

Hiện tại L3 dùng **vector hashing cục bộ** (từ vựng) để xếp hạng, chưa phải
embedding ngữ nghĩa. Muốn retrieval file thật, thêm embedding provider và dùng
lại API `MemoryStore.search`/`remember`.

Không bật retrieval ở MVP; chỉ dùng `grep`/`glob`.

---

## 7. Session store

### 7.1 Định dạng

- **JSONL append-only** cho MVP: dễ debug, dễ replay.
- **SQLite** khi cần query/index: bảng `sessions`, `events`, `messages`, `usage`.
- Không lưu state ẩn ngoài event.

### 7.2 Cấu trúc thư mục

```
~/.local/share/free-harness/
├── sessions/
│   └── ses_20261208_abc/
│       ├── events.jsonl
│       ├── meta.json
│       └── blobs/            # output lớn, file snapshot
├── memory.json               # L1/L2/L3 (keyword + vector hashing)
└── index.sqlite              # tuỳ chọn
```

### 7.3 Vòng đời

```
created ──► running ──► idle ──► archived
                 │
                 └─► failed / cancelled
```

- Resume: đọc `events.jsonl`, rebuild state, tiếp tục.
- Branch: copy session đến `seq`, đổi `parent_id`.
- Export: Markdown/JSON.
- Xoá: xoá thư mục; không để lại index rác.

### 7.4 Blob

Tool output lớn (log, file) lưu thành blob, event chỉ giữ `sha256` + `size` + `preview`.
Model chỉ thấy preview; nếu cần đọc tiếp, gọi tool.

---

## 8. Usage accounting

Ghi theo từng request:

```jsonc
{
  "provider": "kilo",
  "model": "nvidia/nemotron-3-ultra-550b-a55b:free",
  "input_tokens": 12000,
  "output_tokens": 800,
  "cached_tokens": 0,
  "reasoning_tokens": 300,
  "requests": 1,
  "est_cost_usd": 0
}
```

Tổng hợp theo:

- Phiên.
- Ngày (để so với quota).
- Provider (để phát hiện 429 sắp tới).

Hiển thị cho user: `đã dùng 37/200 request Kilo trong giờ này`.

---

## 9. Replay và test

Vì session là event log:

- **Replay deterministic**: phát lại event, không gọi provider.
- **Golden test**: so sánh chuỗi event với snapshot.
- **Tool test**: chạy tool thật trong tmpdir, so output.
- **Fault injection**: chèn 429/timeout/hỏng JSON vào stream để test loop.

---

## 10. Đồng bộ và khoá

- Một session chỉ một writer. Dùng file lock (`flock`) hoặc lock trong process.
- Ghi event theo `seq` tăng dần; `fsync` theo batch (mỗi 10 event hoặc 1s).
- Nếu process chết: lần sau đọc đến event cuối hợp lệ, bỏ dòng hỏng cuối.

---

## 11. Checklist

- [x] Budget tính theo `model.context`, `max_output` và safety margin.
- [x] Compaction không cắt yêu cầu hiện tại.
- [x] Tóm tắt giữ mục tiêu, quyết định, TODO, lỗi chưa xử lý.
- [x] Memory L1/L2/L3 lưu `memory.json` (JSON, không cần SQLite), có tìm kiếm từ khóa trước + vector sau.
- [x] Có API cập nhật/xoá/prune memory lỗi thời.
- [ ] Budget tính cả tool schema + system prompt theo tokenizer thật (hiện ước lượng).
- [x] Tool output luôn có dấu hiệu truncation (read cắt dòng có marker; tool output cắt đầu+cuối).
- [x] Session replay được từ JSONL (`harness replay`), có `rollback` cho file bị `write`/`edit`.
- [x] `[logging].redact_secrets` và `keep_blobs` được thực thi; `keep_blobs = false` thay blob > 8K bằng marker.
- [x] `reasoning` không bị gửi lại mặc định.
- [ ] Usage khớp với header/`usage` của provider (sai số < 5%).
- [ ] Có lock chống hai process ghi cùng session.
