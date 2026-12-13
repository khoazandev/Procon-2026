# Chiến lược nghiên cứu và lập trình cùng LLM agent

Tài liệu này mô tả cách nhóm phối hợp nhiều công cụ LLM agent để nghiên cứu, cài đặt và kiểm chứng bộ giải HEXUDON, cùng các rào chắn kỷ luật giúp vòng lặp tự động không tạo ra sai số đo hay hỏng bản thi đấu. Quy tắc vận hành ngắn cho agent nằm trong [AGENTS.md](../AGENTS.md) và các skill ở `.agents/skills/`.

## 1. Công cụ và phân vai

Nhóm sử dụng ba công cụ dòng lệnh bổ trợ nhau thay vì dồn toàn bộ việc vào một phiên hội thoại:

- **Claude Code (agent điều phối chính và subagent):** nắm mục tiêu tổng thể, đọc log chẩn đoán, đặt giả thuyết, khởi chạy và giám sát benchmark A/B, tổng hợp số liệu, quyết định nhận hay bác bỏ và ghi nhận vào nhật ký nghiên cứu. Các subagent đảm nhận việc tra cứu mã nguồn hoặc xử lý tác vụ nhỏ tách biệt ngữ cảnh.
- **Codex CLI (agent cài đặt và kiểm toán song song):** nhận nhiệm vụ cài đặt từng tính năng độc lập hoặc kiểm toán chỉ-đọc đường thi đấu live trong git worktree riêng:

  ```bash
  codex exec -s workspace-write -C <worktree> "<prompt>" < /dev/null
  ```

  Trên Windows bắt buộc chuyển hướng stdin (`< /dev/null`) để lệnh không treo, và luôn dặn rõ không build hay chạy test trong lúc benchmark đang chạy.
- **Antigravity CLI (`agy`, sử dụng các mô hình Gemini):** đóng vai trò agent phân tích định lượng và cài đặt song song — phân tích phương sai giữa các lần chạy, chứng minh cận trên lý thuyết của các trạng thái ngày khó, rà soát độ ổn định ở giới hạn thời gian thật và xuất các bản vá độc lập.

Sự phối hợp giữa các công cụ được quy chuẩn qua [AGENTS.md](../AGENTS.md) cùng ba skill tác vụ trong `.agents/skills/`: `hex-bench` (chạy và đọc gate A/B), `hex-live` (chạy trận thật, đọc log và khôi phục sự cố) và `two-pc` (thiết lập cụm 2 máy và đồng bộ worker).

## 2. Vòng lặp nghiên cứu tự động

Mục tiêu đặt cho vòng nghiên cứu là đánh bại bộ giải mạnh nhất đã biết trên bộ bản đồ Procon 37 (đối chuẩn là C013 của Akashi từ `Kyopronitac/procon37-public`, và mốc tham chiếu là 159 trên `final_m1` của Tokyo KOSEN) một cách ổn định: thắng ít nhất 90 % số trận ghép cặp trên mỗi bản đồ và lần chạy tệ nhất vẫn vượt trung bình đối thủ ở cùng số luồng và thời gian mỗi ngày.

Mỗi ý tưởng đi qua đúng một vòng khép kín 7 bước (khớp với [AGENTS.md](../AGENTS.md)):

1. **Đặt giả thuyết gắn với khoảng cách đã đo được:** không sửa thuật toán theo cảm tính. Mọi giả thuyết phải bắt đầu từ chẩn đoán bằng log (`--verbose-days`, các dòng `[eod]`, `[shadow]`, `[two-day]`, `[joint3]`) để tách rõ khoảng cách do tìm kiếm hay do trạng thái cuối ngày.
2. **Cài đặt sau cờ `HEXUDON_*` mặc định tắt:** hành vi mới chỉ chạy khi biến môi trường bằng đúng `"1"`. Khi tắt cờ, hành vi gốc phải giữ nguyên từng bit để đối chứng A/B không bị nhiễu.
3. **Build và kiểm thử:** chạy `rust_v2/build.ps1 -Test`. Mọi unit test phải đạt, bao gồm test xác nhận cờ mới mặc định tắt.
4. **Benchmark A/B từng bản đồ, dừng sớm:** chạy xen kẽ bản nền và bản ứng viên đối đầu C013 (hoặc chạy gate A/B qua `tools/bench/gate.sh`, xem [hex-bench](../.agents/skills/hex-bench/SKILL.md)). Dừng sớm ngay khi mất thương hiệu (có chạy lại 1 lần cả hai phía để xác nhận) hoặc khi tổng chênh lệch cộng dồn tụt âm rõ rệt.
5. **Quyết định nhận hay bác bỏ:** chỉ nhận khi tổng cải thiện vượt nhiễu và không bản đồ nào tụt điểm đáng kể. Mức trung bình nhỉnh hơn ở một lượt đo đơn lẻ không đủ để nhận.
6. **Xóa mã nguồn của ý tưởng bị bác:** khi bác bỏ, gỡ bỏ mã thử nghiệm ngay để tránh tích tụ nhánh chết làm chậm biên dịch và gây nhiễu cho agent ở các vòng sau.
7. **Ghi một dòng kết quả vào `docs/research-log.md`:** lưu lại cấu hình, số đo và lý do nhận hay bác bỏ để các phiên sau không lặp lại ngõ cụt.

## 3. Các rào chắn an toàn (Guardrails)

Để agent có thể chạy dài nhiều giờ mà không làm hỏng bản thi đấu hoặc tạo số liệu ảo, nhóm áp đặt 7 rào chắn cứng:

- **Đóng băng tệp thực thi thi đấu:** bản binary đã kiểm chứng cho ngày thi không bao giờ bị ghi đè tự động. Mọi bản thử nghiệm đều biên dịch sang tệp ứng viên riêng; quyết định nâng cấp bản thi hoàn toàn do người phụ trách phê duyệt.
- **Mỗi nhánh thí nghiệm một git worktree riêng:** tách biệt thư mục đang chạy benchmark, thư mục để Codex CLI hoặc Antigravity CLI viết mã và thư mục dọn dẹp phát hành, tránh xung đột tệp và bẩn trạng thái git.
- **Cấm build hoặc test khi benchmark đang chạy:** bộ giải dùng giới hạn thời gian thực; tranh chấp CPU do biên dịch Rust làm lệch hoàn toàn kết quả đo. Quy tắc này áp dụng cho mọi agent, kèm cơ chế khóa tệp (`hexudon-check timed <lock-file>`) khi chạy các lượt đo phụ thuộc thời gian thực.
- **Hook bắt buộc nêu sự thật trước khi sửa mã:** hook kiểm tra buộc agent đọc mã và trích dẫn bằng chứng cụ thể trước khi sửa tệp; tuyệt đối không sửa hay bỏ qua hook.
- **Ghi chú bộ nhớ bền vững (persistent memory notes):** lưu cấu hình dẫn đầu, bảng số đo mới nhất, hành vi server đã gặp và danh sách lỗi đã sửa thành ghi chú ngoài ngữ cảnh hội thoại, giúp các phiên nối tiếp nhau không mất dữ kiện khi nén lịch sử.
- **Ranh giới bản quyền mã nguồn bên thứ ba:** repo `Kyopronitac/procon37-public` của Akashi không có giấy phép. Trong cây mã công khai tuyệt đối không chép mã từ repo này; chỉ gọi như engine ngoài qua `--engine` (`hexudon play`) hoặc `HEXUDON_ARENA_AKASHI_EXE` (`bench-jp`), đồng thời ghi công rõ Akashi và Tokyo KOSEN ở mã nguồn, commit và tài liệu.
- **Kỷ luật môi trường Windows và cụm 2 máy:** không thêm crate ngoài; tuân thủ cú pháp PowerShell 5.1 (không dùng `&&`/`||`, không dùng `2>&1` với lệnh native); không để lại tiến trình mồ côi (chỉ dừng tiến trình do mình khởi chạy); `rust_v2/build.ps1` biên dịch mặc định với `-C target-cpu=native -C link-arg=-static` (cần tự build trên từng máy nếu hai máy khác dòng CPU; cờ khả chuyển `x86-64-v3` chỉ dùng khi chép tệp thực thi engine ngoài sang máy 2).

## 4. Điều gì hiệu quả và điều gì không hiệu quả

Đối chiếu với các số liệu chi tiết trong [docs/results.md](results.md):

### Hiệu quả

- **Chẩn đoán bằng shadow và chứng minh cận trên trước khi viết toán tử mới:** chạy C013 trên đúng trạng thái từng ngày của HEXUDON cho thấy trên bản đồ nhỏ, sự chênh lệch đến từ việc gộp phân hoạch quán với lịch xe tiếp nhiên liệu — trực tiếp dẫn tới `HEXUDON_JOINT_PARTITION` (cải thiện khoảng +10 lượt thương hiệu ngày so với bản nền trên 15 bản đồ JP ở 2 s/ngày trong `jp1`/`jp2`, trung bình 3 đợt +4,9 so với C013). Ngược lại, phép chứng minh cận trên chỉ ra 7/8 ngày khó trên bản đồ 4 xe JP đã đạt trần tuyệt đối trong ngày, giúp nhóm dừng tối ưu 1 ngày đúng lúc.
- **Các thay đổi nhắm thẳng vào chế độ hỏng đã quan sát:**
  - `HEXUDON_ROLE_FUEL_HORIZON` khắc phục lỗi chọn đội không có xe tiếp nhiên liệu dẫn đến cạn xăng cuối trận (nâng `Veasy0` từ 507/514 lên 600/599 udon).
  - `HEXUDON_TWO_DAY_ROBUST` + `HEXUDON_TIMEUSE_UDON` + `HEXUDON_ROBUST_TRADEOFF` giải quyết đồng thời nguy cơ mất thương hiệu khi kẹt đường và mức hy sinh udon quá tay trên bản đồ rộng.
  - `HEXUDON_UDON_REFIT` tăng +61 udon trên 4 bản đồ 4 đội mà HEX tự chơi (1249 → 1310) và +42 udon (+2,3 %) trên 24 cặp `solve-state`, không mất thương hiệu nào.
- **Phân tuyến theo đặc tính đề kèm bộ bảo vệ thương hiệu:** dùng HEX độc lập cho đề ngày ngắn (≤ 35 s), đội nhỏ (≤ 4 xe), trận dài (≥ 10 ngày) và dùng engine C013 kèm bộ bảo vệ thương hiệu cho các đề còn lại đạt +111 udon trên 16 bản đồ VN ở 42 s/ngày với 0 thương hiệu bị mất (so với engine chạy mọi đề bị mất 5 lượt thương hiệu ngày).
- **Cụm 2 máy qua LAN:** trên `final_m1` ở 60 s/ngày nâng trung bình từ 154,7 lên 157,9 (+3,2 lượt thương hiệu ngày qua 7 lượt, đạt ≥ 159 của Tokyo KOSEN ở 3/7 lượt); trên bộ thử VN tăng +105 udon qua 12 cặp chạy; trong ngày thi 2026-12-10 cả hai ván 8 ngày chạy 2 máy đều hoàn thành trọn 192/192 thương hiệu.
- **Kiểm toán độc lập giữa các agent:** việc để agent khác đọc lại mã và số đo đã phát hiện các lỗi hệ thống quan trọng — sai khác cờ biên dịch giữa hai phía, lỗi tràn giờ ~1,4 s của engine ngoài trong chế độ live, lỗi server trả `daySeconds` dạng số thực `30.0`, và giới hạn tốc độ gọi API 5 lần/giây dẫn tới thêm `--poll-min-ms 220`.

### Không hiệu quả

- **Giải đấu loại trực tiếp 1 lượt/bản đồ (winner's curse):** tổng điểm 15 bản đồ có độ lệch chuẩn khoảng 5–8 lượt thương hiệu ngày. Khi chọn biến thể thắng nhiều nhất trong một vòng đơn lẻ (`dj35` +21, `da35` +20, `bk3` +11), kết quả sụp về +3, −9 và −3,0 ở đợt kiểm định độc lập (`c11`, `c12`, `big3`). Tinh chỉnh tham số nhỏ (±1) không thể phân biệt bằng 1 lượt/bản đồ.
- **Không kiểm soát đối xứng cờ biên dịch:** chuỗi thắng 12/3 (+22) ban đầu của `dtfa` trên 5 bản đồ lớn chủ yếu do bản thử bật fat LTO và `target-cpu=native` trong khi bản đối thủ dùng bản build cũ; khi biên dịch giống nhau, chênh lệch trở về −5 (`fb9`).
- **Đánh giá trên ngân sách thời gian quá ngắn (2 s/ngày):** mốc 2 s/ngày che khuất hoàn toàn pha xem trước ngày mai của C013 (chỉ bật ở ≥ 3,5 s) và không bộc lộ hiện tượng bão hòa sớm của vòng SA khi thời lượng ngày kéo dài 42–60 s.
- **Các cơ chế phức tạp và tinh chỉnh tham số cục bộ rơi vào vùng nhiễu:** các cờ như `TWO_DAY_DIVERSE`, `PORTFOLIO_ROLLOUT`, `HUB_ENGINE`, `ENGINE_HYBRID`, `CROSS_ELITE`, `UDON_POLISH`, `ROBUST_CREDIBLE`, `LNS_MID_LEG_REFUEL`, `ROLE_RACE_UDON_TIE`, `EOD_UDON_NEXT`, `SHORT_DAY_CAP` và các biến thể tinh chỉnh trọng số đều không tạo lợi ích ổn định và đã bị loại bỏ.

## 5. Tự động hóa ngày thi trong môi trường chỉ có LAN

Trong giờ thi chính thức, máy thi ngắt Wi-Fi/Internet và chỉ kết nối mạng dây LAN tới máy chủ chấm thi và máy 2. Do mọi công cụ LLM đều không dùng được trong lúc thi, toàn bộ quy trình được đóng gói sẵn thành script cục bộ không phụ thuộc Internet trong `tools/contest/` (chi tiết xem [tools/contest/README.md](../tools/contest/README.md), [hex-live](../.agents/skills/hex-live/SKILL.md) và [two-pc](../.agents/skills/two-pc/SKILL.md)):

- **Tách biệt cấu hình cục bộ và bí mật:** mọi tham số mạng, đường dẫn máy, thông tin đăng nhập đội và token cụm máy nằm trong các tệp được gitignore (`tools/contest/contest.local.json` sao từ `contest.example.json`, `.secrets/vn_account.txt` và tệp token dùng chung hai máy). Trước giờ thi xác nhận bằng `tools/contest/test-config.ps1` (phải in `config ok`).
- **Chuẩn bị máy thi đấu:** chạy `tools/contest/machine-prep/contest-mode.bat` trên cả hai máy để tắt ứng dụng nền, tạm dừng dịch vụ cập nhật hệ thống và chuyển chế độ nguồn hiệu năng cao; sau trận hoàn nguyên bằng `contest-restore.bat`.
- **Khởi chạy một bước (`THI.bat` → `start-contest.ps1` → `auto-contest.ps1` → `run-match.ps1`):**
  - Kiểm tra kết nối LAN, khả năng truy cập máy chủ và đồng bộ đồng hồ.
  - Tìm máy 2 và đồng bộ hai worker (worker HEX cổng 9737 và worker engine ngoài cổng 39370) qua `tools/contest/pc2-sync.ps1`.
  - `auto-contest.ps1` tự chờ khi server trả trạng thái ẩn bản đồ (`board_withheld`) cho đến khi mở cửa sổ chọn vai, kiểm tra kết nối máy 2 trong 1 s trước mỗi ván (tự hạ xuống 1 máy nếu máy 2 không phản hồi), và tự khởi động lại tối đa 5 lần nếu solver gặp sự cố.
- **Bảo vệ trên đường thi live (`hexudon play --server vn --mode live`):** dùng `--margin 3` để chừa biên nộp bài, `--poll-min-ms 220` để tránh vượt hạn mức đọc của server, `--engine-select-ms 9000` cho chọn vai engine ngoài, và tự động chuyển hẳn sang HEX độc lập nếu engine ngoài quá hạn hay gặp lỗi. Trong cả 7 ván thi ngày 2026-12-10, quy trình này chạy không gặp crash hay phải khởi động lại lần nào.
