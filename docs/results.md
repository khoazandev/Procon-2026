# Kết quả benchmark và thi đấu HEXUDON

Tài liệu này tổng hợp kết quả kiểm chứng đợt dọn dẹp phát hành, các mốc benchmark nghiên cứu trên bộ bản đồ Nhật Bản (Procon 37), các phép đo chuẩn bị vòng Procon Việt Nam 2026 và điểm của đội trong ngày thi thật 2026-12-10.

Ghi công: bộ giải đối chuẩn C013 thuộc về đội Akashi (`Kyopronitac/procon37-public`, á quân Procon 37 với 156 lượt thương hiệu ngày trên `final_m1`). Ý tưởng tối ưu nhiều ngày với trọng số 100:70:49 xuất phát từ đội vô địch Procon 37 là Tokyo KOSEN (159 lượt thương hiệu ngày trên `final_m1`).

## 1. Kiểm chứng đợt dọn dẹp phát hành (Gates G0–G3)

Các cổng benchmark A/B G0–G3 **không được chạy** cho đợt dọn dẹp phát hành công khai do việc chạy benchmark dài làm chậm máy. Thay vào đó, việc bảo toàn hành vi khi hợp nhất 13 cờ thi đấu vào hành vi mặc định và gỡ bỏ các nhánh thí nghiệm đã được kiểm chứng bằng:

- Toàn bộ bộ unit test trong `rust_v2/` (tất cả đều đạt).
- Rà soát tĩnh theo từng cờ đối với phép thay thế giá trị mặc định và rút gọn nhánh chết.

Không có bảng số liệu gate A/B cho đợt dọn dẹp này. Người dùng có thể tự chạy đối chứng giữa hai bản build bằng `tools/bench/gate.sh`, `tools/bench/gatesum.py` và `tools/bench/live-smoke.sh` (xem [tools/bench/README.md](../tools/bench/README.md)).

## 2. Benchmark nghiên cứu đối đầu C013 trên bộ bản đồ JP

Các phép đo dưới đây thực hiện trên 15 bản đồ Procon 37 (`official/jp/maps/`), dùng cùng 16 luồng cho cả hai phía trên một máy (ngoại trừ mục cụm 2 máy ở cuối phần). Giá trị điểm chính là tổng lượt thương hiệu ngày cộng dồn trên các bản đồ (thang xếp hạng: thương hiệu duy nhất → tổng thương hiệu ngày → tổng udon → thời gian phản hồi).

Lưu ý phương pháp đo: hàm xem trước ngày mai (`plan_with_rollout`) của C013 chỉ kích hoạt khi ngân sách mỗi ngày ≥ 3,5 s. Do đó các phép đo ở 2 s/ngày đánh giá thấp C013, và giai đoạn nghiên cứu sau chuyển sang mốc 10 s/ngày, 30 s/ngày và 60 s/ngày (bằng giới hạn thi thật).

### 2.1. HEXUDON độc lập đối đầu C013 (Akashi)

| Giai đoạn / Cấu hình | Điều kiện đo | Chênh lệch vs C013 | Ghi chú |
|---|---|---:|---|
| `HEXUDON_JOINT_PARTITION` (`jp1`, `jp2`, `jp3`) | 2 s/ngày, vai oracle, 15 bản đồ × 3 lượt | +7,0 / +7,7 / 0,0 | Trung bình 3 đợt +4,9 (tăng ~+10 so với bản nền ở hai đợt đầu; `jp3` W/L 13/22, HEX 992,0 vs C013 992,0) |
| Bộ chia vai mặc định (`rs1` / `race1`) | 2 s/ngày, vai tự động, 15 bản đồ × 3 lượt | −13,0 / −7,7 | Mất điểm chủ yếu ở vị trí xe tiếp nhiên liệu |
| `HEXUDON_ROLE_RACE` (`race1`) | 2 s/ngày, vai tự động, 15 bản đồ × 3 lượt | −3,7 | Cải thiện `semi_m4` (+8), `r1_m3` (+5), nhưng còn đảo vai do nhiễu trên bản đồ 4 xe |
| `HEXUDON_ROLE_RACE_MARGIN` (`marg1`) | 2 s/ngày, vai tự động, 15 bản đồ × 3 lượt | +1,7 | So với bản nền −2,0 cùng đợt; lợi thế đến từ 2 bản đồ đổi vai (`semi_m4` +11, `r1_m5` +4) |
| `HEXUDON_TWO_DAY_FULL` (`eq4`) | 4 s/ngày ngang nhau, vai oracle, 15 bản đồ × 3 lượt | −7,3 | HEX 999,0 vs C013 1006,3, W/L 8/28; C013 hưởng lợi nhiều hơn khi mở xem trước từ ≥ 3,5 s |
| HEXUDON độc lập (`t10`, `marg`) | 10 s/ngày, vai tự động, 15 bản đồ × 1 lượt | −5,0 | W/L 4/4; HEX hưởng lợi ít hơn C013 khi tăng ngân sách thời gian |

### 2.2. HEXUDON kết hợp engine C013 và các biến thể thử nghiệm

Trong giai đoạn nghiên cứu nội bộ (không đưa mã C013 vào repo công khai), nhóm thử giao ngày 1 xe tiếp nhiên liệu cho engine C013 (ghi công Akashi) cùng các mở rộng lấy cảm hứng từ Tokyo KOSEN (xem trước 3 ngày với trọng số 100:70:49):

- **Cấu hình `eall` (2026-12-05, 10 s/ngày):** trên 5 bản đồ lớn × 2 lượt đạt **+10** so với C013 (W/L 6/3); các bản đồ 4 xe ngang ngửa vì chạy cùng nhân lập kế hoạch.
- **Engine `dtfa` (2026-12-06, thêm xem trước 3 ngày trọng số 100:70:49 của Tokyo KOSEN, sửa thiên lệch ngày 0 `DAY0_BRAND` và tự hiệu chỉnh dự báo giao thông `TF_AUTO`):**
  - Trước khi cân bằng cờ biên dịch với bản C013 đối thủ: gộp 15 lượt trên 5 bản đồ lớn (10 s và 30 s/ngày) đạt **+22**, W/L **12/3** (thắng 5/5 ở 30 s/ngày với tổng +9,0); các bản đồ 4 xe ngang ngửa (cả hai cùng hội tụ 41–44/50). Trên `final_m1` mô phỏng 5 đội như chung kết: HEX đạt 155–157 so với C013 153–157 (W/L 4/2).
  - **Kiểm chứng lại với cùng cờ biên dịch:** bản đối thủ C013 trước đó chưa bật fat LTO và `target-cpu=native` như engine mới. Khi biên dịch lại C013 bằng cùng cờ, đợt chạy công bằng `fb9` (5 bản đồ lớn) đạt **−5** (W/L 1/4), cho thấy phần lớn lợi thế ban đầu đến từ chênh lệch tốc độ biên dịch.
  - **Đánh giá không qua tuyển chọn (`big3`, 15 bản đồ × 3 lượt ở 10 s/ngày, cấu hình `bk3`):** HEX đạt 1002,0 so với C013 1005,0 (**−3,0**, udon −10, W/L 11/29), xác nhận các lần thắng +11 đến +21 ở vòng tuyển chọn đơn lẻ chủ yếu là nhiễu chọn mẫu (winner's curse). Bản engine gốc không bật cờ thử nghiệm (`up_*`, 15 bản đồ × 1 lượt) đạt **+2,0** (ngang sức).

### 2.3. Cụm 2 máy ở 60 s/ngày trên `final_m1`

Mô phỏng 5 đội giống trận chung kết Procon 37 ở 60 s/ngày (so sánh 1 máy 16 luồng với cụm 2 máy):

| Cấu hình | Các lượt đo (`final_m1`, thương hiệu ngày) | Trung bình | Đối chiếu mốc Procon 37 |
|---|---|---:|---|
| 1 máy | 155, 156, 153 | 154,7 | Dưới Akashi (156) và Tokyo KOSEN (159) |
| 2 máy | 163, 157, 156, 159, 159, 153, 158 | **157,9** | Hơn 1 máy +3,2; đạt ≥ 159 ở 3/7 lượt, ≥ 156 ở 6/7 lượt |

## 3. Benchmark chuẩn bị vòng Procon Việt Nam 2026

Trên bộ bản đồ mô phỏng 6 hạng mục của vòng thi Việt Nam (`easy`, `medium`, `hard`, `very_hard`, `medium3`, `hard3`), hầu hết ván đều đạt đủ 100 % thương hiệu ngày. Vì vậy mục tiêu tối ưu chuyển sang **tổng số phần udon** với điều kiện giữ trọn thương hiệu (mất dù chỉ 1 thương hiệu sẽ xếp sau đội đủ thương hiệu).

### 3.1. Phân tuyến giữa HEX độc lập và engine C013 (16 bản đồ, 42 s/ngày)

Đối chiếu giữa `A` (HEX độc lập) và `C` (HEX + engine C013 của Akashi ở 85 % thời gian ngày + HEX sửa 15 % với bộ bảo vệ thương hiệu chỉ thay thế khi nhiều thương hiệu hơn):

- **HEX độc lập (`A`):** mất **0** lượt thương hiệu ngày trên cả 16 bản đồ.
- **Engine kèm bảo vệ thương hiệu (`C`):** mất **5** lượt thương hiệu ngày (4 trên 2/4 bản đồ `medium` 4 xe, 1 trên 1/3 bản đồ `vhard` 10 ngày). Chênh lệch udon `C − A` theo hạng mục: `hard` +74, `hard3` +34, `medium3` +16, `vhard` +20, `medium` +25, `easy` −13.
- **Quy tắc phân tuyến chốt cho ngày thi:** dùng engine C013 (kèm bộ bảo vệ thương hiệu) chỉ khi đội ≥ 5 xe, số ngày < 10 và thời lượng ngày > 35 s (`hard`, `medium3`, `hard3`); để HEX độc lập chơi bản đồ 4 xe (`medium`), trận ≥ 10 ngày (`vhard`) và ngày ngắn ≤ 35 s (`easy`). Kết quả trên 16 bản đồ: **+111 udon** so với `A` và **0 lượt thương hiệu bị mất**.
- **Đấu trường 8 đội (đối đầu 7 bot C013 trên 16 bản đồ):** cấu hình phân tuyến xếp hạng **#1 trên 8/16 bản đồ** và **#2 trên 8/16 bản đồ**, không lần nào thấp hơn (khi xếp #2 thì bằng thương hiệu và kém 1–8 udon).

### 3.2. Hiệu quả của `HEXUDON_UDON_REFIT` và cụm 2 máy trên đề VN

- **`HEXUDON_UDON_REFIT` (HEX độc lập):**
  - Trên 24 cặp `solve-state` ở 12 s: **+42 udon** (+2,3 %, 15 thắng / 9 hòa / 0 thua, 0 thương hiệu bị mất).
  - Trên 4 bản đồ 4 đội mà HEX tự chơi: tăng từ 1249 lên **1310 udon** (**+61 udon**, thắng 4/4 bản đồ, 0 thương hiệu bị mất).
  - Trên bản đồ dạng `easy` (so với engine C013 bản sửa tương thích định dạng VN): HEX + `UDON_REFIT` đạt 516 vs 512 (4 đội) và 520 vs 510 (8 đội).
- **Engine C013 bản sửa định dạng VN trên bản đồ `hard` (7 bản đồ, 12 s/ngày):** vượt HEX độc lập trên cả 7/7 bản đồ với tổng **+125 udon**.
- **Cụm 2 máy (chế độ phân tán của engine C013, 12 cặp chạy):** tăng **+105 udon** so với 1 máy, 0 thương hiệu bị mất (bản 1 máy có một lần mất 3 thương hiệu).
- **Kiểm thử chế độ live trên server cục bộ (đúng lệnh ngày thi):**
  - Bản đồ `easy`: 150/150 thương hiệu, 520 udon (khớp xác thực).
  - Bản đồ `hard` 8 ngày 60 s/ngày: 834 udon trên 2 máy, so với 830 trên 1 máy và 826 với HEX độc lập (trong lượt 1 máy, engine thiếu thương hiệu ở 2/8 ngày nhưng bộ bảo vệ thương hiệu đã thay kịp bằng phương án của HEX).

## 4. Kết quả thi thật ngày 2026-12-10

Đội thi 7 ván chính thức (vòng bảng và vòng vớt / repechage) và dừng bước sau vòng vớt. Bảng dưới đây chỉ ghi nhận kết quả của đội:

| Ván | Giờ bắt đầu | Số ngày | Cấu hình | Thương hiệu (ngày) | Udon | Ghi chú |
|---:|---|---:|---|---:|---:|---|
| 1 | 08:30 | 6 | 1 máy | 138/138 | 541 | Đủ thương hiệu |
| 2 | 08:34 | 7 | 1 máy | 112/112 | 156 | Đủ thương hiệu |
| 3 | 08:41 | 8 | 2 máy | 192/192 | 407 | Đủ thương hiệu |
| 4 | 08:49 | 10 | 1 máy | 319/320 | 420 | Mất 1 thương hiệu ở ngày 9 |
| 5 | 09:10 | 7 | 1 máy | 112/112 | 188 | Đủ thương hiệu |
| 6 | 09:17 | 8 | 2 máy | 192/192 | 428 | Đủ thương hiệu |
| 7 | 09:24 | 10 | 1 máy | 319/320 | 429 | Mất 1 thương hiệu ở ngày 6 |

**Ghi nhận vận hành:**

- **Độ ổn định:** không có lần dừng đột ngột (crash) hay phải khởi động lại solver nào trong suốt 7 ván; cả 7 ván đều xác thực khớp điểm với server (0 sai lệch). Ở cả hai ván 8 ngày dùng 2 máy, worker máy 2 sẵn sàng và trả kết quả đều đặn mỗi ngày.
- **Hai lần mất 1 thương hiệu (ván 4 và ván 7):** cả hai đều là bản đồ 10 ngày (5 xe, 32 thương hiệu/ngày). Trong cả hai trường hợp, bộ xem trước hai ngày thấy ngày kế tiếp tụt xuống dưới 32 thương hiệu từ hôm trước nhưng không tìm được ứng viên nào giữ trọn 32 — đây là giới hạn của bộ lập kế hoạch, không phải sự cố đường truyền hay nộp bài trễ.
- **Biên thời gian xác nhận:** ở một ván 10 ngày, khoảng dư xác nhận (ack slack) trước hạn cứng co từ 1,27 s xuống 0,45 s (các ván còn lại giữ 1,4–1,9 s), nhiều khả năng do tải server tăng; nên nâng `--margin` lên 4 s nếu dùng lại cấu hình này dưới tải cao.
