# SP2: Quy hoạch đội xe kết hợp tiếp nhiên liệu và bảo toàn xăng liên ngày

**Ngày:** 2026-11-09 · **Cuộc thi:** Procon Việt Nam 2026 / NAPROCK HEXUDON · **Trạng thái:** đã duyệt thiết kế

## 1. Bối cảnh và nguyên nhân gốc

Sau khi hoàn thành SP1 (tuân thủ 100% luật chính thức và chạy benchmark trên 18 bản đồ thật tại `.bench/official_baseline.json`), lời giải hiện tại đạt **0 ngày phạm luật** và **100% Tiêu chí 1** (số chuỗi cả trận), nhưng chỉ đạt trung bình **61,1% trần** ở **Tiêu chí 2** (tổng số chuỗi mỗi ngày), thấp hơn nhiều so với mức **84%–91% trần** của các đội dẫn đầu giải Nhật Bản (`official/jp/results/top_scores.json`).

Phân tích thực nghiệm từng ngày trên `r1_m1`, `semi_m1`, `final_m1` chỉ ra 4 nguyên nhân gốc trong `solver/`:

| # | Nút thắt hiện tại | Tác hại đo được |
|---|---|---|
| B1 | `TwoPhaseOrchestrator.run_phase_2` chỉ chừa `post_proc_reserve = 0.015s`, trong khi bước hậu xử lý (`plan_dynamic_intercepts` + `CrossDayPositioner`) trên bản đồ 24×24 và 32×32 tốn 100–200 ms | `worker_thread.join` hết giờ trước khi ghi kết quả, làm vứt bỏ toàn bộ nghiệm Phase 2 (trên `final_m1` Ngày 1 mất trắng nghiệm tăng từ 7 lên 18 chuỗi) |
| B2 | Ngưỡng tiếp xăng gắn cứng với giả định cũ `fuel = 12`: `fuel_deficit = max(0, 12 - wp.rem_fuel)`, `low_fuel_threshold = 5`, `end_fuel <= 2`; và `extract_patrol_trajectories` không kéo dài waypoint chờ tới `max_steps` | Khi bình xăng thật là 40–100, xe tiếp xăng nạp nhầm ở bước 2–4 (khi xe tuần tra còn 95% bình), còn các xe hết xăng đứng chờ lại bị coi là không thể tiếp cận; dẫn tới 2/3 số xe tuần tra cạn sạch xăng ở Ngày 2–7 |
| B3 | `AnytimeLocalSearchOptimizer` và `CrossDayPositioner._plan_forward_staging` đốt cạn bình xăng trong Ngày $1 \dots D-1$ chỉ để ăn thêm 1–2 tô udon trùng chuỗi hoặc di chuyển tự do xuống `rem_fuel = 2` | Xe tuần tra bước sang ngày hôm sau với 0–4 xăng và nằm liệt cả ngày, làm mất hàng chục chuỗi ở các ngày sau |
| B4 | `flying_rendezvous.py` khóa cứng `chain_radius = 2` và `max_stops = 3`; `fleet_role_allocator.py` cắt 2 xe tiếp xăng cho đội 5 xe trên bản đồ 24×24 | Phase 1 chỉ đi 1 quán/xe; bản đồ bán kết 24×24 chỉ còn 3 xe tuần tra thay vì 4 xe để gom 18 chuỗi/ngày |

## 2. Thiết kế chi tiết

### 2.1 Phân bổ vai trò xe (`solver/fleet_role_allocator.py`)

`determine_optimal_refuel_count(width, height, num_agents)` được đơn giản hóa theo số lượng xe thực tế:

- `num_agents <= 6`: **1 xe `REFUEL`**, còn lại là `PATROL` (`3P + 1R` trên 16×16, `4P + 1R` trên 24×24).
- `num_agents >= 7`: **2 xe `REFUEL`**, còn lại là `PATROL` (`5P + 2R` trên 32×32).

### 2.2 Mở khóa Phase 1 và bảo toàn xăng cơ sở (`solver/flying_rendezvous.py`, `solver/two_phase_orchestrator.py`)

- Bỏ giới hạn `max_stops_per_patrol = 3` trong `TwoPhaseOrchestrator.run_phase_1` khi gọi mặc định (chỉ áp dụng khi hàm gọi truyền `max_stops_per_patrol` tường minh).
- Bỏ điều kiện lọc `if stops_count >= 1 and d > chain_radius: continue` trong `plan_multi_flying_rendezvous` (chỉ áp dụng khi tham số `chain_radius` được truyền tường minh khác `None`).
- **Dự trữ nhiên liệu liên ngày ngay từ Phase 1:** Ở các ngày $1 \dots D-1$, khi chọn quán tiếp theo cho xe tuần tra, nếu quán đó thuộc chuỗi đã được đội thu thập trong ngày (`chain_id in team_daily_chains` và `chain_id in all_collected_chains`), chỉ cho phép đi tiếp nếu lượng xăng còn lại sau chặng đó vẫn $\ge \text{reserve\_fuel} = \max(6, \lfloor 0,40 \times \text{max\_fuel} \rfloor)$. Ở ngày cuối ($d = D$), không giữ xăng dự trữ.
- **Nối chuyến sau tiếp xăng (Post-Intercept Continuation):** Sau khi `plan_dynamic_intercepts` lập lịch cho xe tiếp nhiên liệu, mọi xe tuần tra được xe tiếp nhiên liệu chạm mặt tại bước $t_{\text{meet}} \le \text{max\_steps} - 4$ với lượng xăng cuối chặng 1 dưới $0,65 \times \text{max\_fuel}$ đều được đặt lại bình xăng `p.max_fuel` tại $t_{\text{meet}}$ và gọi tiếp `hunt_spots_from` để gom thêm chuỗi trong phần bước còn lại của ngày.

### 2.3 Quy hoạch điểm hẹn tiếp nhiên liệu toàn thời gian (`solver/dynamic_intercept_planner.py`, `solver/cross_day_positioner.py`)

- **Kéo dài quỹ đạo chờ tới cuối ngày:** Trong `extract_patrol_trajectories`, nếu hành động của xe tuần tra kết thúc tại bước `curr_step < max_steps` (bao gồm cả xe hết xăng chỉ có lệnh chờ 1 bước), luôn bổ sung một `PatrolWaypoint(cell_id=curr_cell, step=max_steps, rem_fuel=curr_fuel)`.
- **Đánh giá điểm cắt mặt theo `max_fuel` và khoảng chờ:**
  - Trong `find_optimal_waypoint_intercept`, truyền thêm `patrol_max_fuel` (mặc định lấy từ `p.max_fuel`).
  - Tại mỗi waypoint `wp` (và khoảng đứng chờ giữa waypoint áp chót tới `max_steps` nếu cùng một ô), thời điểm gặp thực tế là `meet_step = max(wp_start_step, arrival_step)` miễn là `arrival_step <= wp.step`.
  - Lượng xăng thiếu được tính bằng `fuel_deficit = max(0, patrol_max_fuel - wp.rem_fuel)`.
  - Bỏ qua các waypoint đầu ngày khi xe tuần tra vẫn còn nhiều xăng (`wp.rem_fuel > int(patrol_max_fuel * 0.70)`), trừ khi đó là điểm cuối ngày của xe tuần tra.
  - Điểm ưu tiên cắt mặt: `score = (fuel_deficit * 100.0) - (used_steps * 2.0) - (slack * 1.0)`.
- **Định vị cuối ngày và hẹn gặp hai chiều (`solver/cross_day_positioner.py`):**
  - Ngưỡng thiếu xăng cuối ngày tính động theo từng xe: `low_fuel_limit = max(low_fuel_threshold, int(agent.max_fuel * 0.45))`.
  - Ưu tiên 1 (`_plan_refuel_rendezvous`): Các xe tuần tra có `rem_fuel < low_fuel_limit` được ghép với xe tiếp nhiên liệu để đi về phía nhau gặp tại bước $\le \text{max\_steps}$. Một xe tiếp nhiên liệu còn dư bước sau khi cứu xe thứ nhất có thể đi tiếp tới xe tuần tra thiếu xăng thứ hai trong cụm.
  - Ưu tiên 2 (`_plan_forward_staging`): Chỉ áp dụng cho xe tuần tra có `rem_fuel >= reserve_fuel`, và giữ lại tối thiểu `reserve_fuel = max(6, int(p_max_fuel * 0.40))` xăng cho ngày mai (thay vì đốt xuống `rem_fuel = 2`).

### 2.4 Phase 2 Anytime SA bảo toàn xăng và chống mất nghiệm (`solver/anytime_local_search.py`, `solver/two_phase_orchestrator.py`)

- **Chốt an toàn 2 tầng trong `TwoPhaseOrchestrator.run_phase_2`:**
  1. Dành khoảng thời gian hậu xử lý thích ứng: `post_proc_reserve = post_proc_reserve_sec if post_proc_reserve_sec is not None else min(0.25, max(0.02, time_budget_sec * 0.25))`.
  2. Ngay khi `optimizer.optimize` trả về `improved != None`, ghép ngay vào `base_plan` và lưu vào `improved_plan_container[0]` làm phương án dự phòng tức thì.
  3. Sau đó mới chạy `plan_dynamic_intercepts`, nối chuyến sau tiếp xăng (nếu có), và `CrossDayPositioner.extend_daily_plans`. Nếu phương án đầy đủ hợp lệ và có điểm `DailyGoalEvaluator.score` không thấp hơn bản dự phòng tức thì, cập nhật `improved_plan_container[0] = extended`.
- **Bảo toàn nhiên liệu liên ngày trong `AnytimeLocalSearchOptimizer`:**
  - Truyền `current_day: int = 1` và `match_days: int = 1` vào `AnytimeLocalSearchOptimizer`.
  - Trong `fast_team_score`:
    - Với mỗi xe tuần tra `pid`, tính lượng xăng còn lại sau tour `rem_fuel = patrol_fuels[pid] - fuel`.
    - Ở các ngày chưa phải ngày cuối (`current_day < match_days`), định nghĩa ngưỡng dự trữ `reserve = min(patrol_fuels[pid] // 2, int(max_fuel * 0.35))`. Đếm tổng lượng xăng bị lẹm vào phần dự trữ `fuel_shortfall = sum(max(0, reserve - rem_fuel))`.
    - Vector điểm trong quá trình tìm kiếm SA ở ngày $1 \dots D-1$: `(all_time_chains, daily_chains, -fuel_shortfall, udons, -total_steps)` (hoặc phạt trực tiếp `fuel_shortfall` vào hàm năng lượng `energy` mạnh hơn bậc `udons` nhưng yếu hơn bậc `daily_chains`). Nhờ vậy SA sẵn sàng dùng hết xăng nếu việc đó giúp lấy thêm **chuỗi mới** (`all_time_chains` hoặc `daily_chains`), nhưng **không** đốt xăng dự trữ của ngày mai chỉ để lấy thêm tô udon trùng chuỗi (`udons`).
    - Ở ngày cuối (`current_day == match_days`), `fuel_shortfall = 0`, SA tối đa hóa toàn bộ `(all_time_chains, daily_chains, udons, -total_steps)`.
- **Khởi động lại thông minh (Multi-Restart SA) và Đột biến đa dạng:**
  - Trong `_anneal`, nếu sau `reheat_interval = 3500` vòng lặp liên tiếp không cải thiện được `best_score`, đặt lại `cur = {pid: list(t) for pid, t in best.items()}`, `cur_score = best_score`, `cur_E = energy(best_score)` và làm mới nhiệt độ để thoát cực trị địa phương trong các phiên chạy 2s–55s.
  - Bổ sung toán tử đột biến chèn nhanh quán có chuỗi chưa thu thập trong ngày (`priority chain insert/replace`) để tăng tốc độ hội tụ vào số chuỗi tối đa mỗi ngày.

## 3. Xử lý lỗi và bất biến an toàn

- Mọi bước mở rộng kế hoạch (`post-intercept continuation`, `CrossDayPositioner.extend_daily_plans`, hậu xử lý `run_phase_2`) đều được kiểm tra bằng `PreFlightValidator.validate_actions` và đối chiếu không suy giảm điểm `DailyGoalEvaluator.score`. Nếu không hợp lệ hoặc làm tụt điểm, giữ nguyên phương án trước khi mở rộng.
- Trước khi gửi lên server, `ProconClient` luôn qua `pad_plan` và `simulate_day(..., strict=True)`.

## 4. Kiểm thử và tiêu chí hoàn thành

1. **Unit & Integration Tests (`python -m pytest -q`):**
   - Toàn bộ bộ test hiện có cùng các test mới cho SP2 đều qua 100%.
   - Test xác nhận đội 5 xe trên bản đồ 24×24 được chia `4 PATROL + 1 REFUEL`.
   - Test xác nhận xe tuần tra hết xăng (`fuel <= 2`) đứng chờ từ đầu ngày được xe tiếp nhiên liệu tìm tới nạp đầy và nối chuyến.
   - Test xác nhận `run_phase_2` trên `final_m1` với ngân sách `0.5s` không bị mất nghiệm và nâng số chuỗi Ngày 1 từ $\le 10$ lên $\ge 16$.
2. **Benchmark trên 18 bản đồ chính thức (`python tools/bench_official.py`):**
   - `invalid_days = 0` trên cả 18 bản đồ.
   - `mean %ceiling` tăng từ mốc **61,1%** lên **$\ge 80\%$**, vượt trội rõ rệt trên cả 4 cụm bản đồ (`r1`, `repechage`, `semi`, `final_m1`) khi so cặp qua `tools/bench_paired.py`.
3. **End-to-End trên server Nhật (`python tools/jp_e2e.py`):**
   - Chạy trọn trận trên binary server chính thức của Nhật với 0 lỗi lệch mô phỏng.
