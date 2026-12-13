# UI web nhẹ (app khác để dùng nhanh)

Mục tiêu: có một app **mở là chạy**, không cần cài thêm, dùng được trên điện thoại lẫn
desktop, và **nói chuyện được với cả hai backend**:

- phiên bản trước: `harness serve`
- Rust host: `harness-host serve`

UI gồm shell [`web/index.html`](../web/index.html) (markup + CSS) và bundle
[`web/assets/app.js`](../web/assets/app.js) build từ TypeScript trong
[`web/src/`](../web/src). Bundle được commit sẵn nên runtime **không cần Node/npm**;
Node chỉ cần khi sửa UI.

---

## 1. Chạy nhanh

### Cài một lệnh (Termux / Linux x86_64)

```bash
curl -fsSL https://raw.githubusercontent.com/manhduonghn/free-agent-harness/main/install.sh | bash
```

Tải binary Rust mới nhất, kiểm SHA256, cài vào PATH rồi mở server tại thư mục hiện tại.
Mở dòng `link` in ra là vào UI. Chi tiết: [`11-binary.md`](11-binary.md).

### Một lệnh sau khi clone ()

```bash
git clone https://github.com/manhduonghn/free-agent-harness.git
cd free-agent-harness
bash start.sh
```

Không cần cài npm; chỉ cần . Script lấy thư mục hiện tại làm
workspace, in URL và secret Basic. Muốn dùng thư mục khác hoặc tắt auth:

```bash
cd /duong/dan/repo && bash /duong/dan/free-agent-harness/start.sh
bash start.sh --no-auth --port 8787
```

### Backend (thủ công)

```bash
cd free-agent-harness
harness serve --port 8787 -C /duong/dan/repo
# [serve] http://127.0.0.1:8787
#   link    : http://harness:<secret>@127.0.0.1:8787/
#   auth    : Basic harness:<secret>
```

Mở **link** ở dòng `link` là vào thẳng UI, không cần nhập mật khẩu. Nếu trình duyệt
vẫn hỏi: user `harness`, password là secret ở dòng `auth`. Link có mật khẩu nên chỉ
dùng cho loopback, không gửi/chia sẻ.

### Backend Rust

```bash
cd free-agent-harness/rust
cargo build --release -p harness-host
HARNESS_SERVE_SECRET=my-secret \
  ./target/release/harness-host serve --port 8787 -C /duong/dan/repo
```

Hoặc để host tự sinh secret:

```bash
./target/release/harness-host serve --port 8787 -C /duong/dan/repo
```

Mở cùng địa chỉ `/`. Hai backend dùng **cùng API, cùng session JSONL** nên có thể đổi
qua lại mà không mất phiên.

> Trên Android/Termux, binary phải gọi bằng **đường dẫn tuyệt đối** (linker Android báo
> `expected absolute path` nếu dùng `./target/...`).

---

## 2. Tính năng

- **Danh sách phiên** bên trái, cập nhật qua SSE; phiên đang chạy có chấm vàng.
- **Tạo phiên mới** với thư mục làm việc và model; thư mục được ghi nhớ trong
  `localStorage`.
- **Chat nhiều bước**: gửi prompt, agent tự gọi tool, UI tự tải lại message khi có event
  mới.
- **Hiển thị tool call**: tên tool, trạng thái `đang chạy / xong / lỗi`, input JSON, output,
  lỗi; bấm header để mở/đóng.
- **Dòng trạng thái đúng thực tế**: `chờ bạn phê duyệt…`, `chờ bạn trả lời…`,
  `đang chạy shell…`, `đang suy luận…`, `đang gọi model…`, `đang dừng lượt…`,
  `trực tuyến`/`đang polling` thay vì luôn hiện `đang chạy…`. Khi lượt xong, server
  phát `session.updated {running:false}` và UI bỏ trạng thái bận ngay.
- **Huy hiệu chế độ duyệt**: cạnh dòng trạng thái luôn hiển thị
  `plan/suggest/auto-edit/full-auto/yolo`. Tooltip ghi rõ: `read/glob/ls/grep` miễn duyệt;
  `search/fetch` và `bash` có ra mạng luôn hỏi ở các mode thường, riêng `yolo`
  (cá nhân) không hỏi gì.
- **Suy luận** (nếu provider trả) nằm trong khối `<details>` gọn; khi đang chạy,
  phần suy luận được stream trực tiếp và mở sẵn để theo dõi.
- **Cài đặt harness** (nút ⚙ → tab `AI & Token` / `Mặc định`): chọn gateway và model
  mặc định, nhập/xoá token cho từng provider, đặt chế độ duyệt tool, bật/tắt stream và
  hiển thị suy luận. Cấu hình lưu trên server tại `<HARNESS_HOME>/settings.json`
  (quyền `0600` vì chứa token), dùng chung cho và Rust.
- **Model picker**: đổi model cho phiên hiện tại (`/api/session/:id/model`).
- **Agent picker**: `build` / `plan`.
- **Dừng lượt**: gửi interrupt, không kill prompt đã xếp hàng sau.
- **Đổi tên / xoá phiên**.
- **Mobile**: sidebar trượt, layout một cột, vùng chạm lớn.
- **Kết nối backend khác**: nút ⚙ → tab `Kết nối` cho nhập địa chỉ API và secret; lưu
  vào `localStorage` (`fh.api`, `fh.secret`). Mặc định dùng cùng origin đang phục vụ UI.
- **SSE + polling dự phòng**: nếu EventSource lỗi (ví dụ secret nhập tay không gửi được
  header), UI tự chuyển sang polling 2 giây. Polling cũng đồng bộ danh sách
  approval/form đang chờ, nên không bị mất hộp hỏi khi SSE đứt hoặc mở lại trang.

---

## 3. Kiến trúc

```
web/index.html + web/assets/app.js ──GET /────────────────►  serve.py  ─┐
       │                                Rust serve.rs     │ đọc/ghi chung
       │ GET /api/...                                    │ ~/.local/share/free-harness/sessions
       └─────────────────────────────────────────────────┘
```

- Static: `/`, `/index.html`, `/web/*`, `/assets/*`, `/static/*`; bundle UI ở
  `/web/assets/app.js`.
- API native: xem hợp đồng đầy đủ trong
  [`docs/07-lo-trinh-va-api.md`](07-lo-trinh-va-api.md); alias tương thích trong

- SSE: `GET /api/event` hoặc `/api/chat/events` (lọc `?sessionID=`), mỗi dòng
  `data: {"type":"...","data":{...}}`.
  - `server.connected` khi mở.
  - `assistant.delta` khi model stream chữ (`kind=content|reasoning`).
  - `approval.requested` / `form.requested` khi agent cần người dùng quyết định.
    Khi SSE mở/reconnect, server gửi lại các yêu cầu đang chờ để client không bỏ lỡ.
  - `session.updated` khi có phiên mới/đổi trạng thái/có event mới.
- UI hiển thị delta trực tiếp trong bong bóng `assistant` đang chạy, rồi tải lại
  transcript khi lượt xong. File JSONL vẫn là nguồn sự thật; delta được ghi log
  dạng gộp ~4 KB mỗi event (xem `docs/07-lo-trinh-va-api.md`).
- Row `idle` trong `/messages` mang thêm `verify` (`blocks`, `warnings`,
  `repair_rounds`, `can_complete`, `verified`) khi lượt có chấm kiểm chứng; UI
  hiện hộp "Kiểm chứng: N chặn · M cảnh báo" để giải thích vì sao lượt bị dừng
  hoặc thành công nhưng chưa có bằng chứng.
- Với `approval.requested` / `form.requested`, UI mở **hộp thoại trong trang** với
  nút Cho phép/Từ chối và các lựa chọn của form — không dùng `confirm`/`prompt`
  của browser (thường bị chặn trong WebView Android). UI cũng poll
  `/api/chat/approvals` + `/api/chat/forms` mỗi 2 giây để bắt yêu cầu bị lỡ.
- Thư mục UI có thể đổi bằng `HARNESS_WEB=/duong/dan/web`.

### Stream token và approval

- Host và Rust đều bật stream cho `serve`; callback delta phát
  `assistant.delta` qua SSE.
- Approval/form chặn tool cho tới khi client trả lời qua
  `POST /api/chat/sessions/:id/approvals/:requestID` (body `{approved}`) hoặc
  `POST /api/chat/sessions/:id/forms/:requestID` (body `{answer}`). Alias cũ:
  `POST /api/session/:id/permission/:requestID/reply` và
  `POST /api/session/:id/form/:requestID/reply`.
- `EventSource` không gửi được header `Authorization`; khi secret được đặt, UI vẫn
  hoạt động nhờ polling, còn client native nên dùng HTTP stream có header để nhận delta.

### Cài đặt và token (`/api/settings`)

- `GET /api/settings` trả provider/model đang dùng, danh sách provider kèm
  `needs_key`, `has_key`, `key_env`, `models`, chế độ duyệt, cờ `stream`/`reasoning`
  và đường dẫn `settings_path`.
- `POST /api/settings` (hoặc `PATCH`) nhận các khoá:
  `provider`, `model`, `approval`, `stream`, `reasoning`,
  `api_keys: {provider_id: "token"}`, `clear_api_keys: ["provider_id"]`.
  Token chỉ ghi lên server, **không trả lại** trong response.
- Token được đưa vào biến môi trường riêng của provider (ví dụ
  `OPENROUTER_API_KEY`) để lớp provider đọc như cũ. Biến do `settings.json` đặt sẽ
  được gỡ khi người dùng xoá token; token export thủ công từ shell không bị đụng tới.
- Đổi cài đặt làm agent của các phiên đang mở được tạo lại ở lượt kế tiếp.

---

## 4. Xác thực và an toàn

- Mặc định bind `127.0.0.1`, Basic auth `harness:<secret>`. Secret do backend sinh nếu
  không truyền `--secret` / `HARNESS_SERVE_SECRET`.
- Trình duyệt sẽ hiện hộp thoại đăng nhập khi mở `/` lần đầu. Sau đó fetch/EventSource
  same-origin dùng lại credential đã cache.
- `--no-auth` chỉ dùng khi máy/mạng nội bộ thật sự tin cậy.
- Không mở `0.0.0.0` ra Internet khi chưa có reverse proxy TLS + mật khẩu mạnh.
- `-C/--workdir DIR` đặt workspace mặc định; đường dẫn tương đối khi tạo phiên được
  tính từ đây, `~` được mở rộng.
- `--root DIR` (tùy chọn) giới hạn thư mục được tạo phiên; tool runtime vẫn có path jail riêng.
- CORS `Access-Control-Allow-Origin: *` được bật để UI mở từ origin khác vẫn gọi được;
  Basic auth vẫn là lớp bảo vệ. Không dùng CORS thay cho auth.
- Free provider có thể log prompt; xem [`docs/01-nghien-cuu-model-free.md`](01-nghien-cuu-model-free.md).

---

## 5. Phát triển UI

Mã nguồn chia theo việc, tất cả trong `web/src/`:

| File | Việc |
| --- | --- |
| `main.ts` | điểm vào, gắn sự kiện, boot |
| `api.ts` | fetch, auth Basic, URL/token |
| `state.ts`, `types.ts` | state dùng chung + kiểu dữ liệu API |
| `elements.ts`, `dom.ts` | tham chiếu DOM, toast, render text/tool |
| `messages.ts` | transcript, reasoning, live stream |
| `sessions.ts` | danh sách/mở/tạo/xoá phiên, gửi prompt, dừng |
| `models.ts` | model/agent của phiên |
| `settings.ts` | tab cài đặt server, token provider |
| `sse.ts` | SSE + polling dự phòng |
| `theme.ts`, `status.ts` | theme sáng/tối, trạng thái kết nối |

Sửa TypeScript trong `web/src/`, rồi build lại bundle:

```bash
cd web
npm install          # lần đầu: esbuild-wasm + typescript
npm run typecheck
npm run build        # tạo web/assets/app.js
```

Chạy server để xem UI (bundle đã có sẵn, không cần Node khi chạy):

```bash
HARNESS_WEB=/duong/dan/web harness serve --no-auth --port 8787
```

`web/assets/app.js` là file build được commit; CI kiểm tra bundle khớp với source.
Không sửa trực tiếp file bundle.

Kiểm tra nhanh:

```bash
curl -s http://127.0.0.1:8787/ | head
curl -s http://127.0.0.1:8787/web/assets/app.js | head
curl -s http://127.0.0.1:8787/api/info
```

Test tự động:

```bash
# : 92 test, có test static/auth/CORS, API /api/chat/*, bộ não agent, memory L1–L3 và verification engine
cargo test --manifest-path rust/Cargo.toml --workspace

# Rust: 63 test harness-host + 2 bench core
cd rust && cargo test --workspace
```

---

## 6. Lỗi thường gặp

| Hiện tượng | Nguyên nhân / cách sửa |
| --- | --- |
| Hộp đăng nhập lặp lại | Sai secret; kiểm tra dòng `auth` khi server khởi động. |
| `mất kết nối` | Backend chưa chạy, sai port, hoặc firewall chặn loopback. |
| `sai secret / chưa đăng nhập` | Secret trong ⚙ không khớp; xoá localStorage hoặc nhập lại. |
| UI trắng | Sai `HARNESS_WEB`, thiếu `web/index.html` hoặc bundle `web/assets/app.js`; xem log server. |
| SSE không cập nhật | UI tự chuyển polling; kiểm tra Network tab, CORS, proxy buffering. |
| Model lỗi 429 | Health store tự cooldown; chọn model khác hoặc chờ. |
| Tạo phiên lỗi "thư mục ngoài --root" | Chọn thư mục trong `--root`, hoặc bỏ `--root`; UI tự chuyển về workspace mặc định nếu đường dẫn cũ không dùng được. |

---

## 7. Việc tiếp theo

1. ~~Stream token (`assistant.delta`) qua SSE để UI hiện chữ ngay.~~ — xong.
2. ~~Approval/permission tương tác cho `write`/`bash`.~~ — xong (UI web dùng hộp thoại
   đơn giản; client native có thể làm đẹp hơn).
3. ~~Shell output follower (`/api/shell/*`, `/api/chat/shells/:id`).~~ — xong, đọc từ
   event đã ghi.
4. Lưu draft prompt và vị trí cuộn theo phiên.
5. PWA manifest + service worker để cài lên màn hình chính (hiện đã dùng được như web).
6. Hiển thị approval dạng card thay vì `confirm`, và stream shell output realtime.
