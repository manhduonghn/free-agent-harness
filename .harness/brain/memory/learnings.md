# Learnings (bài học)

> Ghi lại điều đã thử, kết quả, và điều nên làm/không nên làm lần sau.

## 2026-12-09 — Khởi tạo bộ não
- Đã thử: Tạo skeleton `.harness/brain/*` và cập nhật `AGENTS.md`.
- Kết quả: Có nơi lưu quyết định/bài học, có protocol phản biện và playbook tự phát triển, có matrix JSON khởi đầu.
- Bài học:
  - Nên ghi “bằng chứng” (lệnh/file/kết quả) thay vì mô tả chung chung.
  - Nên cập nhật ngay sau khi hoàn thành một thay đổi lớn để tránh quên bối cảnh.

## 2026-12-09 — Build UI trên Android/Termux
- Đã thử: Tải binary `@esbuild/android-arm64` chạy trực tiếp; mọi tham số bị hiểu sai, báo “Must use outdir…”.
- Kết quả: Chuyển sang `esbuild-wasm` chạy bằng Node trong prefix Termux; typecheck `tsc` + build ổn định, bundle lặp lại giống nhau.
- Bài học: Trên Android nên ưu tiên công cụ WASM/JS thuần hơn binary native; kiểm tra bundle khớp source bằng hash hoặc CI diff.

## 2026-12-10 — Memory SQLite và compaction
- Đã thử: FTS5 + vector hashing 64 chiều; tìm từ khóa trước rồi rerank vector.
- Kết quả: 9 test mới cho add/search/update/forget, sync L1, tự resolve lỗi,
  compaction giữ yêu cầu hiện tại và lưu L2; toàn bộ 81 test pass.
- Bài học:
  - Vector hashing có va chạm từ vựng; cần yêu cầu token chung để tránh false positive.
  - Compaction phải cắt theo cụm assistant(tool_calls)+tool để không tạo tool result mồ côi.
  - Dedupe L2 theo session để mỗi bước không sinh vô hạn summary.
  - Nên chừa token cho dòng ghi chú `[context]` trước khi trim cứng.

## 2026-12-10 — Kiểm chứng thực thi

- Đã thử: thêm `harness/verify.py` với fingerprint tool, đếm bước không tiến triển,
  tự chạy test ở `full-auto`, và chặn kết luận khi chưa test/đọc diff.
- Kết quả: 10 test verification mới; toàn bộ 92 test pass. Agent có thêm
  `TurnResult.verified`/`verification`; event `verify.*` phục vụ UI/telemetry.
- Bài học:
  - Không nên tạo `role=tool` giả cho auto test: dễ sinh tool result mồ côi; dùng
    event + directive user là đủ.
  - Đếm lặp tool phải reset sau khi file/test thay đổi, nếu không sẽ báo nhầm việc
    đọc lại cùng file sau khi sửa.
  - Trong workspace không có test/git, engine chỉ cảnh báo `[chưa kiểm chứng]`
    thay vì chặn vô hạn.
  - `verified` phải là `False` khi còn block: một lệnh test khác pass không chứng
    minh regression của lệnh cũ đã được sửa.
  - Khi hết `max_repair_rounds`, câu trả lời phải nói rõ phần chưa xác nhận; không
    được biến thiếu bằng chứng thành "thành công".

## 2026-12-10 — Port verification sang Rust

- Đã thử: viết `verify.rs` không crate ngoài, thêm `exit_code` vào `ToolResult`, tích
  hợp auto test/repair vào cả `run()` và `run_session()`.
- Kết quả: `cargo test --workspace` pass 63 test harness-host (+2 bench core);
  `rustfmt` đã chạy cho `verify.rs`; UI web hiển thị `[tự kiểm chứng]`/`[chưa kiểm chứng]`.
- Bài học:
  - Đừng đặt tên `phase()` cho cả getter và setter; Rust không overload — dùng
    `set_phase()` để tránh lỗi E0061.
  - `Json` không derive `Default`; struct chứa `Json` phải tự viết `Default`.
  - Test cũ giả định event cuối là `turn.done`, nên mọi event `verify.*` phải append
    trước đó.
  - Auto verify phải tôn trọng `approval == "full-auto"` và `allow_shell`, nếu không
    sẽ chạy lệnh ngoài quyền hoặc treo chờ phê duyệt.
  - Skip test agent khi thiếu `` để CI tối giản vẫn xanh.

## 2026-12-10 — Bài học port TOML/memory/diff Rust

- `toml_lite` cần hiểu inline table `{ ... }` vì `config/providers.toml` có
  `rate_limit = { ... }`; nếu chỉ hỗ trợ `[section]` sẽ parse hỏng cả file.
- `Path` chỉ dùng trong test thì phải `#[cfg(test)] use std::path::Path;`, nếu không
  build thường warning unused import.
- Không nên coi `git diff --stat`/`--name-only` là đã review: phải thấy đường dẫn trong
  header `diff --git`/`+++` của diff nội dung, hoặc `read` lại đúng file.
- Memory JSON cần ghi nguyên tử (tmp + rename) và mutex tiến trình; nếu không, nhiều
  worker `serve` có thể ghi đè hoặc đọc file dở.
- Trên môi trường Android này, chạy binary bằng **đường dẫn tuyệt đối**; `cargo run` có
  thể báo `expected absolute path`.
- CLI optional value (`--prune [ngày]`) phải tự kiểm tra token kế tiếp có bắt đầu bằng
  `-` hay không, vì parser viết tay không có `nargs="?"`.

## 2026-12-11 — Tool mạng `search`/`fetch`

- Đã thử: Bing RSS (`format=rss`), DuckDuckGo HTML/Lite, Mojeek để tìm backend không
  cần API key.
- Kết quả: Bing RSS trả `<item>` ổn định; DuckDuckGo/Mojeek trả captcha hoặc rỗng khi
  gọi bằng HTTP client tối giản. Chọn Bing RSS làm endpoint mặc định, cho phép đổi
  endpoint qua `[tools.search]`.
- Bài học:
  - Parser RSS tự viết phải xử lý `<![CDATA[...]]>`, entity (`&amp;`, `&#...;`) và
    HTML lẫn trong `<description>`; strip entity trước rồi strip tag (hoặc ngược lại
    nhưng phải decode 2 lần) mới ra text sạch.
  - Không nên trả cả trang cho model: đọc body có giới hạn byte (`read_all_capped`) và
    cắt theo `MAX_OUTPUT_BYTES`; nếu không, một trang lớn làm tràn context.
  - SSRF phải chặn theo địa chỉ đã resolve (loopback/private/link-local/metadata), không
    chỉ so tên miền; vẫn còn cửa DNS rebinding nếu resolve-rồi-connect, nên tài liệu
    phải khuyến nghị network sandbox.
  - Trong `format!`, tránh `if ... { "literal" } else { &string }` vì hai nhánh khác
    kiểu; dùng `string.as_str()` để chắc chắn compile.
  - Môi trường phiên này không có `cargo`/`rustc`, nên thay đổi Rust chỉ được review
    tay; cần chạy `cargo test --workspace` ở máy có toolchain trước khi phát hành.
- CI run 48721422035 (commit 2e91219) fail compile `E0308` tại `tools.rs:734`/`:816`:
  gọi `cap_bytes(out, ...)` trong khi hàm nhận `&str`; sửa thành `cap_bytes(&out, ...)`.
  Bài học: sau khi thêm helper nhận `&str`, rà mọi call site truyền `String` trước khi push;
  môi trường phiên không có cargo nên lỗi kiểu chỉ lộ ở CI.
- Release `v0.1.0` không có asset nên job Installer luôn 404 dù code đúng. Cách sửa đúng:
  phát hành tag mới (v0.1.1) để workflow Release build/upload asset; sau đó rerun job
  Installer (lần chạy đầu trên tag có thể race với release đang build).
- `gh run rerun <id> --failed` đủ để xanh lại job installer sau khi asset đã có.
- CI \"đỏ vô dụng\" thường do job kiểm tra artifact release (404) chứ không phải code; nên
  tách kiểm tra code khỏi kiểm tra phát hành, hoặc để workflow release tự tạo artifact.
- Rolling pre-release dùng tag cố định (`pre-release`) cần xoá release + tag cũ
  (`gh release delete --cleanup-tag`) rồi `gh release create --target` lại; link tải ổn định
  nhưng asset bị thay mỗi commit.
- Dead code trên binary crate: item chỉ dùng trong test nên gate `#[cfg(test)]` thay vì
  `#[allow(dead_code)]` để build release sạch warning.
- `openssl s_client -quiet` in ra banner/chứng chỉ trước dữ liệu HTTP; parser
  cần bỏ qua dòng đến khi gặp `HTTP/`. `-quiet` ngầm bật `-ign_eof`, nên gửi
  `Connection: close` và giữ stdin mở để server đóng kết nối sau response.
- `s_client` không có `--max-time`; dùng thread `recv_timeout` để kill tiến trình
  khi quá hạn, tránh treo vô hạn khi DNS/TLS không phản hồi.
- Lỗi linker của curl xuất hiện sau khi spawn (exec vào dynamic linker), nên
  kiểm tra `curl --version` lúc khởi động không đủ; phải fallback ở thời điểm
  gọi request.
- `command -v curl` không đủ để chọn công cụ tải: curl Termux có thể tồn tại nhưng
  chết ở dynamic linker. `install.sh` phải probe bằng một request HTTPS thật rồi
  mới chọn curl, nếu không fallback sang wget hoặc `pkg upgrade curl openssl`.
- `harness update` không nên gọi curl/wget bên ngoài; dùng chính transport của
  harness (`http::detect()`) để tải `install.sh`, nhờ đó update vẫn chạy khi curl
  hỏng nhưng openssl còn tốt.
- Trên Android, `curl` trong shell có thể là function `LD_LIBRARY_PATH= command curl`,
  còn tiến trình harness thừa hưởng `LD_LIBRARY_PATH=$PREFIX/lib` nên gọi
  `/system/bin/curl` sẽ chết linker. Vì vậy luôn thử thêm một CurlTransport
  `clean_env` (bỏ `LD_LIBRARY_PATH`/`LD_PRELOAD`) và không loại transport khỏi
  chuỗi chỉ vì `--version` lỗi.
- `uname -o` trả `Android` cả khi chạy Ubuntu trong proot, nên không đủ để chọn
  binary bionic; phải dò libc (`getconf GNU_LIBC_VERSION`, `ldd --version`,
  `/system/bin/linker64`) rồi mới chọn bionic/glibc/musl.
- Binary Rust target `*-unknown-linux-gnu` không chạy trên Alpine/musl; cần báo
  rõ thay vì để người dùng gặp lỗi "not found" khó hiểu.
- Tự update ngay trong đường request của agent là nguy hiểm (đổi binary đang
  chạy, có thể lặp); tách thành lệnh `harness repair` để người dùng chủ động,
  còn lỗi transport chỉ in gợi ý.
- Chẩn đoán `curl --version` không phát hiện lỗi linker xảy ra lúc exec HTTPS;
  `doctor --network` phải gửi request thật.
- Trên Android, install.sh cũng phải thử `env -u LD_LIBRARY_PATH -u LD_PRELOAD curl`
  trước khi chạy package manager: lỗi linker thường chỉ do biến môi trường, sửa
  package là không cần thiết và có thể làm hỏng thêm môi trường.
- Trên Termux, apt/pkg dùng libgnutls nên vẫn hoạt động khi libcurl/libssl lệch;
  không được giả định "curl hỏng thì không tải được gì".
- Lỗi linker `SSL_set_quic_tls_early_data_enabled` cần nâng `openssl` (libssl)
  trước rồi cài lại `curl`, không chỉ `pkg upgrade curl`.
- `pkg upgrade curl openssl` không đúng cú pháp apt (apt upgrade không nhận tên
  gói); dùng `pkg install -y openssl curl` hoặc `pkg upgrade` không tham số.

## Kiểm toán 2026-12-11: agent coding "đúng và không làm sai"

- Khoảng trống lớn nhất không phải prompt mà là **bằng chứng thay đổi**: verifier chỉ
  theo dõi tool `write`/`edit`, nên sửa file bằng `bash` (`sed -i`, `git apply`,
  `cargo fmt`) bị coi là "không đổi gì" và có thể qua cửa kiểm chứng. Cần snapshot
  hash/mtime toàn workspace hoặc `git status --porcelain` mỗi bước.
- `AgentConfig::from_harness` không đọc `permissions.mode`; `run` và `serve` mặc định
  `full-auto`, trong khi `config/harness.toml` ghi `suggest`. Đây là lệch an toàn
  nghiêm trọng, không chỉ lệch tài liệu.
- Tool runtime chưa validate JSON Schema của tham số: tên sai (`timeout_ms` thay vì
  `timeoutMs`) bị bỏ qua im lặng; `write` không atomic/không snapshot; `read` cắt
  dòng 2000 ký tự không đánh dấu nên `write` lại có thể làm mất dữ liệu.
- `clamp_chars` chỉ giữ phần đầu tool output; khi test fail với log dài, model mất
  đúng phần đuôi (lỗi + exit code), làm giảm khả năng tự sửa.
- `run_shell` không `env_clear` (secret trong môi trường lọt vào lệnh) và timeout chỉ
  kill shell, không kill process group; tài liệu lại mô tả ngược.
- Chưa có eval end-to-end/replay/fault injection; 103 test hiện tại là unit test,
  không đo được "false success rate" của agent trên task thật.
- Bài học: muốn agent không làm sai thì phải đo bằng filesystem + test thật và
  giới hạn quyền mặc định; thêm prompt không bù được lỗ hổng ở tool runtime.

## Triển khai sau kiểm toán (2026-12-11)

- `permissions.mode` mặc định `suggest`; `ToolRuntime` không còn cho qua im lặng
  khi thiếu handler — trả lỗi rõ ràng để người dùng biết cần `--yes`/`serve`.
- `bash`/`task` được theo dõi bằng snapshot filesystem. **Bài học quan trọng:**
  snapshot phải chụp ngay trước mỗi lần chạy tool. Nếu dùng snapshot cũ, mọi thay
  đổi do harness/phiên khác (event log, file test tạo trước lượt) bị quy oan cho
  `bash`, khiến verifier đòi review cả file không liên quan và không bao giờ
  `can_complete`. So sánh trước/sau trong đúng cửa sổ thực thi mới đúng.
- `read` trả hash + trạng thái đầy đủ; `write`/`edit` ghi atomic (temp → fsync →
  rename), bắt buộc read-before-edit và từ chối khi hash đã đổi. Test cần
  `tools.set_approval("full-auto", handler)` vì default `suggest` sẽ chặn ghi.
- Validate JSON Schema ở `ToolRuntime::execute` bắt lỗi tên tham số sai kiểu
  `timeout_ms` thay vì bị bỏ qua im lặng.
- Cắt output giữ 70% đầu + 30% cuối (cả `tools::cap_bytes` và `agent::clamp_chars`)
  để không mất đoạn lỗi/exit code ở cuối.
- Tool output được bọc `<tool_output source=... trust="untrusted">` trong cả
  event-log replay và message gửi provider; prompt nói rõ đây là dữ liệu.
- `harness replay [ID]` đọc `$HARNESS_HOME/sessions/*/events.jsonl`, dựng lại
  message hoặc in event thô (`--events`), lọc `-n/--limit`, `--json`.
- `[tools.*].enabled`, `tools.bash.deny`, `tools.glob.max_results`,
  `tools.grep.max_results`, `tools.bash.max_timeout_ms`, `sandbox.deny_paths` được
  đọc thật; `harness doctor` liệt kê các khoá config còn "chết" thay vì im lặng.
- `serve` dùng `permissions.approval_timeout_s` thay vì hardcode 600s.
- `harness rollback` lưu nội dung cũ trước mỗi `write`/`edit` vào
  `$HARNESS_HOME/checkpoints/<session>/`; rollback từ chối path tuyệt đối/`..`.
  Checkpoint theo lần ghi, không bắt thay đổi do `bash` tạo và chưa theo lượt.
- `[secrets].patterns` dùng regex tối giản thuần std (literal, lớp ký tự, nhóm,
  alternation, lượng từ, `(?i)`); pattern hỏng bị bỏ qua và doctor liệt kê.
- `[sandbox].workspace` + `follow_symlinks`, `[tools.bash].network`,
  `[tools.task].max_depth/max_steps`, `[agent].max_parallel_tools`,
  `[logging].*` đã được đọc thật. `max_parallel_tools` giới hạn số subagent
  `task` chạy song song (trước đây spawn không giới hạn). `follow_symlinks=false`
  từ chối mọi symlink; `true` chỉ cho symlink còn nằm trong workspace.
- Còn thiếu: sandbox OS thật (bubblewrap/namespace), lock chống hai process ghi
  cùng session, usage khớp provider, checkpoint cho thay đổi từ `bash`.
- `scripts/install-deps.sh` tách khỏi `install.sh`: mặc định chỉ runtime
  (git/curl hoặc wget/openssl/CA/tar/unzip), `--full` thêm Rust/Node/Go/Python/
  build tools/ripgrep; `--check` và `--dry-run` không cài gì. Script map gói theo
  `pkg`/`apt-get`/`dnf`/`pacman`/`apk`/`zypper`/`brew`, không cần sudo trên
  Termux, và báo rõ khi máy không có package manager. `install.sh --with-deps`
  tải script này từ nhánh `main`.
- Số test đúng tại thời điểm này: **123** (+1 test Android Download `#[ignore]`). Lệnh:
  `cd rust && CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$PWD/scripts/android-linker.sh" PREFIX="$PREFIX" cargo test --workspace`.
- Đã kiểm chứng thật trên máy Android: `/storage/emulated/0` là mount
  `rw,nosuid,nodev,noexec`; chạy `./file` trả exit 126, nhưng `sh file.sh` chạy
  được và file copy sang `/data/data/.../.opencode/tmp` chạy được. Tool `exec`
  chạy đúng cả script lẫn binary copy từ `Download` (test `#[ignore]`
  `exec_runs_script_and_binary_in_android_download`).
- `exec_paths` chỉ là allowlist cho `exec`; không thay đổi path jail của
  `read`/`write`/`edit`. `copy=true` hữu ích khi mount báo exec nhưng SELinux
  vẫn chặn `execve`.
- Số test tại v0.1.9: **125** (+1 test Android Download `#[ignore]`). Test mới
  khóa hành vi: read-only miễn duyệt; suggest hỏi write/exec/network; auto-edit
  chỉ tự write; full-auto tự write/exec thường nhưng vẫn hỏi search/fetch và
  bash có ra mạng; plan chặn tất cả.
- Đã chạy end-to-end thật với Kilo gateway (không cần key): lượt thường và lượt
  có approval `bash` đều kết thúc, `busy` về 0. Đây là cách kiểm chứng “treo
  đang chạy” mà không cần WebView: poll `/api/session` và
  `/api/chat/approvals` bằng curl.
- `pkill -f 'harness-host serve'` có thể khớp chính dòng lệnh shell đang chạy
  (exit 143); nên dừng server bằng PID đã lưu thay vì pkill theo pattern.
- Trong môi trường này `release-assets.githubusercontent.com` (và
  `ghproxy.net`) timeout; `gh release download`/`gh api ... -H Accept:
  application/octet-stream` đều hỏng sau redirect. Cách tải được asset:
  `curl -fsSL -o file "https://gh-proxy.com/<browser_download_url>"`.
  Nhớ ghi output vào thư mục trong app data (vd. `$HOME/.opencode/tmp`),
  vì ghi ra `/tmp` có thể lỗi "client returned ERROR on write".
- Binary harness trên Android từ chối đường dẫn tương đối kiểu
  `./harness-host`; luôn chạy bằng `"$PWD/harness-host"`.
- Test mới khóa: `install_command` theo package manager; repair hints cho TLS và
  fallback `doctor`; `.harness/bin` được prepend PATH; tool `doctor` miễn approval.
- Khi test end-to-end bằng `serve`, nhớ `D=...` phải gán ở shell cha trước khi
  background lệnh (`cmd &`), nếu không biến mất trong subshell và log ghi sai chỗ.
- Tool `doctor` giúp model biết chính xác "đã có gì/thiếu gì" thay vì đoán; đây
  là mảnh còn thiếu của “tự khắc phục”.
- Mode `yolo` là "không hỏi", không phải "không kiểm soát": denylist + path jail
  vẫn chặn cứng, nên không cần nới các guard khác khi người dùng muốn tự động.
- `settings.json` trong `HARNESS_HOME` đè `[permissions].mode` của config; khi đổi
  mode mặc định phải sửa cả hai nếu muốn chắc chắn.
- Hủy shell phải kill **process group** (`command.process_group(0)` +
  `kill_process_group`), nếu chỉ `child.kill()` thì tiến trình con vẫn giữ pipe và
  tool vẫn treo tới hết drain 5s.
- Nhớ quyền nên dùng scope hẹp (`write:<path>`, host cụ thể) thay vì "always allow"
  toàn cục; nhớ trong bộ nhớ phiên là đủ và tránh leo thang quyền khi khởi động lại.
- Khi tool `running` nhưng `session.time.busy` đã hết, đó là dấu hiệu mất
  `tool.result` (crash/SSE) chứ không phải tool còn chạy; UI phải hiển thị
  "đã gián đoạn" để người dùng biết chạy lại.
- Trong môi trường OpenCode Android không có `cargo`/`node`; có thể push để CI
  (`cargo test --workspace`, `node --check web/app.js`) kiểm chứng thay.
- "Đã fix trên main" ≠ "người dùng đã có fix": `/releases/latest` của GitHub bỏ
  qua pre-release, nên installer mặc định vẫn tải stable cũ. Luôn kiểm tra asset
  thực tế người dùng tải (`gh release list`, `git merge-base --is-ancestor`).
- Binary tách rời config: cài mà không cài `config/` thì host rơi về
  `approval=suggest`. Tìm config không được chỉ dựa vào cwd; phải thử cạnh binary,
  `$HARNESS_HOME/config`, `~/.config/free-harness`.
- Hai nơi tính approval scope (`ToolRuntime` và lớp serve) phải cho cùng kết quả;
  lệch một ký tự là grant không khớp và người dùng bị hỏi lại. Khóa bằng test.
- Khi báo lỗi "tool treo", phân biệt: (a) tool thật sự chạy lâu, (b) chờ approval
  tới 300s, (c) binary cũ chưa có cancel/process-group. Kiểm tra version + config
  trước khi sửa thêm code.
- `Path::parent()` trả `&Path`; muốn `pop()` phải `to_path_buf()` trước (lỗi
  E0599 chỉ lộ khi build, không lộ khi đọc code). Trên Windows `child.id()`
  không dùng cho process group, nên chỉ khai báo `child_pid` trong `cfg(unix)`.
- Test đọc/ghi biến môi trường toàn cục (`HARNESS_CONFIG`) có thể race với test
  song song; tách helper thuần `resolve_config_path(explicit, candidates)` để
  test không cần `set_var`.
- Kiểm tra parser trên dữ liệu thật, không chỉ fixture tự viết: `gh api` trả JSON
  nén trong khi `curl` trả JSON đẹp. Cùng một payload, hai định dạng — awk chỉ
  đúng với một định dạng là bug tiềm ẩn. Chuẩn hóa bằng `tr ',' '\n'` trước khi
  phân tích, và test cả hai định dạng.
- Kiểm tra trên server sống là bắt buộc: version/config/SSE đều đúng mà lịch sử
  tool vẫn kẹt `running`. Phải đối chiếu `events.jsonl` (`tool.result` có id khớp)
  với `ui_messages` trả về. Lỗi nằm ở ánh xạ id → index message, không phải tool
  chạy thật.
- Fixture test một message có thể pass nhầm khi index trùng; thêm user message
  phía trước để lộ lỗi off-by-index.
- Khoá path trong verifier phải cùng một dạng (tương đối workspace) cho
  `write`, `read`, `git diff` và event cũ. Chỉ cần một chỗ dùng path tuyệt đối
  là `diff_unreviewed` kẹt vĩnh viễn dù agent đã đọc file.
- `can_complete=false` không bao giờ được map thành outcome `succeeded`; event
  cũ cũng phải được projection lại thành `verify` để lịch sử không nói dối.
- Khi model của lượt trước được dùng làm "gợi ý", đừng biến nó thành pin: 429
  của một model free sẽ chặn toàn bộ fallback free khác.
- Repair directive phải khả thi với trạng thái repo thật: `git diff` không hiện
  file untracked, nên luôn kèm phương án `read` lại file hoặc `git add -N`.
- Bài test hồi quy tốt cho verify: cho agent `write` rồi `read` bằng **đường dẫn
  tuyệt đối** trong một workspace git; nếu `changed_files` không phải dạng tương
  đối và `diff_reviewed` không thành true thì đang tái hiện lỗi cũ.
- Khi máy không có toolchain, đẩy commit lên `main` để CI + pre-release xác nhận;
  sau đó cài asset pre-release và kiểm tra bằng session thật thay vì chỉ tin CI.
- Test harness bằng một việc thật trên repo thật (thêm nút Chia sẻ) cho tín hiệu
  tốt hơn prompt giả: 15 bước, `repair_rounds=0`, `diff_reviewed=true`.
- Reasoning stream của model free có thể sinh hàng nghìn event `assistant.delta`
  trong một lượt (～470 KB events). Chưa phải lỗi, nhưng nếu UI lag thì nên gộp
  hoặc giới hạn delta reasoning.

- Streaming cần tách hai kênh: SSE phát từng chunk để UI mượt, event log gộp
  theo ngưỡng để không phình. `assistant.reasoning` đã lưu nguyên văn một lần,
  nên delta trong log chỉ cần đủ để replay.
- Khi thêm test vào file lớn bằng edit, phải kiểm tra lại "neo" (dòng
  `#[test] fn ...`) còn nguyên; đã từng xoá mất khai báo hàm và CI báo
  `unexpected closing delimiter`.
- Test verify phải tạo workspace **có `.git`** nếu muốn `diff_unreviewed`;
  workspace tạm không git sẽ khiến `diff_required()=false` và test pass nhầm.
- `read` trả câu "(file rỗng hoặc offset vượt số dòng)" cho cả file rỗng và
  offset vượt EOF; không được coi output khác rỗng là bằng chứng đã đọc. File
  rỗng hợp lệ nên review bằng `git add -N` + `git diff`.
- Muốn ép agent abort verify trong live test: file rỗng bị `.gitignore` chặn
  `git add -N`; `read` rỗng không tính, nên hết `max_repair_rounds` sẽ ra
  `turn.aborted` reason `verify`.
- Chia prompt theo mốc (viết file → tạo repo → sửa CI → xác nhận) giúp không
  chạm `max_steps=40`; lượt cuối của bài Morphe dùng 34/40 bước.
- CI xanh với mock không chứng minh script chạy được với upstream. Phải kiểm
  tra repo/tag/README thật (`MorpheApp/morphe-cli` đã redirect sang
  `morphe-desktop`, cần Java 21 và patches `.mpp`) trước khi tuyên bố script vá
  được YouTube.
- `gh run watch` chạy được từ tool bash của harness và chờ đúng run; dùng nó
  thay vì đoán trạng thái CI.
- Provider free có thể abort giữa lượt sau khi đã push commit; lượt sau vẫn
  tiếp tục được trên workspace cũ, nên không cần rollback hay chạy lại từ đầu.
- Verify `diff_unreviewed` + directive hoạt động đúng trên repo thật nhiều
  commit: agent tự `git diff`/`read` rồi qua với `repair_rounds=1`.
- CI thật là bằng chứng mạnh hơn mock: job `real-patch` tải YouTube
  21.35.448, chạy `morphe-desktop` 2.7.0 + patches 2.5.0 trên JDK 21 và tạo
  `patched.apk` 213M; log ghi 130 patch, 1462/66501 class đổi, ZIP/manifest
  hợp lệ. Mock chỉ nên giữ cho smoke test tham số, không được thay job thật.
- Agent có thể tự sửa smoke test khi script đổi hợp đồng (cache jar/mpp,
  kiểm tra Java 21, output APK), nhưng cần chỉ rõ log đỏ và yêu cầu giữ job
  thật; nếu chỉ nói "I'll fix" thì phải kiểm tra nó có thực sự sửa/push không.
- `max_wall_time_s=1800` có thể cắt lượt debug CI dài **ngay sau khi CI xanh**
  nhưng trước khi model kịp trả lời cuối. Với việc nhiều vòng CI, nên chia
  prompt theo mốc hoặc tăng ngân sách; một prompt ngắn sau đó vẫn đọc lại
  log/run cũ và kết thúc sạch.
- Artifact GitHub Actions có thể tải lại bằng `gh api .../artifacts/<id>/zip`;
  nên đối chiếu sha256 trong log CI với file thật, không chỉ tin trạng thái
  job xanh.
- Báo cáo của model có thể làm tròn ("100+ patches") dù log ghi 130; khi cần
  con số chính xác phải đếm từ log (`rg -c 'INFO: Applied:'`).
- Phải đối chiếu artifact CI bằng dữ liệu độc lập: tải lại
  `gh api .../artifacts/<id>/zip`, kiểm sha256 với log, `unzip -t`, rồi so
  dex/entry/resources với APK stock. Bản Morphe thật cho thấy dex 8 → 15,
  entry 16.946 → 18.232 và nhiều `res/.../morphe_*`, khác hẳn một file mock.

- Lượt harness "xong việc" không đồng nghĩa yêu cầu đã đáp ứng: PR #2 merge
  xanh CI nhưng diff vẫn chưa khôi phục ảnh đính kèm, phần đang stream, vị trí
  cuộn (openSession render(true) cuộn đáy ngay sau khi restore), và chưa đồng bộ
  info/models/agents khi bấm refresh. Phải đọc diff đối chiếu từng tiêu chí.
- `verified=false` + warning `success_without_evidence` vẫn cho phép `succeeded`
  là điểm mù của verifier; đã đổi thành block và thêm unit test.
- Khi cần binary mới để kiểm chứng trên thiết bị: CI job Android đã được bổ
  sung upload artifact; tải bằng `gh run download`, backup binary cũ, rename
  rồi copy (tránh truncate file đang chạy), khởi động lại server với
  `HARNESS_WEB` trỏ thẳng vào `web/` để sửa UI không cần restart lần sau.
