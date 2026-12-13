# 12 — Bộ não làm việc của agent

> Một agent không chỉ là "model + tool". Nếu thiếu quy trình, nó sẽ sửa bừa, bỏ
> qua bước kiểm chứng và quên mình đang làm gì. Tài liệu này mô tả lớp "bộ não"
> giúp agent làm việc có kỷ luật, có trạng thái và có chế độ đọc/ghi rõ ràng.

---

## 1. Vấn đề

Prompt cũ chỉ nói vai trò và vài quy tắc chung. Hệ quả thường gặp:

- Đọc ít, đoán nhiều rồi sửa sai chỗ.
- Không lập kế hoạch nên bỏ sót bước hoặc làm lan sang file khác.
- Sửa xong không chạy test, không đọc lại diff.
- Mất dấu tiến độ khi phiên dài hoặc sau khi context bị cắt.
- Không phân biệt "lập kế hoạch" với "được phép sửa file".

## 2. Kiến trúc

Bộ não nằm ở `harness/brain.py` () và
`rust/crates/harness-host/src/brain.rs` (Rust). Nó dựng prompt hệ thống cho
**mỗi bước** của vòng lặp agent, gồm:

```
BASE_PROMPT        vai trò, nguyên tắc an toàn
WORKING_LOOP       quy trình 6 bước bắt buộc
PLAN_MODE/BUILD_MODE  chế độ hiện tại
SELF_HEAL          chính sách tự chẩn đoán/khắc phục khi tool lỗi
workspace rules    AGENTS.md, CLAUDE.md, .harness/instructions.md,
                   .harness/rules/*.md (ưu tiên cao, có giới hạn dung lượng)
project hints      lệnh kiểm chứng theo dấu hiệu dự án
working state      tóm tắt từ event log: file đã đọc/sửa, lệnh đã chạy, todo
memory L0–L3       yêu cầu hiện tại, working memory, tóm tắt phiên, kiến thức dự án
verification       theo dõi test/diff/lặp tool, chặn kết luận khi thiếu bằng chứng
environment        OS, workspace, shell, , toolchain + lệnh cài gợi ý
```

Thứ tự này đặt luật của người dùng lên trên gợi ý chung của harness.

## 3. Quy trình 6 bước

1. **Hiểu yêu cầu** — xác định kết quả mong đợi và tiêu chí hoàn thành; hỏi lại
   bằng tool `question` nếu mơ hồ.
2. **Khảo sát** — đọc file, cấu hình, test liên quan trước khi kết luận.
3. **Lập kế hoạch** — việc từ 3 bước trở lên dùng `todo`, nêu rõ file sẽ sửa.
4. **Hành động** — thay đổi nhỏ, đúng chỗ, đọc trước khi sửa.
5. **Kiểm chứng** — chạy test/lint/build, đọc lại diff; nếu thiếu toolchain thì
   nói rõ phần nào chưa xác nhận.
6. **Báo cáo** — việc đã làm, file đã đổi, lệnh đã chạy, rủi ro còn lại.

## 3.1 Tự khắc phục khi tool lỗi

Agent không được bỏ cuộc ngay khi lệnh lỗi, nhưng cũng không được cài bừa:

1. Đọc exit code + stderr, phân loại: thiếu binary/thư viện, sai quyền/đường dẫn,
   thiếu mạng/TLS, lệnh không hỗ trợ trên nền tảng, hay lỗi tham số.
2. Thử phương án không cần cài trước: `fetch` thay `curl`/`wget`,
   `read`/`grep`/`glob` thay shell, binary khác đã có, cờ khác.
3. Thiếu thật thì gọi `doctor`, rồi cài theo package manager hoặc tải bản
   portable vào `<workspace>/.harness/bin` (thư mục này tự nằm trong PATH).
4. Cài/tải/chạy mạng vẫn qua approval; bị từ chối thì báo lệnh chính xác.
5. Cài xong phải chạy lại lệnh kiểm tra và lệnh ban đầu; tối đa 2 vòng sửa mỗi
   lỗi rồi báo cáo nguyên nhân gốc.

## 4. Chế độ `plan` và `build`

| Chế độ | Quyền | Kết quả |
| --- | --- | --- |
| `build` | Theo `approval` của phiên (suggest / auto-edit / full-auto / yolo) | Thay đổi workspace và kiểm chứng |
| `plan` | Chỉ đọc | Kế hoạch: mục tiêu, bước, file dự kiến, cách kiểm chứng, rủi ro |

`plan` **ép** approval gate sang `plan`, bất kể cấu hình `HARNESS_APPROVAL` hay
tham số phiên. `write`, `edit` và `bash` thay đổi hệ thống bị chặn ở tầng tool,
không chỉ ở prompt.

Chọn chế độ:

```bash
harness run --agent plan "lập kế hoạch thêm endpoint X"
harness run --agent build "triển khai kế hoạch trên"
# Rust
harness-host run --agent plan "..."
```

Trong API native, đặt `agent` khi tạo phiên hoặc đổi bằng
`POST /api/chat/sessions/:id/agent` với `{"agent":"plan"}`.

## 5. Luật workspace

Agent tự đọc các file sau tại thư mục làm việc, theo thứ tự:

1. `AGENTS.md`
2. `CLAUDE.md`
3. `.harness/instructions.md`
4. `.harness/rules/*.md` (sắp xếp theo tên)

Tổng dung lượng được giới hạn (12 KB) để không chiếm hết context. Nội dung được
đưa vào mục "Chỉ dẫn workspace (ưu tiên cao)" trong prompt hệ thống.

Đây là chỗ để dự án khai báo:

- Cách chạy test/build chính thức.
- Quy ước code, ngôn ngữ trả lời, phạm vi được sửa.
- Việc bắt buộc phải hỏi trước khi thay đổi (ví dụ migration, secret).

## 6. Trạng thái làm việc

Sau mỗi bước, agent dựng lại "working state" từ `events.jsonl`:

```
Nhiệm vụ hiện tại: ...
File đã sửa: ...
File đã đọc: ...
Lệnh đã chạy:
- cargo test --workspace → ok (exit 0)
Todo gần nhất:
- [in_progress] sửa serve.rs
```

Nhờ đó agent vẫn biết mình đã làm gì khi context bị cắt hoặc phiên kéo dài,
mà không cần thêm một request tóm tắt.

## 7. Gợi ý kiểm chứng

`detect_project` nhận diện dấu hiệu và nhắc đúng lệnh:

| Dấu hiệu | Gợi ý |
| --- | --- |
| `Cargo.toml` / `rust/Cargo.toml` | `cargo test --workspace`, `cargo build` |
| `pyproject.toml`, `setup.py`, `pytest.ini`, `tests/` | `pytest -q` / `python -m pytest -q` / `uv run pytest -q` |
| `package.json` | `npm test`, `pnpm test`, `yarn test`, `bun test` (theo lockfile) |
| `go.mod` | `go test ./...` |
| `Makefile` | `make test` |
| `gradlew`, `pom.xml`, `build.gradle` | `./gradlew test`, `mvn -q test`, `gradle test` |
| `*.csproj`, `CTestTestfile.cmake`, `composer.json`, `Rakefile` | `dotnet test`, `ctest`, `phpunit`/`composer test`, `bundle exec rake test` |
| `.github/workflows/` | xem CI để biết lệnh chính thức |

Đây chỉ là gợi ý; luật trong `AGENTS.md` vẫn có ưu tiên cao hơn.

## 8. Execution Verification Engine

Prompt chỉ nhắc model làm đúng; engine ở `harness/verify.py` **đo bằng chứng
thật** và chặn kết luận sớm. Nó chạy song song với vòng lặp agent theo 7 pha:

```
understand → plan → execute → verify → critique → repair → complete
```

Engine ghi event `verify.phase` khi chuyển pha, `verify.issue` khi phát hiện vấn
đề, `verify.directive` khi gửi nhắc nhở và `verify.completed` khi kết luận.

### 8.1 Tín hiệu phát hiện

| Tín hiệu | Cách phát hiện | Hành động |
| --- | --- | --- |
| Tool call lặp | Cùng tên + cùng tham số lặp `repeat_tool_warn` lần (mặc định 3) | Nhắc đổi cách; lặp tới `repeat_tool_stop` (5) thì dừng lượt |
| Không tiến triển | N bước liên tiếp không sửa file, không có test/build mới, không đổi todo | Nhắc ở `no_progress_warn` (3); dừng ở `no_progress_stop` (5) |
| Regression | Cùng lệnh test từng pass trong lượt rồi fail sau khi sửa | Bắt buộc sửa và chạy lại trước khi kết luận |
| Sửa nhưng chưa verify | Có file đổi sau lần test/diff gần nhất | Chặn kết luận, yêu cầu chạy lại test |
| Chưa đọc diff | Chưa `git diff` và chưa đọc lại file đã sửa | Chặn kết luận, yêu cầu rà diff/file |
| Tuyên bố không bằng chứng | Câu trả lời nói "xong/hoàn thành" khi chưa có test pass | Gắn cảnh báo và nhắc kiểm chứng |

### 8.2 Tự chạy test và diff

- Sau khi sửa file, ở chế độ `full-auto`, engine tự chạy lệnh kiểm chứng đã nhận
  diện (`cargo test`, `cargo test --workspace`, `npm test`,
  `go test ./...`, `make test`, ...) trước khi cho kết thúc lượt.
- Kết quả được ghi bằng event `verify.auto_test` (có exit code và output rút
  gọn), không tạo tool result mồ côi trong lịch sử.
- Với chế độ khác, engine không tự chạy lệnh để tránh hỏi phê duyệt giữa lượt;
  nó gửi directive yêu cầu model tự chạy test.
- Diff được coi là đã đọc khi có `git diff`/`git show`/`git status`, hoặc khi
  toàn bộ file đã sửa được đọc lại sau lần sửa cuối (fallback cho workspace
  không phải git).

### 8.3 Kết luận có bằng chứng

`TurnResult` có thêm `verified` và `verification` (blocks/warnings/evidence).
Nếu còn vấn đề chặn, engine cho model tối đa `max_repair_rounds` lượt để sửa và
kiểm chứng lại. Hết lượt sửa mà vẫn thiếu bằng chứng, câu trả lời được gắn
`[chưa kiểm chứng] ...` thay vì tuyên bố thành công. Ở `run_session` (CLI/serve),
lượt đó kết thúc với outcome `verify` và event `turn.aborted`, không phải
`turn.done`/`succeeded`; event `turn.done` cũ có `can_complete = false` cũng được
projection thành idle outcome `verify`.

Cấu hình trong `config/harness.toml`:

```toml
[verify]
enabled              = true
auto_run_tests       = true
require_diff_review  = true
max_repair_rounds    = 2
repeat_tool_warn     = 3
repeat_tool_stop     = 5
no_progress_warn     = 3
no_progress_stop     = 5
auto_test_timeout_ms = 300000
```

Backend Rust chưa có parser TOML nên đọc cùng các knob qua biến môi trường
`HARNESS_VERIFY`, `HARNESS_VERIFY_AUTO_TESTS`, `HARNESS_VERIFY_DIFF`,
`HARNESS_VERIFY_MAX_REPAIRS`, `HARNESS_VERIFY_REPEAT_WARN`,
`HARNESS_VERIFY_REPEAT_STOP`, `HARNESS_VERIFY_NO_PROGRESS_WARN`,
`HARNESS_VERIFY_NO_PROGRESS_STOP`, `HARNESS_VERIFY_TIMEOUT_MS` và
`HARNESS_VERIFY_COMMAND`. `harness-host doctor` in trạng thái engine.

## 9. Nhận biết môi trường

Mỗi bước, `environment_report` quét `PATH` và báo:

- OS/kiến trúc, package manager (`pkg` Termux, `apt-get`, `dnf`, `pacman`,
  `apk`, `brew`, `winget`, `choco`).
- Tool đã có và còn thiếu: ``, `git`, `curl`, `cargo`, `rustc`,
  `node`, `npm`, `go`, `make`, `cc`, `rust`, `tar`, `unzip`.
- Lệnh thực tế khi tên khác nhãn (ví dụ `cc→gcc`).
- Công cụ mà **dự án này** cần nhưng đang thiếu, dựa trên `Cargo.toml`,
  `package.json`, `pyproject.toml`/`tests`, `go.mod`, `Makefile`.
- Lệnh cài gợi ý theo package manager, ví dụ:
  `pkg install rust nodejs`, `apt-get update && apt-get install -y cargo nodejs`,
  hoặc rustup nếu không có gói Rust phù hợp.

Prompt luôn kèm quy tắc: **không tự cài tool/đổi môi trường khi chưa được người
dùng đồng ý**; agent phải nêu lệnh cài và hỏi trước. Nhờ vậy nó không đoán mò
kiểu “chắc máy có cargo” và cũng không tự ý chạy `pkg install`.

Xem nhanh bằng CLI:

```bash
harness doctor
harness-host doctor
```

## 10. Kiểm thử

- : `tests/test_harness.py::BrainTest` kiểm tra nạp luật, phát hiện dự án,
  nội dung prompt, trạng thái làm việc, báo cáo môi trường thiếu tool và việc
  `plan` ép gate chỉ đọc.
- Memory: `tests/test_memory.py` kiểm tra L1/L2/L3, tìm kiếm, cập nhật/xoá,
  redaction, tự resolve lỗi, compaction theo ngân sách và giữ yêu cầu hiện tại.
- Verification: `tests/test_verify.py` kiểm tra nhận diện lệnh test, phát hiện
  lặp tool/không tiến triển, chặn khi chưa test/đọc diff, regression, tự chạy
  test và việc gắn `[chưa kiểm chứng]` khi hết lượt sửa.
- Rust: `brain.rs` có test cho nạp luật + phát hiện dự án, prompt `plan`, báo cáo
  môi trường, và tóm tắt lệnh từ event log. `verify.rs` có test tương đương bản
  : nhận diện lệnh, lặp tool/không tiến triển, chặn khi chưa test/đọc diff,
  regression, tự chạy test, và tầng `agent.rs` kiểm tra auto verify + repair.
- `context.py` nhận `system_prompt` tuỳ biến; `build_messages` giữ API cũ để
  tương thích code/test cũ.

## 11. Giới hạn hiện tại

- Trạng thái làm việc đọc tối đa 400 event gần nhất, không phải toàn bộ lịch sử.
- Compaction dùng tóm tắt heuristic (không gọi thêm model) và lưu L2 vào
  `memory.sqlite3`; chưa dùng model rẻ để tóm tắt.
- Vector search là hashing từ vựng cục bộ, chưa phải embedding ngữ nghĩa.
- Memory L1–L3 hiện triển khai ở backend ; backend Rust vẫn cắt context
  thô và chưa đọc `memory.sqlite3`.
- Gợi ý kiểm chứng dựa trên dấu hiệu file, không đọc nội dung CI.
- Verification Engine tự chạy test ở `full-auto`; chế độ khác chỉ nhắc model.
  Phát hiện diff dựa trên `git` hoặc đọc lại file, chưa phân tích AST/diff ngữ nghĩa.
- Verification Engine đã có ở cả và Rust host. Bản Rust cấu hình qua biến
  môi trường (chưa đọc `config/harness.toml`) và chưa có memory L1–L3 như .
- `plan` chặn ở tool runtime; model vẫn có thể mô tả thay đổi trong câu trả lời,
  nhưng không thực thi được.
