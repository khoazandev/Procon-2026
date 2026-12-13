---
name: hex-live
description: Chạy HEXUDON trong trận thật trên server thi (tools/contest/THI.bat, auto-contest.ps1), đọc log live và khôi phục khi có sự cố. Dùng trong ngày thi hoặc khi diễn tập với server giả lập.
---

# hex-live

Cấu hình nằm ở `tools/contest/contest.local.json` (sao từ `contest.example.json`, đã gitignore). Tài khoản đội ở `.secrets/vn_account.txt`. Chi tiết: `tools/contest/README.md`.

## Trình tự ngày thi

1. Tắt Wi-Fi, dùng dây LAN. Có thể chạy `tools\contest\machine-prep\contest-mode.bat` (Administrator) để tạm dừng ứng dụng nền.
2. Kiểm tra cấu hình: `powershell -NoProfile -ExecutionPolicy Bypass -File tools\contest\test-config.ps1` phải in `config ok`.
3. Chạy `tools/contest/THI.bat`: chờ LAN, kiểm tra server, chỉnh đồng hồ, tìm máy 2, mở `auto-contest.ps1`. Hoặc chạy thẳng `auto-contest.ps1 [-Match 7,9] [-Peer ""] [-NoEngine]`.
4. Script in danh sách trận kèm match id và game id. Gõ game id hoặc match id (nhiều cái cách nhau dấu phẩy). Match id chơi lần lượt mọi đề của trận. Gõ `q` để thoát, Enter trống để xem lại danh sách.
5. Dự phòng tay: `run-match.ps1 -GameId <id>` chơi đúng một game (`hexudon play --server vn --mode live ...`), khởi động trước giờ bắt đầu để đủ thời gian chọn vai.

## Đọc log

Log ở `logs/contest/` (gitignored, có thể UTF-16).

- `[live] day N/M done: submissions=... chains=... udons=...`: ngày N trong M đã nộp xong. `chains` phải đủ số thương hiệu mong đợi.
- `HEXUDON_DAY {...}`: dòng JSON thời gian của ngày vừa chạy, dùng để chẩn đoán độ trễ.
- `VN match finished: days=... chains=... daily_sum=... udons=... mismatches=0 [score_verified=true]`: trận kết thúc; điểm phía client khớp server khi `mismatches=0`.
- `[live-engine] day N asked=...ms took=...ms ok=true`: engine ngoài trả lời đúng hạn. Nếu engine hỏng (`retired`, `spawn failed`), HEX tự chơi tiếp.

## Khôi phục

- **Chạy lại:** nếu solver chết giữa trận, `auto-contest.ps1` tự chạy lại và chơi tiếp từ ngày hiện tại (tối đa 5 lần mỗi trận). Chạy tay cũng được: HEX vào lại trận đang diễn ra.
- **Vào muộn (late join):** vào giữa trận vẫn được, solver tiếp tục từ ngày server báo.
- **Chờ `board_withheld`:** server có thể trả 200 nhưng ẩn bản đồ cho đến lúc mở chọn xe (khoảng 30 s trước giờ bắt đầu). Script chờ rồi mới vào, nên gõ id sớm cũng được. Dòng `chua mo (HTTP 403)` lúc chờ là bình thường; `dang nhap that bai (HTTP 0)` nghĩa là không tới được server, kiểm tra dây LAN.
- **Peer probe:** trước mỗi trận script thử kết nối máy 2 trong 1 s. Nếu không trả lời, trận đó chạy engine chỉ trên máy 1. Nếu máy 2 chết giữa trận, kế hoạch engine đầu tiên sau đó rỗng, bộ bảo vệ dùng kế hoạch HEX, các ngày sau engine chạy trên máy 1.
- Dự phòng, HEX một mình: thêm `-NoEngine`.

## Hành vi server đã biết (2026-12-10)

- Trường hợp `board_withheld`: cấu hình ván chưa có bản đồ đến lúc mở chọn xe.
- Hạn mức đọc khoảng 5 lần/giây dùng chung cả đội: tắt mọi logger khác, và dùng `--poll-min-ms` (hoặc `HEXUDON_DAY_POLL_MIN_MS`) để giãn nhịp đọc.
- Đề có thể ghi `daySeconds` dạng số thực (`30.0`); engine ngoài phải chấp nhận.
- Nhập game id (một ván) khác nhập match id (mọi ván của trận).

## Sau khi thi

Hoàn nguyên cấu hình tạm (hosts, curlrc, luật tường lửa, DNS) trên cả hai máy và đóng worker máy 2.
