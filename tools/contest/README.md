# Công cụ ngày thi (tools/contest)

Các script chạy trận thật trên máy chủ thi, điều khiển bằng cấu hình cục bộ (không có IP, tài khoản hay đường dẫn máy nào trong repo).

## Cài đặt

1. Sao chép `contest.example.json` thành `contest.local.json` (đã nằm trong `.gitignore`) rồi sửa:
   `url`, `team_id`, `exe` (bản HEXUDON), `engine_exe` (để trống = không dùng engine), `peer` (`ip:cổng/số_luồng/offset` của máy 2, để trống = chỉ máy 1), `cluster_bind`, `pc2_hint` (IP gợi ý của máy 2; để trống = chấp nhận mọi địa chỉ IPv4 nội bộ trên card mạng không phải Wi-Fi/Wireless), `pc2_ssh_host`, `pc2_repo` (đường dẫn repo trên máy 2), `token_file`, `select_ms`, `margin`, `poll_min_ms`.
2. Tài khoản đội đặt trong `.secrets/vn_account.txt` (dạng `username=...`, `password=...`, tuỳ chọn `url=...`); token cụm máy trong file `token_file`. Không commit hai thứ này.
3. Kiểm tra bộ đọc cấu hình: `powershell -NoProfile -ExecutionPolicy Bypass -File tools\contest\test-config.ps1` (in `config ok`).

Log ghi vào `logs/contest/` (gitignored).

## Lệnh

| Lệnh | Việc làm |
|---|---|
| `THI.bat` | Một cú bấm: chờ LAN, kiểm tra máy chủ, chỉnh đồng hồ, tìm máy 2, mở `auto-contest.ps1` (hỏi quyền Admin một lần) |
| `auto-contest.ps1 [-Match 7,9] [-Peer ""] [-NoEngine]` | Nhập match id hoặc game id, chờ cửa sổ chọn xe, chơi trận, hỏi tiếp; chạy lại solver nếu chết giữa trận |
| `run-match.ps1 -GameId <id>` | Chơi đúng một game (`hexudon play --server vn --mode live ...`) và ghi log |
| `start-contest.ps1` | Phần việc của `THI.bat` (cần Admin) |
| `machine-prep\contest-mode.bat` / `contest-restore.bat` | Tắt/bật lại ứng dụng nền, dịch vụ, gói nguồn, Defender cho máy thi (cần Admin) |

## Hai máy

1. Cả hai máy checkout repo này, có `contest.local.json` riêng (`exe`, `engine_exe`, `token_file` đúng đường dẫn máy đó) và cùng nội dung `token_file`.
2. Máy 1 chạy `THI.bat`. Script tìm máy 2 (cổng 39370), chép `pc2-sync.ps1` và `pc2-workers.cmd` sang `pc2_repo` qua SSH, rồi `pc2-sync.ps1 -Pc1 <IP máy 1>` khởi động hai worker (engine và solver) trên máy 2 nếu IP đổi hoặc thiếu worker.
3. `auto-contest.ps1` nhận `-Peer` từ `start-contest.ps1`; nếu máy 2 không trả lời thì trận đó chạy engine chỉ trên máy 1.

## Giá trị cố định

- `pc2-workers.cmd`: cố định cổng worker engine `39370`, `--worker-offset 15`, cổng worker solver HEX `9737` (nối về `cluster_bind` trên máy 1) và `--threads 16`.
- `start-contest.ps1`: quét máy 2 trên cổng `39370` và tạo chuỗi peer cố định `<IP máy 2>:39370/16/15` (khớp cổng, số luồng và offset của `pc2-workers.cmd`).
