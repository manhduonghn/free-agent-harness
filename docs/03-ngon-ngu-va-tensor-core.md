# 03 — Ghi chú compute core (lịch sử)

Quyết định hiện tại: **Rust single-binary**.

- Compute core (cosine top-k + softmax) được triển khai bằng Rust và tích hợp trực tiếp vào `harness-host`.
- Không dùng thư viện động/FFI..
- Lý do: đơn giản build/release, hoạt động ổn định trên Linux/Windows/Android arm64.

Xem ADR: [`../adr/0001-ngon-ngu.md`](../adr/0001-ngon-ngu.md).
