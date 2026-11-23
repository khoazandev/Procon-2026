# Giao việc cho AGY — HEXUDON vòng tiếp theo

Đọc file này trong phiên AGY mới. Giữ A0 làm đối chứng và bàn giao kết quả có thể phát lại. Theo dõi riêng **VN Practice 1.600/1.600 trong một lượt đủ năm map** và **thứ hạng trong phòng nhiều đội theo từng luật VN/JP**.

**Việc tiếp theo.** Ưu tiên sửa pha chọn vai trò online rồi đo lại phòng 8–12 đội. Dùng mục 1–3 khi cần chẩn đoán điểm offline sau khi đã có lượt đấu nhiều đội hợp lệ.

## 0. Phòng đấu tập 8–12 đội

Chạy `selfplay` trên server Rust local, 2 giây tính mỗi ngày, hạn server 3 giây/ngày, mỗi client dùng một luồng ở pha tối ưu ngày. Các phòng so điểm dùng ba phiên bản solver với 0 seeder. Phòng thử chọn vai trò nhanh dùng 10 bản sao cùng một binary thử nghiệm.

| Phòng | Kết quả |
|---|---|
| VN `Q01`, 8 đội | Cả phòng đạt 20 loại toàn trận và 200 theo ngày. Bản mới #4 với 598 phần, A0 #3 với 602 phần. [JSON](../../../.bench/scrim-8to12/20261123-173703-113f6add/vn-q01-8-ab.json) |
| VN `Q01`, 12 đội, đổi slot | Cả phòng cũng đạt trần hai chỉ số loại. Bản mới #2 với 611 phần, A0 #1 với 615 phần. [JSON](../../../.bench/scrim-8to12/20261123-173703-113f6add/vn-q01-12-ba.json) |
| JP `r1_m5`, 10 đội | Cùng 10 loại toàn trận. Bản mới thắng A0 về tổng loại theo ngày 44–39 ở lượt đầu, thua 39–42 khi đổi slot. [Lượt đầu](../../../.bench/scrim-8to12/20261123-173703-113f6add/jp-r1_m5-10-ab.json) · [Đổi slot](../../../.bench/scrim-8to12/20261123-173703-113f6add/jp-r1_m5-10-ba.json) |
| JP `final_m1`, 10 đội | Cả hai phòng đổi slot đều có 10/10 client lỡ chọn vai trò. Thử trên cùng một binary cô lập cho kết quả 10/10 lỡ chọn ở chế độ mặc định, chuyển thành 10/10 chọn đúng hạn và gửi đủ 7 ngày ở chế độ heuristic. Không có route lỗi, gửi trễ hoặc lệch điểm ở lượt heuristic. Chạy riêng allocator mất 9.879,6 ms khi nhận 350 ms, so với 2,8 ms ở chế độ heuristic. [Thời gian allocator](../../../.bench/scrim-8to12/20261123-173703-113f6add/role_probe.log) · [Mặc định](../../../.bench/scrim-8to12/20261123-173703-113f6add/jp-final_m1-10-default-roles.json) · [Heuristic](../../../.bench/scrim-8to12/20261123-173703-113f6add/jp-final_m1-10-fast-roles.json) |

- [ ] **Chặn quá hạn ngay ở pha chọn vai trò.** Kiểm tra `allocate_fleet_roles(&cfg, 350.0)` trong `rust_v2/src/http_client.rs` và vòng rollout trong `rust_v2/src/roles.rs`. Bắt đầu từ phân vai heuristic hợp lệ. Chỉ cho rollout online chạy nếu vòng trong có thể dừng theo deadline và tôn trọng số luồng cấu hình. Trừ thời gian dành cho POST `/agent` và retry theo cửa sổ server thực tế. Đo từ lúc nhận config đến lúc server chấp nhận vai trò, đồng thời giữ số đo riêng của allocator. Server Rust hiện đặt 5 giây cho chọn vai trò trong selfplay.
- [ ] **Kiểm tra lại sau sửa.** Chạy `final_m1` đủ 7 ngày với 10 rồi 12 client đầy đủ. Yêu cầu mọi client được server ghi nhận vai trò, gửi đủ ngày và 0 route lỗi, trễ, thiếu hoặc lệch điểm so với server. So heuristic nhanh với rollout có deadline khi cả hai đã chạy hợp lệ. Kiểm tra lại `r1_m5` và một map ít xe để đo ảnh hưởng phân vai.
- [ ] **Đo sức đấu sau khi ổn định.** Chạy cặp đổi slot ở cùng cỡ phòng. Với VN, dùng số phần làm tiêu chí tối ưu khi hai chỉ số độ phủ đã bằng nhau. Với JP, báo riêng trận thắng và thua từng cặp theo thứ tự luật. Ghi thứ hạng, giao thông, thời gian p95/p99 và khoảng cách nhỏ nhất tới hạn nhận lệnh. Khi có bot ngoài, chạy lại với nhiều chiến lược độc lập trên server thi để đánh giá khả năng tranh hạng.

Tái lập từ thư mục gốc. [Manifest và hash các binary](../../../.bench/scrim-8to12/20261123-173703-113f6add/manifest.json).

```powershell
$run = (Resolve-Path '.bench/scrim-8to12/20261123-173703-113f6add').Path
$out = ".bench/scrim-8to12/replay-$([guid]::NewGuid().ToString('N')).json"
& "$run/field.exe" selfplay --server jp --map r1_m5 --clients 10 --bots 0 --threads 1 --budget 2 --day-seconds 3 --baseline-exe "$run/baseline.exe" --candidate-exe "$run/candidate.exe" --swap-slots --out $out
$LASTEXITCODE
```

Xem cả `timed_out_clients` và `server_result.detail` trong JSON trước khi đọc thứ hạng. Dùng cùng cờ và bỏ `--swap-slots` để chạy lượt còn lại. Điểm VN của phòng đấu tập dùng cấu hình nhiều đội. Điểm Practice 320 theo map thuộc phép thử offline riêng.

Để tái lập phép đo `final_m1`, lấy đường dẫn binary ở [hash bản thử](../../../.bench/scrim-8to12/20261123-173703-113f6add/role-start-probe-binary.json). Giữ các cờ phòng trên, bỏ ba cờ ghép cặp `--baseline-exe`, `--candidate-exe` và `--swap-slots`. Chạy hai lượt với `HEXUDON_PROBE_FAST_ROLES=0` và `=1`, đường dẫn JSON riêng. Lượt mặc định trả mã 1 và vẫn ghi JSON. So `server_result.detail[*].missed_selection` và `client_runs[*].days_submitted`. Cờ thử nghiệm nằm trong source cô lập của lượt đo.

## Mốc đã xác nhận

| Hạng mục | Bằng chứng |
|---|---|
| VN | `VN_COMBO_OV1` có ba lượt đủ năm map đều **1.594/1.600**, Q1 **314/320** và Q2–Q5 **320/320**. Bản tích hợp có đỉnh **1.596/1.600**, nhưng Q4 có một lượt 319. |
| Q1 | Ngày 7 và 8 thường là chỗ mất điểm. Hai snapshot A0 cho phép đối chiếu trạng thái đầu ngày 6. `REACHABLE_MISSED` đánh giá từng chain riêng lẻ. Muốn xác nhận đủ 32 cần một tập tuyến phối hợp qua strict trace. |
| JP | Bản tích hợp đạt **1.248/1.407**. `r1_m5` thắng A0 cả hai lượt đổi slot, **41–38**. `final_m1` tụt **149 → 147** ở trung vị ba cặp. |
| Kiểm thử | Early-Stop vẫn có lượt vượt ngưỡng 1.100 ms. Báo riêng lỗi thời gian và lỗi hợp lệ. Giữ nguyên ngưỡng khi chẩn đoán. |

[VN Stage 3](../../../.bench/ratchet_a0/stage3_nov23/summary_part1.log) · [Bản tích hợp](../../../.bench/ratchet_a0/final_nov23/final_gate.log) · [Kiểm tra Early-Stop](../../../.bench/ratchet_a0/audit-complete-nov23/early-stop-3.log)

## 1. Chẩn đoán offline có sẵn

Runner [run-hexudon-probe.ps1](../../../tools/run-hexudon-probe.ps1) ghi hash binary, hash map và checkpoint, cờ thực tế, log và JSON vào thư mục mới dưới `.bench/ratchet_a0/next-probes/`. Nó dừng khi mã thoát khác 0, thiếu JSON, sai map/ngày hoặc có ngày lỗi. Chạy tuần tự khi CPU rảnh.

**Kiểm tra ngày 23/11.** So A0 với `VN_COMBO_OV1`, Q1 trên hai snapshot giảm **92 → 91** và **91 → 90**, Q4 giảm **63 → 62**. Khi so bật/tắt gói hai cờ trên cùng binary VN, Q1 **89 → 91** và **91 → 91**, còn Q4 vẫn **63 → 62**. Giữ Q4 trong phép thử và dùng thêm lượt lặp trước khi quy nguyên nhân. JP bật rollout trên cùng binary tăng **149 → 150** ở `final_m1` và **38 → 40** ở `r1_m5` trong một cặp. Ưu tiên lặp phép đo JP trước khi quyết định chỉnh guard.

Đường dẫn mặc định tới `cand_nov23_vn_combo` trong runner là đường dẫn của lần chạy đã lưu. Trước khi tái lập số đo VN, kiểm tra bản lưu và truyền `-Candidate` trỏ đúng binary nếu AGY đã dọn thư mục ứng viên.

[Replay VN với A0](../../../.bench/ratchet_a0/next-probes/20261123-172139-VnReplay-be1bb620/summary.json) · [Replay VN cùng binary](../../../.bench/ratchet_a0/next-probes/20261123-172432-VnReplay-0c6ad5a6/summary.json) · [Rollout JP ban đầu](../../../.bench/ratchet_a0/next-probes/20261123-172209-JpRollout-e7de6c9d/summary.json)

```powershell
pwsh -NoProfile -File tools/run-hexudon-probe.ps1 -Probe VnReplay -Pairs 1
pwsh -NoProfile -File tools/run-hexudon-probe.ps1 -Probe JpRollout -Pairs 1
```

- `VnReplay` so A0 với `VN_COMBO_OV1` ở Q1 ngày 6–8 trên hai snapshot và Q4 ngày 5–6 trên một snapshot. Có thể dùng lại một lượt đã lưu nếu hash và cấu hình khớp.
- `JpRollout` dùng **cùng một binary** `hexudon_final_nov23.exe`. A tắt rollout, B bật rollout. Hai map là `final_m1` và `r1_m5`. Cả hai dùng 2 giây/ngày, 4 luồng và 10 đội.
- `summary.json` ghi kết quả từng map. Điểm so sánh theo thứ tự chain cả trận, chain theo ngày, rồi số phần. Thời gian offline được lưu để chẩn đoán. Tie-break thời gian thi cần số đo server xác nhận.

## 2. VN — Chỉ thử thay đổi vị trí kết thúc ngày

- [ ] Dùng kết quả bật/tắt đã lưu để chọn một trường hợp Q1 và một trường hợp Q4. Lặp khi cần để xác nhận lỗi trước khi đổi code. Để tái lập trên cùng binary, dùng `-Baseline .bench/candidates/cand_nov23_vn_combo/hexudon_cand.exe` và để `-SameVnFlags` tắt. Ghi ngày đầu mà tuyến hoặc điểm thay đổi.
- [ ] Từ hai replay Q1, ghi ngày, brand thiếu, patrol gần nhất, bước/xăng đi được, vị trí tanker và giờ gặp. So cả trạng thái cuối ngày 6 lẫn ngày 7. Dùng Q4 như đối chứng để phát hiện hồi quy ngoài mục tiêu.
- [ ] Thử **ghép hai thay đổi cuối tuyến trên hai patrol** từ cùng phương án hợp lệ. Vòng chọn hiện tại chỉ ghép tiếp sau khi một thay đổi riêng lẻ thắng, nên có thể bỏ qua cặp mà từng thay đổi đứng riêng hòa điểm. Lấy tối đa hai đuôi có tiềm năng cho mỗi patrol, thử tối đa bốn cặp và ưu tiên ca cả hai xe còn WAIT cuối ngày. Chỉ giữ phương án bảo toàn số chain mới và số chain trong ngày, với lịch refuel thực sự hợp lệ. Mô phỏng strict route hôm nay, rồi tính ngày sau từ vị trí/xăng thực, kho nạp lại và cửa sổ traffic hai ngày. Dừng sớm theo hạn còn lại và giữ phương án hợp lệ hiện tại nếu không kịp.
- [ ] Thêm fixture nhỏ chứng minh ứng viên mới giữ điểm hôm nay, ngày sau thêm chain và giữ đúng lần nạp xăng. Xuất binary mới từ checkout cô lập của `cand_nov23_vn_combo` vào `.bench/ratchet_a0/agy-next-vn/hexudon.exe`. So với binary gốc của checkout đó bằng `-Baseline ... -SameVnFlags` để hai bản dùng cùng cờ. Dùng A0 riêng ở cổng cuối.
- [ ] Chỉ đưa ứng viên qua ba cặp đủ năm map khi replay cải thiện trên cả hai snapshot Q1 và Q4 giữ điểm. Cổng cuối yêu cầu không tụt trung vị theo từng map và Q2–Q5 đạt 320 ở mọi lượt ứng viên. Báo số lượt đủ 1.600. Một đỉnh Q1 riêng hoặc lượt có retry vẫn là dữ liệu chẩn đoán.

```powershell
$baseVn = '.bench/candidates/cand_nov23_vn_combo/hexudon_cand.exe'
$trialVn = '.bench/ratchet_a0/agy-next-vn/hexudon.exe'
pwsh -NoProfile -File tools/run-hexudon-probe.ps1 -Probe VnReplay -Pairs 3 -Baseline $baseVn -Candidate $trialVn -SameVnFlags
pwsh -NoProfile -File tools/run-hexudon-probe.ps1 -Probe VnPractice -Pairs 3 -Candidate $trialVn
```

## 3. JP — Cô lập hồi quy rollout

- [ ] Chạy ba cặp `JpRollout`. So từng map trước khi nhìn tổng. Ghi ngày và tiêu chí quyết định ở từng cặp.
- [ ] Nếu bật rollout vẫn thua ở `final_m1` và thắng ở `r1_m5`, tìm ngày đầu thay đổi phương án cuối ngày trong verbose log. So dự báo chain, xăng còn lại và điểm strict hiện tại. Thử duy nhất một điều kiện giữ phương án đã xác minh khi dự báo không đủ tin cậy. Dùng đặc tính ngày/tuyến để đặt điều kiện. 
- [ ] Khi sửa được `final_m1`, giữ lợi thế `r1_m5` và xác nhận `semi_m2`, `semi_m4` trong cùng ngân sách. Chạy đủ 18 map và scrim mới dùng để kết luận đủ điều kiện thay A0. Hạng arena vẫn là số đo nội bộ.

```powershell
pwsh -NoProfile -File tools/run-hexudon-probe.ps1 -Probe JpRollout -Pairs 3
```

## Bàn giao và điểm dừng

- Mỗi nhánh thử một thay đổi mỗi lần. Dừng nếu hai thử nghiệm nhỏ liên tiếp không cải thiện đúng tiêu chí của nhánh. Ghi rõ giả thuyết bị bác bỏ và ca đã tái hiện để phiên sau tránh lặp.
- Chạy `cargo test --locked --manifest-path rust_v2/Cargo.toml --target x86_64-pc-windows-gnullvm -- --test-threads=1` sau khi đổi code. Dùng LLVM-MinGW trên PATH và giữ binary dự thi tách khỏi thư mục thử nghiệm.
- Bàn giao một bảng theo map với các cột `A`, `B`, tiêu chí quyết định, ngày đầu mất điểm, số lần quá ngân sách và link JSON. Hai bộ có quyết định riêng. Chỉ đổi bản dùng chung sau khi cả hai bộ đạt cổng đã đặt.
- Các lệnh của phiên này chạy bằng dữ liệu offline. Giữ source và binary đang dùng ở workspace ngoài checkout thử nghiệm.
