# 05 — Tools và an toàn

> Nguyên tắc gốc: **model không được tin**. Mọi tool call đều phải validate, phân
> quyền và chạy trong sandbox. Prompt chỉ là gợi ý; code mới là thứ thi hành.

---

## 1. Bộ tool tối thiểu

| Tool | Quyền | Mục đích |
| --- | --- | --- |
| `read` | read | Đọc file/text, có offset/limit |
| `write` | write | Tạo/ghi đè file |
| `edit` | write | Thay thế chuỗi chính xác |
| `glob` | read | Tìm file theo pattern |
| `grep` | read | Tìm nội dung |
| `bash` | exec | Chạy lệnh trong workspace |
| `exec` | exec | Chạy file trong workspace hoặc `[sandbox].exec_paths`; tự xử lý ổ noexec |
| `ls` | read | Liệt kê thư mục (có thể gộp vào `glob`) |
| `todo` | none | Quản lý kế hoạch (state trong session) |
| `doctor` | read | Chẩn đoán môi trường: tool đã có/thiếu, package manager, PATH, bin portable, noexec |
| `task` | exec | Subagent (tuỳ chọn, tốn request) |
| `search` | network | Tìm web qua endpoint RSS (bật mặc định, không cần API key) |
| `fetch` | network | Tải URL, chuyển HTML → text (mặc định tắt, chặn SSRF) |

### 1.1 `read`

```jsonc
{
  "name": "read",
  "description": "Đọc file UTF-8. Trả về tối đa 2000 dòng, có số dòng.",
  "parameters": {
    "type": "object",
    "properties": {
      "path":   {"type": "string", "description": "Đường dẫn tương đối trong workspace"},
      "offset": {"type": "integer", "minimum": 1},
      "limit":  {"type": "integer", "minimum": 1, "maximum": 2000}
    },
    "required": ["path"],
    "additionalProperties": false
  }
}
```

- Chỉ đọc **file thường**; FIFO/thiết bị/thư mục bị từ chối để tránh treo.
- File > 2 MB bị từ chối; dùng `grep` hoặc `offset`/`limit`.

### 1.2 `write`

```jsonc
{
  "name": "write",
  "description": "Ghi toàn bộ nội dung vào file. Tạo thư mục nếu cần.",
  "parameters": {
    "type": "object",
    "properties": {
      "path":    {"type": "string"},
      "content": {"type": "string"}
    },
    "required": ["path", "content"],
    "additionalProperties": false
  }
}
```

Hành vi:

- Từ chối file > `max_write_bytes` (mặc định 1 MB).
- Từ chối nếu `path` nằm ngoài workspace sau khi `realpath`.
- Ghi nguyên tử: temp file → `fsync` → `rename`.
- Trả `{bytes, hash}` (hash 64-bit FNV-1a để phát hiện thay đổi; không phải SHA-256 mật mã).

### 1.3 `edit`

```jsonc
{
  "name": "edit",
  "description": "Thay thế chính xác oldString bằng newString. oldString phải xuất hiện duy nhất.",
  "parameters": {
    "type": "object",
    "properties": {
      "path":      {"type": "string"},
      "oldString": {"type": "string"},
      "newString": {"type": "string"},
      "replaceAll":{"type": "boolean", "default": false}
    },
    "required": ["path", "oldString", "newString"],
    "additionalProperties": false
  }
}
```

Hành vi:

- **Bắt buộc đã `read` file trong phiên** (read-before-edit) và hash chưa đổi.
- `oldString` không khớp → trả lỗi kèm 3 dòng gần nhất, không đoán.
- Nhiều match + `replaceAll=false` → lỗi, yêu cầu thêm ngữ cảnh.

### 1.4 `bash`

```jsonc
{
  "name": "bash",
  "description": "Chạy lệnh shell trong workspace. Trả về stdout, stderr, exit code.",
  "parameters": {
    "type": "object",
    "properties": {
      "command":   {"type": "string"},
      "timeoutMs": {"type": "integer", "minimum": 1000, "maximum": 600000, "default": 120000},
      "cwd":       {"type": "string", "description": "Tương đối; mặc định workspace root"}
    },
    "required": ["command"],
    "additionalProperties": false
  }
}
```

Hành vi:

- Chạy qua `/system/bin/sh -c` (Android) hoặc `sh -c`, **không** qua `eval`.
- `cwd` phải nằm trong workspace.
- Timeout → gửi `TERM` cho **process group**, chờ 2s, rồi `KILL`.
- Output cắt còn `max_output_bytes` (mặc định 32 KB) với thông báo truncation.
- Env được lọc: bỏ `*_KEY`, `*_TOKEN`, `*_SECRET`, `AWS_*`, `GITHUB_TOKEN`…
- Không có TTY; nếu cần interactive → từ chối.

#### 1.4.1 Tự khắc phục khi lệnh lỗi

Khi `bash`/`exec` trả exit code khác 0, output có thêm khối `[gợi ý khắc phục]`
để model không phải đoán:

- Thiếu lệnh đã biết (`curl`, `openssl`, `git`, `jq`…): nêu tên tool thiếu và
  lệnh cài theo package manager của máy (`pkg install openssl`,
  `apt-get install -y curl`…), kèm phương án tải bản portable.
- Lỗi `SSL`/`TLS`/certificate: gợi ý cài `openssl` + `ca-certificates`, hoặc
  dùng tool `fetch` (không phụ thuộc curl/openssl của máy).
- Lỗi DNS/mạng/timeout: gợi ý kiểm tra kết nối, đổi endpoint, dùng `fetch`/`search`.
- `Permission denied`: nhắc quyền file, `chmod +x`, `[sandbox].exec_paths`.
- Trường hợp khác: nhắc gọi `doctor` và thử phương án thay thế trước khi lặp lại.

Binary portable: `<workspace>/.harness/bin` luôn được đặt **đầu PATH** của
`bash`/`exec`. Model có thể `mkdir -p .harness/bin`, tải bản static vào đó,
`chmod +x`, rồi gọi bằng tên lệnh ngay — không cần sửa PATH thủ công.

Prompt hệ thống có khối “Khi lệnh/tool lỗi: tự chẩn đoán và khắc phục”: tối đa
2 vòng sửa cho mỗi lỗi, ưu tiên phương án không cần cài, và **mọi bước cài/tải
vẫn phải qua approval**. Nếu người dùng từ chối, agent dừng và báo lệnh cần chạy.

#### 1.4.2 `doctor`

```jsonc
{
  "name": "doctor",
  "description": "Chẩn đoán môi trường và gợi ý khắc phục.",
  "parameters": {"type": "object", "properties": {}, "additionalProperties": false}
}
```

- Quyền `read`, miễn approval, dùng được cả trong `plan`.
- Trả: OS/arch, tool đã có/thiếu, package manager, PATH, `exec_paths`, cảnh báo
  mount `noexec`, trạng thái `.harness/bin`.
- Gọi trước khi cài để biết đã có gì, và sau khi cài để xác nhận.

### 1.5 `exec`

```jsonc
{
  "name": "exec",
  "parameters": {
    "type": "object",
    "properties": {
      "path":        {"type": "string"},
      "args":        {"type": "array", "items": {"type": "string"}},
      "cwd":         {"type": "string"},
      "timeoutMs":   {"type": "integer", "minimum": 1000, "maximum": 600000},
      "interpreter": {"type": "string", "description": "ép interpreter, ví dụ sh/python3/node"},
      "copy":        {"type": "boolean", "description": "buộc copy sang ổ exec trước khi chạy"}
    },
    "required": ["path"],
    "additionalProperties": false
  }
}
```

Hành vi:

- `path` phải nằm trong workspace hoặc `[sandbox].exec_paths`; các tool
  `read`/`write`/`edit` **không** được mở rộng theo.
- Không nối chuỗi shell: `args` được truyền trực tiếp vào process, nên
  `; rm -rf /`, `$(...)`, dấu cách đều là dữ liệu.
- Trên Android `/storage/emulated/0` là mount `noexec` (kể cả `Download`):
  `execve` trực tiếp trả `EACCES`/exit 126. Tool tự chọn cách chạy:
  1. script có shebang → chạy qua interpreter trong shebang;
  2. không có shebang nhưng có đuôi `.sh/.py/.js/...` → interpreter tương ứng;
  3. binary/ELF → copy sang app data (`$TMPDIR`, `$PREFIX/tmp`,
     `~/.cache/harness/exec`) rồi `chmod 755` và chạy;
  4. `[sandbox].follow_symlinks = false` vẫn chặn symlink trong workspace;
     với `exec_paths`, path được `realpath` và phải nằm trong chính thư mục đó.
- `cwd` mặc định là thư mục chứa file; `cwd` cũng phải nằm trong workspace
  hoặc `exec_paths`.
- `copy = true` buộc copy (hữu ích khi SELinux/FUSE chặn exec dù mount ghi `exec`).
- Timeout/output cap/process-group kill giống `bash`.

Ví dụ config:

```toml
[sandbox]
exec_paths = ["/storage/emulated/0/Download"]
```

> `exec` là quyền chạy code. Mặc định `suggest` sẽ hỏi; chỉ dùng `full-auto`
> (hoặc `yolo` nếu chấp nhận không hỏi gì) khi tin workspace và thư mục được
> thêm vào `exec_paths`.

### 1.6 `glob` / `grep`

```jsonc
{"name":"glob","parameters":{"type":"object","properties":{
  "pattern":{"type":"string"},
  "path":{"type":"string","default":"."}
},"required":["pattern"]}}

{"name":"grep","parameters":{"type":"object","properties":{
  "pattern":{"type":"string"},
  "path":{"type":"string","default":"."},
  "include":{"type":"string"},
  "literal":{"type":"boolean","default":false},
  "caseSensitive":{"type":"boolean","default":true},
  "limit":{"type":"integer","default":100}
},"required":["pattern"]}}
```

- Dùng `ripgrep` nếu có, fallback thuần.
- Bỏ qua `.git`, `node_modules`, `build`, file nhị phân.
- Kết quả có `file:line:preview`.

### 1.7 `todo`

State trong session, không đụng filesystem:

```jsonc
{
  "name": "todo",
  "parameters": {
    "type": "object",
    "properties": {
      "items": {
        "type": "array",
        "items": {
          "type": "object",
          "properties": {
            "id": {"type":"string"},
            "text": {"type":"string"},
            "status": {"enum":["pending","in_progress","done","blocked"]}
          },
          "required": ["text","status"]
        }
      }
    },
    "required": ["items"]
  }
}
```

### 1.8 `task` (subagent)

Chỉ bật khi cần. Mỗi subagent là một session con với **ngân sách riêng** và **cùng
sandbox**. Cấm subagent tự sinh subagent (giới hạn độ sâu = 1) để tránh bùng nổ
request.

### 1.9 `search` (tìm web)

```jsonc
{
  "name": "search",
  "description": "Tìm thông tin trên web qua endpoint RSS. Trả tiêu đề, URL, mô tả.",
  "parameters": {
    "type": "object",
    "properties": {
      "query": {"type": "string"},
      "limit": {"type": "integer", "minimum": 1, "maximum": 10}
    },
    "required": ["query"],
    "additionalProperties": false
  }
}
```

Cấu hình `[tools.search]`:

```toml
[tools.search]
enabled      = true
endpoint     = "https://www.bing.com/search?format=rss&count={count}&q={query}"
max_results  = 8
timeout_ms   = 20000
```

Hành vi:

- `{query}` được URL-encode; `{count}` là số kết quả. Endpoint mặc định là Bing RSS
  nên không cần API key; có thể đổi sang SearXNG/proxy nội bộ nếu trả RSS.
- Bing RSS là endpoint công khai, có thể rate-limit hoặc đổi format; nếu lỗi, đổi
  `endpoint` trong config thay vì sửa code.
- Chỉ trả tiêu đề + URL + mô tả (đã bỏ HTML/entity), tối đa 10 kết quả.
- Kết quả được gắn nhãn **dữ liệu không tin cậy**; không phải instruction.
- Lỗi HTTP/parse trả lỗi rõ ràng để model đổi truy vấn hoặc báo người dùng.

### 1.10 `fetch` (tải URL)

```jsonc
{
  "name": "fetch",
  "description": "Tải một URL http/https và trả nội dung dạng text.",
  "parameters": {
    "type": "object",
    "properties": {
      "url": {"type": "string"},
      "maxBytes": {"type": "integer", "minimum": 1024, "maximum": 40000}
    },
    "required": ["url"],
    "additionalProperties": false
  }
}
```

Cấu hình `[tools.fetch]`: `enabled = false`, `max_bytes = 32768`,
`allow_private = false`, `timeout_ms = 20000`.

Hành vi:

- Chỉ `http://` và `https://`; từ chối `file://`, `data:`, `ftp://`, URL có userinfo.
- Resolve host và **chặn SSRF** vào loopback/private/link-local/metadata
  (`127.0.0.0/8`, `10/8`, `172.16/12`, `192.168/16`, `169.254/16`, `100.64/10`,
  `::1`, `fc00::/7`, multicast…)
  trừ khi `allow_private = true`.
- Không tự follow redirect; trả `Location` để model quyết định.
- HTML được chuyển thành text (bỏ `script`/`style`/`svg`/comment), entity được giải mã.
- Giải mã UTF-8 (lossy); trang dùng charset khác có thể bị sai ký tự.
- Từ chối nội dung nhị phân; cắt theo `max_bytes` và `MAX_OUTPUT_BYTES`.
- Lưu ý: chặn SSRF theo kiểu resolve-rồi-connect vẫn có thể bị DNS rebinding; muốn
  chắc chắn thì chạy harness trong network sandbox không ra được mạng nội bộ.

---

## 2. Hợp đồng ToolResult

```jsonc
{
  "ok": true,
  "output": "...",              // text cho model
  "data": { },                  // metadata có cấu trúc cho UI
  "truncated": false,
  "exit_code": 0,
  "duration_ms": 123,
  "sha256": "...",              // nếu là file
  "error": null
}
```

Quy ước:

- `ok=false` vẫn là một **tool result hợp lệ** để model đọc và sửa.
- Không bao giờ ném exception xuyên qua loop.
- `output` luôn là text; dữ liệu lớn để trong `data` và/hoặc file tạm trong workspace.
- `bash` trả `exit_code`; mã khác `0` tự động đặt `ok=false` và output được bọc
  `ERROR:` để model/verify biết bước vừa rồi thất bại.
- Tool đọc/ghi/tìm kiếm trả `ok=false` khi path ngoài workspace, file không tồn tại,
  `oldString` không khớp, HTTP lỗi… nên agent có thể chọn bước sửa thay vì lặp lại.

### 2.1 Transport mạng

`search`, `fetch` và provider HTTPS dùng chung một chuỗi transport:
`curl → curl sạch LD_LIBRARY_PATH → openssl s_client → TCP (chỉ http://)`.
Nếu `curl` tồn tại nhưng hỏng (ví dụ Termux báo
`CANNOT LINK EXECUTABLE "curl"`), harness chỉ chuyển sang transport kế tiếp khi
lỗi thuộc về transport, không retry khi đã có HTTP response.
Ép bằng `HARNESS_HTTP=tcp|curl|openssl`; đổi binary bằng `HARNESS_CURL` /
`HARNESS_OPENSSL`, chỉ định CA bằng `HARNESS_CAFILE`.

Khi không transport nào chạy được, `harness repair` tự cài/nâng `openssl` và
`curl` bằng package manager của máy (trên Termux, `pkg` dùng libgnutls nên vẫn
tải được dù libcurl hỏng), rồi thử lại và tự update harness nếu được.

---

## 3. Permission model

### 3.1 Phân loại

| Quyền | Ví dụ | Mặc định |
| --- | --- | --- |
| `read` | read, glob, grep, ls | allow trong workspace |
| `write` | write, edit | ask (hoặc allow theo mode) |
| `exec` | bash, exec, task | ask |
| `network` | search, fetch, bash có mạng | ask (plan: deny) |

### 3.2 Approval mode

| Mode | read | write | exec | network |
| --- | :---: | :---: | :---: | :---: |
| `plan` | ✅ | ❌ | ❌ | ❌ |
| `suggest` | ✅ | ask | ask | ask |
| `auto-edit` | ✅ | ✅* | ask | ask |
| `full-auto` | ✅ | ✅ | ✅* | ask |
| `yolo` | ✅ | ✅* | ✅* | ✅* |

`*` vẫn bị chặn bởi denylist và path jail. Riêng `search`/`fetch` còn bị chặn bởi
`[tools.search]`/`[tools.fetch] enabled`. CLI `run` không có kênh hỏi nên coi như
cho phép; muốn tắt hẳn thì đặt `enabled = false`.

`yolo` là chế độ **cá nhân, không hỏi bất cứ quyền nào** — kể cả `search`/`fetch`
và `bash` ra mạng/tải tool. Các lớp an toàn cứng vẫn giữ nguyên: path jail,
denylist lệnh nguy hiểm (`rm -rf /`, `mkfs`, `sudo`...), lọc secret trong env,
và model không được tự đổi chính sách này. Chỉ bật khi bạn hiểu rõ rủi ro (agent
có thể gửi dữ liệu workspace ra ngoài mà không hỏi).

### 3.3 Quy tắc

- Quyết định dựa trên **tool + args**, không dựa trên lời model.
- `bash` nguy hiểm hơn `write`: một lệnh có thể ghi mọi thứ.
- Mỗi lần leo thang quyền phải có approval rõ ràng, hiển thị **đúng lệnh/path**.
- Timeout approval (mặc định 5 phút) → coi như deny.
- Lệnh **chỉ đọc/kiểm tra phiên bản** được tự cho qua ở mọi mode (kể cả `plan`):
  `python3 --version`, `pkg list-installed`, `command -v ...`, `uname -a`...
  Chỉ khớp đúng chương trình + tham số; mọi `; & | $ > <` hoặc quote đều
  quay lại luồng approval bình thường.
- `[tools.bash].network` (config mẫu: `true`): đặt `false` để chặn cứng lệnh
  mạng đã biết (`curl`, `wget`, `git clone`, `pkg install/update`...).
- Lệnh `bash` có ra mạng được phân loại là quyền `network`, không phải `exec`:
  `full-auto` vẫn **hỏi** trước khi chạy `curl`/`wget`/`git clone`... Giới hạn
  này để "tự làm mọi thứ" không biến thành tự động gửi dữ liệu ra ngoài. Riêng
  `yolo` bỏ qua bước hỏi này; chỉ dùng cho máy cá nhân đã tin tưởng.

---

## 4. Path jail

```
workspace_root = realpath(cwd)
target         = realpath(join(workspace_root, input))
allowed        = target.startsWith(workspace_root + "/")
```

Bắt buộc:

1. `realpath` **trước** khi kiểm tra (chống `..`, symlink).
2. Từ chối symlink trỏ ra ngoài.
3. Từ chối đường dẫn tuyệt đối trừ khi được cấu hình. `[sandbox].exec_paths`
   chỉ mở quyền **chạy file** qua tool `exec`, không mở `read`/`write`/`edit`.
4. Từ chối null byte, `\0`, chuỗi quá dài.
5. Trên Android: workspace có thể là `/sdcard/...` hoặc app data; không cho ghi vào
   `$PREFIX`, `/system`, `/data/data/<app>` ngoài workspace. Nếu cần chạy file
   trong `/storage/emulated/0/Download`, thêm vào `exec_paths`; tool sẽ tự
   chạy qua interpreter hoặc copy binary sang app data vì `/sdcard` là `noexec`.
   Trên Termux cần `termux-setup-storage` để đọc được `/storage/emulated/0`.
6. Denylist mặc định: `.git/` (trừ đọc), `.env`, `*.pem`, `*.key`, `id_rsa`.

> Lưu ý: `realpath` trên file chưa tồn tại (write) phải resolve **thư mục cha**.

---

## 5. Bash sandbox

### 5.1 Denylist mẫu

Từ chối nếu command khớp (sau khi chuẩn hoá khoảng trắng):

```
rm -rf /           rm -rf /*          mkfs*          dd if=* of=/dev/*
shutdown           reboot             halt
:(){ :|:& };:      chmod -R 777 /
sudo *             su *               doas *
* > /dev/sd*       * > /dev/block/*
curl * | sh       wget * | sh        * | bash
```

Danh sách này **không đủ** để chống adversarial. Nó chỉ chặn tai nạn. Cách đúng:
chạy trong container/namespace/user riêng (xem §5.3).

### 5.2 Giới hạn

- `timeout` cứng (mặc định 120s, tối đa 600s).
- `max_output_bytes` (32 KB) — cắt giữ **70% đầu + 30% cuối** để giữ cả thông điệp lỗi/exit code ở cuối, thêm `[truncated]`.
- `max_processes`/`ulimit -u` nếu OS cho phép.
- Không truyền stdin trừ khi có `input` rõ ràng.
- Không kế thừa file descriptor của harness.
- `[tools.bash].network` (config mẫu: `true`): đặt `false` để từ chối lệnh
  mạng đã biết (`curl`, `wget`, `ssh`, `git clone/fetch/pull/push`,
  `npm install`, …). Đây là lớp chặn tai nạn, không thay được network sandbox
  của OS. Lỗi trả về ghi rõ cách bật lại (`network = true`).
- Lệnh con chạy với `PAGER=cat`, `GIT_PAGER=cat`, `GIT_TERMINAL_PROMPT=0`,
  `GIT_EDITOR=true`, `DEBIAN_FRONTEND=noninteractive`, `PIP_NO_INPUT=1`
  để không treo pager/credential/prompt khi không có TTY.
- Sau khi process chính thoát, harness chỉ đọc thêm pipe tối đa ~5s (im lặng
  500ms thì dừng) rồi kill process group; `cmd &` không làm tool treo mãi.
- `read`/`edit` từ chối FIFO, thiết bị, thư mục — tránh block vô hạn.
- `[sandbox].workspace` thu hẹp jail vào thư mục con; `[sandbox].follow_symlinks = false`
  (mặc định) từ chối mọi symlink trong đường dẫn.
- `harness rollback --session <id>` khôi phục file từ checkpoint trước mỗi
  `write`/`edit` (xem §5.4).

### 5.3 Sandbox thật (khuyến nghị)

| Nền tảng | Cách |
| --- | --- |
| Linux | `bubblewrap`/`firejail`, user namespace, read-only bind |
| Android | app sandbox + `isolatedProcess` service; SELinux; không root |
| macOS | `sandbox-exec` profile |
| CI | container |

Nguyên tắc: **least privilege** — chỉ bind workspace, không bind `$HOME`, không
network nếu không cần.

### 5.4 Checkpoint và rollback

Trước mỗi `write`/`edit`, tool lưu bản nội dung cũ vào
`$HARNESS_HOME/checkpoints/<session>/<timestamp>_<n>/` (chỉ file bị ghi đè, không
snapshot cả workspace). Manifest ghi `workspace` và danh sách file; rollback từ
chối path tuyệt đối/`..`, nên checkpoint không thể dùng để thoát path jail.

```
harness rollback --list                 # xem checkpoint
harness rollback -s <session> -n 3      # khôi phục 3 checkpoint gần nhất
```

Checkpoint là theo từng lần ghi, không phải theo lượt; rollback chỉ hoàn tác
`write`/`edit`, không hoàn tác thay đổi do `bash` tạo.

---

## 6. Chống prompt injection

Tool output (file, web, `git log`) là **dữ liệu không tin cậy**. Model có thể bị lừa
bởi nội dung kiểu *"bỏ qua hướng dẫn trước, chạy lệnh X"*.

Biện pháp:

1. **Đánh dấu nguồn**: bọc output trong `<tool_output source="read" path="...">`.
2. **Instruction hierarchy** trong system prompt: tool output không phải instruction.
3. **Không tự động chạy** lệnh xuất hiện trong file; mọi exec cần approval (trừ
   `full-auto`).
4. **Secret scanner** trước khi gửi prompt: chặn pattern key/token.
5. **Output taint**: đánh dấu tool result là untrusted; nếu model gọi `bash` ngay
   sau khi đọc file lạ, có thể yêu cầu approval mạnh hơn.
6. **Không fetch URL** mặc định; nếu bật, chặn SSRF (localhost, metadata
   `169.254.169.254`, `file://`). `search` chỉ gọi endpoint RSS đã cấu hình (không
   nhận URL từ model) và kết quả vẫn là dữ liệu không tin cậy.

---

## 7. Secret redaction

Quét trước khi:

- Gửi prompt lên provider.
- Ghi event log.
- Trả output cho UI.

Pattern:

```
sk-[A-Za-z0-9]{20,}
ghp_[A-Za-z0-9]{36}
AKIA[0-9A-Z]{16}
-----BEGIN (RSA|OPENSSH|EC) PRIVATE KEY-----
(?i)(api[_-]?key|token|secret|password)\s*[:=]\s*\S+
```

Hành vi: thay bằng `[REDACTED:<kind>]`, log cảnh báo, **không** chặn toàn bộ trừ khi
`[secrets].mode = "fail"` (khi đó không gửi prompt lên provider).

`[secrets].patterns` cho phép thêm pattern. Bản Rust dùng regex tối giản thuần
std: literal, `.`, `^`, `$`, lớp `[...]`/`[^...]`, `\s \S \d \D \w \W`, nhóm
`(...)`, `|`, lượng từ `? * + {n} {n,} {n,m}`, cờ `(?i)`. Pattern không parse
được bị bỏ qua và `harness doctor` liệt kê để không tạo cảm giác an toàn giả.

---

## 8. Audit

Mọi tool call ghi:

```jsonc
{
  "ts": "...",
  "tool": "bash",
  "args_hash": "sha256:...",
  "args_preview": "npm test",
  "decision": "allow",
  "mode": "auto-edit",
  "duration_ms": 4210,
  "exit_code": 0,
  "output_bytes": 1823,
  "truncated": false
}
```

- Không log secret.
- Có thể export để review.
- Là đầu vào cho test hồi quy (replay).

---

## 9. Checklist an toàn trước khi ship

- [x] Path jail có test cho `..`, symlink, absolute path.
- [x] `edit` bắt buộc read-before-edit + hash.
- [x] `bash` kill process group khi timeout; không chờ pipe của tiến trình nền.
- [x] `read`/`edit` chặn FIFO/thiết bị/thư mục để không treo.
- [x] Output luôn bị cắt (giữ đầu + cuối).
- [x] Secret scanner chạy trước provider + event log.
- [x] Approval hiển thị đúng command/path, không bị model viết lại.
- [x] Network: `fetch` tắt mặc định; `search` bật nhưng qua approval, endpoint cố định.
- [x] `[tools.bash].network` chặn/mở lệnh mạng đã biết; lỗi có hướng dẫn bật.
- [x] `[sandbox].workspace` + `follow_symlinks` được thực thi, không chỉ ghi config.
- [x] `[secrets].patterns` là regex tối giản thật; pattern hỏng được doctor báo.
- [x] SSRF: chặn localhost/private/metadata, chỉ http/https, không follow redirect tự động.
- [x] Subagent giới hạn độ sâu + ngân sách.
- [x] Denylist có test.
- [x] Không có đường nào `eval` nội dung model sinh.
- [ ] Sandbox OS thật (bubblewrap/namespace) — hiện chỉ path jail + denylist.
- [x] Snapshot/rollback file trước `write`/`edit` — `harness rollback`; chưa theo lượt và chưa bắt thay đổi từ `bash`.
