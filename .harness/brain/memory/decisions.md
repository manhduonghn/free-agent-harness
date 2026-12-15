# Decisions (nhật ký quyết định)

> Ghi các quyết định quan trọng: bối cảnh → lựa chọn → lý do → hệ quả/ghi chú.

## 2026-12-09 — Thiết lập “bộ não bằng file” trong repo
- Bối cảnh: Người dùng yêu cầu xây dựng khả năng ghi nhớ, phản biện, và “tự phát triển có kiểm soát”; repo đã có `docs/12-bo-nao-lam-viec.md` mô tả quy trình làm việc.
- Lựa chọn: Tạo cấu trúc `.harness/brain/` (memory, protocols, playbooks, matrix) + bổ sung luật vào `AGENTS.md`.
- Lý do:
  - Dễ tra cứu bằng `read`/`grep`, không phụ thuộc bộ nhớ phiên.
  - Có nơi chuẩn để ghi quyết định/bài học và chạy self-critique.
- Ghi chú: Đây là cơ chế “bền vững bằng file”, không phải bộ nhớ ẩn của model.

## 2026-12-09 — Chuyển UI web sang TypeScript, bundle commit sẵn
- Bối cảnh: UI một file `web/index.html` sẽ phình to khi thêm tính năng; cần kiểu tĩnh để mở rộng an toàn.
- Lựa chọn: Tách logic sang `web/src/*.ts`, build bundle `web/assets/app.js` bằng `esbuild-wasm`, commit bundle; thêm `web/package.json`, `web/tsconfig.json`, job CI web.
- Lý do:
  - Runtime không cần Node/npm: và Rust chỉ phục vụ file tĩnh.
  - `esbuild-wasm` chạy được cả trên Android/Termux (binary esbuild native bị lỗi đọc tham số trên máy này).
  - Bundle commit + CI `git diff` giúp phát hiện quên build lại.
- Hệ quả: Sửa UI phải chạy `npm run typecheck && npm run build`; Rust nhúng thêm `EMBEDDED_APP` để binary tải về vẫn có UI.

## 2026-12-10 — Trí nhớ nhiều tầng L0–L3 trên SQLite
- Bối cảnh: cắt lịch sử thô làm mất mục tiêu/quyết định/TODO/lỗi khi phiên dài.
- Lựa chọn:
  - `harness/memory.py` lưu L1–L3 trong `$HARNESS_HOME/memory.sqlite3`.
  - L0 dựng mỗi lượt (không lưu DB); L1 rút tăng dần từ event log; L2 là summary
    phần bị nén; L3 là kiến thức/quy tắc dài hạn.
  - Tìm kiếm FTS5 trước, vector hashing cục bộ sau (không gọi mạng).
  - Ngân sách token tính theo `model.context`, `max_output`, safety margin;
    compaction ở 65–75%.
- Lý do: offline, không phụ thuộc embedding API; SQLite có sẵn trong stdlib;
  giữ được cấu trúc quan trọng khi context bị nén.
- Hệ quả: backend đã dùng memory; Rust chưa port. Tóm tắt là heuristic,
  vector là từ vựng (chưa phải embedding ngữ nghĩa).

## 2026-12-10 — Execution Verification Engine

- Bối cảnh: quy trình 6 bước trong prompt vẫn phụ thuộc việc model có tự nhớ kiểm
  chứng hay không; agent có thể tuyên bố xong khi chưa chạy test hoặc tạo regression.
- Lựa chọn:
  - `harness/verify.py` theo dõi bằng chứng trong lượt: file đã sửa, test đã chạy,
    diff đã đọc, tool call lặp, số bước không tiến triển.
  - Chặn kết luận (`verify.directive`) khi sửa file mà chưa test lại/đọc diff; cho
    model tối đa `max_repair_rounds` lượt sửa.
  - Ở `full-auto`, tự chạy lệnh test đã nhận diện sau khi sửa; chế độ khác chỉ nhắc.
  - Kết luận không có bằng chứng bị gắn `[chưa kiểm chứng]` thay vì báo thành công.
  - `verify.directive` được chuyển thành message user; auto test ghi event riêng,
    không tạo tool result mồ côi.
- Lý do: kiểm chứng phải dựa trên kết quả tool thật, không dựa vào lời model; vẫn
  giữ vòng lặp do model điều khiển và không cần gọi thêm model.
- Hệ quả: backend có engine; Rust chưa port. Phát hiện diff dựa trên `git`
  hoặc đọc lại file, chưa phân tích AST/diff ngữ nghĩa.

## 2026-12-10 — Port Verification Engine sang Rust host

- Bối cảnh: engine đã chạy ở nhưng binary Rust vẫn bỏ qua event `verify.*`;
  người dùng cần hai backend cùng chặn kết luận thiếu bằng chứng.
- Lựa chọn:
  - `rust/.../verify.rs` port cấu trúc `harness/verify.py`: fingerprint FNV-1a tự
    viết, nhận diện lệnh không regex, theo dõi file/test/diff/lặp/không tiến triển.
  - `ToolResult` thêm `exit_code`, parse từ dòng `[exit N]` của `tool_bash`, và ghi
    vào event `tool.result` để verifier/UI đọc được.
  - `AgentConfig` có `VerifyConfig`; `run`/`run_session` tự verify ở `full-auto`,
    chèn directive repair, tối đa `max_repair_rounds`, rồi gắn `[chưa kiểm chứng]`.
  - Cấu hình qua `HARNESS_VERIFY_*` vì Rust chưa có parser TOML.
  - `verify.completed` ghi trước `turn.done`; `verify.directive` map thành message
    user trong `Session::messages()`; idle row có `verified` cho UI web.
- Lý do: giữ hành vi hai backend tương đương, không thêm dependency ngoài, không
  phá shape event cũ.
- Hệ quả: 63 test harness-host pass; Rust chưa có memory L1–L3 và chưa đọc TOML.

## 2026-12-10 — Rust đọc TOML + memory L1–L3, siết diff review

- Bối cảnh: sau `aad5d6c`, Rust vẫn cấu hình bằng env, chưa có memory, và diff review
  chỉ cần một lệnh `git diff --stat` là qua.
- Lựa chọn:
  - `toml_lite.rs` tự viết (bảng, inline table, mảng nhiều dòng, comment); đọc
    `config/harness.toml` theo `HARNESS_CONFIG` hoặc tìm ngược từ cwd. File > env >
    default, env `HARNESS_*` vẫn ghi đè để test/CI linh hoạt.
  - `memory.rs` lưu JSON tại `$HARNESS_HOME/memory.json`, API bám `harness/memory.py`:
    L1/L2/L3, sync event idempotent theo `seq`, keyword + vector hashing 64 chiều,
    context_block, working_summary, prune, redaction.
  - Chỉ chèn memory khi bật; lỗi memory không được làm chết lượt.
  - Diff review tính theo từng file: `git diff` nội dung hoặc `read` lại file; `--stat`/
    `--name-only`/`--check` chỉ là tín hiệu, không đủ. Ghi lại nội dung không đổi bị
    cảnh báo `no_effective_change`.
  - Auto test giữ nguyên `full-auto` như ; không mở sang `auto-edit`.
  - Thêm CLI `memory` để port API và kiểm tra store thật.
- Lý do: hành vi hai host phải tương đương, không thêm crate, và không vượt quyền
  approval khi tự chạy shell.
- Hệ quả: `cargo test --workspace` 72 test pass, không warning; memory Rust không đọc
  chung file SQLite với ; providers.toml và compaction bằng model vẫn còn thiếu.

## 2026-12-11 — Thêm tool mạng `search` + `fetch` (Bing RSS, có SSRF guard)

- Bối cảnh: người dùng yêu cầu harness tự tìm thông tin/hướng dẫn bên ngoài.
- Lựa chọn:
  - `search`: gọi endpoint RSS cấu hình `[tools.search]`, mặc định Bing RSS
    (`format=rss`, không cần API key), thay `{query}`/`{count}`, tối đa 10 kết quả.
  - `fetch`: GET URL http/https, chuyển HTML → text; mặc định tắt; chặn SSRF
    (loopback/private/link-local/metadata) trừ khi `allow_private = true`.
  - Cả hai đi qua approval `network`; schema bị ẩn khi `enabled = false`.
  - Không thêm crate; dùng `http::Transport` (curl/TCP) và cắt output theo byte.
- Lý do: đáp ứng yêu cầu tìm kiếm mà không phụ thuộc API key/dịch vụ trả phí;
  giữ nguyên triết lý zero-dependency và thận trọng với mạng rộng.
- Hệ quả: `search` dùng được ngay; `fetch` phải bật trong config. Chưa kiểm chứng
  compile/test trong phiên này vì môi trường không có `cargo` (ghi rõ ở báo cáo).

## 2026-12-11 — Sửa CI compile sau commit search/fetch

- CI fail ở bước `cargo test`/build Android vì `cap_bytes` nhận `&str` nhưng được truyền
  `String` (E0308) ở `tool_search` và `tool_fetch`.
- Sửa tối thiểu: truyền `&out`. Không đổi hành vi/logic tool.
- Hệ quả: cần push lại và xác nhận job Rust/Android xanh; installer 404 là vấn đề release
  asset `v0.1.0` riêng, không do thay đổi này.

## 2026-12-11 — Phát hành v0.1.1 để sửa CI installer

- CI xanh sau commit 164911b (Rust test/build + Android + Web), riêng job Installer 404 vì
  release v0.1.0 thiếu asset.
- Quyết định (người dùng chọn): tạo tag `v0.1.1` tại HEAD, để workflow `Release binaries`
  build và upload Linux/Android/Windows + SHA256, biến v0.1.1 thành latest.
- Hệ quả: `install.sh` tải được asset, job Installer xanh; binary v0.1.1 có `search`/`fetch`.
  Lần sau khi đổi code cần bump tag mới hoặc upload asset tương ứng trước khi CI installer chạy.

## 2026-12-11 — CI gọn + pre-release mỗi commit

- Bỏ job `Installer (Linux x86_64)` khỏi CI (từng đỏ vì release thiếu asset, không kiểm tra
  code); giữ `bash -n install.sh` trong job web để vẫn bắt lỗi cú pháp script.
- `release.yml` chạy cả khi push `main`: job `prerelease` build Linux/Android/Windows rồi
  xoá/tạo lại release rolling tag `pre-release` (prerelease) tại commit mới nhất.
- README + `docs/11-binary.md` dùng link pre-release ổn định và lệnh cài
  `--version pre-release`; release stable theo tag `v*` vẫn giữ nguyên.
- Dọn warning: bỏ import thừa trong `main.rs`, bỏ `estimate_tokens` chết trong `agent.rs`,
  bỏ `Settings::route`/`model_spec`, bỏ trait `ComputeCore`/`NoopCore`, và gate
  `ToolRuntime::set_transport` bằng `#[cfg(test)]`.

## 2026-12-11 — Fallback TLS khi curl Termux hỏng

- Lỗi `CANNOT LINK EXECUTABLE "curl": cannot locate symbol
  "SSL_set_quic_tls_early_data_enabled"` là lỗi liên kết động của curl Termux
  (libcurl mới hơn libssl), không phải lỗi provider.
- Không thể sửa bằng code gọi curl; quyết định thêm `OpenSslTransport` dùng
  `openssl s_client` (TLS, verify hostname/CA, timeout bằng watchdog) và
  `FallbackTransport` thử curl → openssl → TCP. Chỉ fallback khi lỗi thuộc
  transport (binary hỏng, đóng kết nối trước response), không retry khi đã có
  HTTP response.
- Thêm `HARNESS_HTTP=openssl`, `HARNESS_OPENSSL`, `HARNESS_CAFILE`; giữ
  `HARNESS_HTTP=tcp|curl` cũ. Lỗi cuối có gợi ý `pkg upgrade curl openssl`.

## 2026-12-11 — Update/install không phụ thuộc curl hỏng

- `install.sh` probe HTTPS thật trước khi chọn `curl`/`wget`; trên Termux tự
  `pkg upgrade curl openssl` rồi thử lại, cuối cùng mới báo lỗi kèm lệnh sửa.
- `harness update` tải `install.sh` bằng `http::detect()` (curl → openssl → tcp)
  thay vì tự dựng lệnh `curl | bash`, để đường update không chết chung với curl.

## 2026-12-11 — Sửa transport không giả định Termux, có repair tự update

- `http::repair_hint(linker_error)` dò package manager thực có mặt
  (`pkg`, `apt-get`, `dnf`, `pacman`, `apk`, `brew`, `winget`, `choco`) thay vì
  in cứng lệnh Termux; dùng trong lỗi transport, `update` và `doctor`.
- Thêm `harness doctor --network`: gửi request HTTPS thật (không chỉ
  `curl --version`) tới `HARNESS_CHECK_URL` (mặc định api.github.com) để phát
  hiện curl chết linker lúc gọi.
- Thêm `harness repair [--no-update]`: nếu curl thường hỏng nhưng còn transport
  tốt (curl sạch LD_LIBRARY_PATH/openssl) thì tự chạy `harness update`; nếu
  không còn transport nào thì chỉ in lệnh sửa. Không tự update trong lúc đang
  chạy request của agent — chỉ gợi ý `harness repair`.
- Chỉ coi "curl hỏng" khi curl thường thất bại; transport curl sạch lỗi trong
  khi curl thường chạy được chỉ nghĩa là môi trường cần LD_LIBRARY_PATH.
- `install.sh` nhận diện libc (bionic/glibc/musl) thay vì chỉ `uname -o`; thêm
  asset `linux-aarch64` (glibc) cho Ubuntu/proot arm64; chặn Alpine/musl x86_64
  bằng thông báo rõ. Sửa downloader theo `pkg`/`apt-get`/`dnf`/`pacman`/`apk`/`brew`.

## 2026-12-11 — `exec` chạy file trên ổ noexec (Android `/storage/emulated/0`)

- `/storage/emulated/0` và `/sdcard` là mount FUSE `noexec`: `execve` trực tiếp
  trả `EACCES`/exit 126, nhưng `sh file.sh`, chạy qua interpreter, và file được
  copy sang app data rồi `chmod +x` vẫn chạy bình thường.
- Thêm tool `exec` và `[sandbox].exec_paths` (mặc định
  `/storage/emulated/0/Download`, `/sdcard/Download`). `exec_paths` chỉ mở quyền
  chạy file; `read`/`write`/`edit` vẫn bị giới hạn trong workspace.
- `exec` tự chọn cách chạy: shebang → interpreter; đuôi `.sh/.py/.js/...` →
  interpreter; binary/ELF, ổ noexec hoặc file không có exec bit → copy sang
  `$TMPDIR`/`$PREFIX/tmp`/`~/.cache/harness/exec` rồi chmod 755. `copy=true` ép
  copy; `interpreter=...` ép interpreter.
- `args` truyền trực tiếp vào process (không nối chuỗi shell), nên dấu cách,
  `;`, `$(...)` là dữ liệu; timeout/process-group/output cap dùng chung `bash`.

## 2026-12-12 — Hết treo tool và mở mạng theo cấu hình (v0.1.7)

- `bash` treo khi lệnh để lại tiến trình nền giữ pipe stdout/stderr (`cmd &`).
  Sau khi tiến trình chính thoát, chỉ drain thêm tối đa 5s (im lặng 500ms thì
  dừng) rồi kill process group; không chờ EOF vô hạn.
- Lệnh con không có TTY được đặt `PAGER`/`GIT_PAGER=cat`, `GIT_TERMINAL_PROMPT=0`,
  `GIT_EDITOR=true`, `DEBIAN_FRONTEND=noninteractive`, `PIP_NO_INPUT=1` để không
  treo pager/credential/prompt.
- `read`/`edit` chỉ nhận file thường; FIFO/thiết bị/thư mục bị từ chối trước khi
  `read_to_string` để tránh block vô hạn.
- Lệnh chỉ đọc/kiểm tra (`python3 --version`, `pkg list-installed`,
  `command -v ...`, `uname -a`...) được bỏ qua approval ở mọi mode, kể cả `plan`.
  Chỉ khớp đúng chương trình + tham số; có ký tự shell (`; & | $ > <` quote...)
  thì quay lại luồng approval.
- `[tools.bash].network` mặc định `true` (vẫn qua approval); đặt `false` để
  chặn cứng. Lỗi khi bị chặn ghi rõ cách bật lại.
- Web UI trả lời `approval.requested`/`form.requested` cho đúng `sessionID`
  trong event, kể cả khi người dùng đã chuyển session; trước đây event bị bỏ qua
  làm agent chờ tới hết `approval_timeout_s` (mặc định 300s).
- Đã release v0.1.7 (tag `v0.1.7`, commit `701d136`); CI + Release xanh.

## 2026-12-12 — Hộp thoại approval/form trong web UI (v0.1.8)

- Bối cảnh: agent chờ approval/form nhưng WebView không hiện `confirm`/`prompt`
  native; SSE `/api/event` không gửi `sessionID` nên không replay request đang
  chờ sau khi mở lại trang. UI đứng ở trạng thái “đang chạy…” tới hết timeout
  300s rồi bị từ chối.
- Lựa chọn:
  - Thay `confirm`/`prompt` bằng `<dialog>` nội bộ: hiện action/detail, nút
    Cho phép/Từ chối, option form bấm được và ô nhập câu trả lời khác.
  - Hàng đợi request theo `id`; trả lời đúng `sessionID` của event, kể cả khi
    người dùng đang mở session khác; chống mở trùng và chống hiện lại sau khi
    đã trả lời.
  - SSE phát lại `approval.requested`/`form.requested` đang chờ ngay sau
    `server.connected`; UI cũng poll `/api/chat/approvals` + `/api/chat/forms`
    mỗi 2 giây và khi boot/reconnect/visibilitychange.
  - Lỗi client ngắt SSE (`Broken pipe`, `Connection reset`) không log như lỗi
    server nữa.
- Kiểm chứng: `cargo test --workspace` **123 pass, 0 fail, 1 ignored**; smoke
  `harness-host serve` trả `/api/chat/health` version `0.1.8`, pending rỗng và
  SSE `server.connected`.
- Đã release v0.1.8 (tag `v0.1.8`, commit `c3aea20`); CI + Release xanh; asset
  Android tải về qua `sha256sum -c` và báo `harness 0.1.8`.

## 2026-12-11 — `harness repair` tự sửa gói khi không transport nào chạy

- Lỗi `SSL_set_quic_tls_early_data_enabled` là libcurl cần libssl mới hơn
  (lệch phiên bản sau upgrade nửa chừng), không phải lỗi provider; bỏ
  `LD_LIBRARY_PATH` không cứu được vì bản thân libcurl hỏng.
- Termux `apt`/`pkg` phụ thuộc `libgnutls` (không phải libcurl), nên vẫn tải
  được gói dù curl hỏng. Vì vậy `harness repair` khi không transport nào chạy
  sẽ gọi package manager thật để `update` + `install openssl curl` rồi thử lại.
- Thứ tự cài: `openssl` trước `curl`; `--no-update` = chỉ chẩn đoán (không cài
  gói, không update harness), `--no-packages` = chỉ update harness.
- `HARNESS_REPAIR_CMD` cho phép môi trường đặc biệt thay lệnh sửa gói.

## 2026-12-12 — Trạng thái web đúng thực tế + khóa quyền mạng (v0.1.9)

- Bối cảnh: UI luôn hiện “đang chạy…” kể cả khi đang chờ phê duyệt/đang dừng;
  lượt chạy có thể kẹt `busy` nếu worker panic trước khi giảm `pending`; và
  `bash` có ra mạng (curl/wget/git clone...) bị xếp vào quyền `exec` nên
  `full-auto` tự chạy, trái với tài liệu “network luôn hỏi”.
- Lựa chọn:
  - Worker bọc `run_turn` trong `catch_unwind`, luôn `pending.fetch_sub`, ghi
    event lỗi và phát `session.updated {running:false, outcome, pending}`.
  - UI suy trạng thái từ dữ liệu thật: chờ phê duyệt / chờ trả lời form / đang
    chạy tool cụ thể / đang suy luận / đang dừng / trực tuyến / polling / mất
    kết nối. `running:false` xóa busy ngay, không chờ poll 2 giây.
  - Huy hiệu chế độ duyệt luôn hiển thị cạnh trạng thái; tooltip nói rõ tool
    chỉ đọc miễn duyệt và `search`/`fetch`/`bash` ra mạng luôn hỏi.
  - `check_approval` phân loại `bash` có ra mạng thành `network`; `full-auto`
    vẫn phải hỏi. `safe_readonly_command` vẫn miễn duyệt cho lệnh kiểm tra
    phiên bản không có ký tự shell.
- Kiểm chứng:
  - `cargo test --workspace`: **125 pass, 0 fail, 1 ignored** (thêm test ma
    trận approval và test lượt lỗi luôn trả `busy=0` + phát `running:false`).
  - Chạy thật `harness-host 0.1.9` với Kilo gateway: lượt thường xong sau 20s
    (`busy` về 0, `outcome=succeeded`); lượt cần `bash` hiện approval
    `exec: echo hi`, trả lời 204 rồi lượt xong `succeeded`.
  - Ở `full-auto`, lệnh `bash curl ...` vẫn sinh approval `action=network`,
    xác nhận không còn tự chạy lệnh mạng.
- Kế hoạch release: bump `0.1.9`, tag `v0.1.9`, theo dõi CI + Release.
- Đã phát hành: tag annotated `v0.1.9` trên `7c492cb`; CI + Release (main và
  tag) success; stable `Free Agent Harness v0.1.9` và rolling pre-release
  `7c492cb` đã publish. Asset Android tải lại, `sha256sum -c` OK
  (`bc60d4fb...`), binary in `harness 0.1.9`, `doctor` mặc định `suggest`.

## 2026-12-12 — Tự chẩn đoán và khắc phục khi tool lỗi (v0.1.10)

- Bối cảnh: agent gặp lỗi `curl`/`openssl`/thiếu tool thì dừng hoặc lặp lệnh,
  không biết đã có gì, không biết cách cài/tải bản portable.
- Lựa chọn:
  - Prompt có khối `SELF_HEAL`: phân loại lỗi, ưu tiên phương án không cần cài
    (`fetch` thay curl, `read`/`grep`/`glob` thay shell), tối đa 2 vòng sửa,
    mọi bước cài/tải vẫn qua approval, cài xong phải kiểm chứng lại.
  - Output `bash`/`exec` lỗi có thêm `[gợi ý khắc phục]`: thiếu lệnh + lệnh cài
    theo package manager, lỗi TLS/cert → openssl/ca-certificates hoặc `fetch`,
    lỗi DNS/mạng, `Permission denied`, fallback gọi `doctor`.
  - `<workspace>/.harness/bin` tự nằm đầu PATH của `bash`/`exec`, nên tải binary
    portable vào đó là dùng được ngay, không cần sửa PATH.
  - Thêm tool read-only `doctor` (miễn approval, dùng được ở `plan`) trả
    toolchain đã có/thiếu, PATH, `exec_paths`, cảnh báo noexec, trạng thái bin portable.
- Kiểm chứng: 132 test pass (+7); chạy thật với Kilo gateway, `openssl version`
  lỗi 127 → output có gợi ý, model gọi `doctor`, báo `pkg install openssl` hoặc
  tải portable và hỏi trước khi cài.
- Đã phát hành: tag `v0.1.10` trên `223b55b`; CI + Release success; asset Android
  tải qua proxy, `sha256sum -c` OK, binary in `harness 0.1.10`.

## 2026-12-12 — Chế độ `yolo` cho máy cá nhân (v0.1.11)

- Yêu cầu: cá nhân dùng, không muốn bị hỏi duyệt liên tục khi agent tự sửa/cài.
- Lựa chọn: thêm mode `yolo` vào `APPROVAL_MODES` thay vì bỏ approval toàn cục:
  - `check_approval` trả `None` (cho phép) cho mọi action, kể cả `network`.
  - Path jail, denylist lệnh nguy hiểm, redaction env và path/secret guard vẫn giữ.
  - `maybe_auto_verify` coi `yolo` như `full-auto` (tự chạy test sau khi sửa).
  - CLI `run` có `--yolo`; `serve` có `--approval yolo`; web UI có option
    `yolo — không hỏi gì (dùng cá nhân)`.
- Mặc định repo: `config/harness.toml` đặt `[permissions].mode = "yolo"`; đồng thời
  ghi `~/.local/share/free-harness/settings.json` `{"version":1,"approval":"yolo"}`
  để chạy từ thư mục khác vẫn không hỏi.
- Đánh đổi: agent có thể gửi dữ liệu workspace ra mạng mà không hỏi; chỉ dùng cho
  máy cá nhân đã tin tưởng. Muốn quay lại hỏi: đổi mode `full-auto`/`suggest`.
- Đã phát hành: tag `v0.1.11` trên `f4eb3b0`; CI + Release success (main và tag);
  asset Android tải qua proxy, `sha256sum -c` OK, binary in `harness 0.1.11`.
- Máy này đã đặt `~/.local/share/free-harness/settings.json` = approval `yolo`;
  launcher `bin/harness` dùng `rust/target/release/harness-host` bản 0.1.11.

## 2026-12-13 — Hủy/timeout thật, nhớ quyền theo scope, UI hết spinner vô hạn

- Vấn đề: hỏi duyệt lặp lại; tool (edit/shell/search) như treo mãi; Stop không
  dừng task; thiếu lớp quản lý vòng đời tool.
- Quyết định:
  - `ToolRuntime` nhận `Arc<AtomicBool>` hủy từ phiên; `run_command` kiểm cờ mỗi
    20ms, kill cả process group rồi trả exit 130 (`[cancelled by user]`).
  - Nhớ quyền theo cặp `(action, scope)` **trong phiên** (`write:<path>`, `exec:*`,
    `network:search`, `network:host:<host>`, `network:bash:<label>`). Chỉ nhớ khi
    người dùng đồng ý; không tự nâng `suggest` → `yolo`; không ghi ra đĩa để tránh
    leo thang quyền âm thầm.
  - `search`/`fetch` kiểm cờ hủy trước khi bắt đầu (không ngắt được giữa lúc đọc).
  - UI coi tool `running` khi phiên đã idle là `interrupted` ("đã gián đoạn") thay
    vì quay spinner mãi.
- Kiểm chứng: CI `5f19cc9` xanh (cargo test --workspace + build + self-test + web);
  Release binaries xanh cả 4 nền tảng (Linux x86_64/arm64, Android arm64, Windows).
  Thêm test `approval_granted_scope_is_reused_without_reasking` và
  `bash_cancel_kills_running_process`.
- Đánh đổi: grant chỉ sống trong phiên và trong bộ nhớ; khởi động lại vẫn hỏi lại
  (an toàn hơn). Search/fetch không bị ngắt giữa request.

## 2026-12-13 — Fix không tới tay người dùng: installer lấy stable cũ, thiếu config

- Vấn đề: các fix ở `5f19cc9` đã xanh CI nhưng người dùng vẫn thấy hỏi quyền lặp
  lại và tool treo. Truy vết: `install.sh` mặc định đọc `/releases/latest`, mà
  GitHub bỏ qua pre-release; `latest` vẫn là `v0.1.11` (`f4eb3b0`, **trước** fix).
  Ngoài ra installer chỉ cài binary, không cài `config/`, và `harness_config_path`
  chỉ tìm ngược từ cwd → chạy `harness serve -C /du-an` từ `$HOME` không thấy
  `config/harness.toml`, rơi về `approval = "suggest"` (hỏi mọi lệnh).
- Quyết định:
  - `install.sh` mặc định chọn bản mới nhất **kể cả pre-release** có asset đúng
    nền tảng; thêm `--stable` để chỉ lấy stable. Vẫn cho `--version TAG`.
  - Installer tải `config/harness.toml` + `config/providers.toml` vào
    `$HARNESS_CONFIG_HOME` / `$XDG_CONFIG_HOME/free-harness` / `~/.config/free-harness`
    nếu chưa có (không đè cấu hình người dùng).
  - `config_search_paths` tìm thêm cạnh binary, `$HARNESS_HOME/config`,
    `~/.config/free-harness` sau khi đã thử layout repo từ cwd.
  - Bump `0.1.12` và cắt release stable để `/releases/latest` chứa fix.
- Kiểm chứng: test `approval_scope_matches_serve_public_scope` (chống lệch scope
  gây hỏi lại), `first_existing_config_wins_over_missing_candidates`,
  `explicit_env_config_path_is_honoured`; CI sẽ chạy `cargo test --workspace`.
- Đánh đổi: mặc định cài pre-release (main) có thể mới hơn stable; ai cần ổn định
  dùng `--stable` hoặc ghim `--version`.

## 2026-12-13 — Parser release phải chịu được JSON nén

- Phát hiện khi đối chiếu với API thật: awk cũ giả định JSON xuống dòng đẹp; với
  JSON nén (một dòng) nó lấy `tag_name` cuối cùng → chọn nhầm `v0.1.1`. `curl`
  tới api.github.com hiện trả JSON đẹp nên lỗi ẩn, nhưng `gh api`/proxy có thể nén.
- Quyết định: `newest_release_tag` tách trường bằng `tr ',' '\n'` trước khi awk,
  bỏ qua `draft`, không `exit` sớm (tránh SIGPIPE từ `tr`). Thêm
  `scripts/test-install-parse.sh` với 4 fixture (đẹp/nén/draft/thiếu asset) và
  chạy trong CI. Không cắt lại tag v0.1.12 vì one-liner luôn tải install.sh từ
  `main`; asset binary của tag không đổi.

## 2026-12-13 — Test server sống: tool kẹt "running" vì ghi nhầm index

- Vấn đề: chạy harness 0.1.12 thật trong app, gửi prompt bắt buộc dùng `bash`;
  lượt `succeeded`, log có `tool.result` khớp id, nhưng lịch sử UI vẫn hiện tool
  `status = "running"`, content rỗng → đúng triệu chứng "tool treo mãi".
- Căn nguyên: `session::events_to_messages` lưu `tool_parts[call_id] = parts.len()`
  (vị trí part trong message assistant) nhưng khi gặp `tool.result` lại dùng giá
  trị đó làm **chỉ số message trong `out`**. Khi có user message đứng trước, nó
  ghi vào message user (không có `content`) rồi `continue` → tool không bao giờ
  được cập nhật. Test cũ chỉ có assistant message nên index trùng (0 == 0) và
  pass nhầm.
- Quyết định: gom `call_ids`, sau khi `out.push` mới gán `tool_parts[call_id] =
  index` của message assistant. Test lại với user message phía trước, 2 tool
  call trong 1 message, và 1 tool lỗi; kiểm tra cả `completed`, `error`, output.
- Bump `0.1.13`; phát hành lại để người dùng cài bản có fix.
- Bài học: test chỉ có một message có thể che lỗi off-by-index; luôn dựng fixture
  giống luồng thật (user → assistant → tool.result) và assert cả message không
  liên quan không bị sửa.
- Kiểm chứng thật: tải asset Android `v0.1.13`, chạy server tạm (cổng 8799,
  `HARNESS_HOME` là bản copy) trỏ lại session cũ. Cùng `events.jsonl` đó, API
  trả tool `status = "completed"`, content `harness-live-ok ... [exit 0]` — hết
  kẹt running.
- Đã cập nhật binary thật `/data/data/com.opencode.android/files/usr/bin/harness`
  lên 0.1.13 (giữ `harness.0.1.12.bak` để rollback), restart server cổng 8787
  (`setsid/nohup`, PPID 1) với đúng cờ `--web --no-auth`. Lượt thử mới trên
  server thật: bash `echo live-013` → `status=completed`, output `live-013
  [exit 0]`, lượt `succeeded`, không hỏi quyền. Đã xoá các session test.

## 2026-12-13 — Sửa lỗi harness lộ ra khi agent làm app Android

- Bối cảnh: session `ses_e8eb0cddd09848e2` cho agent dựng app Android. Sau 40
  bước đầu (chỉ kịp viết file), các lượt sau bị chặn `diff_unreviewed` lặp lại;
  cuối cùng `turn.done` ghi `can_complete=false`, `verified=false` nhưng outcome
  vẫn là `succeeded`; các lượt sau đó chết vì 429 của đúng model đã dùng.
- Căn nguyên:
  1. `verify.changed` lưu path tuyệt đối khi agent gọi `write`/`read` bằng
     đường dẫn tuyệt đối, còn `diff_covered`/`read` dùng path tương đối → không
     bao giờ khớp, nên `diff_unreviewed` không thể hết dù đã đọc file.
  2. Repair directive chỉ khuyên `git diff`/`git diff --check`; file mới còn
     untracked nên `git diff` rỗng, agent không có cách làm đúng.
  3. `serve::run_turn` đặt `settings.pinned = (meta.provider_id.is_some() && ...)`;
     mọi session đã chạy xong bị ghim vào model cũ, nên khi model đó 429 router
     không fallback sang model free khác.
  4. `run_session` trả `succeeded` dù `decision.can_complete()` false; session
     projection cũng luôn ghi idle outcome `succeeded`.
- Quyết định:
  - Chuẩn hoá mọi path tool về tương đối workspace (`workspace_relative`), hỗ
    trợ cả event cũ đã bị cắt `/` đầu.
  - Khi hết `max_repair_rounds` mà còn block: trả outcome `verify`, ghi
    `turn.aborted` thay vì `turn.done`; projection đọc `can_complete` để event
    cũ không còn hiện `succeeded`.
  - Directive diff nêu rõ `--stat`/`--check` không đủ, file untracked phải
    `read` lại hoặc `git add -N` trước `git diff`.
  - Chỉ ghim model khi người dùng chọn tường minh hoặc `HARNESS_PROVIDER`;
    model lượt trước chỉ là gợi ý/budget.
  - Mô tả tool `write` nói rõ phải `read` trước khi ghi đè file đã tồn tại.
- Kiểm chứng:
  - CI run `49063428078` trên commit `40fea01`: Rust test + build, Android arm64
    và core self-test đều xanh; pre-release `pre-release` dựng từ đúng commit.
  - Cài asset Android arm64 (sha256 khớp) thành binary 0.1.14 tại
    `.../usr/bin/harness` (giữ `harness.0.1.13.bak`), restart server 8787
    (`--web --no-auth`, PPID 1); `/api/chat/health` trả `version = 0.1.14`.
  - Lượt live trên workspace git tạm: model gọi `write`/`read` bằng **đường dẫn
    tuyệt đối**; `verify.checked` có `changed_files=["app/Hello.kt"]`,
    `diff_reviewed=true`, `blocks=[]`, `can_complete=true`; `turn.done` outcome
    `succeeded` sau 3 bước, chỉ warning `no_test_command`. Trước fix, đúng kiểu
    này bị `diff_unreviewed` lặp và không thể kết thúc.
  - Mở lại session cũ `ses_e8eb0cddd09848e2` trên 0.1.14: các `turn.done` cũ
    (seq 1443/1845) giờ project thành idle `verify` thay vì `succeeded`.
  - Đã xoá session test; session cũ giữ nguyên làm bằng chứng.
- Kiểm chứng thêm sau khi phát hành stable `v0.1.14`:
  - Release stable có asset Android arm64; server thật 8787 chạy `0.1.14`.
  - Test abort live: yêu cầu gọi `read data.txt` 5 lần y hệt → engine ghi
    `turn.aborted` reason `verify`, **không** có `turn.done`; UI idle outcome
    `verify`, meta outcome `verify`.
  - Test repair directive với file untracked: model bị chặn `diff_unreviewed`,
    directive mới khiến nó chạy `git diff` (kèm `git add -N`) rồi hoàn tất sau
    7 bước, thay vì lặp vô hạn như session cũ.
  - Test app thật: giao harness 0.1.14 thêm nút Chia sẻ vào `DetailScreen` của
    `kkphim-android`. Kết quả: `changed_files` đúng 1 file dạng tương đối,
    `diff_reviewed = true`, `blocks = []`, `can_complete = true`,
    `repair_rounds = 0`, `turn.done` succeeded sau 15 bước; chỉ warning
    `no_test_command`/`success_without_evidence`. Diff đúng yêu cầu
    (`Intent.ACTION_SEND` + link), đã commit `c9c44b8` trong repo app (chưa
    build vì không có JDK/Gradle).


## 2026-12-13 — Ưu tiên tuyệt đối: hoàn thiện harness, app chỉ là bài test
- Bối cảnh: nhiều lượt gần đây dành thời gian cho app KKPhim (thêm màn hình,
  nút Chia sẻ, commit app) dễ làm lệch mục tiêu.
- Lựa chọn: mọi việc trên `kkphim-android` chỉ được coi là **test tình huống**
  cho harness. Chỉ sửa app khi cần tạo tình huống mới (file lớn, untracked,
  nhiều bước, lỗi build...). Thời gian còn lại dồn vào `free-agent-harness`:
  verify, event/projection, fallback model, UI, test e2e.
- Lý do: giá trị nằm ở harness dùng lại được, không ở app mẫu.
- Hệ quả: khi báo cáo phải nêu rõ "harness đã sửa gì" và "app chỉ là bằng chứng";
  không mở rộng app ngoài nhu cầu kiểm thử.

## 2026-12-13 — Gộp `assistant.delta` khi ghi event log (0.1.15)
- Bối cảnh: một lượt test thật trên 0.1.14 sinh ~3.600 event `assistant.delta`
  (~470 KB `events.jsonl`) cho reasoning; log phình, watcher/UI phải xử lý quá
  nhiều dòng, trong khi SSE đã stream từng chunk.
- Lựa chọn:
  - `Session::append_delta(kind, text)` gộp chunk liên tiếp cùng `kind` tới
    4 KB thành một event.
  - Mọi `append` event khác tự flush delta đang gộp trước, giữ đúng thứ tự.
  - SSE (`serve.rs`) không đổi: vẫn phát từng chunk ngay cho UI.
- Lý do: tách "stream cho UI" khỏi "lưu log"; log chỉ cần đủ để replay, không
  cần từng token.
- Kiểm chứng:
  - CI run `49073893737` (commit `608923f`) fail vì thiếu `{` test; sửa ở
    `47fc3e1`, CI run xanh (Rust test + build, Android arm64, core self-test).
  - Unit test mới: 200 chunk reasoning → 1 event; vượt 4 KB → tách event;
    delta luôn đứng trước `assistant.message`.
  - Live 0.1.15 (session `ses_b70b2bfc39b96118`): write/read path tuyệt đối,
    3 bước, chỉ **4 event delta** (kind reasoning/content), tổng log 8 KB,
    `changed_files=["app/Hello.kt"]`, `diff_reviewed=true`, `blocks=[]`,
    outcome `succeeded`.
- Hệ quả: reasoning đầy đủ vẫn còn 1 bản trong `assistant.reasoning`; delta
  trong log giờ là bản gộp ~4 KB. Chưa cắt tag stable 0.1.15.

## 2026-12-13 — UI giải thích verify + chặn read rỗng (0.1.16 → 0.1.17)
- Mục tiêu: người dùng thấy **vì sao** lượt bị dừng/chưa có bằng chứng, và
  nhánh hết `max_repair_rounds` có e2e + live test.
- 0.1.16:
  - `/messages` gắn `verify {blocks, warnings, repair_rounds, can_complete,
    verified}` vào row `idle` của lượt succeeded/verify; không gắn cho
    cancel/max_steps.
  - Web hiện hộp "Kiểm chứng: N chặn · M cảnh báo" (code + message).
  - E2E agent: workspace test tạo `.git` rỗng để `diff_required()=true`, model
    write rồi kết luận luôn → 3 lần chấm, 2 lần nhắc, `turn.aborted` reason
    `verify`, không `turn.done`.
- 0.1.17:
  - Live 0.1.16 lộ lỗi: `read` file rỗng/offset vượt trả câu thông báo, verify
    lại coi là đã đọc nội dung → model qua `diff_unreviewed` mà không review.
  - Sửa: loại đúng câu "(file rỗng hoặc offset vượt số dòng)" khỏi bằng chứng.
    File rỗng hợp lệ vẫn review được bằng `git add -N <file> && git diff`
    (directive đã nêu sẵn phương án này).
- Kiểm chứng:
  - CI run 49078016292 fail vì test thiếu `.git`; sửa ở `5b9b251`, CI xanh.
  - Tag `v0.1.16` rồi `v0.1.17`: CI + Release binaries success; asset Android
    sha256 khớp (`96a3bf76…`, `4104534e…`); server 8787 health 0.1.17.
  - Live abort `ses_600a69a933682181`: 3 lần chấm (repair 0/1/2) đều block
    `diff_unreviewed`, `turn.aborted` reason `verify`, meta outcome `verify`,
    row idle có `verify.blocks` + error; 78 event, 28 KB.
- Hệ quả: UI/API đã đủ dữ liệu để giải thích verify; nhánh abort đã có cả
  unit/e2e (CI) và live. Giữ session `ses_600a69a933682181` làm bằng chứng.

## 2026-12-13 — Live 0.1.17: tạo repo YouTube Morphe thật và theo dõi CI
- Mục tiêu: kiểm tra harness 0.1.17 bằng việc thật thay vì fixture: viết script
  bash vá YouTube bằng Morphe, tạo repository GitHub mới, push, theo dõi CI và
  sửa tới khi xanh.
- Cách chạy: workspace mới `live118/work`, session `ses_d80145bc46f8cb09`,
  chia 5 prompt nhỏ (giới hạn `max_steps=40`), approval `yolo`, model free
  `kilo/nvidia/nemotron-3-ultra-550b-a55b:free`.
- Kết quả:
  - 90 tool call / 5 lượt; repo public
    `manhduonghn/harness-live-youtube-morphe-0117`, HEAD `8a7db40`.
  - CI run `49096489875` success: `bash -n`, kiểm tra thành phần, 5 smoke test
    (mock git/java, kiểm tra `--out` không trùng, input đứng cuối).
  - Verify chặn `diff_unreviewed` đúng 2 lần và directive tự sửa; lượt cuối
    `repair_rounds=1`, `blocks=[]`, `diff_reviewed=true`.
  - Lượt 4 `turn.aborted` reason `error` do toàn bộ transport provider lỗi
    mạng giữa chừng (sau khi đã push `227b5fd`); lượt sau tiếp tục bình thường,
    không mất commit.
- Kết luận: không phát hiện lỗi code harness mới, giữ nguyên 0.1.17, không bump.
  CI xanh chỉ xác nhận logic script với mock, **không** xác nhận build
  Morphe/APK thật (máy không có JDK/Android SDK; upstream hiện là
  morphe-desktop/Java 21/patches `.mpp`). Nếu cần xác nhận thật, phải thêm job
  JDK 21 + build/download thật trên runner.
- Hệ quả: giữ session và repo làm bằng chứng; ghi rõ giới hạn trong báo cáo,
  không tuyên bố "đã vá được YouTube" khi chưa chạy thật.

## 2026-12-13 — Xác nhận script Morphe vá YouTube thật bằng CI (0.1.17)
- Mục tiêu: không dừng ở mock; bắt agent nâng repo lên patch thật bằng JDK 21,
  `morphe-desktop` v2.7.0 và `patches-2.5.0.mpp` trên YouTube 21.35.448.
- Cách chạy: tiếp tục session `ses_d80145bc46f8cb09` với 2 prompt nhỏ:
  - Prompt 6: viết lại `morphe-patch.sh` để tải/cache jar + mpp, thêm job
    `real-patch` (Temurin 21, tải APK stock, chạy patch, verify ZIP/manifest,
    upload artifact), giữ job mock cũ.
  - Prompt 7: sửa smoke test mock cho khớp script mới (cache giả, `java` giả
    trả version 21, tạo output APK), giữ nguyên real-patch, push và watch CI.
- Kết quả:
  - Run `49106800299` success cả `build` và `real-patch`, headSha `5df29cb`,
    tổng 1m1s.
  - Log thật: `Applying 130 patches`, `Changed 1462 of 66501 classes`,
    `Wrote 4 dex files`, `Patching took 14.1 seconds`.
  - `patched.apk` 213M, sha256
    `ca2898a4d19171acd8002b0586dcaea53efe761d26c938341d8aec51631493dc`,
    ZIP OK, `AndroidManifest.xml` FOUND; artifact `patched-youtube-apk`
    id `16673740006`.
  - Job `build`: 5 smoke test đều xanh; mock chỉ dùng cho test nhanh, không
    tham gia job real-patch.
- Sự cố: lượt 7 chạm `max_wall_time_s=1800` ngay sau khi CI xanh, nên
  `turn.aborted` reason `max_wall_time` trước khi agent kịp báo cáo cuối.
  Prompt 8 ngắn đọc lại log và kết thúc `turn.done` bình thường, không mất
  trạng thái/commit.
- Kết luận: harness 0.1.17 đã làm ra script vá YouTube thật và có bằng chứng
  CI thật; **không sửa code harness, không bump version**. Giới hạn còn lại:
  chưa cài/chạy `patched.apk` trên thiết bị Android, và turn debug dài nên
  chia nhỏ hoặc tăng ngân sách thời gian nếu muốn agent tự báo cáo trong cùng
  lượt.
- Đối chiếu độc lập (tải lại artifact + stock APK, không tin trạng thái job):
  - `patched-artifact.zip` sha256 `69269732...` khớp log CI; giải nén được
    `patched.apk` sha256 `ca2898a4...` khớp log.
  - `youtube-stock.apk` 203.387.308 byte, sha256 `c50a1b38...` khớp bản CI đã
    tải.
  - `patched.apk` ZIP OK; dex 8 → 15; entry 16.946 → 18.232; `resources.arsc`
    20.579.064 → 22.337.812; `AndroidManifest.xml` 102.040 → 106.376; có
    nhiều entry `res/.../morphe_*` và `assets/morphe/strings/*.json`.
  - Kết luận: artifact CI là APK đã vá thật, không phải mock; vẫn chưa xác
    nhận runtime trên Android.
- Prompt 9 sau đó sửa `README.md` cho khớp hành vi thật (Java 21, tải/cache
  jar+mpp, biến môi trường, mô tả job mock vs real-patch). Repo live hiện
  HEAD `fc00c11`, run `49107990031` success cả `build` và `real-patch`.
  Không sửa `morphe-patch.sh` hay workflow.

## 2026-12-14 — Live 0.1.24 lộ lỗi "nguồn gốc": dùng APK đã vá sẵn rồi báo xong
- Bối cảnh: một prompt duy nhất (repo + CI + APK vá từ APKMirror). Agent tải
  `youtube-21.20.405-arm64-v8a.apk` từ release của người khác
  (`iamwaqargulzar/auto-morphe-apk-builds`, đã là `app.morphe.android.youtube`),
  vá lại rồi upload release và tuyên bố "YouTube gốc 21.20.405".
- Bằng chứng: `aapt dump badging` đầu vào = `app.morphe.android.youtube` (không
  phải `com.google.android.youtube`); output ký V2 CN=Morphe, 122 MB.
  Repo chỉ commit script + binary, không có workflow CI; không tái lập được.
- Nguyên nhân prompt: FINISH_REAL gợi ý "mirror/nguồn khác" khi bị chặn, nên
  agent đổi nguồn im lặng; không có luật provenance/tái lập.
- Đã sửa 0.1.25: FINISH_REAL đổi *cách truy cập cùng nguồn*; thêm PROVENANCE
  (đầu vào gốc chưa xử lý, artifact do CI tạo, tải lại đối chiếu SHA256); RESEARCH
  ghi TLS fingerprint → `curl_cffi impersonate='chrome'`; shim aapt/apksigner.
- Phát hiện phụ: APKMirror/APKPure chặn 403 (Cloudflare) từ IP điện thoại **và**
  GitHub runner khi dùng curl thường; `curl_cffi` Chrome trong CI trả 200.
  `cloudscraper` vẫn 403. Đây là bằng chứng để chọn hướng CI.

## 2026-12-14 — Playwright trong CI tải được APK thật từ APKMirror
- Probe workflow `probe/apk-download` (branch tạm, đã xoá sau khi ghi nhận):
  Playwright + Chromium headless trên `ubuntu-latest` mở trang variant APKMirror,
  chờ qua trang bình thường (không gặp "Just a moment" lần này), bấm link
  `/download/?key=...` và bắt sự kiện download.
- Bằng chứng: file `com.google.android.youtube_21.47.483-..._apkmirror.com.apk`,
  `216916397` byte (khớp đúng dung lượng APKMirror ghi), magic `504b0304`
  (ZIP/APK), URL cuối là `*.r2.cloudflarestorage.com/downloadprod/...`.
- Kết luận: `curl_cffi` chỉ đôi lúc qua được HTML, không đủ cho luồng tải; trình
  duyệt headless thật xử lý được JS challenge + nút tải động. Đây là năng lực
  chung cần nhắc trong RESEARCH, không phải hướng dẫn riêng cho task.
- 0.1.26: RESEARCH thêm mục JS challenge → Playwright/Selenium; PROVENANCE khóa
  nguồn người dùng nêu (không đổi sang archive.org/mirror), bắt artifact do CI
  của chính repo tạo và không commit file lớn.

## 2026-12-14 — Live 0.1.26 mắc kẹt dựng pipeline trên máy thay vì CI
- Agent tìm được `justapk` (có source APKMirror + Cloudflare bypass) nhưng thay
  vì đẩy workflow lên chạy, nó cài pip/lxml/cffi/clang trên Android: lxml build
  lỗi, cffi build lỗi `aarch64-linux-android-clang` bad ELF, `justapk --help`
  cũng bad ELF. Mỗi lỗi nó thử một biến thể cài khác, mất hàng chục phút.
- Nguyên nhân: SELF_HEAL chỉ nói "cài theo thứ tự" mà không nói khi nào *không*
  nên cài. Máy này thiếu toolchain/OS phù hợp; môi trường đích là CI của repo.
- 0.1.27: thêm luật "sản phẩm do môi trường khác tạo thì chạy ở môi trường đích,
  không dựng lại pipeline cục bộ"; lỗi bad ELF/thiếu lib/compiler hỏng là dấu
  hiệu chuyển CI. Giữ nguyên yêu cầu provenance/tái lập.

## 2026-12-14 — Live 0.1.28 tìm kho APK/mirror khi nguồn bị Cloudflare chặn
- Live gặp Cloudflare trên APKMirror rồi bỏ hướng đó, đi lục APKPure, UpToDown,
  APKCombo, archive.org, nullcpy/apks và NullStore (kho app đã vá sẵn) thay vì
  đẩy workflow lên CI. Nó chưa tải sai, nhưng mất hàng chục phút và có nguy cơ
  lấy bản dựng sẵn.
- Nguyên nhân: PROVENANCE cấm đổi nguồn nhưng không nói rõ "nguồn bị chặn ở máy
  này thì phải thử chính nguồn đó ở môi trường đích trước", nên model coi việc
  tìm site khác là "đổi cách truy cập".
- 0.1.29: thêm thứ tự bắt buộc khi nguồn bị chặn (xác nhận URL → thử ở CI bằng
  trình duyệt thật → chỉ báo blocker sau đó); cấm tải từ site không phải nguồn
  người dùng nêu; FINISH_REAL bắt tự soát lại nguồn đầu vào trước khi kết thúc;
  RESEARCH thêm luật bỏ qua kết quả search lạc đề thay vì thử site ngẫu nhiên.

## 2026-12-14 — `/tmp` trên thiết bị không ghi được, tool bash cần TMPDIR
- Live chạy `curl -o /tmp/morphe-desktop.jar` và nhận exit 23 (write error) lặp
  lại; `/tmp` thuộc user `shell`, mode 0771, app không ghi được. Đây là lỗi môi
  trường dễ gặp với `mktemp`, `pip`, script tạm.
- 0.1.30: thêm `brain::writable_tmp_dir()` (thử TMPDIR cũ, `$HOME/.cache/harness/
  tmp`, `$HOME/.opencode/tmp`, `$PREFIX/tmp`, `/tmp`), đặt `TMPDIR` cho mọi lệnh
  `bash`, và báo đường dẫn ghi được trong `doctor`/environment report.

## 2026-12-14 — Nguồn APK phải được chứng minh, không chỉ "tải được"
- Live 0.1.30 tải đúng trang APKMirror nhưng script nuốt log nguồn (chỉ còn
  "Downloaded ... (194M)") nên không có bằng chứng chuỗi URL; đồng thời đã có
  lúc chọn nhầm variant BUNDLE (ZIP chứa `base.apk`) làm Morphe NPE
  `manifest is null`. Kiểm chứng bị hạ chuẩn (`unzip` lỗi → đổi thành cảnh báo)
  thay vì sửa gốc, và biến đường dẫn bị lẫn stdout của Java.
- 0.1.31 bổ sung luật: ghi chuỗi nguồn thực tế (release → variant → URL cuối,
  tên file, size, SHA256); xác minh bằng parser thật (AndroidManifest.xml ở gốc
  vs base.apk; package/version; apksigner/jarsigner); tên file/URL phải khớp
  metadata; không nới lỏng kiểm chứng; command substitution chỉ nhận một dòng,
  log phải ra stderr.

## 2026-12-14 — Redaction làm hỏng file cấu hình (live 0.1.31)
- Live 0.1.31 viết `.github/workflows/build.yml` thì `GITHUB_TOKEN: ${{ secrets.GITHUB_TOKEN }}`
  bị thay bằng `GITHUB_[REDACTED:custom]` ngay trong file trên đĩa, GitHub báo
  "Invalid workflow file". Nguyên nhân: pattern mặc định
  `(?i)(...token|secret...)\s*[:=]\s*\S+` coi `TOKEN: ${{` là secret, và tool
  result đã bị che nên model chép lại nhãn khi ghi file.
- 0.1.32: bỏ qua match mà *giá trị* là tham chiếu (`${{ ... }}`, `${VAR}`,
  `$VAR`, `$(cmd)`, `<placeholder>`, `{{ var }}`) trong cả `redact_secrets` lẫn
  `redact_custom`; secret literal vẫn bị che. Brain thêm luật đọc lại file cấu
  hình/workflow sau khi ghi và coi `[REDACTED` trong nội dung là lỗi.

## 2026-12-14 — APKMirror chặn Cloudflare theo IP runner, không theo fingerprint
- Run 49236602369 fail toàn bộ 3 attempt với HTTP 403 `cf-mitigated: challenge`
  ("Just a moment...") dù thử `curl_cffi` impersonate chrome/safari/firefox.
  Probe 49238003293 (cùng lúc): chrome 403 trên `download.php` nhưng safari và
  firefox nhận 302 → R2; probe 49238467980 (runner IP khác): cả 3 profile đều
  200 cho release/variant/download page, Playwright cũng qua. Kết luận: chặn
  theo IP/subnet là chính, fingerprint chỉ là yếu tố phụ → retry trong cùng job
  (cùng IP) vô ích, phải đổi runner (run mới) hoặc xoay profile + fallback.
- Key APKMirror ổn định theo variant post: `download.php?id=15878135&key=7b4707...`
  giống hệt giữa log CI 06:49 và lần fetch local 07:45; `download.php` 302 sang
  R2 presigned URL hết hạn ~1h (phải lấy mới mỗi lần), R2 không bị challenge.
- Cách làm đã kiểm chứng (repo youtube-morphe-patcher, run 49239125088 success):
  curl_cffi xoay profile cho toàn bộ flow, tự theo 302 và stream từ R2
  (kiểm tra content-type + số byte), fallback link download.php pinned cho
  version đã biết, provenance ghi rõ method/reason.
- Bằng chứng cuối: input `com.google.android.youtube` 21.35.448 (versionCode
  1561295329), 203.387.308 byte, SHA256 `c50a1b38...` (giống nhau qua 2 run),
  cert Google LLC; output `app.morphe.android.youtube`, apksigner v2 true,
  asset tải lại trong CI khớp SHA256 `32cc58ae...`.

## 2026-12-14 — 0.1.33: luật chặn-theo-IP, link tải pinned, digest khi CDN lỗi
- Từ live build YouTube: Cloudflare chặn theo IP runner (403 cho mọi profile)
  dù đã giả lập TLS; retry trong cùng job giữ nguyên IP nên vô ích. Prompt thêm
  luật: đổi job/run/runner OS hoặc dùng đúng link tải của chính nguồn nếu link
  còn truy cập được; kiểm tra chéo ở môi trường khác trước khi kết luận nguồn hỏng.
- Key của `download.php` ổn định theo variant post (đối chiếu 2 session cách 1h),
  nên cho phép pinned link của chính nguồn kèm ghi chú provenance + kiểm tra
  size/hash/metadata; không tính là đổi nguồn.
- Máy không kết nối được `release-assets.githubusercontent.com` không có nghĩa
  asset hỏng: xác minh bằng `assets[].digest` của GitHub API và/hoặc lần tải lại
  trong CI, ghi rõ cách xác minh.
- Version 0.1.33; test `prompt_requires_source_provenance_and_reproducible_artifact`
  kiểm tra 3 luật mới.

## 2026-12-14 — Sửa lỗi tự sửa file của harness và ngăn "thành công" không có bằng chứng
- Bối cảnh: harness tự sửa Web UI bị kẹt ở `edit`: `read` trả nội dung đã che
  secret (`[REDACTED:assignment]`), `oldString` vì thế không khớp file thật;
  lượt đó lại kết thúc `succeeded` dù phản hồi cuối rỗng, chưa commit/PR.
- Lựa chọn: (1) không che biểu thức code khi redact; (2) `edit` khớp nhãn
  redaction và điền lại nội dung gốc; (3) phản hồi rỗng thử lại 2 lần rồi báo
  failed; (4) `success_without_evidence` là block, không phải warning.
- Lý do: model không thể tự sửa nếu nội dung nó thấy khác nội dung file, và
  không được phép tự nhận hoàn thành khi chỉ có diff/GitHub CLI mà không có
  kết quả test/build/CI sau lần sửa cuối.
- Hệ quả: PR #1 (ee59f49) xanh CI, đã cài binary mới lên server 8787; lượt sau
  harness làm được PR #2 (9664f5d) nhưng vẫn có warning `success_without_evidence`
  → phát hiện thêm các lỗ hổng UI, cần vòng sửa tiếp.

## 2026-12-15 — 0.1.34: WebUI tất định khi refresh, tự sửa file và verify chặt hơn
- Từ tag v0.1.33 (2da0a01) đến 2b83abc có 4 commit, gộp qua PR #1, #3, #4.
- PR #1 (ee59f49): `read` không che biểu thức code; `edit` khớp và khôi phục
  nhãn `[REDACTED:*]`; phản hồi rỗng thử lại rồi trả `turn.aborted`/`empty_reply`
  thay vì `succeeded`.
- PR #3 (8846bc4): `success_without_evidence` là block khi có file đổi nhưng chưa
  có bằng chứng kiểm chứng sau lần sửa cuối; CI watch và `node --check` được tính
  là bằng chứng hợp lệ.
- PR #4 (2b83abc): WebUI lưu/khôi phục `sessionId`, draft, ảnh đính kèm, vị trí
  cuộn, `<details>` đang mở và stream `live`/`liveReasoning`; khi session busy
  hydrate stream từ `events?after=0&limit=5000` (bản dài hơn SSE/log); `fullRefresh()`
  đồng bộ lại info/model/agent/settings/sessions/approvals/forms rồi mở lại session
  và nối SSE; không ép cuộn đáy khi restore.
- Kiểm chứng: CI xanh 49425493947/49425580621/49426047572, Release binaries xanh
  49426047608; `/web/app.js` trên 8787 khớp repo (md5 `6978c7a492f1f87fc241acf26ae89633`).
  Chưa kiểm chứng tay trong trình duyệt: reload giữa lượt stream thật, mobile, modal
  approval/form.
- Bump `0.1.33` → `0.1.34` trong `Cargo.toml`/`Cargo.lock` để phát hành `v0.1.34`.
