# Binary tải sẵn

## Cài bằng một lệnh (Termux / Linux x86_64)

```bash
curl -fsSL https://raw.githubusercontent.com/manhduonghn/free-agent-harness/main/install.sh | bash
```

Script sẽ:

1. Nhận diện Termux (Android arm64) hoặc Linux x86_64.
2. Tải binary mới nhất từ GitHub Releases và đối chiếu SHA256.
3. Cài `harness-host` vào `$PREFIX/bin` (Termux) hoặc `~/.local/bin`.
4. Mở server tại thư mục hiện tại và in **link kèm mật khẩu**.

Chỉ cài, không chạy:

```bash
curl -fsSL https://raw.githubusercontent.com/manhduonghn/free-agent-harness/main/install.sh | bash -s -- --no-start
```

Tùy chọn:

```bash
# workspace khác
... | bash -s -- --workspace /duong/dan/repo
# cài pre-release mới nhất của main
... | bash -s -- --version pre-release
# cài bản stable cụ thể
... | bash -s -- --version v0.1.3
# đổi thư mục cài
... | bash -s -- --dir "$HOME/bin"
```

Nếu máy chưa có `curl`, script tự chạy `pkg install -y curl` trên Termux.

Cập nhật lên bản mới: chạy lại đúng lệnh cài. Gỡ: `rm "$PREFIX/bin/harness-host"`
(hoặc `rm ~/.local/bin/harness-host` trên Linux).

---

Mỗi lần push `main`, GitHub Actions build và cập nhật **pre-release** `pre-release`
(rolling, luôn trỏ commit mới nhất). Mỗi lần push tag `v*` sẽ phát hành bản stable
riêng. Cả hai đều có binary cho:

| Nền tảng | Asset | Ghi chú |
| --- | --- | --- |
| Linux x86_64 | `harness-host-linux-x86_64.tar.gz` | glibc, chạy trên Ubuntu/Debian/Fedora |
| Android arm64 | `harness-host-android-aarch64.tar.gz` | Termux/Android aarch64, API 24+ |
| Windows x86_64 | `harness-host-windows-x86_64.zip` | Windows 10/11, cần `curl` có sẵn |

Tải pre-release (link ổn định, cập nhật mỗi commit):

- Trang: <https://github.com/manhduonghn/free-agent-harness/releases/tag/pre-release>
- Linux: <https://github.com/manhduonghn/free-agent-harness/releases/download/pre-release/harness-host-linux-x86_64.tar.gz>
- Android: <https://github.com/manhduonghn/free-agent-harness/releases/download/pre-release/harness-host-android-aarch64.tar.gz>
- Windows: <https://github.com/manhduonghn/free-agent-harness/releases/download/pre-release/harness-host-windows-x86_64.zip>
- SHA256: <https://github.com/manhduonghn/free-agent-harness/releases/download/pre-release/SHA256SUMS.txt>

Cài pre-release bằng script:

```bash
curl -fsSL https://raw.githubusercontent.com/manhduonghn/free-agent-harness/main/install.sh \
  | bash -s -- --version pre-release
```

Bản stable mới nhất: <https://github.com/manhduonghn/free-agent-harness/releases/latest>.

Mỗi release kèm `SHA256SUMS.txt`. UI web **đã nhúng trong binary**, không cần clone
repo hay thư mục `web/`.

---

## 1. Linux

```bash
tar -xzf harness-host-linux-x86_64.tar.gz
chmod +x harness-host-linux-x86_64
./harness-host-linux-x86_64 serve -C /duong/dan/repo
```

Mở dòng `link` in ra, dạng:

```text
http://harness:<secret>@127.0.0.1:8787/
```

## 2. Android / Termux

```bash
tar -xzf harness-host-android-aarch64.tar.gz
chmod +x harness-host-android-aarch64
```

Android cần gọi bằng **đường dẫn tuyệt đối**, nếu không linker báo
`expected absolute path`:

```bash
"$PWD/harness-host-android-aarch64" serve -C "$PWD"
```

Hoặc đặt vào `$PREFIX/bin` rồi gọi `harness-host` nếu PATH đã có thư mục đó.

## 3. Windows

Giải nén file zip, mở PowerShell/CMD tại thư mục vừa giải nén:

```powershell
.\harness-host-windows-x86_64.exe serve -C .
```

Mở link in ra bằng trình duyệt. Windows 10/11 có sẵn `curl` cho provider HTTPS.
Nếu SmartScreen cảnh báo, chọn "More info" → "Run anyway" sau khi đối chiếu SHA256.

---

## 4. Kiểm tra SHA256

Linux/Android:

```bash
sha256sum -c SHA256SUMS.txt
```

Windows PowerShell:

```powershell
Get-FileHash .\harness-host-windows-x86_64.zip -Algorithm SHA256
```

## 5. Tự build

Linux/Windows:

```bash
git clone https://github.com/manhduonghn/free-agent-harness.git
cd free-agent-harness/rust
cargo build --release -p harness-host
./target/release/harness-host serve -C .
```

Android (trên CI hoặc máy có NDK):

```bash
rustup target add aarch64-linux-android
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$NDK/toolchains/llvm/prebuilt/linux-x86_64/bin/aarch64-linux-android24-clang"
export CC_aarch64_linux_android="$CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER"
export AR_aarch64_linux_android="$NDK/toolchains/llvm/prebuilt/linux-x86_64/bin/llvm-ar"
cargo build --release -p harness-host --target aarch64-linux-android
```

Workflow: [`.github/workflows/release.yml`](../.github/workflows/release.yml). Job
`linux` chạy test trước khi build; `android`/`windows` chỉ build release.

## 6. Sự cố TLS trên Termux (curl hỏng)

Nếu log có dạng:

```text
kết nối đóng trước khi có response: CANNOT LINK EXECUTABLE "curl":
cannot locate symbol "SSL_set_quic_tls_early_data_enabled" referenced by ".../libcurl.so"
```

thì `curl` của Termux đang lệch phiên bản với `libssl`/`libcurl`. Harness tự
chuyển sang `openssl s_client` khi curl không chạy được, và bỏ
`LD_LIBRARY_PATH`/`LD_PRELOAD` khi gọi curl/openssl để tránh lấy nhầm thư viện
của môi trường khác. Nếu vẫn lỗi, cài hoặc nâng cấp rồi thử lại:

```bash
pkg upgrade
pkg reinstall curl openssl
curl --version
openssl version
```

Nếu cần cài lại harness mà `curl` vẫn hỏng, dùng `wget` hoặc `harness update`:

```bash
wget -qO- https://raw.githubusercontent.com/manhduonghn/free-agent-harness/main/install.sh | bash
harness update
```

`install.sh` và `harness update` tự kiểm tra HTTPS thật rồi mới dùng curl, nên
không chết theo curl hỏng.

Có thể ép transport để kiểm tra:

```bash
HARNESS_HTTP=openssl harness run "xin chào"
HARNESS_HTTP=curl harness run "xin chào"
HARNESS_CAFILE="$PREFIX/etc/tls/cert.pem" harness run "xin chào"
```

`HARNESS_HTTP=tcp` chỉ dùng cho endpoint `http://` nội bộ (không có TLS).

## 7. Giới hạn

- Binary Linux/Android cần glibc/bionic tương ứng; bản phát hành dùng toolchain CI.
- Windows chưa chạy `cargo test` trong CI (chỉ build); tool `bash` dùng `cmd /C`.
- Compute core (cosine top-k/softmax) được tích hợp trong binary (`harness core --json`).
- Free provider vẫn cần mạng và có thể đổi rate limit bất cứ lúc nào.
