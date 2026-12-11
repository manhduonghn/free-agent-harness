# 01 — Nghiên cứu model AI miễn phí

> Số liệu được đọc trực tiếp từ catalog của từng provider ngày **2026-12-08**, cập nhật
> lại ngày **2026-12-09** (xem §8.1). Danh sách
> `:free` xoay vòng rất nhanh (có model chỉ sống vài ngày), nên mọi bảng dưới đây chỉ là
> **ảnh chụp**, không phải hợp đồng. Luôn gọi `GET /models` lúc khởi động.

---

## 1. Bản đồ provider

| Provider | Base URL (OpenAI-compatible) | Auth | Free tier | Tool calling |
| --- | --- | --- | --- | --- |
| **Kilo AI Gateway** | `https://ai-gateway.kilo.ai/api/v1` | Không cần key với model `:free` | ~200 req/giờ/IP | Có |
| **OpenRouter** | `https://openrouter.ai/api/v1` | Bearer key | 20 req/phút, 50 req/ngày (1.000/ngày nếu đã nạp $10) | Có |
| **Token Harbor** | (theo docs) | Bearer key | Free plan, DeepSeek V4.1 Flash `:free` | Có |
| **APInex** | `https://api.apinex.bond/v1` | Bearer `sk-apx…` | Hạn mức token/ngày, DeepSeek free | Có |
| **Openference** | `https://api.openference.com/v1` | Bearer key | DeepSeek V4.1 Flash Free đến 2027-01-31 | Có |
| **Cloudflare Workers AI** | `https://api.cloudflare.com/client/v4/accounts/{id}/ai/v1` | Bearer + account | 10.000 Neurons/ngày | Có |
| **NVIDIA NIM** | `https://integrate.api.nvidia.com/v1` | Bearer key | Trial, 40 req/phút | Có |
| **Groq** | `https://api.groq.com/openai/v1` | Bearer key | Free tier theo model | Có |
| **Cerebras** | `https://api.cerebras.ai/v1` | Bearer key | Free tier theo model | Có |
| **Google AI Studio** | `https://generativelanguage.googleapis.com/v1beta/openai/` | API key | Free tier Gemini | Có |

> **Không có "DeepSeek API chính thức miễn phí".** API của DeepSeek là trả phí theo
> token (`deepseek-flash`: $0.30/1M input, $1.20/1M output, giảm nửa giá off-peak).
> Cái gọi là "DeepSeek free" là DeepSeek **chạy trên host khác** có free tier.

---

## 2. Kilo AI Gateway — lựa chọn số 1 để bắt đầu

### 2.1 Vì sao

- **Không cần API key** với model `:free` (anonymous, 200 req/giờ/IP).
- Chuẩn OpenAI, bao gồm `tools`, `tool_choice`, streaming SSE.
- Có model agentic mạnh: Nemotron 3 Ultra, Nemotron 3.5 Lightning, Flint 1.1, Particle-1.
- Có `kilo-auto/free`: tự xoay model free mỗi request — tốt cho failover.

### 2.2 Catalog free (ảnh chụp 2026-12-08)

| Model ID | Context | Max output | Tools | Ghi chú |
| --- | ---: | ---: | :---: | --- |
| `kilo-auto/free` | 256K | 32K | ✅ | Router free, tự đổi model |
| `nvidia/nemotron-3-ultra-550b-a55b:free` | 1M | 65K | ✅ | 550B MoE, mạnh nhất cho agent |
| `nvidia/nemotron-3.5-super-vl:free` | 1M | 131K | ✅ | Đa phương thức (text/image/video) |
| `nvidia/nemotron-3.5-lightning:free` | 1M | 65K | ✅ | Nhanh, 30B MoE |
| `nvidia/nemotron-3-nano-omni-30b-a3b-reasoning:free` | 256K | 65K | ✅ | Nhỏ, reasoning |
| `meta/muse-ember-1.1:free` | 1M | 524K | ✅ | Đa phương thức, mới thêm 2026-12-09 |
| `stealth/tinsel-alpha` | 1M | ~944K | ✅ | ⚠️ đã biến mất khỏi catalog ngày 2026-12-09 (404) |
| `recursive/flint-v1.1:free` | 262K | 236K | ✅ | Open-weight coding agent |
| `particle-ai/particle-1:free` | 1M | ~944K | ✅ | Post-train DeepSeek V4.1 Flash |
| `google/gemma-4-26b-a4b-it:free` | 262K | 33K | ✅ | Đa phương thức |
| `google/gemma-4-31b-it:free` | 262K | 33K | ✅ | Đa phương thức |
| `liquid/lfm-3-1.7b:free` | 262K | 8K | ✅ | Rất nhỏ, chỉ để test |
| `scaledown/toolcall:free` | 1M | 900K | ✅ | **Chỉ sinh tool call**, không trả text |
| `openrouter/free` | 200K | — | ✅ | Proxy sang OpenRouter free |
| `reflection/beam-contributor` | 1M | 131K | ✅ | Free theo chương trình contributor |
| `stealth/glyph-cluster` | 256K | 256K | ✅ | Reasoning ẩn, có thể trả content rỗng |
| `subquadratic/subq-savant-1.4` | 4M | 4M | ✅ | Long-context |

Lưu ý:

- Một số model free **không nhận `reasoning_effort`** và có thể trả reasoning trong
  field `reasoning` thay vì `content`.
- `scaledown/toolcall:free` là model *constrained decoding*: truyền tools vào, nó chỉ
  trả đúng một tool call. Hữu ích làm "tool router" nhưng không thay được model chính.
- `stealth/*` có thể bị rút bất cứ lúc nào.

### 2.3 Ví dụ gọi

```bash
curl -s https://ai-gateway.kilo.ai/api/v1/chat/completions \
  -H 'Content-Type: application/json' \
  -d '{
    "model": "nvidia/nemotron-3-ultra-550b-a55b:free",
    "messages": [{"role":"user","content":"2+2?"}],
    "max_tokens": 128
  }'
```

Không cần header `Authorization` với model free. Nếu có key Kilo thì thêm
`Authorization: Bearer <key>` để dùng model trả phí.

### 2.4 Rủi ro

- `mayTrainOnYourPrompts: true` với hầu hết model free → **không gửi secret/PII**.
- 200 req/giờ ≈ 3,3 req/phút. Một task 20 bước + retry có thể chạm trần trong ~1 giờ.
- Có model chậm (~2 phút/request) hoặc bị 429 theo model/ngày (`limit_rpd`).

---

## 3. OpenRouter — backup rộng, nhưng hạn mức ngày thấp

### 3.1 Catalog free (13 model, 2026-12-08)

`meta/muse-ember-1.1:free`, `~recursive/flint-latest:free`, `recursive/flint-v1.1:free`,
`scaledown/toolcall:free`, `liquid/lfm-3-1.7b:free`, `particle-ai/particle-1:free`,
`nvidia/nemotron-3.5-super-vl:free`, `nvidia/nemotron-3.5-lightning:free`,
`nvidia/nemotron-3-ultra-550b-a55b:free`,
`nvidia/nemotron-3-nano-omni-30b-a3b-reasoning:free`,
`google/gemma-4-26b-a4b-it:free`, `google/gemma-4-31b-it:free`, `openrouter/free`.

### 3.2 Giới hạn

| Đã nạp (lifetime) | Req/phút | Req/ngày |
| --- | ---: | ---: |
| < $10 | 20 | 50 |
| ≥ $10 | 20 | 1.000 |

- Reset theo ngày UTC.
- Request lỗi vẫn tính vào hạn mức ngày.
- Fallback sang model **trả phí sẽ bị tính tiền** → chỉ khai báo fallback `:free`
  hoặc dùng `openrouter/free`.

### 3.3 Khuyến nghị

- Dùng OpenRouter làm **fallback**, không phải provider chính.
- Nếu định dùng hằng ngày: nạp một lần $10 để mở khoá 1.000 req/ngày — vẫn rẻ hơn
  nhiều so với trả token.
- Bật privacy setting để loại provider huấn luyện trên prompt (ảnh hưởng danh sách
  model khả dụng).

---

## 4. DeepSeek miễn phí — đi qua host, không qua hãng

DeepSeek V4.1 Flash là model mạnh, context 1M, có tool calling. Các đường free:

| Host | Model ID | Hạn mức | Thẻ | Ghi chú |
| --- | --- | --- | :---: | --- |
| Token Harbor | `deepseek-v4.1-flash:free` | Free $0 plan, cửa sổ 7 ngày | Không | Prompt có thể bị staff đọc |
| APInex | `free/deepseek-v4.1-flash` | Token/ngày, DeepSeek tính 3× | Không | Gateway bên thứ ba |
| Openference | `DeepSeek-V4.1-Flash-1017-Free` | Fair-use, đến 2027-01-31 | Cần $1 credit | **Bắt buộc streaming** |
| Cloudflare Workers AI | `@cf/deepseek-ai/deepseek-r1-distill-qwen-32b` | 10.000 Neurons/ngày | Không | Model distill, không phải V4.1 |
| ModelScope | `deepseek-ai/DeepSeek-V4-Flash-0731` | Magicubes/ngày | Không | Cần số điện thoại, cấm thương mại |
| NVIDIA NIM | — | — | — | **Đã bỏ free DeepSeek V4.1 (2026-11-16)** |

**Kết luận:** đừng phụ thuộc vào một host DeepSeek free. Model ID và base URL phải
nằm trong config, không hard-code; khi host chết chỉ cần đổi entry.

---

## 5. Các provider free khác đáng dự phòng

| Provider | Điểm mạnh | Điểm yếu |
| --- | --- | --- |
| **Groq** | Rất nhanh (LPU), OpenAI-compatible | Danh mục model giới hạn, free tier theo model |
| **Cerebras** | Nhanh, free tier | Ít model |
| **Google AI Studio** | Gemini free tier, function calling tốt | Rate limit theo model/ngày |
| **Cloudflare Workers AI** | 10K Neurons/ngày, nhiều model | Cần account ID, không phải mọi model đều OpenAI-compatible |
| **NVIDIA NIM** | Model NVIDIA mạnh | Trial, có thể log |

---

## 6. Tiêu chí chọn model cho harness

Một model free chỉ được đưa vào danh sách chạy nếu:

1. `supported_parameters` có `tools`.
2. Context ≥ 128K (để chứa system prompt + tool schema + file).
3. Max output ≥ 8K (tool call + giải thích).
4. Không bị 429 liên tục khi probe.
5. Trả tool call đúng JSON sau tối đa 2 lần repair.

Harness nên có **probe định kỳ**:

```
GET /models            → lọc isFree, tools, context
POST /chat/completions → gửi 1 tool call mẫu, đo latency + validity
```

Kết quả probe ghi vào `model_health` và dùng cho router.

---

## 7. Bảng chấm điểm thực dụng (đề xuất)

| Model | Coding | Tool call | Tốc độ | Ổn định | Tổng |
| --- | :---: | :---: | :---: | :---: | :---: |
| Nemotron 3 Ultra free | 5 | 5 | 3 | 4 | **4,3** |
| Nemotron 3.5 Lightning free | 4 | 4 | 5 | 4 | **4,3** |
| Particle-1 free | 5 | 4 | 4 | 4 | **4,3** |
| Flint 1.1 free | 4 | 4 | 4 | 4 | **4,0** |
| DeepSeek V4.1 Flash (host free) | 5 | 4 | 3 | 3 | **3,8** |
| Gemma 4 31B free | 3 | 4 | 3 | 4 | **3,5** |
| LFM3 1.7B free | 1 | 2 | 5 | 4 | **3,0** |

> Điểm chỉ để minh hoạ cách xếp hạng; hãy tự đo trên task của bạn.

---

## 8. Probe thực tế (2026-12-08)

Gửi cùng một prompt + một tool `list_dir` tới Kilo Gateway, không API key:

| Model | HTTP | Thời gian | Kết quả |
| --- | :---: | ---: | --- |
| `nvidia/nemotron-3-ultra-550b-a55b:free` | 200 | 2,3s | ✅ `finish_reason=tool_calls`, JSON đúng |
| `kilo-auto/free` | 200 | 23,1s | ✅ tool call đúng, nhưng bị route sang `nemotron-3.5-super-vl:free` và chậm |
| `particle-ai/particle-1:free` | 429 | 35,8s | ❌ `upstream_provider_shared_pool`, `admission_queue_timeout` |

Phát hiện quan trọng:

1. **Tool call hoạt động thật.** Cả hai model thành công đều trả `tool_calls` với
   `arguments` là JSON hợp lệ, `content: null`, `reasoning` tách riêng.
2. **429 có thể đến từ upstream, không phải gateway.** Particle-1 bị chặn ở pool
   chia sẻ của nhà cung cấp dù gateway trả lỗi sau ~36s. Router phải:
   - timeout ngắn hơn (ví dụ 20s) trước khi fallback;
   - coi 429 là retryable và chuyển model ngay, không chờ.
3. **`kilo-auto/free` không nhanh.** Nó hữu ích khi các model khác chết, nhưng không
   nên là lựa chọn đầu.
4. **`reasoning` chiếm token.** `completion_tokens_details.reasoning_tokens` có thể
   bằng một nửa output; tính vào ngân sách.

> Kết luận cho router: ưu tiên **Nemotron 3 Ultra free**; đặt `kilo-auto/free` cuối
> chuỗi; đặt timeout mỗi attempt ~20s; luôn có ít nhất 3 fallback khác provider.

### 8.1 Kiểm chứng lại ngày 2026-12-09

Catalog Kilo lúc này có **476 model**, trong đó **12 model free**; OpenRouter có **13
model giá 0** với cùng upstream. Thay đổi đáng chú ý:

- `stealth/tinsel-alpha` **không còn tồn tại** — gọi vào trả HTTP 404. Đây là ví dụ thực
  tế cho lý do phải có fallback và kiểm tra `/models` định kỳ.
- Model mới: `meta/muse-ember-1.1:free` (1M context, 524K output, đa phương thức),
  `google/gemma-4-26b-a4b-it:free`.
- Nemotron 3 Ultra free vẫn trả tool call đúng; đo lại **~1,0–2,2s** cho request ngắn.
- `particle-ai/particle-1:free` vẫn có thể trả 429 upstream; giữ ở cuối chuỗi.

Phiên bản trước (`docs/08-prototype.md`) đã chạy trọn vòng đọc–sửa–test với model free:
4 request, 14,3s, không API key.

---

## 9. Quyền riêng tư và điều khoản

- Free tier thường ghi: *"prompts may be logged and used to improve services"*.
- Không gửi: API key, mật khẩu, `.env`, dữ liệu khách hàng, mã nguồn độc quyền.
- Harness phải có **secret scanner** trước khi gửi prompt (xem `05-tools-va-an-toan.md`).
- Một số provider cấm dùng thương mại (ModelScope) hoặc giới hạn quốc gia.
- Luôn giữ khả năng chuyển sang model local (llama.cpp) cho dữ liệu nhạy cảm.

---

## 10. Nguồn

- Kilo Gateway: <https://kilo.ai/docs/gateway>, catalog `https://ai-gateway.kilo.ai/api/v1/models`
- Kilo free tier: <https://kilo.ai/pricing>
- OpenRouter free models: <https://openrouter.ai/collections/free-models>, `https://openrouter.ai/api/v1/models`
- OpenRouter limits: <https://openrouter.ai/docs/api-reference/limits>
- DeepSeek official pricing: <https://platform.deepseek.com>
- Tổng hợp DeepSeek free: <https://aifree.dev/learn/free-deepseek-api>
- Cloudflare Workers AI: <https://developers.cloudflare.com/workers-ai/>
