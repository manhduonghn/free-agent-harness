# ADR 0001 — Chọn ngôn ngữ cho harness

- **Trạng thái:** cập nhật
- **Ngày:** 2026-12-11

## Bối cảnh

Cần harness chạy ổn định trên desktop và Android/Termux, build/release đơn giản.

## Quyết định

Dùng **Rust thuần (single binary)** cho cả host và compute core.

- Host: HTTP/SSE, router, tool runtime, sandbox, session, CLI/serve/UI.
- Compute core: cosine top-k + softmax chạy in-process trong binary.

## Lý do

- Một toolchain, cross-compile Android arm64 ổn định.
- Một binary, không cần thư viện động/FFI.
- Đủ nhanh cho nhu cầu hiện tại.

## Hệ quả

- Bỏ phụ thuộc toolchain cũ và ABI động.
- Khi cần tối ưu sâu hơn, tối ưu trực tiếp trong Rust.
