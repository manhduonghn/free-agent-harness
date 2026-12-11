# 00 — Tổng quan

## 1. "Harness" là gì?

Một **agent harness** là phần mềm đứng giữa người dùng và model AI. Model chỉ sinh ra
text/tool call; harness chịu trách nhiệm:

```
người dùng
   │  prompt
   ▼
┌──────────────────────────────────────────────┐
│                 HARNESS                      │
│                                              │
│  session ──► context builder ──► provider    │
│      ▲                              │        │
│      │                         stream/text   │
│      │                              ▼        │
│  event log ◄── tool runtime ◄── parse call   │
│      │              │                        │
│      │         sandbox + quyền               │
│      ▼              ▼                        │
│   UI/CLI      filesystem, shell              │
└──────────────────────────────────────────────┘
```

Nói cách khác: **model là CPU, harness là operating system**. Cùng một model có thể
được dùng bởi nhiều harness; cùng một harness có thể đổi model bất cứ lúc nào.

## 2. Vì sao một harness riêng?

Một agent hoàn chỉnh thường gồm TUI + server + session store + provider auth +
toolset + plugin. Những hệ sinh thái đóng như vậy rất mạnh, nhưng:

- Phụ thuộc vào một binary/loader cụ thể — trên Android thường phải có path map,
  shim exec và thư viện hệ thống đi kèm.
- Muốn thêm provider free mới phải chờ upstream hoặc viết plugin.
- Khó kiểm soát chính xác ngân sách token/rate limit và chính sách sandbox.

Một harness riêng cho phép:

- Chọn model theo **chính sách của mình** (free trước, trả phí sau).
- Toolset tối giản, sandbox chặt, phù hợp thiết bị yếu.
- Tiến hoá từng lớp, không "big bang".

## 3. Kiến trúc một dòng

> **Event-sourced agent loop + provider router + sandboxed tool runtime + context
> budget + compute core Rust.**

Chi tiết ở [`02-kien-truc-harness.md`](02-kien-truc-harness.md).

## 4. Vì sao dùng model free?

Vì chi phí bằng 0 và chất lượng đã đủ:

- **Nemotron 3 Ultra (free)**: 550B MoE, 55B active, context 1M, tool calling — được
  thiết kế cho agentic workflow.
- **Nemotron 3.5 Lightning (free)**: 1M context, nhanh, thay thế Tinsel Alpha đã bị rút
  khỏi catalog ngày 2026-12-09.
- **Flint 1.1 (free)**: model mã nguồn mở cho coding agent, 262K context.
- **Particle-1 (free)**: post-train từ DeepSeek V4.1 Flash, tối ưu terminal/codebase.
- **Gemma 4 26B/31B (free)**: đa phương thức, function calling, 262K.
- **DeepSeek V4.1 Flash**: qua các host free (Token Harbor, APInex, Openference…).

Nhưng phải trả giá bằng:

- Rate limit thấp (Kilo 200 req/giờ/IP; OpenRouter 50 req/ngày).
- Model free có thể bị **log/telemetry/huấn luyện**.
- Độ ổn định tool calling thấp hơn model trả phí.
- Danh sách model xoay vòng vài ngày một lần.

## 5. Ba con số quyết định thành bại

| Chỉ số | Ý nghĩa | Cách xử lý |
| --- | --- | --- |
| **Request/giờ** | Kilo ~200, OpenRouter 50/ngày | Cache, gộp bước, fallback, nạp $10 OpenRouter nếu cần |
| **Tool-call reliability** | Tỉ lệ call đúng schema | Validate + repair + thử model khác |
| **Context/token** | 256K–1M nhưng output bị giới hạn | Compaction, cắt tool output, ưu tiên file liên quan |

> Kết luận: **đừng thiết kế cho "model mạnh nhất"**. Thiết kế cho "model yếu nhất mà
> vẫn hoàn thành task", rồi tận dụng model mạnh khi có.

## 6. Phạm vi tài liệu

| Tài liệu | Trả lời câu hỏi |
| --- | --- |
| `01-nghien-cuu-model-free.md` | Provider nào, free đến đâu, dùng thế nào? |
| `02-kien-truc-harness.md` | Các thành phần và hợp đồng giữa chúng? |
| `03-ngon-ngu-va-tensor-core.md` | Ghi chú quyết định ngôn ngữ/compute core (lịch sử) |
| `04-provider-va-dinh-tuyen.md` | Adapter, capability, failover, rate limit? |
| `05-tools-va-an-toan.md` | Tool schema, quyền, sandbox, prompt injection? |
| `06-context-va-session.md` | Ngân sách token, compaction, lưu phiên? |
| `07-lo-trinh-va-api.md` | Lộ trình và API cho chat app native? |

## 7. Tiêu chí "xong"

Một phiên bản dùng được (MVP) khi:

- [ ] Chạy được với ít nhất 2 provider free (Kilo + OpenRouter).
- [ ] Có 10 tool: `read`, `write`, `edit`, `bash`, `exec`, `glob`, `grep`, `ls`, `todo`,
  `question`.
- [ ] Path jail + approval mode hoạt động.
- [ ] Tool call sai schema được repair hoặc trả lỗi cho model, không crash.
- [ ] Fallback khi provider 429/5xx.
- [x] Session replay được từ event log (`harness replay`).
- [x] Có script cài phụ thuộc runtime/dev cho Termux, Linux và macOS (`scripts/install-deps.sh`).
- [x] Không rò secret vào prompt/log (redact trước provider + event log; `mode = "fail"` chặn gửi).
