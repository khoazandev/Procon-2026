# Thiết kế cải tiến solver HEXUDON cho VN Practice và JP

**Ngày:** 2026-11-22  
**Phạm vi:** `rust_v2/src/{solver.rs, hk_vrp.rs, pool.rs, polish.rs, arena.rs, main.rs}`  
**Tài liệu gốc đối chiếu:** `solver_sota_blueprint.md`

---

## 1. Kết quả đã đo và giả thuyết cần kiểm tra

Lượt audit offline ngày 22/11 đạt **1.594/1.600** ở VN Practice. Q1 đạt **314/320**, mất chain vào ngày 2, 7 và 8. Q2–Q5 đều đạt **320/320**. Hồ sơ trước đó có Q1 đạt **317/320** trong lượt riêng và **1.596/1.600** cho đủ năm map khi dùng retry offline. Hai mốc này dùng để đối chiếu thí nghiệm. A0 sẽ dùng kết quả thực đo của snapshot hiện tại. [Audit VN](../../../.bench/code-audit-current/vn.json) · [Lượt có retry](../../../.bench/vn-1600/missed-chain/verify.json) · [Lịch sử điểm](../../../.collab/scoreboard.jsonl)

Trên JP, lượt đã lưu đủ 18 map đạt **1.247/1.407**, với 17/18 hạng đầu trong arena và 6/14 đứng đầu theo bảng tham chiếu. Lượt audit mới ở ba canary đạt 150 so với top 159 trên `final_m1`, 91 so với 94 trên `semi_m4`, và 38 so với 44 trên `r1_m5`. [JP 18 map](../../../.bench/jp_all18_w14.json) · [Audit JP](../../../.bench/code-audit-current/jp.json)

Đợt tích hợp ngày 23/11 xác nhận hồi quy VN. Trung vị A0 là **1.595/1.600**, bản tích hợp đầu là **1.592**, và Final V2 là **1.593**. Final V2 có một lượt Q4 đạt 319. So JP đủ 18 map, ứng viên đạt 1.249 so với A0 1.245 trong một cặp lượt, nhưng `semi_m2` giảm từ 95 xuống 92. Giữ A0 làm mốc VN và giữ Final V2 ở trạng thái ứng viên JP để xác minh thêm. [A/B tích hợp](../../../.bench/ratchet_a0/final_eval/final_phase1.log) · [Final V2 VN](../../../.bench/ratchet_a0/final_v2/FINAL_V2_vn_r2.json) · [JP A0](../../../.bench/ratchet_a0/a0_jp18.json) · [JP ứng viên](../../../.bench/ratchet_a0/final_jp.json)

Q1 có 65 bước ngày 7 và 64 bước ngày 8. Replay ngày 6–8 cho phép thử vị trí đỗ và nhiên liệu qua đêm trên cùng trạng thái khởi đầu. Các giả thuyết từ blueprint cần được thử riêng để xác định phần nào cải thiện điểm.

1. **C1.3, giữ một phần đuôi route khi tìm kiếm.** `canonicalize_state` hiện rút tuyến về `m.reached_len[aid]`. Thử giữ một điểm ở đuôi của ứng viên trung gian trong SA để đo xem có giúp tìm tuyến tốt hơn vào ngày 64–65 bước hay không.
2. **Hạng mục C1.5 (Trọng số ALNS tĩnh & Stagnation cứng):** `weights[0..10]` trong `solve_day_core_ext` hoàn toàn cố định; ngưỡng `stag_iters >= 36_000` khiến kho nghiệm ưu tú `sb.elites` không bao giờ được kích hoạt trong các pha chạy ngắn `250–600ms`.
3. **Hạng mục C2.2 (Thiếu `SWAP*` và `Inter-Route 2-Opt*`):** `Op 4` và `Op 6` vẫn cắt/đổi vị trí ngẫu nhiên (`rng.rand_int`), không gỡ được các đường chéo giao cắt giữa hai Patrol lân cận trên lưới `32x32`.
4. **C2.3, điểm gặp và lịch tanker.** Thử riêng shortlist `corridor_hubs` và nhánh lịch giữa ngày sau cờ `HEXUDON_MIDDAY_BEAM`, rồi thử kết hợp. Đo thời gian chờ thực tế và xác minh nạp xăng bằng strict trace.
5. **C3.1, ưu tiên chain thiếu hoặc hiếm.** `init_regret2_candidate` chưa dùng bonus heuristic hiện có trong beam. Với ghép tuyến, kiểm tra riêng ca `t.valid == true` nhưng route đã cắt ngắn và `t.daily_chains < combo.daily_chains`. San tải hai patrol tràn nhẹ là một ứng viên VND riêng. Phương án dùng giá đối ngẫu cần nghiệm LP của bài toán ghép cột.
6. **C3.2, dự báo ngày sau.** Thử thay các ngưỡng `disp_bkt` và `clean_ceil` sau khi đã chụp A0. Đánh giá `d+2` từ strict trace của một kế hoạch `d+1`. Khi có nhiều đội, tổng hợp lượt dừng của mọi đội trong hai ngày rồi chia số đội và so ngưỡng. Dùng rollout để phân hạng các route hòa về chain mới và chain theo ngày. Đo chi phí thực tế trước khi chọn số kịch bản.

---

## 2. Mục Tiêu & Tiêu Chí Nghiệm Thu Cứng

1. **VN Practice.** Đạt `320/320` trên từng map Q1–Q5 trong cùng lượt offline `--budget 2.0 --threads 4 --coverage-retries 0`, với 0 ngày lỗi. Ứng viên trung gian giữ trung vị từng map, kể cả Q1, và giữ trần qua tất cả lượt trên map Q2–Q5 đã ổn định ở trần. Chạy lặp và báo tỷ lệ tái lập `1.600/1.600`, cùng số phần udon ở các map đã chạm trần chain.
2. **JP.** So từng map theo `unique → daily → udon → thời gian` khi có dữ liệu phản hồi từ server. Chạy `final_m1`, `semi_m4` và `r1_m5` cho mọi cặp A/B. Chạy đủ 18 map trước sau khi tích hợp, báo chênh lệch với A0 và bảng điểm tham chiếu. Giữ số ngày lỗi bằng 0. Hạng arena phục vụ chẩn đoán.
3. **Thi đấu.** Nghiệm thu VN và JP riêng bằng scrim trước bot đối chứng mạnh trên map giữ kín. Ghi p95/p99 và biên thời gian server xác nhận. Yêu cầu 0 bài nộp thiếu, trễ hoặc bị từ chối và 0 lần mô phỏng lệch server.
4. **Kiểm thử.** Dùng Rust cho solver, replay và fixture. Chạy toàn bộ suite ổn định trước khi chốt bản so sánh.

---

## 3. Kiến Trúc Mô-đun & Pipeline Đa Subagent Song Song

### 3.1. Trình tự triển khai

1. **A0 và replay.** Sửa test tanker đang thiếu đối số, lưu snapshot hiện tại có `hk_vrp.rs`, build và đo baseline trước khi chỉnh heuristic. Sau đó thêm `diagnose --from-day 6 --to-day 8 --state-in <JSON>` cho VN solo. Snapshot chứa hai ngày đếm lượt dừng, mask toàn trận ở đầu ngày, vị trí, xăng, vai trò, warm tours và điểm tích lũy. Test phát lại action đã ghi để xác nhận trạng thái khớp. Đo độ dao động qua các lượt solver tự tìm route.
2. **Ứng viên theo thứ tự ưu tiên.** Thử tanker resync, corridor và ghép lịch tanker trước. Tiếp theo là `SWAP*`, `2-Opt*`, ALNS, bonus chain và VND. Chỉ mở rộng rollout sau khi đo chi phí và kiểm chứng đúng luật. Nếu làm song song, dùng các checkout từ cùng snapshot, mỗi checkout có thư mục build riêng.
3. **A/B và tích hợp.** So từng thay đổi riêng trên CPU rảnh, cùng cấu hình và ít nhất ba cặp lượt. Sau mỗi lần tích hợp, chạy lại cổng VN và các map JP trọng điểm. Bản release dùng chung phải qua cả hai cổng. Lưu kết luận đạt hoặc trượt theo từng map cùng hash binary, cấu hình và JSON đầy đủ của các lượt.

### 3.2. Bất biến Bảo toàn Hệ thống

- **Vai trò.** Giới hạn thử nghiệm tìm kiếm trong matheuristic để giữ đường chạy hiện tại của bộ phân vai. Giữ cố định vai trò khi replay, ghi vai trò được chọn khi benchmark trận đầy đủ.
- **Bảo toàn L1/L2 Cache trong `hk_vrp.rs`:** Giữ nguyên `SA_HK_MAX_K = 10`, `VND_HK_MAX_K = 11`, `HK_MAX_K = 13`, và kích thước `EvalCacheSlot` đúng `64` bytes (`#[repr(align(64))]`).
- **Hợp lệ Tuyệt đối:** Mọi kế hoạch xuất ra đều phải đi qua `simulate_day_trace(..., strict = true)` với `valid == true` và hoàn tất trước `deadline`.
