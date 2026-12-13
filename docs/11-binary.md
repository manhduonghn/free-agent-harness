# Binary tải sẵn

## Cài bằng một lệnh (Android/Termux, Linux x86_64/arm64)

```bash
curl -fsSL https://raw.githubusercontent.com/manhduonghn/free-agent-harness/main/install.sh | bash
```

Script sẽ:

1. Nhận diện libc (bionic/glibc/musl) và kiến trúc: Android arm64, Linux
   x86_64 hoặc Linux arm64 (glibc, ví dụ Ubuntu/proot trên Android).
2. Tải binary mới nhất từ GitHub Releases (kể cả rolling pre-release của
   `main`) và đối chiếu SHA256.
3. Cài `harness` vào `$PREFIX/bin` (Termux), `/usr/local/bin` hoặc `~/.local/bin`,
   đồng thời cài `config/harness.toml` + `config/providers.toml` mặc định vào
   `~/.config/free-harness/` nếu máy chưa có (không đè cấu hình người dùng).
4. Mở server tại thư mục hiện tại và in **link kèm mật khẩu**.

Chỉ cài, không chạy:

```bash
curl -fsSL https://raw.githubusercontent.com/manhduonghn/free-agent-harness/main/install.sh | bash -s -- --no-start
```

Tùy chọn:

```bash
# workspace khác
... | bash -s -- --workspace /duong/dan/repo
# chỉ lấy bản stable mới nhất (bỏ qua pre-release của main)
... | bash -s -- --stable
# cài pre-release mới nhất của main (mặc định cũng đã chọn bản mới nhất)
... | bash -s -- --version pre-release
# ghim bản stable cụ thể
... | bash -s -- --version v0.1.14
# đổi thư mục cài
... | bash -s -- --dir "$HOME/bin"
# cài thêm thư viện/công cụ runtime (git, curl, openssl, CA, tar, unzip)
... | bash -s -- --with-deps
```

Nếu máy chưa có `curl`/`wget`, script thử sửa bằng package manager có mặt
(`pkg`, `apt-get`, `dnf`, `pacman`, `apk`, `brew`), không mặc định chỉ Termux.

### Thư viện/công cụ cho agent

`install.sh` chỉ cài binary. Muốn agent cài/build/test được repo, cài thêm phụ
thuộc bằng script riêng:

```bash
# runtime tối thiểu (đủ chạy harness + gọi model)
curl -fsSL https://raw.githubusercontent.com/manhduonghn/free-agent-harness/main/scripts/install-deps.sh | bash

# đầy đủ: Rust, Node.js, Go, Python, build tools, ripgrep
curl -fsSL https://raw.githubusercontent.com/manhduonghn/free-agent-harness/main/scripts/install-deps.sh \
  | bash -s -- --full

# chỉ kiểm tra / xem trước
bash scripts/install-deps.sh --check --full
bash scripts/install-deps.sh --dry-run --full
```

Script nhận diện `pkg` (Termux), `apt-get`, `dnf`, `pacman`, `apk`, `zypper`,
`brew`; chỉ cài gói còn thiếu, không cần root trên Termux. Nếu không có package
manager, script vẫn kiểm tra công cụ hiện có và in lệnh cài thủ công.

Cập nhật lên bản mới: chạy lại đúng lệnh cài hoặc `harness update`. Gỡ:
`rm "$PREFIX/bin/harness"` (hoặc `rm ~/.local/bin/harness` trên Linux).

---

Mỗi lần push `main`, GitHub Actions build và cập nhật **pre-release** `pre-release`
(rolling, luôn trỏ commit mới nhất). Mỗi lần push tag `v*` sẽ phát hành bản stable
riêng. Cả hai đều có binary cho:

| Nền tảng | Asset | Ghi chú |
| --- | --- | --- |
| Linux x86_64 | `harness-host-linux-x86_64.tar.gz` | glibc, chạy trên Ubuntu/Debian/Fedora |
| Linux arm64 | `harness-host-linux-aarch64.tar.gz` | glibc arm64, Ubuntu/proot trên Android, server arm64 |
| Android arm64 | `harness-host-android-aarch64.tar.gz` | Termux hoặc app đóng gói Termux, bionic/API 24+ |
| Windows x86_64 | `harness-host-windows-x86_64.zip` | Windows 10/11, cần `curl` có sẵn |

Tải pre-release (link ổn định, cập nhật mỗi commit):

- Trang: <https://github.com/manhduonghn/free-agent-harness/releases/tag/pre-release>
- Linux: <https://github.com/manhduonghn/free-agent-harness/releases/download/pre-release/harness-host-linux-x86_64.tar.gz>
- Linux arm64: <https://github.com/manhduonghn/free-agent-harness/releases/download/pre-release/harness-host-linux-aarch64.tar.gz>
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
`linux` chạy test trước khi build; `linux_arm64`/`android`/`windows` chỉ build release.

## 6. Sự cố TLS / curl hỏng

Nếu log có dạng:

```text
kết nối đóng trước khi có response: CANNOT LINK EXECUTABLE "curl":
cannot locate symbol "SSL_set_quic_tls_early_data_enabled" referenced by ".../libcurl.so"
```

thì `curl` đang lệch phiên bản với `libssl`/`libcurl`, hoặc môi trường
Android/proot đang trỏ `LD_LIBRARY_PATH` vào bộ thư viện khác. Harness:

- thử `curl` thường, rồi `curl` với `LD_LIBRARY_PATH`/`LD_PRELOAD` đã bỏ,
  rồi `openssl s_client`, rồi TCP cho `http://`;
- kiểm tra thật bằng request HTTPS (không chỉ `curl --version`).

Kiểm tra và tự sửa:

```bash
harness doctor --network   # chẩn đoán transport + gợi ý theo package manager
harness repair             # tự cài openssl/curl nếu không transport nào chạy,
                           # rồi tự update harness nếu còn transport tốt
harness repair --no-update # chỉ chẩn đoán, không sửa gì
```

`harness repair` chạy package manager thật của máy (`pkg`, `apt-get`, `dnf`,
`pacman`, `apk`, `brew`). Trên Termux, `pkg`/`apt` dùng libgnutls nên **vẫn tải
được gói dù libcurl hỏng** — đây là đường thoát khi cả `curl` lẫn `openssl` đều
không chạy. Có thể đổi lệnh sửa bằng `HARNESS_REPAIR_CMD`.

Nếu muốn sửa tay, nâng `openssl` (libssl) trước rồi cài lại `curl`:

```bash
# Android/Termux (không cần root)
pkg update
pkg install openssl curl

# Ubuntu/Debian (kể cả proot trên Android)
sudo apt-get update
sudo apt-get install -y openssl curl

# Nếu pkg/apt vẫn lỗi, tải gói openssl .deb bằng trình duyệt rồi:
pkg install ./openssl_*_aarch64.deb   # hoặc: dpkg -i openssl_*.deb
```

Nếu cần cài lại harness mà `curl` vẫn hỏng, dùng `wget` hoặc `harness update`:

```bash
wget -qO- https://raw.githubusercontent.com/manhduonghn/free-agent-harness/main/install.sh | bash
harness update
```

`install.sh` và `harness update` tự kiểm tra HTTPS thật rồi mới chọn curl/wget;
install.sh cũng thử `curl` với `LD_LIBRARY_PATH`/`LD_PRELOAD` đã bỏ trước khi
đụng tới package manager, nên không chết theo curl hỏng.

Có thể ép transport để kiểm tra:

```bash
HARNESS_HTTP=openssl harness run "xin chào"
HARNESS_HTTP=curl harness run "xin chào"
harness doctor --network
```

`HARNESS_CAFILE` chỉ cần khi CA không nằm ở đường dẫn chuẩn; harness cũng đọc
`SSL_CERT_FILE` và `CURL_CA_BUNDLE`. `HARNESS_HTTP=tcp` chỉ dùng cho endpoint
`http://` nội bộ (không có TLS).

## 7. Giới hạn

- Binary Linux/Android cần glibc/bionic tương ứng; bản phát hành dùng toolchain CI.
- Windows chưa chạy `cargo test` trong CI (chỉ build); tool `bash` dùng `cmd /C`.
- Compute core (cosine top-k/softmax) được tích hợp trong binary (`harness core --json`).
- Free provider vẫn cần mạng và có thể đổi rate limit bất cứ lúc nào.
