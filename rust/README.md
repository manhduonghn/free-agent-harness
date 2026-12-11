# Rust harness-host

Host production nằm trong thư mục này.

> Đã có: provider OpenAI-compatible (JSON + SSE), vòng lặp agent với tool
> `read/write/edit/bash/exec/glob/ls/grep/todo/question` + `search/fetch` (mạng, có
> approval + SSRF guard), router free + health,
> session JSONL, web UI nhúng trong binary, memory L1-L3, verify engine, và
> compute core Rust (cosine top-k + softmax) tích hợp trong binary.

## Build

```bash
cd rust
cargo test --workspace
cargo build --release -p harness-host
./target/release/harness-host models
./target/release/harness-host health --json
./target/release/harness-host memory "verify" --layer L3
./target/release/harness-host core --json
./target/release/harness-host run "đọc README rồi tóm tắt 5 gạch đầu dòng"
./target/release/harness-host serve --port 8787 -C /duong/dan/repo
```

Provider HTTPS dùng chuỗi transport `curl → curl sạch LD_LIBRARY_PATH →
openssl s_client → TCP (chỉ http://)`. Lỗi linker/curl hỏng được phát hiện lúc
gọi thật, không chỉ lúc `--version`. Ép transport bằng
`HARNESS_HTTP=tcp|curl|openssl`; `HARNESS_CURL` / `HARNESS_OPENSSL` đổi binary,
`HARNESS_CAFILE` (hoặc `SSL_CERT_FILE` / `CURL_CA_BUNDLE`) chỉ file CA.

Chẩn đoán và tự sửa:

```bash
./target/release/harness-host doctor --network
./target/release/harness-host repair
```

## Lệnh

- `harness run "..."` — agent loop thật.
- `harness serve [--port 8787] [-C dir] [--secret PASS|--no-auth]` — web UI + API.
- `harness models` — in provider/model free.
- `harness health [--json] [--reset]` — xem/reset health.
- `harness memory ...` — quản lý bộ nhớ L1-L3.
- `harness doctor [--network]` — kiểm tra môi trường và transport TLS.
- `harness repair [--no-update] [--no-packages]` — chẩn đoán curl/TLS; tự cài
  `openssl`/`curl` bằng package manager khi không transport nào chạy, rồi tự
  update nếu còn transport tốt. `--no-update` chỉ chẩn đoán.
  `HARNESS_REPAIR_CMD` đổi lệnh sửa gói.
- `harness core [--json]` — tự kiểm tra compute core Rust (in-process).

## Cấu hình

- `config/providers.toml` — danh sách provider/model.
- `config/harness.toml` — agent/context/permissions/verify/memory/tools.
  `[tools.search]` bật tìm web qua RSS (mặc định Bing, không cần API key);
  `[tools.fetch]` mặc định tắt, bật khi cần đọc URL (có chặn SSRF).
- Env: `HARNESS_API_KEY`, `HARNESS_MODEL`, `HARNESS_BASE_URL`, `HARNESS_MAX_STEPS`,
  `HARNESS_HEALTH`, `HARNESS_ALLOW_PAID`, `HARNESS_SHELL`, `HARNESS_MEMORY`,
  `HARNESS_VERIFY*`.

## Ghi chú

- Single binary (`harness-host`/`harness`), không cần thư viện compute riêng.
- Android/Termux build dùng NDK clang (xem CI).
