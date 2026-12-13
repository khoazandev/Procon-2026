# Kiến trúc thuật toán HEXUDON

HEXUDON là bộ giải Rust thuần (`std`, không crate ngoài) cho bài toán điều phối đội xe tuần tra (`patrol`) và xe tiếp nhiên liệu (`tanker`) trên lưới lục giác qua nhiều ngày. Toàn bộ 13 cờ tối ưu thi đấu trước đây đã được hợp nhất thành hành vi mặc định; số liệu đo hiệu quả từng ý tưởng và danh sách cờ đã loại nằm tại [docs/research-log.md](research-log.md) (mục "Ý tưởng đã nhận"), còn tổng hợp benchmark và trận thật nằm tại [docs/results.md](results.md).

```text
[Trước trận]  Chọn vai (role race + fuel horizon)  ──►  POST vai xe + MSG_MATCH_INIT (cụm 2 máy)
                                                               │
[Mỗi ngày d]  GET ngày d ──► Phase 1: Blitz seed (<5 ms) ──► POST phương án nền (chế độ Live)
                                   │ (chạy song song trên worker thread)
                                   ▼
              (Nếu đặt HEXUDON_LIVE_ENGINE_EXE và không bị skip_engine)
                Engine ngoài (85 % soft window) ──► HEX giải phần còn lại (15 %) ──► Brand guard
                                   │ (hoặc HEX độc lập 100 % soft window)
                                   ▼
              Seeds ─► Repr/MC/APSP (+ PC 2 broadcast) ─► Wave 1 ALNS/SA ─► HK-VRP / Beam / Wave 2
              ─► Drain PC 2 + Stitcher ─► Polish (Stage 2 + Udon beam + LNS) ─► Joint partition
              ─► Udon refit + Two-day full preview (robust tradeoff) ─► Post-lookahead udon LNS
                                   │
                                   ▼
              POST nâng cấp (nếu tốt hơn trước hard_deadline) + MSG_PREWARM_NEXT_DAY
```

## 1. Bài toán và chấm điểm

**Module:** `rust_v2/src/grid.rs`, `rust_v2/src/wire.rs`, `rust_v2/src/sim.rs`, `rust_v2/src/polish/scoring.rs`, `rust_v2/src/solver/eod.rs`, `rust_v2/src/server.rs`.

- **Thứ tự ưu tiên xếp hạng trận đấu** (`LocalMatch::score` và `result_json` trong `rust_v2/src/server.rs`):
  1. Số thương hiệu udon khác nhau thu được cả trận (`distinct_types` / `new_match_chains`).
  2. Tổng số thương hiệu thu được cộng dồn theo từng ngày (`cumulative_daily_types` / `daily_chains`).
  3. Tổng số phần udon (`total_servings` / `udons`).
  4. Tổng thời gian phản hồi hợp lệ (`cumulative_response_time`, thấp hơn thắng khi hòa 3 chỉ số trên).
- **Lưới lục giác và địa hình** (`rust_v2/src/grid.rs`, `rust_v2/src/wire.rs`): lưới chẵn/lẻ 6 hướng (`EVEN_DX`/`ODD_DX`, giới hạn `MAX_CELLS = 1024`, `MAX_AGENTS = 8`, `MAX_SPOTS = 256`, `MAX_CHAINS = 256`). Ánh xạ `WIRE_TO_INTERNAL_TERRAIN` quy đổi mã wire sang chi phí `(step_cost, fuel_cost)`: đồng bằng `(2, 1)`, núi `(3, 2)`, ao không đi qua, và đường bộ tốn `2` xăng cùng `1 / 2 / 4` bước tùy trạng thái thông thoáng (`0`), đông (`1`) hay tắc (`2`). Xe tiếp nhiên liệu (`agent_type == 1`) đi không tốn xăng (`fc = 0`).
- **Bộ mô phỏng chặt và giao thông** (`rust_v2/src/sim.rs`): `simulate_internal_fast` và `simulate_day_trace` thực thi từng tick theo thứ tự: hoàn tất bước di chuyển → xe tuần tra thu udon tại quán có tồn kho và chưa ghé trong ngày → xe tiếp nhiên liệu nạp đầy `fuel_limit` cho mọi xe tuần tra cùng ô → cộng lượt lưu trú trên ô đường (`stays`). `TrafficTracker` tính trạng thái đường ngày `d >= 2` bằng tổng lượt lưu trú của cửa sổ trượt 2 ngày (`d-1` và `d-2`, riêng ngày 2 chỉ tính ngày 1) chia cho số đội, so với ngưỡng `busy` và `jammed`. Mã hóa wire (`encode_wire_plan`/`decode_wire_plan` trong `rust_v2/src/wire.rs`) dùng `0..=5` cho di chuyển và số âm `-k` cho chờ `k` bước.
- **Hàm mục tiêu chuẩn hóa** (`rust_v2/src/polish/scoring.rs`):
  - Ngày cuối (hoặc không có xe tuần tra): `canonical_contest_score = new_all * 10^10 + daily_c * 10^8 + udons * 10^5`.
  - Các ngày trước ngày cuối: `score_canonical_inner` (`canonical_plan_score`, `score_config_plan`) cộng thêm đường cong nhiên liệu cuối ngày theo ba ngưỡng `starve_line` / `danger_line` / `safe_line`, phần thưởng mức xăng tối thiểu có trần (`min_ef_bonus_capped_with_flags`), thưởng đỗ trên quán chưa phủ, trừ phạt xe cạn xăng (`ef < 6`, `ef <= 1`), đỗ trên đường, gây đường đông/tắc mới (`newly_jammed`, `newly_busy`, `road_stay_sum`), phạt phân tán và xe mắc kẹt (`rust_v2/src/solver/eod.rs`).
  - Trên bản đồ lớn (`width >= 24 || height >= 24`), `AkashiTerminal` cộng phạt hụt nhiên liệu cuối ngày theo khoảng cách xăng tới xe tiếp nhiên liệu gần nhất (`AKASHI_COMMON_DEFICIT_WEIGHT = 480_000`) và phạt mất khả năng tự tới quán kế cận (ý tưởng từ C013 của Akashi, `Kyopronitac/procon37-public`).

## 2. Chọn vai (role race)

**Module:** `rust_v2/src/roles.rs`, `rust_v2/src/roles/role_race.rs`, `rust_v2/src/gpu_mc.rs`, `rust_v2/src/solver/road_forecast.rs`.

- **Bộ chia vai nền** (`allocate_fleet_roles_offline` / `allocate_fleet_roles_online` trong `rust_v2/src/roles.rs`): nếu `fuel_limit >= 2 * total_steps` thì chọn toàn bộ xe tuần tra. Ngược lại, sinh tập ứng viên 0–3 xe tiếp nhiên liệu qua bài toán k-median (`compute_k_median_tanker_sets`) và chạy thử toàn trận bằng seed nhanh kèm `solve_day_core_det`; khi `players >= 6`, trộn thêm mật độ đường đông từ mô phỏng Monte Carlo (`rust_v2/src/gpu_mc.rs`). Ở chế độ live, nếu ngân sách chọn vai dưới `40 ms` thì chuyển sang nhánh chọn nhanh.
- **Đua vai song song** (`role_race::select` trong `rust_v2/src/roles/role_race.rs`, ý tưởng từ chọn vai C013 của Akashi):
  - Ghép vector nền với toàn bộ các vector đúng 1 xe tiếp nhiên liệu (`roles_vec_from_tankers`) và chạy song song theo từng đợt (arena giới hạn `4,5 s`; live theo `alloc_deadline`, dành `25 ms` biên trả về và tối đa 10 % thời gian cho bộ chia vai nền).
  - Mỗi ứng viên được đánh giá bằng bộ giải ngày thật `solve_day_matheuristic` (`role_trial: true`, tối đa 2 hạt giống) cho ngày 1 (60 % thời gian đợt) và ngày 2 với dự báo đường từ `road_forecast::next_day` (40 %), mô phỏng chặt và chấm điểm `4 * day1.points + 3 * day2.points - 4 * terminal_penalty`.
- **Quy tắc biên đổi vai** (`margin_winner`): giữ nguyên lựa chọn của bộ chia vai nền trừ khi ứng viên thách thức hơn ít nhất 1 lượt thương hiệu ngày có trọng số (`4 * day1.daily + 3 * day2.daily` chênh `>= 4`), hạn chế đảo vai do nhiễu trên bản đồ 4 xe.
- **Kiểm tra khả thi nhiên liệu toàn trận** (`project_no_tanker_fuel_horizon`, `simulate_no_tanker_fuel_horizon`): riêng với ứng viên toàn xe tuần tra (`num_agents >= 2`, trận `>= 3` ngày), chiếu tốc độ tiêu thụ xăng thực tế ngày 1–2 và mô phỏng nhanh ngày `3..=N` bằng `seed_day_fast`. Nếu có xe cạn xăng trước ngày cuối (hoặc thiếu hụt tích lũy `>= 25 * num_patrols`), đánh dấu `infeasible` kèm phạt `FUEL_HORIZON_EMPTY_PENALTY = 100_000_000` và `FUEL_HORIZON_SHORTFALL_WEIGHT = 160_000`, cho phép ứng viên có tanker vượt qua vector nền bất kể biên điểm (xem kết quả đo tại [docs/research-log.md](research-log.md)).

## 3. Lập kế hoạch ngày và 2 ngày

**Module:** `rust_v2/src/solver/day_plan.rs`, `rust_v2/src/solver.rs`, `rust_v2/src/solver/budget.rs`, `rust_v2/src/solver/state.rs`, `rust_v2/src/solver/decode.rs`, `rust_v2/src/solver/eval_init.rs`, `rust_v2/src/solver/mutate.rs`, `rust_v2/src/solver/sa.rs`, `rust_v2/src/solver/joint_partition.rs`, `rust_v2/src/solver/two_day.rs`, `rust_v2/src/solver/robust.rs`, `rust_v2/src/solver/robust_eod.rs`, `rust_v2/src/solver/rollout.rs`, `rust_v2/src/solver/road_forecast.rs`, `rust_v2/src/solver/solo_lookahead.rs`, `rust_v2/src/seeder.rs`, `rust_v2/src/seeder/sssp.rs`, `rust_v2/src/seeder/tour_eval.rs`, `rust_v2/src/repr.rs`, `rust_v2/src/beam.rs`, `rust_v2/src/beam/uncovered_seed.rs`, `rust_v2/src/pool.rs`, `rust_v2/src/pool/stitcher.rs`, `rust_v2/src/pool/tanker_schedule.rs`, `rust_v2/src/hk_vrp.rs`, `rust_v2/src/hk_vrp/tsp.rs`, `rust_v2/src/hk_vrp/partition.rs`, `rust_v2/src/hk_vrp/decode.rs`, `rust_v2/src/hk_vrp/vnd.rs`, `rust_v2/src/hk_vrp/feasibility.rs`.

### 3.1. Chuỗi lập kế hoạch trong ngày (`solve_day_matheuristic_impl`)

1. **Khởi tạo nhanh và tiền xử lý:** chạy song song 3 seed chiến thuật `Blitz`, `Balanced`, `Eco` (`rust_v2/src/seeder.rs`, dùng lazy SSSP tại `rust_v2/src/seeder/sssp.rs` và đánh giá tuyến/quét EOD tại `rust_v2/src/seeder/tour_eval.rs`), dựng `DayRepresentation` (`rust_v2/src/repr.rs`), chạy crowd Monte Carlo (`rust_v2/src/gpu_mc.rs`, khi `players >= 6`), phát `MSG_DAY_BROADCAST` sang máy 2 (nếu có cụm) rồi tính APSP đa luồng (`SolverProblem::precompute_apsp_until` trong `rust_v2/src/solver.rs`).
2. **Wave 1 Island ALNS/SA** (`rust_v2/src/solver/sa.rs`, `rust_v2/src/solver/mutate.rs`, `rust_v2/src/solver/decode.rs`, `rust_v2/src/solver/eval_init.rs`, `rust_v2/src/solver/state.rs`): chạy nhiều đảo SA song song khởi tạo từ warm tours và regret-2, giải mã tuyến kèm Pareto đường đi và gặp tiếp nhiên liệu; hỗ trợ dừng sớm `EarlyStopPolicy` (`Tier1` / `Tier2Wave1` / `Tier2Wave2`) ở chế độ live/competitive.
3. **Cứu thương hiệu và ghép cột:** nếu Wave 1 chưa đạt trần `active_chain_ceiling`, kích hoạt bộ đóng gói Held-Karp bitmask-TSP VRP (`rust_v2/src/hk_vrp.rs` cùng `rust_v2/src/hk_vrp/tsp.rs`, `rust_v2/src/hk_vrp/partition.rs`, `rust_v2/src/hk_vrp/vnd.rs`, `rust_v2/src/hk_vrp/decode.rs`), sinh cột tuyến bằng tìm kiếm chùm Chokudai có trọng số khan hiếm (`rust_v2/src/beam.rs`), chạy Wave 2 SA (cứu thương hiệu qua `rescue_priority_mask` hoặc khai thác tinh chỉnh), bơm thêm cột cho các thương hiệu thiếu (`rust_v2/src/beam/uncovered_seed.rs`), nhận cột và điểm oracle từ máy 2 rồi ghép tổ hợp tối ưu bằng `ExactSetPackingStitcher` (`rust_v2/src/pool.rs`, `rust_v2/src/pool/stitcher.rs`, `rust_v2/src/pool/tanker_schedule.rs`).
4. **Hậu xử lý và phân hoạch liên hợp:** qua pha polish (Mục 4), sau đó ở bài toán đơn đội chạy `solo_repair` và `apply_solo_eod_lookahead_stage` (`rust_v2/src/solver/solo_lookahead.rs`, `rust_v2/src/hk_vrp/feasibility.rs`), hoặc `apply_crowd_fast_rollout_stage` (`rust_v2/src/solver/rollout.rs`) khi không bật xem trước hai ngày đầy đủ. Nếu vẫn thiếu thương hiệu trên bản đồ `16×16` có 1 tanker (`num_spots <= 64`, `day_steps <= 96`), chạy `joint_partition::improve` (`rust_v2/src/solver/joint_partition.rs`, ý tưởng quan sát từ C013 của Akashi) tìm đồng thời phân hoạch quán và chuỗi điểm gặp tiếp xăng trong tối đa `min(7,5 % ngày, 180 ms)`.

### 3.2. Xem trước hai ngày đầy đủ và đánh đổi bền vững

- **Ngân sách và danh sách rút gọn** (`NextDaySelection::pick_two_day_full` trong `rust_v2/src/solver/two_day.rs`, ý tưởng và trọng số 0,75 từ `plan_with_rollout` của Akashi C013): trên mọi ngày trước ngày cuối (`use_two_day_full`), dành `day_budget / 2` (trừ phần đuôi udon sau lookahead) để đánh giá tối đa `K = 4` trạng thái cuối ngày (tăng lên `6` vào đêm nhạy cảm khi có `>= 6` luồng), gồm lời giải dẫn đầu, các biến thể đỗ cuối ngày (`lookahead_terminal_variants` gọi `two_day_tanker_parking_variants` ở `rust_v2/src/polish/tanker_chase.rs` và `solo_terminal_variants_until` ở `rust_v2/src/polish/solo_terminal.rs`), kết quả khởi chạy lại SA, và tối đa 1 ứng viên hy sinh 1 thương hiệu ngày hôm nay (`one_fewer`).
- **Chế độ bền vững chống kẹt xe** (`rust_v2/src/solver/robust_eod.rs`, `rust_v2/src/solver/robust.rs`): trên đêm nhạy cảm (`is_robust_critical_eve`: ngày kế tiếp chật hẹp theo `is_tight_next_day` hoặc 2 ngày áp chót `day >= total_days - 2`, nhiều đội), xây dựng hai oracle khoảng cách đường đông (`CongestedNextDayOracle` cho `all_busy_roads` và kịch bản bi quan `inc_worse`), tổng hợp đích đỗ cuối ngày chịu kẹt (`generate_robust_eod_target_candidates`) rồi nén lại udon (`repack_locked_eod_target_candidates` trong `polish/udon_repack.rs`) trong khi vẫn giữ bản gốc trong shortlist nếu bản nén không trội chặt cho ngày mai (`preserve_repack_originals_in_shortlist`).
- **Xem trước song song 3 kịch bản** (`preview_full_scenarios_robust`, `preview_full_metrics` trong `solver/two_day.rs`): mỗi ứng viên trong shortlist chạy bộ giải đầy đủ `solve_day_matheuristic_impl` cho ngày `d+1` trên các kịch bản: (a) đường dự báo `forecast = crowd.max(calibrated)` (`solver/road_forecast.rs`), (b) đường bi quan `worse` trừ thêm `fuel_slack`, và (c) kiểm định biên bước đi `eff_ds = next_ds - step_slack` (`step_slack = 4.min(next_ds / 6)`) khi đủ thời gian.
- **Quy tắc đánh đổi bền vững** (`select_two_day_full_preview_robust_tradeoff` trong `rust_v2/src/solver/robust.rs`):
  1. Tối đa hóa theo thứ tự từ điển `4 * today_daily + 3 * forecast_daily` để rủi ro mất thương hiệu kỳ vọng luôn vượt trên udon.
  2. Chặn sụt giảm kịch bản xấu nhất (`worst_gap = ceiling - worst_daily`): nếu `forecast_daily < ceiling` thì phạt mọi `worst_gap`; nếu `forecast_daily >= ceiling` thì loại cứng mọi sụp đổ `worst_gap >= 2`.
  3. Trong tập sống sót, gom theo nhóm `(worst_daily, eff_slack_daily)`, loại nhóm bị trội Pareto trên `(worst_daily, eff_slack_daily, today_score)` và chọn phương án đạt điểm kỳ vọng lớn nhất `today_udons * udon_val - expected_risk_pen + slack_cushion` (quy đổi 1 thương hiệu ngày = 1.000 udon; rủi ro dư ở kịch bản xấu/slack định giá theo basis points chặn theo `day_udon_potential`). Xem số đo tại [docs/research-log.md](research-log.md).

## 4. Polish

**Module:** `rust_v2/src/polish.rs`, `rust_v2/src/polish/scoring.rs`, `rust_v2/src/polish/tanker_eod.rs`, `rust_v2/src/polish/tanker_chase.rs`, `rust_v2/src/polish/tail_and_roads.rs`, `rust_v2/src/polish/stage2_boost.rs`, `rust_v2/src/polish/solo_terminal.rs`, `rust_v2/src/polish/udon_beam.rs`, `rust_v2/src/polish/udon_repack.rs`, `rust_v2/src/polish/udon_lns.rs`, `rust_v2/src/solver/budget.rs`.

- **Chuỗi hậu xử lý vòng kín** (`polish_and_boost_day_with_pool_timed` trong `rust_v2/src/polish.rs`): lọc trùng tập phương án thô, chạy song song từng phương án qua quét tiếp xăng cuối ngày cho 1–2 tanker và đuổi nạp xăng (`polish/tanker_eod.rs`, `polish/tanker_chase.rs`), gom udon đuôi tuyến và gỡ tắc đường cho ngày mai (`polish/tail_and_roads.rs`), tăng cường chặng trước điểm tiếp xăng miễn phí (`stage2_free_fuel_boost_until_scored` trong `polish/stage2_boost.rs`, kèm `build_late_aligned_eod_sweep`), rồi nén tuyến gom udon bằng tìm kiếm chùm (`polish/udon_beam.rs`, `polish/udon_repack.rs`). Mọi ứng viên chỉ được nhận sau khi mô phỏng chặt (`simulate_prob_trace`) và tăng `canonical_plan_score`.
- **Mục tiêu và ngưỡng xăng thấp (`lowfuel_obj` & `lowfuel_lines`):**
  - Trong `rust_v2/src/polish/scoring.rs`, khi `fuel_limit <= 85`, đặt trần phần thưởng xăng tối thiểu cuối ngày (`capped_min_ef_line_with_flags` ≤ 80 % `fuel_limit`, phần vượt trần chỉ hưởng `120` thay vì `14_000`) và nâng trọng số udon `lowfuel_tight_udon_w` lên `72_000` (chuẩn) / `68_000` (decoder) so với `24_000` / `22_000` cũ; đồng thời `polish/tail_and_roads.rs` và `solver/decode.rs` cho phép gom thêm quán trùng thương hiệu miễn xăng cuối không tụt dưới `lowfuel_scav_floor` (hoặc có tanker cứu cuối ngày).
  - Khi đội có tanker và `fuel_limit < 85`, `compute_fuel_lines_ext` hạ trần các đường ngưỡng (`starve_fuel_line <= max(8, 30 %)`, `danger_fuel_line <= max(12, 55 %)`, `safe_fuel_line <= max(dl + 6, 75 %)`) và trần `min_ef` xuống `60 % fuel_limit` để tránh tích xăng dư làm hẹp tuyến gom udon.
- **Tận dụng thời gian gom udon (`timeuse_udon`):** mở rộng trần Stage 2 (`stage2_budget_cap_ms_ext`: nền `1.200 ms`, mở rộng tới `4.000 ms`), nâng độ rộng beam udon theo thời gian còn lại (`udon_beam_width_ext`, tối đa `2.048` ở chế độ sâu có scale) và giữ phần đuôi sau xem trước 2 ngày (`post_lookahead_udon_tail_reserve`: 6 % ngày, trong `[80; 600] ms`) để chạy `polish_post_lookahead_udon_locked_timed` khóa tập thương hiệu, vị trí/xăng cuối ngày và phân loại lưu lượng đường (`lock_eod_preserved_with_rivals`).
- **Tỷ lệ hóa theo ngân sách ngày (`time_scale`):** `time_scale_factor` (`polish.rs`) tính hệ số `(day_budget_ms / 5000).clamp(1.0, 8.0)` dùng trong `time_scale_phase_caps` (`solver/budget.rs`) để nới trần polish (tối đa `14 s` / `24 s` ngày cuối), stitch (`4 s`), beam (`6 s`) và độ rộng Chokudai beam (`192..=1024`). Ngoài ra `time_scale_udon_tail_reserve` dành một phần đuôi (tối đa 1/3 quỹ lookahead khi có xem trước 2 ngày) cho vòng LNS+SA chỉ tối ưu udon xuất phát từ lời giải dẫn đầu (`udon_lns_sa_improve` trong `rust_v2/src/polish/udon_lns.rs`), khóa tập thương hiệu và (trước ngày cuối) khóa trạng thái cuối ngày.

## 5. Udon refit

**Module:** `rust_v2/src/solver/day_plan.rs`, `rust_v2/src/solver/robust.rs`, `rust_v2/src/solver/two_day.rs`, `rust_v2/src/polish/tanker_chase.rs`.

- **Điều kiện kích hoạt** (`solver/day_plan.rs`): trên các ngày không phải ngày cuối có bật xem trước hai ngày đầy đủ (`use_two_day_full`), khi lời giải dẫn đầu đã phủ trọn mọi thương hiệu hoạt động trong ngày (`best_trace.daily_chains >= active_chain_ceiling`). Ngân sách cấp cho refit là `min(day_budget / 7, 1.800 ms, một nửa thời gian còn lại tới hạn lookahead)`.
- **Tạo ứng viên mục tiêu ngày cuối** (`terminal_udon_preview` trong `rust_v2/src/solver/robust.rs`): tạm chuyển bài toán sang chế độ ngày cuối (`prob.is_last_day = true`, tạm gỡ `akashi_terminal`) để bỏ các thưởng/phạt giữ xăng và vị trí cuối ngày, chạy `solve_day_core_with_opts` xuất phát từ lời giải dẫn đầu (`udon_focus_from_incumbent: true`, `udon_ruin_chain_ceiling = incumbent.daily_chains`, chừa `35 ms` cho mô phỏng lại), rồi chạy thêm `upgrade_tanker_sweep_and_chase_until` để hồi xăng cuối ngày. Chỉ nhận ứng viên vượt qua mô phỏng chặt có `udons > incumbent.udons` và giữ đủ mặt nạ thương hiệu ngày hiện tại.
- **Kiểm định chéo trong xem trước 2 ngày** (`solver/two_day.rs`, `solver/robust.rs`): ứng viên `"udon-refit"` được đánh giá song song trong cùng lô xem trước ngày mai với các ứng viên khác. Sau khi `select_two_day_full_preview_robust_tradeoff` chọn phương án `base`, bộ giải chỉ chuyển sang ứng viên refit khi `udon_refit_preserves_forecast(base, candidate)` thỏa cả 5 bất đẳng thức: `today_udons > base.today_udons`, đồng thời `today_daily`, `forecast_daily`, `worst_daily` và `slack_daily` đều `>= base` (xem số đo tại [docs/research-log.md](research-log.md)).

## 6. Guard và engine ngoài

**Module:** `rust_v2/src/http_client.rs`, `rust_v2/src/arena.rs`, `rust_v2/src/arena/akashi.rs`, `rust_v2/src/main.rs`.

- **Cơ chế tùy chọn:** engine ngoài (chẳng hạn bộ lập kế hoạch C013 từ `Kyopronitac/procon37-public` của Akashi, không kèm trong repo này) **mặc định tắt** và chỉ được kích hoạt khi biến môi trường `HEXUDON_LIVE_ENGINE_EXE` khác rỗng (hoặc truyền `--engine <EXE>` trong `hexudon play`). Giao tiếp qua JSON theo dòng stdin/stdout trong `rust_v2/src/arena/akashi.rs`; có thể nối worker từ xa của engine ngoài qua `PROCON_AKASHI_ENGINE_PEERS`.
- **Quy tắc bỏ qua (`skip_engine` trong `rust_v2/src/arena.rs`):** trước khi khởi chạy, HEXUDON tự chạy độc lập nếu trận đấu rơi vào bất kỳ điều kiện nào sau đây:
  - Đội nhỏ: `num_agents <= 4`.
  - Trận dài: `day_steps.len() >= 10`.
  - Ngày ngắn: mọi `day_seconds <= 35.0` (khi mảng không rỗng).
  - Ngoài ra `start_live_engine` (`rust_v2/src/http_client.rs`) cũng lùi về HEXUDON độc lập nếu `num_spots > 32`, ngân sách chọn vai `< 50 ms`, hoặc engine không chọn đúng 1 xe tiếp nhiên liệu.
- **Chia thời gian và xử lý quá hạn:** trên mỗi ngày có đúng 1 tanker, engine nhận `ENGINE_GUARD_SHARE = 0.85` khoảng `[start, soft_deadline]` (`engine_cutoff`), với thời gian yêu cầu `engine_budget_ms(left) = left - (800 ms + left / 30)` để trừ hao trễ trả kết quả và giới hạn chờ tối đa thêm 40 % lát cắt còn lại của HEXUDON (`reply_deadline`). Quá hạn lần đầu được bỏ qua (`usable_after`); mọi lỗi giao thức, lỗi mô phỏng chặt, lệch trạng thái thực thi, đổi vai bất ngờ hay ngày chưa xác nhận đều cho nghỉ engine (`engine.retire()`) cho phần còn lại của trận.
- **Bộ bảo vệ thương hiệu (brand guard):** HEXUDON chạy trong ~15 % lát cắt cuối (nhận lời giải hợp lệ của engine qua `extra_candidate`) rồi so sánh cặp `(new_match_chains, daily_chains)`: giữ lời giải của engine trừ khi HEXUDON thắng chặt về thương hiệu (`hex > engine`), đồng thời ngăn không cho bản nâng cấp tụt thương hiệu so với phương án Blitz Phase 1 đã được server chấp nhận (`guard_brand_order`).

## 7. Song song và cụm 2 máy

**Module:** `rust_v2/src/cluster.rs`, `rust_v2/src/cluster/commander.rs`, `rust_v2/src/cluster/worker.rs`, `rust_v2/src/solver/day_plan.rs`, `rust_v2/src/solver/budget.rs`, `rust_v2/src/solver/sa.rs`, `rust_v2/src/solver/two_day.rs`, `rust_v2/src/pool/stitcher.rs`, `rust_v2/src/roles/role_race.rs`.

- **Song song trên một máy:** dùng hoàn toàn `std::thread::scope`, mặc định tối đa `min(available_parallelism, 16)` luồng (`resolve_threads` trong `rust_v2/src/arena.rs`). Các pha chạy đa luồng gồm: 3 seed chiến thuật, APSP, các đảo ALNS/SA, HK-VRP, tìm kiếm chùm Chokudai, bộ ghép `ExactSetPackingStitcher`, hậu xử lý/Stage 2/udon beam, các kịch bản xem trước 2 ngày (`split_rollout_threads`), và các đợt đua vai (`role_race`).
- **Giao thức cụm 2 máy LAN** (`rust_v2/src/cluster.rs`): đóng khung nhị phân qua TCP (cổng mặc định `9737`, magic `0x4858_434C`, phiên bản `1`, header `ClusterHeader` 24 byte kèm checksum FNV-1a 32-bit, payload tối đa `4 MiB`), gồm 6 loại gói tin: `MSG_MATCH_INIT`, `MSG_DAY_BROADCAST`, `MSG_PREWARM_NEXT_DAY`, `MSG_HEARTBEAT`, `MSG_ROUTE_COLUMNS`, `MSG_ORACLE_SCORES`.
- **Commander trên máy 1** (`ClusterCommander` trong `rust_v2/src/cluster/commander.rs`, bật qua `--cluster-bind <IP:PORT>`): chạy vòng IO không chặn (`commander_io_loop`, bật `TCP_NODELAY`), lưu đệm `MSG_MATCH_INIT` để phát lại cho worker kết nối muộn. Đầu mỗi ngày, trước khi máy 1 tính APSP, phát ngay `MSG_DAY_BROADCAST` kèm 82 % thời gian còn lại, 3 kịch bản đường (`RoadScenario`) và tối đa 16 mẫu trạng thái cuối ngày (`build_endgame_archetypes` trong `solver/budget.rs`). Trước bước ghép cột, gọi `drain_day_results` gom cột tuyến và điểm oracle từ máy 2; cuối ngày phát `MSG_PREWARM_NEXT_DAY`.
- **Worker trên máy 2** (`rust_v2/src/cluster/worker.rs`, chạy qua `hexudon worker --connect <IP:PORT>`): không gọi HTTP, tự kết nối lại khi đứt mạng. Khi nhận `MSG_DAY_BROADCAST`, chia luồng khoảng 70 % chạy oracle ngày `d+1` trên các mẫu cuối ngày (`run_oracle_evaluations`, pha trộn `0,65 * p50 + 0,35 * p90`) và ~30 % phát liên tục cột tuyến (`run_beam_waves`: đợt trinh sát Blitz/Eco dưới 3 ms theo sau bởi các đợt `ChokudaiBeamEngine` mở rộng dần, gắn nhãn `SOURCE_BEAM_REMOTE_PC2`). Khi nhận `MSG_PREWARM_NEXT_DAY`, `execute_worker_prewarm_job` chuẩn bị sẵn `SolverProblem`, `DayRepresentation` và cột mẫu trong 120 ms để tái sử dụng ngay đầu ngày sau.

## 8. Live client

**Module:** `rust_v2/src/http_client.rs`, `rust_v2/src/http_client/transport.rs`, `rust_v2/src/http_client/clients.rs`, `rust_v2/src/main.rs`.

- **Giao vận và giao thức server:** `http_client/transport.rs` dùng `TcpStream` thuần cho `http://` và tiến trình con `curl.exe` cho `https://`, đều tôn trọng hạn chót yêu cầu (`request_timeout_before_send`, `request_timeout`). `http_client/clients.rs` cung cấp hai client theo trait `MatchServerApi`: `JpServerClient` (`/setting`, `/agent`, `/`, header `Procon-Token`, giãn cách tối thiểu `100 ms`, chu kỳ thăm dò `150 ms`) và `VnServerClient` (`/api/game/{config,agent-types,day,actions,result}`, đăng nhập `/manager/api/team/signin` lấy Bearer token, giãn cách tối thiểu `120 ms`, chu kỳ thăm dò `200 ms`).
- **Nộp 2 pha song song** (`run_live_match_with_cluster` trong `rust_v2/src/http_client.rs`): ở chế độ `Live`, ngay khi nhận ảnh chụp ngày hợp lệ, sinh nhanh phương án Phase 1 bằng `seed_day_fast(Blitz)` (< 5 ms, mô phỏng chặt, lỗi thì rơi về `make_emergency_wait_plan`) và nộp ngay trên luồng chính trong lúc bộ giải chính (cùng engine ngoài nếu bật) chạy song song trên luồng worker. Chỉ nộp bản nâng cấp khi hợp lệ, vượt điểm nền (hoặc qua điều kiện rollout/engine) và trước `hard_deadline`. Ở chế độ `Practice`/`Competitive`, tối ưu trước rồi mới nộp kèm chuỗi dự phòng.
- **Hạn chót và biên an toàn (`margin`):** `--margin` mặc định `3,0 s` (`rust_v2/src/main.rs`). Ở chế độ `Live`, thời điểm đóng ngày `open` lấy `min(endsAt của server, first_seen + day_seconds)` (nếu thiếu đồng hồ server hợp lệ chỉ cho nộp nhanh trong `<= 0,5 s`); đặt `hard_guard = (margin * 0.5).clamp(0.05, 1.0)`, `hard_deadline = open - hard_guard` và `soft_deadline = open - margin` (cách `hard_deadline` ít nhất `50 ms`). Cửa sổ chọn vai tính từ `startsAt`, chừa `post_reserve_ms = max(pacing + 1350 ms, 32 % cửa sổ)` và giới hạn `max_online_alloc_ms` (`1.650 ms` nếu cửa sổ `>= 4 s`, ngược lại `850 ms`).
- **Sàn chu kỳ thăm dò (`poll floor`):** `day_poll_delay` hẹn lần đọc sát ranh giới ngày sau `open + 5 ms`, sau đó `day_poll_floor` kẹp mọi khoảng ngủ thăm dò ngày không thấp hơn `HEXUDON_DAY_POLL_MIN_MS` (mặc định `220 ms`, chỉnh qua `--poll-min-ms`) để tránh vượt giới hạn đọc (~5 lần/giây) gây HTTP 429. Nếu ảnh chụp ngày chưa đủ dữ liệu, client thử đọc lại ngắn đến trước `hard_deadline - reserve` (`150..500 ms`) rồi mới rơi về chờ toàn ngày.
- **Thử lại an toàn (retries):**
  - `submit_with_retry` lặp với exponential backoff (`200 ms → 2.000 ms` đến trước `hard_deadline`) **chỉ** khi `ApiError::is_safe_to_retry_same_payload()` đúng (`BeforeSend` hoặc HTTP `429`/`502`/`503`/`504`).
  - Lỗi từ chối phương án `PlanRejected` (4xx ngoài 408/429, `revision < 0`, hoặc `valid`/`accepted`/`ok == false`) không thử lại payload cũ (ở Phase 1 sẽ thử nộp phương án chờ khẩn cấp).
  - Lỗi vận chuyển mơ hồ sau khi đã gửi byte không tự gửi lại mù và đặt `uncertain_submission = true` (bỏ qua cập nhật lịch sử điểm/giao thông nội bộ và cho nghỉ engine ngoài).
  - `submit_kinds_with_retry` thử lại lỗi tạm thời với backoff `150 ms → 2.000 ms` (timeout mỗi lần `1,5 s`); thăm dò `config` và `day` thử lại lỗi tạm thời (`200 ms → 2.000 ms`) tối đa 10 lần liên tiếp.

## Tham số môi trường

13 cờ thuật toán trước đây đã thành hành vi mặc định (xem [docs/research-log.md](research-log.md)). Bảng dưới đây liệt kê toàn bộ biến `HEXUDON_*` còn lại trong `rust_v2/src` (cờ boolean dạng `=1` mặc định đều tắt nếu không ghi khác):

| Biến môi trường | Mặc định | Tác dụng và nơi đọc (`rust_v2/src/...`) |
|---|---|---|
| `HEXUDON_URL` | Không đặt (bắt buộc với VN) | URL máy chủ VN nếu không truyền `--url` hoặc `url=` trong tệp tài khoản (`main.rs`). |
| `HEXUDON_TOKEN` | Không đặt | Token xác thực JP/VN nếu không truyền `--token` (`main.rs`). |
| `HEXUDON_USER` | Không đặt | Tên đăng nhập tài khoản VN khi không dùng token (`main.rs`). |
| `HEXUDON_PASS` | Không đặt | Mật khẩu tài khoản VN khi không dùng token (`main.rs`). |
| `HEXUDON_LIVE_ENGINE_EXE` | Không đặt (tắt) | Đường dẫn engine ngoài cho `play`; tương đương `--engine` (`http_client.rs`, `main.rs`). |
| `HEXUDON_ENGINE_SELECT_MS` | `9000` (ms) | Hạ trần ngân sách chọn vai (ms, `>= 50`) của engine ngoài; tương đương `--engine-select-ms` (`http_client.rs`, `main.rs`). |
| `HEXUDON_DAY_POLL_MIN_MS` | `220` (ms) | Sàn khoảng ngủ thăm dò ngày mới (ms); tương đương `--poll-min-ms` (`http_client.rs`, `main.rs`). |
| `HEXUDON_SERVE_SELECT_SEC` | `0` (không đặt) | Đặt `startsAt` sau hiện tại bao nhiêu giây để tạo cửa sổ chọn vai trong `hexudon serve` (`server.rs`). |
| `HEXUDON_MOCK_MAPS` | `official/vn/maps/mock_contest_maps.json` | Tệp JSON bản đồ thay thế cho `bench-mock` (`arena/bench.rs`). |
| `HEXUDON_ROLES_<P\|T...>` | Không đặt | Đặt `=1` để ép vector vai đội 0 trong `arena`, ví dụ `HEXUDON_ROLES_PPTP=1` (`arena.rs`). |
| `HEXUDON_ROLE_SEARCH` | Tắt | Đặt `=1` để chạy thử đấu trường `0,5 s`/ngày tìm vai đội 0 trong `arena` (`arena.rs`). |
| `HEXUDON_BENCH_LIVE_ES` | Tắt | Đặt `=1` bật dừng sớm chế độ Live/Competitive trong `arena` và `solve-state` (`arena.rs`, `arena/checkpoint.rs`). |
| `HEXUDON_SOLVE_STATE_LIVE_ES` | Tắt | Đặt `=1` bật dừng sớm chế độ Live/Competitive riêng cho `solve-state` (`arena/checkpoint.rs`). |
| `HEXUDON_ARENA_AKASHI` | Tắt | Đặt `=1` cho đội 1 trong `arena` dùng engine đối thủ ngoài đơn luồng (`arena/akashi.rs`). |
| `HEXUDON_ARENA_AKASHI_MT` | Tắt | Đặt `=1` cho đội 1 trong `arena` dùng engine đối thủ ngoài 16 luồng (`arena/akashi.rs`). |
| `HEXUDON_ARENA_AKASHI_EXE` | `akashi-c013.exe` / `akashi-solver.exe` | Đường dẫn binary engine đối thủ ngoài cho `arena` (`arena/akashi.rs`). |
| `HEXUDON_ARENA_AKASHI_SHADOW` | Tắt | Đặt `=1` chạy thêm tiến trình shadow giải cùng trạng thái đội 0 trong `arena` (`arena.rs`). |
| `HEXUDON_ARENA_SHADOW_DUMP` | Tắt | Đặt `=1` in chi tiết vết và điểm khi shadow thắng thương hiệu đội 0 (`arena.rs`). |
| `HEXUDON_ARENA_SHADOW_SEED` | Tắt | Đặt `=1` thử nạp phương án shadow thắng vào `extra_candidate` của đội 0 (`arena.rs`). |
| `HEXUDON_ARENA_STATE_DUMP` | Không đặt | Thư mục lưu ảnh chụp trạng thái ngày dạng JSON khi shadow thắng (`arena.rs`). |
| `HEXUDON_ARENA_STATE_DUMP_LOSSES` | Tắt | Đặt `=1` lưu thêm trạng thái khi đội 1 thắng thương hiệu đội 0 (`arena.rs`). |
| `HEXUDON_ARENA_STATE_DUMP_ALL` | Tắt | Đặt `=1` lưu trạng thái đầu ngày cho mọi ngày trong `arena` (`arena.rs`). |
| `HEXUDON_PHASE_TRACE` | Tắt | Đặt `=1` in thời gian từng pha giải ngày, `crowd_rollout`, `udon-refit` và EOD 2 tanker (`solver/day_plan.rs`, `solver/rollout.rs`, `polish/tanker_eod.rs`). |
| `HEXUDON_TIME_TRACE` | Tắt | Đặt `=1` in tóm tắt `[time-trace]` mốc cải thiện điểm theo từng pha (`solver/budget.rs`). |
| `HEXUDON_ROLE_TRACE` | Tắt | Đặt `=1` in điểm từng ứng viên vai `[role-cand]` trong bộ chọn vai nền (`roles.rs`). |
| `HEXUDON_HK_TRACE` | Tắt | Đặt bất kỳ giá trị nào để bật log chẩn đoán trong `hk_vrp.rs`. |
| `HEXUDON_ARENA_TIMING` | Tắt | Đặt `=1` in `[arena-timing]` thời gian chọn vai và từng ngày trong `arena` (`arena.rs`). |
| `HEXUDON_ARENA_TICK_DUMP` | Tắt | Đặt `=1` in tọa độ và nhiên liệu từng tick của đội trong `arena` (`arena.rs`). |
| `HEXUDON_STEP_PROBE` | Tắt | Đặt `=1` in `[step-probe]` số bước đi/dừng và đứng trên đường đông/tắc (`arena.rs`). |
| `HEXUDON_NEXT_DAY_PROBE` | Tắt | Đặt `=1` thử giải ngày kế tiếp từ tối đa 4 phương án hòa thương hiệu (`arena.rs`, `solver/day_plan.rs`, `solver/rollout.rs`). |
| `HEXUDON_DAY_ORACLE` | Tắt | Đặt `=1` giải lại ngày với 12 hạt giống bổ sung trên cùng trạng thái trong `arena` (`arena.rs`). |
| `HEXUDON_LAST_DAY_PROBE` | Tắt | Đặt `=1` giải lại ngày như ngày cuối rồi thử ngày kế tiếp (`arena.rs`). |
| `HEXUDON_CONGESTION_PROBE` | Tắt | Đặt `=1` giải lại ngày `d >= 2` trên đường trống và đường bỏ lưu lượng tự thân (`arena.rs`). |
