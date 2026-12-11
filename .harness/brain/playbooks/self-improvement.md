# Playbook: Tự phát triển có kiểm soát (Controlled self-improvement)

Mục tiêu: cải tiến dần dần, có kiểm chứng, có thể quay lại (rollback), không “tự ý mở rộng quyền”.

## Nguyên tắc
- Thay đổi nhỏ, từng bước; mỗi bước phải có kiểm chứng.
- Không tự cài tool/đổi môi trường nếu chưa được người dùng xác nhận.
- Mọi thay đổi ảnh hưởng hành vi agent phải ghi vào `memory/decisions.md`.
- Ưu tiên sửa tài liệu/quy trình trước khi viết code phức tạp (nếu chưa cần).

## Vòng lặp khuyến nghị (đề xuất → làm → kiểm chứng → ghi nhận)
1. **Quan sát**: phát hiện vấn đề/lỗ hổng quy trình (ví dụ: hay quên kiểm chứng, hay sửa sai chỗ).
2. **Đề xuất**: viết 1 thay đổi nhỏ (1 file hoặc 1 quy tắc) + lý do.
3. **Thực hiện**: áp dụng thay đổi nhỏ.
4. **Kiểm chứng**:
   - Nếu là tài liệu: rà soát lại tính nhất quán, đường dẫn, ví dụ lệnh.
   - Nếu là code: chạy test/build liên quan và ghi kết quả.
5. **Ghi nhận**:
   - `memory/learnings.md`: điều học được
   - `memory/decisions.md`: nếu là quyết định có ảnh hưởng lâu dài
   - `matrix/cells.json`: nếu muốn lưu dạng quan hệ có thể tra cứu

## Ví dụ thay đổi nhỏ hợp lệ
- Thêm một checklist vào `protocols/critique.md`
- Thêm một quy ước đặt tên file trong `.harness/brain/*`
- Bổ sung gợi ý kiểm chứng cho một loại dự án cụ thể (chỉ khi xác nhận bằng file trong repo)
