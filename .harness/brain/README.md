# .harness/brain — Bộ não làm việc (local, trong repo)

Đây là lớp “bộ não” **bằng file** để agent/human có thể tra cứu lại bối cảnh, quyết định và bài học giữa các phiên.

## Thành phần
- `memory/decisions.md`: các quyết định quan trọng (vì sao chọn A thay vì B), kèm ngày và bối cảnh.
- `memory/learnings.md`: bài học rút ra (điều gì đã thử, kết quả, tránh lặp lại lỗi).
- `protocols/critique.md`: quy trình phản biện nội bộ (self-critique) bắt buộc trước kết luận/merge ý tưởng lớn.
- `playbooks/self-improvement.md`: vòng tự phát triển có kiểm soát (đề xuất → thực hiện nhỏ → kiểm chứng → ghi nhận).
- `matrix/cells.json`: “ma trận tế bào/quan hệ” dạng JSON để lưu chuỗi:
  `problem -> hypothesis -> action -> evidence -> outcome` (tra cứu bằng `grep`/`read`).

## Quy ước cập nhật
- Ghi ngắn gọn, có tiêu đề + ngày (`YYYY-MM-DD`).
- Ưu tiên bằng chứng: lệnh đã chạy, file đã đổi, kết quả quan sát được.
- Không ghi secret/token vào đây.
