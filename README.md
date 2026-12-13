# Free Agent Harness

Nghiên cứu và kiến trúc cho một **AI agent harness độc lập với model**, chạy được trên
các model miễn phí (Kilo AI Gateway, OpenRouter `:free`, các host DeepSeek free) và cung
cấp API ổn định để viết chat app native trong môi trường Android/Termux.

> **Trạng thái:** harness chạy bằng **binary Rust** (`harness` / `harness-host`) — vòng lặp agent,
> tool calling, **streaming SSE**, fallback provider free, session replay, **health/rate
> limit**, **trí nhớ nhiều tầng L1–L3 + compaction theo ngân sách token**,
> **Execution Verification Engine** (chặn kết luận khi chưa test/đọc diff, phát hiện
> lặp tool, không tiến triển, regression),
> và **`harness serve` với API native cho chat app**. Có `run`/`serve`/`models`/`health`/`memory`/`doctor`,
> provider OpenAI-compatible (JSON/SSE), tool runtime (read/write/edit/bash/exec/glob/ls/grep/todo/doctor,
> search/fetch có kiểm soát mạng, tự chẩn đoán và gợi ý khắc phục khi lệnh lỗi),
> router + health dùng chung file, session JSONL dùng chung, và
> **UI web JS thuần** (`web/index.html` + `web/app.js`, không cần Node/build) nhúng trong binary.
> Mục tiêu tiếp theo, xem [`docs/10-web-ui.md`](docs/10-web-ui.md).
>
> **Dữ liệu provider** được kiểm chứng trực tiếp từ API catalog ngày **2026-12-09**.
> Danh sách model free thay đổi rất nhanh; luôn đọc lại `/models` trước khi build.
>
> **Build:** Rust host build + test trên CI (Linux/Windows/Android arm64); mỗi commit
> lên `main` tự động phát hành **pre-release** kèm binary cho cả 3 nền tảng.

---

## TL;DR

1. **Khả thi.** Các model free hiện tại (Nemotron 3 Ultra, Nemotron 3.5 Lightning,
   Flint 1.1, Muse Ember, Particle-1, Gemma 4, DeepSeek V4.1 Flash qua host free) đều
   hỗ trợ **tool calling** và context 256K–1M, đủ để chạy một coding agent. Probe thực tế
   ngày 2026-12-09: Nemotron 3 Ultra free trả tool call đúng trong **~2s**; prototype
   đọc–sửa–chạy test xong trong **14s / 4 request**.
2. **Nút cổ chai là rate limit, không phải chất lượng model.** Kilo cho ~200
   request/giờ/IP; OpenRouter free chỉ 50 request/ngày (1.000/ngày nếu từng nạp $10).
   Một task vài chục tool call sẽ đốt hết hạn mức rất nhanh.
3. **Phải có lớp tương thích.** Không phải model free nào cũng trả tool call đúng
   chuẩn; cần validate JSON Schema, repair, và fallback giữa các provider.
4. **Không gửi dữ liệu mật.** Hầu hết free tier ghi rõ prompt có thể bị log/dùng để
   huấn luyện. Coi mọi free provider là "không tin cậy".
5. **Kiến trúc:** **Rust** (single binary) cho host + compute core (cosine top-k/softmax) và web UI.
   Xem [`adr/0001-ngon-ngu.md`](adr/0001-ngon-ngu.md).

---

## Chạy thử ngay

### Một lệnh (binary duy nhất)

```bash
curl -fsSL https://raw.githubusercontent.com/manhduonghn/free-agent-harness/main/install.sh | bash
```

Script tải binary mới nhất từ Releases (ưu tiên cả rolling pre-release của
`main` để nhận fix mới), kiểm tra SHA256, cài lệnh `harness` vào
`$PREFIX/bin` (Termux) hoặc `~/.local/bin` (Linux), cài `config/harness.toml`
mặc định vào `~/.config/free-harness/` nếu chưa có, rồi mở web UI tại thư mục hiện tại.
Mở dòng `link` in ra (dạng `http://127.0.0.1:8787/?token=...`) là vào thẳng UI (không bị trình duyệt hỏi mật khẩu).

Gói release gồm binary `harness-host` (single binary).

### Cài thư viện/công cụ (tuỳ chọn)

Harness là binary Rust tự chứa, nhưng để gọi provider qua TLS và để agent build/test
repo, máy cần vài công cụ hệ thống. Script `scripts/install-deps.sh` cài giúp:

```bash
# runtime tối thiểu: git, tar, unzip, openssl/CA, curl hoặc wget
curl -fsSL https://raw.githubusercontent.com/manhduonghn/free-agent-harness/main/scripts/install-deps.sh | bash

# thêm Rust, Node.js, Go, Python, build tools và ripgrep
curl -fsSL https://raw.githubusercontent.com/manhduonghn/free-agent-harness/main/scripts/install-deps.sh \
  | bash -s -- --full

# xem trước lệnh sẽ chạy, hoặc chỉ kiểm tra máy đã đủ chưa
bash scripts/install-deps.sh --dry-run --full
bash scripts/install-deps.sh --check --full
```

Hoặc thêm `--with-deps` khi cài binary:

```bash
curl -fsSL https://raw.githubusercontent.com/manhduonghn/free-agent-harness/main/install.sh \
  | bash -s -- --with-deps
```

Script tự nhận diện `pkg` (Termux), `apt-get`, `dnf`, `pacman`, `apk`, `zypper`,
`brew`; không cần root trên Termux, dùng `sudo`/`doas` ở nơi khác. Script **không**
cài sandbox OS (bubblewrap/namespace); đó vẫn là việc cấu hình riêng.

### Chạy file trong Download trên Android

`/storage/emulated/0` (kể cả `Download`) là ổ `noexec`, nên chạy trực tiếp
`./file` sẽ trả `Permission denied`. Tool `exec` xử lý sẵn: script được chạy qua
interpreter, binary được copy sang app data rồi `chmod +x` và chạy.

Thêm thư mục được phép chạy vào `config/harness.toml`:

```toml
[sandbox]
exec_paths = ["/storage/emulated/0/Download"]
```

Sau đó gọi tool `exec` với `path` tuyệt đối (hoặc tương đối nếu file nằm trong
workspace). `read`/`write` vẫn bị giới hạn trong workspace; `exec_paths` chỉ mở
quyền chạy file.

Trên Termux, chạy `termux-setup-storage` một lần và cấp quyền để app đọc được
`/storage/emulated/0/Download`.

### Pre-release (mỗi commit)

Mỗi commit lên `main` được build và phát hành rolling pre-release tại:

<https://github.com/manhduonghn/free-agent-harness/releases/tag/pre-release>

Tải trực tiếp:

| Nền tảng | Link |
| --- | --- |
| Linux x86_64 | <https://github.com/manhduonghn/free-agent-harness/releases/download/pre-release/harness-host-linux-x86_64.tar.gz> |
| Android arm64 | <https://github.com/manhduonghn/free-agent-harness/releases/download/pre-release/harness-host-android-aarch64.tar.gz> |
| Windows x86_64 | <https://github.com/manhduonghn/free-agent-harness/releases/download/pre-release/harness-host-windows-x86_64.zip> |
| SHA256 | <https://github.com/manhduonghn/free-agent-harness/releases/download/pre-release/SHA256SUMS.txt> |

Cài pre-release (bản mới nhất của `main`):

```bash
curl -fsSL https://raw.githubusercontent.com/manhduonghn/free-agent-harness/main/install.sh \
  | bash -s -- --version pre-release
```

Mặc định `install.sh` đã chọn bản mới nhất (kể cả pre-release) có asset cho
nền tảng hiện tại. Nếu chỉ muốn bản stable mới nhất, thêm `--stable`.

CLI:

```bash
harness                        # mở web UI (mặc định 127.0.0.1:8787)
harness --web                  # mở web UI
harness --web:8888             # chọn cổng
harness --web:8888 mypass      # chọn cổng + mật khẩu cố định
harness serve -C /path/repo --port 8787 --secret mypass
harness run "sửa bug ..."      # chạy agent qua CLI
harness models                 # liệt kê model free
harness doctor
harness replay [ID]            # dựng lại hội thoại từ event log
harness rollback --list        # checkpoint trước write/edit
harness rollback -s <ID> -n 1  # khôi phục checkpoint gần nhất
harness update                 # cập nhật binary mới nhất
```

Chỉ cài, không chạy server:

```bash
curl -fsSL https://raw.githubusercontent.com/manhduonghn/free-agent-harness/main/install.sh | bash -s -- --no-start
```

Chọn workspace / bản cụ thể:

```bash
curl -fsSL https://raw.githubusercontent.com/manhduonghn/free-agent-harness/main/install.sh \
  | bash -s -- --workspace /duong/dan/repo
curl -fsSL https://raw.githubusercontent.com/manhduonghn/free-agent-harness/main/install.sh \
  | bash -s -- --version pre-release
```

Link có token nên chỉ dùng cho loopback (đừng chia sẻ). Windows tải `.zip` từ
[pre-release](https://github.com/manhduonghn/free-agent-harness/releases/tag/pre-release).

### Từ source

```bash
git clone https://github.com/manhduonghn/free-agent-harness.git
cd free-agent-harness
cargo build --release --manifest-path rust/Cargo.toml --bin harness-host
./rust/target/release/harness-host --web -C "$PWD"
# hoặc
bash start.sh
```

`start.sh` / `bin/harness` chỉ gọi binary (không cần runtime ngoài).


