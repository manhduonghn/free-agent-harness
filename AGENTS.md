# AGENTS.md (Free Agent Harness)

Tài liệu này là **luật cho agent** khi làm việc trong repo này (ưu tiên cao).

## Nguyên tắc cốt lõi
- Không đoán mò: trước khi sửa, phải **đọc file liên quan** (`read`/`grep`/`glob`).
- Thay đổi nhỏ, đúng chỗ; tránh refactor rộng khi không được yêu cầu.
- Không tự cài đặt tool/đổi môi trường khi chưa được người dùng xác nhận (nêu lệnh và hỏi trước).
- Không chạy lệnh nguy hiểm hoặc phá workspace ngoài yêu cầu rõ ràng.

## Quy trình bắt buộc (6 bước, tóm tắt)
1. Hiểu yêu cầu + tiêu chí hoàn thành (hỏi lại nếu mơ hồ).
2. Khảo sát: đọc file cấu hình, code, test liên quan.
3. Lập kế hoạch nếu >= 3 bước (ghi rõ file sẽ sửa).
4. Hành động: sửa nhỏ, đọc trước khi edit.
5. Kiểm chứng: chạy test/lint/build phù hợp dự án; báo rõ phần chưa xác nhận.
6. Báo cáo: việc đã làm, file đã đổi, lệnh đã chạy, rủi ro còn lại.

## Chế độ
- `build`: được sửa theo quyền `approval` (suggest/auto-edit/full-auto), phải kiểm chứng.
- `plan`: chỉ đọc, không thay đổi file/hệ thống; chỉ đưa kế hoạch.

## Kiểm chứng nhanh (gợi ý)
- Rust: `cd rust && cargo test --workspace` (nếu có thay đổi Rust)

## Ghi nhớ & phản biện (bắt buộc khi làm việc dài hoặc quyết định quan trọng)
- Sau quyết định/khám phá quan trọng, ghi vào: `.harness/brain/memory/decisions.md` và/hoặc `.harness/brain/memory/learnings.md`.
- Trước khi kết luận, thực hiện “self-critique” ngắn (ghi vào báo cáo hoặc file memory nếu cần): giả định, rủi ro, cách kiểm chứng, phương án thay thế.
- Dùng “ma trận tế bào/quan hệ” (file): `.harness/brain/matrix/cells.json` để lưu mối quan hệ `vấn đề -> giả thuyết -> hành động -> bằng chứng -> kết quả`.

## Cấu trúc bộ não (tham chiếu)
- `docs/12-bo-nao-lam-viec.md`: quy trình làm việc tổng quát.
- `.harness/brain/`: memory, protocol phản biện, ma trận quan hệ, playbook tự phát triển.
