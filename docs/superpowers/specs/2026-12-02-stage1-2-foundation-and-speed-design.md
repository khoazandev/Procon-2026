# HEXUDON — Thiết Kế Nâng Cấp Toàn Diện Giai Đoạn 1 + 2: Vá Đứt Mạch Dữ Liệu (1-PC / 2-PC) & Tăng Tốc Động Cơ Thực Thi

Ngày 02/12/2026. Tài liệu đặc tả thiết kế này cụ thể hóa **Phương án A** đã được thống nhất cho **Giai đoạn 1 + 2** trong lộ trình nâng cấp toàn diện dự án HEXUDON (`Procon-2026`), đặt tại [`rust_v2/`](../../../rust_v2/Cargo.toml). Mọi quy tắc thi đấu, chấm điểm và giao thức chuẩn vẫn tuân thủ tuyệt đối tài liệu chính thức trong [`official/`](../../../official/README.md).

---

## 1. Bối Cảnh, Phạm Vi & Lộ Trình 4 Giai Đoạn Toàn Dự Án

### 1.1. Mốc nền hiện tại (Baseline Snapshot)
- **Commit gốc:** `3e21494` (`feat(hexudon): consolidate verified research baseline`), kèm bộ thay đổi chưa commit trên working tree (`14` file đã sửa `+547/-209` và `udon_hunt`, snapshot lưu tại [`.bench/20261202-udon-hunt/base.patch`](../../../.bench/20261202-udon-hunt/base.patch)) gồm các bản vá **`solver-budget`** + **`akashi-audit`**:
  - `CandidateState::len` mở từ `u8` lên `u16` hỗ trợ đủ `MAX_SPOTS = 256` ([`solver.rs`](../../../rust_v2/src/solver.rs#L1180-L1184));
  - Bắt buộc tôn trọng deadline và số luồng qua `DayRepresentation::build_until`, `ChokudaiBeamEngine::search_patrol_columns_bounded`, và `ExactSetPackingStitcher::stitch_best_bounded`;
  - Phân biệt chính xác cửa sổ nạp xăng bằng `PatrolColumn::identity_hash()`, khử trùng lặp ứng viên trước `simulate_day_trace`, và kiểm tra tính hợp lệ của `refuel_suffix_fuel` trong [`hk_vrp.rs`](../../../rust_v2/src/hk_vrp.rs).
- **Trạng thái kiểm định mốc nền:** Bộ test Rust đạt `154` bài (`148` lib + `5` bin + `1` `hexudon-check`). **Bước mở đầu khi triển khai** (ở giai đoạn implementation plan) là ghi lại hash mốc nền và chạy xác nhận `cargo test` trên working tree hiện tại trước khi áp dụng từng thay đổi.
- **Hiện trạng hiệu năng & điểm số:**
  - **VN Solo (`Q1..Q5`):** Đạt `160 / 1.595 / 2.121` (`99,69%` trần `1.600` chain-days); `Q2..Q5` chạm `320/320` chain nhưng thua Top-1 `-7..-17` phần `udon`; riêng `Q1` đạt `315..317/320`.
  - **VN Multi-Team (`Q01..Q06, Q11, Q18`):** Đạt `100%` trần `1.324/1.324` chain-days từ `0,3s`; thắng thua quyết định ở `udons` (thắng Akashi `C013` `+36u` trên `Q06`, thua `-35u` trên `Q18`) và `cumulative_response_time`.
  - **JP Official (`18 maps`):** Đạt `1.259/1.407` (`89,09%`), đứng `#1` trên `7/14` map chính thức, nhưng trên `final_m1` đạt `148..150/175` (kém Tokyo `159` và Akashi `156`), trong đó tăng gấp 6 lần thời gian (`12s × 8T`) chỉ nhích `+1` chain.
  - **Nút thắt tốc độ:** ~`77%` CPU Wave 1 dồn vào `decode_and_score` (`~51%`) + `simulate_internal_fast` (`~26%`); khởi tạo lạnh OpenCL Ngày 1 tốn `~147,6 ms`; cấp phát `FlatPlan` `65 KB` và spawn/join `std::thread::scope` `12–20` lần/ngày gây nghẽn bộ nhớ L1/L2 và khóa Windows Heap.

### 1.2. Vị trí Spec này trong Lộ trình 4 Giai đoạn
1. **Giai đoạn 1 (Trong Spec này):** Vá **5 lỗi đứt mạch dữ liệu & bất biến** trên cả chế độ chạy đơn máy `1-PC` (Ryzen 7 `8C/16T` + `RTX 4060`) và cụm `2-PC LAN` (`PC 1 Commander + PC 2 Worker` qua `HXCL`).
2. **Giai đoạn 2 (Trong Spec này):** Nâng cấp toàn diện **tốc độ động cơ thực thi (mục tiêu `1,8x – 2,5x` `iters/sec`, giảm cold-start Ngày 1 `< 150 ms`)** bằng cận trên lõm chặt an toàn Auto-Refuel cho `screen_ub`, thu gọn `FlatPlan` vừa L1d cache + `SimTraceScratch`, `rayon` persistent thread pool + `thread_local!` workspaces + feature `mimalloc`, cùng quy trình build `-Pgo` và `-Portable` cho 2-PC.
3. **Giai đoạn 3 (Spec kế tiếp, sau khi Giai đoạn 1+2 qua cổng A/B):** Giải quyết khoảng trống giải Nhật (`final_m1`, `semi_m2`, `r1_m5`) — phạt `excess_starved` cuối Ngày 3 trong `roles.rs`, đồng bộ Patrol + hẹn Tanker sớm/giữa ngày gắn với đánh giá 2 ngày, và bật/tinh chỉnh phối hợp 2 xe bồn `plan_tanker_request_order`.
4. **Giai đoạn 4 (Spec cuối):** Toán tử chèn điểm ăn thêm `udons` giữa tuyến khi hòa `100%` chain (`Q18`, `Q2/Q3/Q5`), ghép đồng thời 2 đuôi kết thúc ngày trên 2 Patrol (`Q1` `320/320`), và mở rộng Multi-Scenario Causal Crowd Lookahead (`K = 4..8` song song với `TrafficTracker` nhân quả) + tối ưu ngưỡng `EarlyStop` hạ `response_time`.

### 1.3. Các giới hạn bắt buộc (Anti-Goals — Vết xe đổ cấm lặp lại)
- **Không trừ `spot_stock` xuyên ngày** trong lookahead (kho hàng được nạp đầy lại `cfg.spot_stock` đầu mỗi ngày theo luật chính thức).
- **Không bật cắt tỉa `screen_ub` chưa chứng minh cận trên chặt** trước `passive co-location refuel`.
- **Không làm phình kích thước `SolverProblem`** hoặc phá vỡ căn chỉnh `size_of::<EvalCacheSlot>() == 64` trong [`hk_vrp.rs`](../../../rust_v2/src/hk_vrp.rs#L21-L28).
- **Không kéo dài vô điều kiện đuôi SA** kiểu `udon-ceiling` (đốt `+800 ms/ngày`, `0` điểm ròng) và không làm xáo trộn bất biến `mid_refuel` đã vá.
- **Không để mất tính tách biệt A/B:** Giai đoạn 1 (độ đúng đắn logic) và Giai đoạn 2 (tốc độ động cơ) được kiểm chứng qua hai cổng đo tách biệt trước khi hợp nhất cuối cùng.

---

## 2. Kiến Trúc Giai Đoạn 1 — Vá 5 Lỗi Đứt Mạch Dữ Liệu (1-PC & 2-PC Cluster)

### 2.1. Đồng bộ mẫu số lưu lượng đường đa đội (`prev_road_stays`)
- **Hiện trạng lỗi:**
  - Tại [`http_client.rs`](../../../rust_v2/src/http_client.rs#L1879-L1884) và [`arena.rs`](../../../rust_v2/src/arena.rs#L488-L493), cuối mỗi ngày `prev_road_stays[c]` chỉ ghi nhận `exec_trace.stays[c]` (lượt đứng đường của **riêng 1 đội mình**).
  - Trong khi đó, [`solver.rs`](../../../rust_v2/src/solver.rs#L5508-L5515), `score_canonical_inner` tại [`polish.rs`](../../../rust_v2/src/polish.rs#L220-L233) và `decongest_roads_for_tomorrow` tại [`polish.rs`](../../../rust_v2/src/polish.rs#L3799-L3806) tính lưu lượng sau khi đi thêm lượt của đội mình bằng:
    $$\text{flow\_after}(c) = \frac{\text{prev\_c} + \text{cnt}}{\text{eff\_players}}, \quad \text{eff\_players} = \max(1, \text{players})$$
  - Trên phòng 10–20 đội, tử số bị thiếu mất `9..19` đội đối thủ, dẫn tới `prev_c` hụt ~`10x–20x` và làm SA, hàm điểm chuẩn lẫn bộ giải tỏa đường gần như mù hoàn toàn trước ngưỡng `busy_th` / `jam_th` sang ngày kế tiếp.
- **Thiết kế sửa:**
  - Trong `CrowdStateHistory` (`repr.rs`), lưu thêm trường `last_completed_rival_stays: [f32; MAX_CELLS]` được chụp từ `prev_expected_rival_stays` **trước khi** `CrowdStateHistory::update` ghi đè ước lượng mới cho ngày hiện tại, bảo đảm ngày `d` đọc đúng ước lượng của ngày `d - 1` không bị lệch pha.
  - Định nghĩa hàm dùng chung `build_effective_prev_road_stays(cfg: &MatchConfig, own_prev: Option<&[i32]>, crowd_hist: Option<&CrowdStateHistory>, rival_traces_stays: Option<&[i32]>) -> Option<Vec<i32>>`:
    - Nếu `cfg.players <= 1`: giữ nguyên `own_prev` (chỉ có 1 đội).
    - Nếu `cfg.players > 1` trong arena offline biết chính xác tổng `stays` của các đội đối thủ (`rival_traces_stays`), cộng trực tiếp `own_prev[c] + rival_traces_stays[c]`.
    - Ở trận online (`rival_traces_stays == None`) khi `cfg.players > 1`, kết hợp lượt đứng của đội mình với ước lượng đối thủ từ `last_completed_rival_stays[c]` quy đổi theo tỉ lệ `cfg.players / m_eff` để khớp chính xác mẫu số `eff_players = cfg.players as f64` trong `solver.rs` và `polish.rs`:
      $$\text{prev\_total}[c] = \text{own\_prev}[c] + \text{round}\!\left(\text{last\_completed\_rival\_stays}[c] \times \frac{\text{cfg.players}}{\max(1.0, \text{prev\_m\_eff})}\right)$$
  - Truyền mảng `effective_prev_road_stays` đã cộng đủ tổng phòng này vào `SolverProblem` (`solver.rs`) và `score_config_plan` (`http_client.rs`, `arena.rs`). Ngược lại, `DayRepresentation::build_until` ([`repr.rs`](../../../rust_v2/src/repr.rs#L839-L860)) **bắt buộc nhận `own_prev_stays` (chỉ của đội mình)** để không cộng trùng `expected_rival_stays` hai lần.

### 2.2. Đảo luồng dữ liệu `CrowdFlowField -> gpu_mc -> MacroParetoGraph` & Warmup `OpenCL`
- **Hiện trạng lỗi:**
  - Tại [`solver.rs`](../../../rust_v2/src/solver.rs#L9018-L9049), `DayRepresentation::build_until` dựng xong toàn bộ 3 tầng (`CrowdFlowField`, `IslandBridgePotential`, và `MacroParetoGraph` với `p_jam_s0 = crowd.scenarios[0].p_jam_pct`) **rồi mới** gọi `gpu_mc::run_crowd_monte_carlo` và `repr.crowd.apply_mc_summary(cfg, &mc)`. Do đó `MacroParetoGraph` và `ChokudaiBeamEngine` hoàn toàn không nhìn thấy bản đồ rủi ro tắc đường thực từ RTX 4060 / AVX2.
  - Ngoài ra, `run_crowd_monte_carlo` ở Ngày 1 phải khởi tạo ngữ cảnh & biên dịch OpenCL kernel lạnh, tiêu tốn `~147,6 ms` ngay giữa thời gian giải Ngày 1.
- **Thiết kế sửa:**
  - **Tách `DayRepresentation` thành 2 pha rõ ràng trong [`repr.rs`](../../../rust_v2/src/repr.rs#L778-L962):**
    1. `CrowdFlowField::build(...)`: tính `m_active`, `m_eff`, `expected_rival_stays`, `p_busy_next`, `p_jam_next`, và các kịch bản ban đầu.
    2. Tại [`solver.rs`](../../../rust_v2/src/solver.rs#L9018+), nếu `opts.enable_gpu_mc && cfg.players >= 6 && remaining_ms() >= 80.0`, gọi `gpu_mc::run_crowd_monte_carlo` **ngay sau bước 1** và gọi `crowd.apply_mc_summary(cfg, &mc)` trước khi dựng đồ thị.
    3. Gọi `DayRepresentation::build_graph_until(&cfg, &road_state, spot_stocks, agent_cells, current_day_1idx, crowd, threads, Some(search_deadline))` để dựng `IslandBridgePotential` và `MacroParetoGraph` trên `crowd.scenarios` và `crowd.p_jam_next` **đã tích hợp kết quả GPU/AVX2**.
  - **Cải thiện hệ số truyền rủi ro vào APSP (`solver.rs:9051-9060`):** Giữ quy tắc không tẩy chay đường `SMOOTH` (`1s/2f`), nhưng nâng trần đóng góp vào `prob.road_pen[c]` từ `(marginal_road_risk[c] / 120).min(900)` lên mức có thể phân biệt được sau phép chia `/ 4` trong `sssp_edge_weights` ([`grid.rs`](../../../rust_v2/src/grid.rs#L237)), ví dụ `(marginal_road_risk[c] / 25).min(4_000)` để vẫn nhỏ hơn một bước thừa `10_000` nhưng đủ định hướng né đường sắp tắc khi bằng số bước.
  - **Warmup `OpenCL` từ Phase-0 (`gpu_mc.rs`, `roles.rs`, `http_client.rs`):** Thêm `pub fn warmup_opencl()` gọi `get_opencl_runner()` một lần ở đầu trận trên luồng nền song song với `allocate_fleet_roles_online` (khi `cfg.players >= 6`) hoặc ngay sau `submit_kinds` trong lúc chờ Ngày 1 mở. Nếu thiết bị không có GPU hoặc biên dịch kernel lỗi, chốt cờ `OPENCL_DISABLED: AtomicBool` sang nhánh `AVX2` vĩnh viễn để Ngày 1 không thử lại và mất `0 ms` cold-start.

### 2.3. Sửa cắt tỉa nhãn không bị trội (Pop-Time Dominance) trong `MacroParetoGraph`
- **Hiện trạng lỗi:**
  - Trong `MacroParetoGraph::build_until` ([`repr.rs`](../../../rust_v2/src/repr.rs#L1271-L1415)), vòng lặp duyệt từng `cur_step` tăng dần (`0..cur_limit`). Khi mở rộng ô `c -> nid`, `step_delta = grid.step_cost[c]` nhảy `{1, 2, 3, 4}` bước.
  - Tại dòng `1305` và `1319-1320`, thuật toán ghi `ws.min_fuel[nid] = cand_fuel` ngay lúc **push vào hàng đợi**. Nếu ở `cur_step = 10` có nhãn từ ô núi (`step_delta = 3`) đẩy tới `nid` ở `(steps = 13, fuel = 5)`, nó hạ `min_fuel[nid] = 5`. Đến `cur_step = 11`, nhãn đi đường bằng (`step_delta = 1`) tới `nid` ở `(steps = 12, fuel = 6)` sẽ bị dòng `1305` (`if cand_fuel > ws.min_fuel[nid] { continue; }`) **loại bỏ oan**, dù `12 < 13` (nhanh hơn 1 bước, hoàn toàn không bị trội Pareto!).
- **Thiết kế sửa:**
  - Đổi ý nghĩa mảng `ws.min_fuel[nid]` trong `ParetoSearchWorkspace` thành `ws.settled_min_fuel[nid]`: khởi tạo bằng `u16::MAX` và **chỉ cập nhật khi một nhãn được lấy ra (`pop`) khỏi `ws.bucket_head[cur_step]`**! Vì `cur_step` duyệt tăng đơn điệu chặt từ `0` đến `max_search_steps` và mọi bước đi trên lưới đều có `grid.step_cost[c] >= 1`, mọi nhãn đã pop chắc chắn thỏa mãn `popped_steps <= cur_step < cand_steps`. Do đó điều kiện `cand_fuel >= ws.settled_min_fuel[nid]` là điều kiện bị trội chặt 100% đúng toán học (`popped_steps < cand_steps` và `popped_fuel <= cand_fuel`).
  - Tại thời điểm **push** nhãn mới `(cand_steps, cand_fuel, cand_jam, cand_stays)` tới `nid`:
    1. Nếu `cand_fuel >= ws.settled_min_fuel[nid]`: loại ngay (đã có đường ít bước hơn mà tốn ít hoặc bằng xăng hơn được pop trước).
    2. Duyệt `i in 0..ws.cell_label_cnt[nid]` các nhãn đang lưu tại `nid`:
       - Nếu tồn tại nhãn chưa bị xóa có `(exist.steps <= cand_steps && exist.fuel <= cand_fuel)` (và nếu bằng cả `(steps, fuel)` thì `(exist.jam_exposure, exist.road_stays) <= (cand_jam, cand_stays)`): nhãn mới bị trội $\rightarrow$ bỏ qua.
       - Ngược lại, nếu nhãn mới **thống trị ngược** nhãn cũ `exist` chưa pop (`cand_steps <= exist.steps && cand_fuel <= exist.fuel` và không kém về tie-break khi bằng nhau): đánh dấu `arena[exist_idx].pruned = true` và thay thế vị trí trong `ws.cell_labels[nid]` (dồn phần tử gọn nếu có >= 2 nhãn bị thống trị ngược).
    3. Giữ thứ tự nhãn theo `steps` tăng dần / `fuel` giảm dần không bị trội với tối đa `MAX_PARETO_K = 6` nhãn tại mỗi ô.

### 2.4. Quỹ thời gian `lookahead_reserve_ms` & Khóa bảo vệ `rollout_selected` cho Multi-Team
- **Hiện trạng lỗi:**
  - Tại [`solver.rs`](../../../rust_v2/src/solver.rs#L9158-L9169), khi `prob.players > 1`, `lookahead_reserve_ms` bị đặt cứng bằng `0.0`. Do đó `rem_polish_ms` ở dòng `9821` ăn sát tới `search_deadline - 4ms`, khiến `select_crowd_fast_rollout` ở dòng `11254` thường xuyên thấy `Instant::now() >= deadline` và thoát trắng ngay lập tức.
  - Ngoài ra, tại [`http_client.rs`](../../../rust_v2/src/http_client.rs#L1749-L1753), Phase-2 chỉ thắng Phase-1 nếu `p2_score > base_score` thuần túy theo điểm hôm nay, có thể bỏ qua phương án đã được rollout đa ngày chọn vì lợi thế thế cờ ngày mai khi bằng điểm hôm nay (tương tự lỗi đã ghi nhận ở `arena.rs:228-235` cho `players == 1`).
- **Thiết kế sửa:**
  - Tại [`solver.rs`](../../../rust_v2/src/solver.rs#L9161-L9169): khi `prob.players > 1 && !prob.is_last_day && time_budget_ms >= 300.0 && !experiment_enabled("HEXUDON_DISABLE_CROWD_ROLLOUT")`, cấp quỹ dự trữ:
    ```rust
    lookahead_reserve_ms = (time_budget_ms * 0.08).clamp(15.0, 180.0);
    ```
    Đồng thời trong [`polish.rs`](../../../rust_v2/src/polish.rs#L5028+) bảo đảm không vượt quá `rem_polish_ms`, để dành trọn `lookahead_reserve_ms` cho `apply_crowd_fast_rollout_stage`.
  - Bổ sung trường `pub rollout_selected: bool` vào `DaySolveSummary` ([`solver.rs`](../../../rust_v2/src/solver.rs#L8670-L8677)): đặt `true` khi `apply_crowd_fast_rollout_stage` (hoặc Solo Lookahead) chọn một ứng viên thay thế ứng viên điểm ngày cao nhất vì lợi thế ngày tiếp theo.
  - Tại [`http_client.rs`](../../../rust_v2/src/http_client.rs#L1749-L1753) (và tương ứng trong [`arena.rs`](../../../rust_v2/src/arena.rs#L228-L238)): cho phép nộp bản nâng cấp Phase-2 khi:
    - `p2_score > base_score`, **HOẶC**
    - `summary.rollout_selected && (p2_new_chains, p2_daily_chains, p2_udons) >= (p1_new_chains, p1_daily_chains, p1_udons)` (không bao giờ đánh rơi chain hoặc udon đã chắc chắn của Phase-1 trong cùng ngày).

### 2.5. Nâng cấp Giao thức `HXCL v2` (`CLUSTER_VERSION = 2`) cho Cụm 2-PC
- **Hiện trạng lỗi:**
  - Trong [`cluster.rs`](../../../rust_v2/src/cluster.rs#L24, L55-L60, L1947-L1964), `EndgameArchetype` chỉ mang 3 trường `(archetype_id, end_cell, end_fuel)` của **1 xe**. Bên `PC 2 Worker`, hàm `run_oracle_evaluations` chỉ thay đổi vị trí/xăng của duy nhất `first_patrol` và giữ tất cả các xe khác ở vị trí đầu ngày *hôm nay* (`day_msg.agent_cells`), khiến kịch bản mô phỏng Ngày `d+1` trên `PC 2` sai cấu hình thực tế của đội xe.
- **Thiết kế sửa:**
  - **Tăng phiên bản giao thức:** `pub const CLUSTER_VERSION: u16 = 2;` ([`cluster.rs`](../../../rust_v2/src/cluster.rs#L24)). Mọi gói lệch version sẽ bị `decode_header` trả lỗi rõ ràng ngay từ 24 byte đầu.
  - **Mở rộng `EndgameArchetype` & `DayBroadcast` codec:**
    - `DayBroadcast` truyền thêm `base_eod_cells: [u16; MAX_AGENTS]`, `base_eod_fuels: [i16; MAX_AGENTS]` và `base_eod_chains: BitMask256` lấy từ kế hoạch nền `seed_blitz` (hoặc nghiệm sơ bộ) của `PC 1`, để mọi xe khác trong đội không còn đứng nguyên ở vị trí đầu ngày hôm nay.
    - Mở rộng `EndgameArchetype` hỗ trợ 2 chế độ:
      ```rust
      pub struct EndgameArchetype {
          pub archetype_id: u16,
          pub mode: u8, // 0 = SinglePatrolProbe (trên nền base_eod_*), 1 = FullFleetSnapshot
          pub target_agent: u8,
          pub end_cell: u16,
          pub end_fuel: i16,
          pub fleet_cells: [u16; MAX_AGENTS],
          pub fleet_fuels: [i16; MAX_AGENTS],
          pub eod_chains: BitMask256,
      }
      ```
      *(Để gọn payload TCP trên mạng `HXCL`, khi `mode == 0` codec chỉ tuần tự hóa phần header rút gọn `archetype_id, mode, target_agent, end_cell, end_fuel` = 8 bytes; khi `mode == 1` mới tuần tự hóa đủ `fleet_cells[..na]`, `fleet_fuels[..na]` và `eod_chains.w[0..4]` = ~68 bytes/archetype).*
    - Bên `PC 2` trong `run_oracle_evaluations`: nếu `mode == 0`, khởi tạo `eval_cells/eval_fuels` từ `base_eod_*` rồi ghi đè xe `target_agent`; nếu `mode == 1`, áp dụng nguyên bộ `fleet_cells`, `fleet_fuels` và `eod_chains` làm đầu vào `eval_oracle_scenario`.
  - **Cô lập lỗi cụm 2-PC:** Nếu kết nối TCP tới `PC 2` bị mất giữa trận, quá timeout gửi, hoặc lệch `CLUSTER_VERSION`, `ClusterCommander` đánh dấu worker ngắt phiên không chặn (`< 1 ms`) để `PC 1` tự giải độc lập trên 1 máy mà không trễ nhịp HTTP.

---

## 3. Kiến Trúc Giai Đoạn 2 — Tăng Tốc Động Cơ Thực Thi `2x – 3x`

### 3.1. Cận trên Lõm Chặt & An toàn Auto-Refuel cho `screen_ub` (`solver.rs`)
- **Phân tích nguyên nhân mất tác dụng lọc cũ (`solver.rs:5317-5340`):**
  - Hàm chấm điểm thực tế cho mỗi Patrol ở [`solver.rs`](../../../rust_v2/src/solver.rs#L5490-L5499) là hàm **bậc thang lõm** $F(f)$ theo 4 đoạn `[0, stl) -> 55_000`, `[stl, dl) -> 15_500`, `[dl, sl) -> mid_f_w`, `[sl, fuel_limit] -> 120`.
  - Thế nhưng tại dòng `5331`, `screen_ub` lại tính `fuel_ub * 55_000` (nhân hệ số dốc nhất `55_000` cho cả phần bình xăng trên `stl`), gây phình ảo `+25,5M` điểm trên `final_m1` và tới `+144,6M` điểm trên `Q01`! Khi cộng thêm cửa chấp nhận `sa_floor` của Simulated Annealing, `screen_ub` hầu như không cắt được đột biến nào trước `simulate_internal_fast`.
  - Ngược lại, lý do trước đây phải tắt lọc sớm (`HEXUDON_SHADOW_REJECT`) là vì xe Patrol có thể đi ngang qua ô của Tanker ở cùng bước $t$ (**passive co-location refuel**) làm `actual_fuel > p_f[aid]`.
- **Thiết kế `screen_ub` chặt 100% an toàn toán học:**
  1. **Theo dõi mặt nạ ô của Tanker & Patrol bằng `BitMask1024` (`[u64; 16] = 128 B` trên stack trong [`grid.rs`](../../../rust_v2/src/grid.rs)):**
     - Trong bước giải mã Tanker của `decode_and_score_screened`, mỗi ô Tanker đi qua ở bất kỳ bước nào $t \ge 1$ được bật bit trên `tanker_cell_mask`.
     - Trong bước giải mã Patrol `aid`, bật bit các ô đi qua ở $t \ge 1$ trên `patrol_cell_mask`.
  2. **Cận trên nhiên liệu theo từng Patrol (`ef_ub`):**
     - Nếu `prob.num_tankers > 0` **và** `(patrol_cell_mask & tanker_cell_mask).any()`: Patrol có khả năng được nạp xăng tự động (passive co-location refuel) $\implies$ `ef_ub = prob.fuel_limit`.
     - Ngược lại (`num_tankers == 0` hoặc hai tập ô rời nhau hoàn toàn): không thể phát sinh nạp xăng ngoài dự kiến khi mô phỏng lại cùng mảng `FlatPlan` $\implies$ `ef_ub = p_f[aid].clamp(0, prob.fuel_limit)`.
  3. **Bất biến chặt khớp 1-1 với [`solver.rs:5490-5620`](../../../rust_v2/src/solver.rs#L5490-L5620):**
     - Vì `FlatPlan` đã cố định dãy hành động trước khi vào `simulate_internal_fast`, mọi biến thay đổi do nạp xăng thụ động chỉ làm **tăng** xăng cuối ngày tới `<= ef_ub` (tăng `fuel_score`, tăng `min_ef`, có thể mở khóa `park_c`/`park_new_c` khi `p_f[aid] == 0`, và giảm các khoản phạt thiếu xăng/mắc kẹt), chứ không thể chạy thêm bước di chuyển nào ngoài `FlatPlan`.
     - `fuel_score_ub = sum_{pi} eval_patrol_fuel_piecewise(ef_ub[pi], stl, dl, sl, mid_f_w)` (cộng cùng `min_ef_bonus_capped(..., min_{pi} ef_ub[pi])` nếu `prob.num_patrols > 0`).
     - `park_ub`: cho phép tối đa `(prob.num_patrols as i64) * 370_000` (hoặc tính chính xác từ các xe đỗ tại ô spot có `ef_ub >= 1`) và giữ `udon_w <= 85_000` (hoặc `100_000` ở ngày cuối), bảo đảm tuyệt đối **`screen_ub >= actual_obj`** kể cả ở các ca đối chứng như `test_sota_shadow_estimate_can_miss_an_automatic_refuel`.
     - Khi `screen_ub < reject_floor_obj`, trả về `metrics.valid = false; metrics.objective = screen_ub;` **bỏ qua toàn bộ `simulate_internal_fast` và `compute_eod_dispersion_pen`**.
  4. **Kiểm định bất biến:** Thêm `debug_assert!(screen_ub >= obj)` trong test suite + fuzz test 5.000 trạng thái có 1–2 Tanker (xác nhận `0` trường hợp `screen_ub < actual_obj`).

### 3.2. Thu gọn `FlatPlan` vừa L1d Cache & Tái sử dụng `SimTraceScratch` (`sim.rs`, `polish.rs`, `hk_vrp.rs`, `solver.rs`)
- **Thu gọn `FlatPlan` (`sim.rs:4-31`):**
  - Hiện tại `FlatPlan::default()` cấp phát cố định `2 × 8.192 × 4B = 65.536 B` trên Heap (vượt quá toàn bộ `32–48 KB` L1d cache của Ryzen 7), khiến mỗi lần tạo mới hay `.clone()` trong `solver.rs`, `polish.rs`, `hk_vrp.rs` gây tràn cache và nghẽn bộ cấp phát.
  - Sửa đổi:
    - `FlatPlan::default()` khởi tạo vector rỗng (`Vec::new()` — `0` byte heap cho tới khi dùng).
    - Thêm `FlatPlan::with_day_capacity(num_agents: usize, day_steps: i32) -> Self` cấp phát `cap = (num_agents.min(MAX_AGENTS) * (day_steps.max(0) as usize + 4)).min(MAX_AGENTS * MAX_ACT_PER_AGENT)` phần tử (~`1,5–8 KB` cho ngày `60..255` bước, nằm gọn trong L1d cache!).
    - Thêm `FlatPlan::ensure_len(&mut self, needed: usize)` bảo vệ tại decoder và `copy_active_from`: chỉ `.resize(needed, 0)` khi `total_len` vượt sức chứa hiện có; không bao giờ tạo mảng `8.192` phần tử khi ngày chỉ cần `300` phần tử.
- **Tách `SimTraceScratch` & `simulate_day_summary_fast` (`sim.rs:313+`):**
  - Qua kiểm toán, nhiều hàm trong `solver.rs` (`9391`, `9452`, `9500`, `9700`), `hk_vrp.rs` (`5143`, `5197`, `5257`), và `polish.rs` gọi `simulate_day_trace(..., true)` (cấp phát `4 Vec` mới: `end_spot_stocks`, `stays`, `trace_cells`, `trace_fuels` mỗi lần gọi) nhưng chỉ đọc `valid, udons, daily_chains, daily_chain_mask, end_cells, end_fuels, stays` mà không hề đọc `trace_cells`/`trace_fuels`.
  - Bổ sung `pub struct SimTraceScratch` (chứa tái sử dụng `stays: Vec<i32>`, `spot_stock: Vec<i32>`) và hàm `simulate_day_summary_with_scratch(..., out: &mut SimTraceResult, scratch: &mut SimTraceScratch)` chạy cùng logic strict simulation 100% nhưng **không ghi `trace_cells`/`trace_fuels` và không cấp phát Heap mới**.
  - Các điểm thật sự cần mảng hành trình từng bước (`http_client.rs`, `arena.rs` khi trích xuất `prev_spot_tours`, `decongest_roads_for_tomorrow`, `upgrade_tanker_sweep_and_chase`, và cổng kiểm chứng cuối cùng) vẫn giữ nguyên `simulate_day_trace(..., true)`.

### 3.3. Persistent Thread Pool (`rayon`), `mimalloc` & `thread_local!` Workspaces
- **Chính sách dependency trong [`rust_v2/Cargo.toml`](../../../rust_v2/Cargo.toml):**
  - Thêm `rayon = "1.10"`.
  - Thêm `mimalloc = { version = "0.1", default-features = false, optional = true }` gắn với feature mặc định `default = ["fast-alloc"]` (trong `lib.rs` / `main.rs` khai báo `#[cfg(feature = "fast-alloc")] #[global_allocator] static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;`). Nếu môi trường nào không biên dịch được C code của `mimalloc`, có thể build với `--no-default-features` mà không sửa mã nguồn.
- **Quản lý `rayon::ThreadPool` tuân thủ nghiêm ngặt `--threads` (tạo module mới gọn `rust_v2/src/parallel.rs`):**
  - Xây dựng pool riêng cục bộ theo số luồng `eff_threads` yêu cầu (`thread_pool_for(threads)` dùng `OnceLock<Mutex<HashMap<usize, Arc<rayon::ThreadPool>>>>` hoặc bộ nhớ đệm `1` pool gần nhất), **tuyệt đối không dùng `rayon` global pool mặc định** (vì global pool sẽ tự nở ra `16` luồng và gây tranh chấp CPU khi chạy `--threads 1` trong selfplay 20 tiến trình!).
  - Tại [`arena.rs:resolve_threads`](../../../rust_v2/src/arena.rs#L83-L92), bỏ trần cứng `.min(16)` khi `threads == 0` hoặc người dùng truyền `--threads > 16` để tận dụng tối đa máy nhiều nhân (ví dụ 24–32 luồng), chỉ giữ `.max(1)`.
  - Thay thế toàn bộ `12–20` chu kỳ tạo/hủy `std::thread::scope` mỗi ngày bằng `pool.install(...)` / `pool.scope(...)` trên các worker luồng đã làm ấm sẵn ở: Seeder (`solver.rs`), `MacroParetoGraph` (`repr.rs`), `precompute_apsp_until` (`solver.rs`), Wave 1 & Wave 2 SA (`solver.rs`), `hk_vrp.rs`, `ChokudaiBeamEngine` (`beam.rs`), 5 vòng trong `ExactSetPackingStitcher::stitch_best_bounded` (`pool.rs`), và 2 vòng trong `polish.rs`.
  - **Song song hóa 3 khâu từng bị đơn luồng:**
    1. `ChokudaiBeamEngine::seed_uncovered_chain_columns_until` (`beam.rs:1244+`): chia các chuỗi trong `target_chains` song song qua các worker trong pool khi `threads > 1`.
    2. `select_crowd_fast_rollout` (`solver.rs:11242+`): bỏ `let _ = threads;`, chấm song song các ứng viên `selected` qua `pool.scope(...)` và hợp nhất kết quả tất định theo chỉ số `(score_tuple, Reverse(orig_idx))`.
    3. Vòng thẩm định ứng viên Solo Lookahead (`solver.rs:10970+`): chạy song song việc chấm `eval_next_day_hk_feasibility` giữa các ứng viên cuối ngày khi còn thời gian.
- **Tái sử dụng bộ đệm nặng qua `thread_local!`:**
  - `HkScratch` (~`1,05 MB`, [`hk_vrp.rs:31-48`](../../../rust_v2/src/hk_vrp.rs#L31-L48)): chuyển sang `thread_local! { static HK_SCRATCH: RefCell<HkScratch> = ... }`, chỉ xóa sạch mảng bằng `.reset()` (`dp_s.fill(HK_INF_U16)` + bảng hash) thay vì cấp phát `16,8 MB` qua `16` luồng mỗi lần gọi. Lưu ý giữ nguyên `eval_cache` clearing theo `epoch/gen_id` nếu muốn tránh xóa 512 KB `EvalCacheSlot` mỗi lần gọi!
  - `DecodeWorkspace` ([`solver.rs:1400-1424`](../../../rust_v2/src/solver.rs#L1400-L1424)) và `ParetoSearchWorkspace` ([`repr.rs`](../../../rust_v2/src/repr.rs)): đưa vào `thread_local!` tái sử dụng giữa Wave 1, Wave 2 và các ngày liên tiếp.
  - `OpenClRunner` ([`gpu_mc.rs:1613`](../../../rust_v2/src/gpu_mc.rs#L1613)): giữ nguyên không khóa cứng lâu; trong trường hợp selfplay đa luồng tranh chấp `Mutex<OpenClRunner>`, dùng `lock()` có timeout rất ngắn hoặc giữ `try_lock()` khi đa tiến trình cùng tranh GPU và ưu tiên hoàn tất nhanh bằng AVX2 CPU.

### 3.4. Quy trình Build PGO Tự Động & Cờ `-Portable` (`rust_v2/build.ps1`)
Mở rộng [`rust_v2/build.ps1`](../../../rust_v2/build.ps1) với hai tham số tùy chọn giữ nguyên hành vi mặc định khi không truyền cờ:
1. **`-Portable` (Tương thích Cụm 2-PC AMD Ryzen 7 + Intel Core i5):**
   - Mặc định (chạy trên PC 1): giữ `-C target-cpu=native -C link-arg=-static`.
   - Khi bật `-Portable`: đổi thành `-C target-cpu=x86-64-v3 -C link-arg=-static` (kích hoạt đồng đều `AVX2 + BMI1 + BMI2 + FMA + POPCNT` mà không phát sinh lệnh đặc thù riêng AMD Zen khiến Intel Core i5 dính `STATUS_ILLEGAL_INSTRUCTION`).
2. **`-Pgo` (Profile-Guided Optimization bằng `llvm-profdata.exe` sẵn có trong `$ClangDir`):**
   - **Pha 1 (Instrument):** Build với `RUSTFLAGS="$BaseFlags -C profile-generate=$ProfRawDir"` (profile `--release`).
   - **Pha 2 (Training Workload ~45s):** Chạy binary vừa build qua 3 kịch bản đại diện:
     1. VN Solo: `Q1` (`--budget 1.0 --threads 16` hoặc `8`) — kích hoạt `hk_vrp`, Solo Open-TSP & Lookahead;
     2. VN Crowd: `Q11` (`selfplay` rút gọn 4 đội) — kích hoạt `gpu_mc`, `MacroParetoGraph`, `Beam`, `Stitcher`;
     3. JP Hard: `final_m1` (`--teams 10 --budget 1.0 --threads 8`) — kích hoạt nhánh Tanker, `screen_ub`, `polish`.
   - **Pha 3 (Merge & Recompile):** Gọi `"$ClangDir\llvm-profdata.exe" merge -o "$ProfMerged" "$ProfRawDir"` rồi build bản cuối cùng vào `rust_v2\bin\hexudon.exe` với `RUSTFLAGS="$BaseFlags -C profile-use=$ProfMerged -C llvm-args=-pgo-warn-missing-function=false"`, sau đó dọn thư mục `.profraw` tạm.

---

## 4. Chiến Lược Kiểm Thử & Cổng Nghiệm Thu Đơn Điệu (Monotonic Ratchet)

### 4.1. Bộ Unit Test & Property Test Mới (mục tiêu `>= 162` tests pass)
1. **Test Pop-Time Dominance (`repr.rs`):** Dựng bản đồ nhỏ có 2 đường từ `u -> v`: nhánh núi `(13 steps, 5 fuel)` và nhánh đường bằng `(12 steps, 6 fuel)`. Xác nhận `MacroParetoGraph` giữ **cả hai** cung và không bị nhánh `(13, 5)` xóa mất `(12, 6)`.
2. **Test Luồng Dữ Liệu `gpu_mc -> MacroParetoGraph` & `prev_road_stays` (`repr.rs`, `solver.rs`):** Xác nhận khi `players >= 6`, `MacroParetoGraph` nhận `p_jam_s0` đã qua `apply_mc_summary`, và `prev_road_stays` trong `SolverProblem` ở trận `players > 1` mang tổng lưu lượng quy chiếu đủ `cfg.players` đội.
3. **Property / Fuzz Test `screen_ub >= actual_obj` (`solver.rs`):** Chạy 5.000 đột biến ngẫu nhiên trên map có `1` và `2` Tanker (bao gồm các ca xảy ra passive co-location refuel) xác nhận **0 trường hợp** `screen_ub < actual_obj`.
4. **Test `SimTraceScratch` tương đương `simulate_day_trace` (`sim.rs`):** Đối chiếu đầu ra `(valid, udons, daily_chains, daily_chain_mask, end_cells, end_fuels, stays)` khớp `100%` bit-for-bit trên các trace thật của `Q1`, `Q11`, `final_m1`.
5. **Test Loopback `HXCL v2` (`cluster.rs`):** Kiểm chứng truyền nhận `EndgameArchetype` cả `mode = 0` và `mode = 1` qua `127.0.0.1`, xác nhận `CLUSTER_VERSION = 1` bị từ chối sạch sẽ trong `< 1 ms` không crash hay treo `PC 1`.
6. **Test cờ `rollout_selected` (`http_client.rs`, `arena.rs`):** Xác nhận Phase-2 giữ nguyên `(new_match_chains, daily_chains, udons)` của Phase-1 nhưng thắng về thế cờ ngày mai (`rollout_selected = true`) được chấp nhận nộp thay thế.

### 4.2. Hai Cổng Đo Tách Biệt Dưới Khóa Độc Quyền (`hexudon-check timed`)
Mọi lượt đo đều chạy bằng `.\rust_v2\bin\hexudon-check.exe timed .bench\agy-research\benchmark.lock` (cô lập CPU) và giữ log/JSON đầy đủ:

| Cổng đo | Đối chứng | Bộ Map & Cấu hình | Tiêu chí Qua Cửa (Gate) |
| :--- | :--- | :--- | :--- |
| **Cổng 1: Sau Giai đoạn 1**<br>*(Kiểm định Độ đúng đắn)* | Binary mốc nền working tree (`base` không PGO) vs. Binary sau Giai đoạn 1 | • VN Solo: `Q1..Q5` (`1.5s, 16t`)<br>• VN Crowd: `Q01, Q05, Q11` (`AA / AB / BA`, `2.0s, 4t`)<br>• JP Hard: `final_m1, semi_m2` (`AA / AB / BA`, `2.0s, 4t`)<br>• 2-PC Loopback smoke test (`--cluster-bind`) | • `0` invalid days, `0` missed days, `0` schema/protocol errors.<br>• Điểm trung vị không tụt dưới biên nhiễu `AA`; kỳ vọng tăng ổn định trên phòng đông đội nhờ sửa `prev_road_stays` + `lookahead_reserve_ms`. |
| **Cổng 2: Sau Giai đoạn 2**<br>*(Kiểm định Tốc độ & PGO)* | Binary sau Giai đoạn 1 vs. Binary sau Giai đoạn 2 (`--release` và `-Pgo` + `-Portable`) | • Đo throughput `iterations/sec` trên `Q1`, `Q11`, `final_m1` (`1.5s, 16t` và `0.4s, 1t`)<br>• Đo cold-start Ngày 1 (`elapsed_ms` tới Wave 1)<br>• Đấu cặp `AB / BA` kiểm tra không hồi quy điểm số | • `iterations/sec` tăng **`>= 1,8x`** (mục tiêu `2x–3x`).<br>• Thời gian khởi động lạnh Ngày 1 giảm từ `~400 ms` xuống **`< 150 ms`**.<br>• `ack_cutoff_slack_ms` tăng hoặc giữ an toàn, `0` vi phạm `screen_ub`, không hồi quy điểm số. |
