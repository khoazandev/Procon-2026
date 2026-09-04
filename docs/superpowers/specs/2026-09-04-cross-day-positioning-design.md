# TÀI LIỆU ĐẶC TẢ KIẾN TRÚC: CROSS-DAY STRATEGIC POSITIONING & END-OF-DAY RENDEZVOUS
> **Dự án**: NAPROCK 18th International Programming Contest (Takamatsu, Kagawa, Japan) - HEXUDON AI Grandmaster  
> **Sub-project 2**: Cross-Day Strategic Positioning & End-of-Day Rendezvous Engine  
> **Ngày lập**: 2026-09-04  
> **Trạng thái**: SPECIFICATION VALIDATED  

---

## 1. TỔNG QUAN & MỤC TIÊU CHIẾN LƯỢC

Trong luật thi đấu HEXUDON của NAPROCK:
1. **Bảo lưu vị trí & năng lượng qua ngày**: Khi Ngày $d$ kết thúc, các xe **giữ nguyên tọa độ ô** và **mức xăng hiện tại** để bắt đầu Ngày $d+1$. Xăng không tự động hồi phục qua đêm.
2. **Tiếp tế tức thời khi đồng vị trí (Co-location Refueling)**: Chỉ cần Xe Tiếp Tế (Refuel) và Xe Tuần Tra (Patrol) đứng cùng một ô tại bất kỳ thời điểm nào (kể cả kết thúc ngày cùng ô), xe tuần tra được nạp đầy $100\%$ bình xăng ($12/12$) với $0$ bước chờ.
3. **Lãng phí bước dư (Idle Steps Waste)**: Trong hệ thống cũ, khi một xe tuần tra hoàn thành việc thu thập Udon mục tiêu của ngày ở bước thứ $k < S$ (ví dụ bước 12/30), xe sẽ dừng lại hoặc phát sinh hành động `WAIT`. Toàn bộ $S - k$ bước di chuyển còn lại bị bỏ phí hoàn toàn.

### Mục tiêu Sub-project 2:
- Chuyển hóa $100\%$ số bước dư cuối ngày thành **lợi thế chiến lược cho ngày tiếp theo**:
  - **Với Ngày $1 \le d < D$**:
    - **End-of-Day Rendezvous** (cho xe xăng thấp $\le 4$ fuel): Hẹn gặp xe tiếp tế tại cùng một ô trước khi hết ngày $\implies$ xuất phát Ngày $d+1$ với $12/12$ xăng.
    - **Forward Staging** (cho xe xăng cao $\ge 5$ fuel): Áp sát các quán Udon thuộc chuỗi mục tiêu của Ngày $d+1$ $\implies$ Ngày $d+1$ ăn ngay ở bước đầu tiên mà không tốn lượt tiếp cận.
    - **Refuel Centroid Repositioning**: Xe tiếp tế tự động di chuyển về tâm hình học của cụm xe tuần tra phụ trách để Ngày $d+1$ có thể tiếp ứng nhanh nhất.
  - **Với Ngày $D$ (Ngày cuối cùng)**:
    - **Greedy Stock Scavenger**: Không cần bảo toàn xăng hay điểm hẹn; dùng toàn bộ bước còn lại vét sạch các quán còn Udon trên bản đồ để tối đa hóa Tiêu chí 3 (`total_udons`).
- **Ràng buộc hiệu năng**: Thuật toán phải thực thi cực nhanh ($\le 0.5\text{ ms}$ trên $8 \times 8$ và $\le 1.5\text{ ms}$ trên $32 \times 32$), không làm ảnh hưởng tới thời gian Phase 1 Safety Lock.

---

## 2. PHÂN TẦNG KIẾN TRÚC & MODULE

Hệ thống được tổ chức thành 3 module chính trong thư mục `solver/`:

```
┌─────────────────────────────────────────────────────────────────────────────┐
│                       TWO-PHASE TURN ORCHESTRATOR                           │
└──────────────────────────────────────┬──────────────────────────────────────┘
                                       │
            ┌──────────────────────────┴──────────────────────────┐
            ▼                                                     ▼
┌──────────────────────────────────────┐       ┌──────────────────────────────┐
│  MCMF VRP / BLITZ DAILY SOLVER       │       │ MULTI-DAY CHAIN PARTITIONER  │
│  (Thu hoạch Udon mục tiêu Ngày d)    │       │ (Phân rã chuỗi K qua D ngày) │
└──────────────────┬───────────────────┘       └──────────────┬───────────────┘
                   │ Plan_d (chưa tối ưu bước dư)             │
                   └───────────────────┬──────────────────────┘
                                       ▼
┌─────────────────────────────────────────────────────────────────────────────┐
│             CROSS-DAY STRATEGIC POSITIONER (Sub-project 2)                  │
│                                                                             │
│  1. Simulates base actions -> calculates (end_cell, rem_fuel, rem_steps)    │
│  2. Fleet Partitioning (Hungarian / Voronoi matching Patrols -> Refuels)    │
│  3. Branching Logic:                                                        │
│     ├── IF Day d == D: Greedy Stock Scavenger (Maximize Total Udons)        │
│     └── IF Day d < D:                                                       │
│         ├── IF Patrol rem_fuel <= 4: End-of-Day Co-location Rendezvous      │
│         ├── IF Patrol rem_fuel >= 5: Forward Staging near Day d+1 Chains    │
│         └── For Refuel: Centroid Staging to Center of Patrol Cluster        │
└──────────────────────────────────────┬──────────────────────────────────────┘
                                       │
                                       ▼ Extended Plan_d
┌─────────────────────────────────────────────────────────────────────────────┐
│            PRE-FLIGHT VALIDATOR (Zero-TLE & Origin Cell Cost Check)         │
└─────────────────────────────────────────────────────────────────────────────┘
```

---

## 3. THIẾT KẾ CHI TIẾT CÁC THÀNH PHẦN

### 3.1. Phân rã Chuỗi Đa Ngày (`MultiDayChainPartitioner`)
- **Tập tin**: `solver/multi_day_planner.py`
- **Mục đích**: Phân bổ tập chuỗi nhượng quyền $K$ trên toàn bản đồ vào $D$ ngày thi đấu để đảm bảo:
  $$\bigcup_{d=1}^D \text{Chains}_d = \text{All Chains on Map}$$
- **Thuật toán**:
  1. Trích xuất tất cả các `chain_id` có mặt trên bản đồ.
  2. Phân nhóm các quán theo chuỗi, tính tọa độ tâm của từng chuỗi.
  3. Phân bổ cân bằng theo khoảng cách địa lý (chuỗi gần xuất phát gán vào Ngày 1, các chuỗi xa hơn gán vào Ngày $2 \dots D$).
  4. Trả về ánh xạ: `dict[int, set[int]]` (ngày $d \to$ tập `chain_id` mục tiêu).

### 3.2. Bộ Định vị Liên Ngày (`CrossDayPositioner`)
- **Tập tin**: `solver/cross_day_positioner.py`
- **Lớp chính**: `CrossDayPositioner`
- **Hàm cốt lõi**:
  ```python
  def extend_daily_plans(
      game_map: GameMap,
      agents: dict[int, AgentState],
      current_day: int,
      match_days: int,
      steps_per_day: list[int],
      base_plans: dict[int, list[AgentAction]],
      target_chains_by_day: Optional[dict[int, set[int]]] = None,
  ) -> dict[int, list[AgentAction]]:
  ```

#### Quy trình xử lý 4 bước:
1. **Bước 1: Mô phỏng cục bộ để xác định trạng thái cuối của Plan cơ sở**:
   - Đối với từng xe $a$, lần theo chuỗi `AgentAction`:
     - Theo dõi vị trí hiện tại `curr_cell`.
     - Trừ xăng theo chi phí ô xuất phát `game_map.get_movement_cost(curr_cell).fuel` (với xe tuần tra).
     - Cộng dồn bước đi `used_steps += cost.steps`.
     - Kiểm tra nếu xe tuần tra đứng cùng ô với xe tiếp tế tại bất kỳ thời điểm nào $\implies$ hồi phục xăng về `max_fuel` (12).
   - Xác định:
     $$\text{rem\_steps}_a = \text{max\_steps} - \text{used\_steps}_a$$
     $$\text{rem\_fuel}_a = \text{curr\_fuel}_a \quad (\text{đối với Patrol})$$
   - Nếu $\text{rem\_steps}_a \le 1$, xe không đủ bước thực hiện thêm bất kỳ nước đi nào (vì bước đi tối thiểu là 1 step trên Road SMOOTH hoặc 2 steps trên Plain).

2. **Bước 2: Phân cụm Hạm đội (Fleet Role Clustering)**:
   - Nếu bản đồ có $R \ge 1$ xe tiếp tế và $P \ge 1$ xe tuần tra:
     - Gán mỗi xe tuần tra cho xe tiếp tế có khoảng cách ngắn nhất từ ô kết thúc `end_cell`:
       $$r^*(p) = \arg\min_{r \in \text{Refuels}} \text{path\_cost}(p.\text{end\_cell}, r.\text{end\_cell})$$
     - Tạo danh sách $P(r)$ là tập các xe tuần tra do xe tiếp tế $r$ phụ trách.

3. **Bước 3: Rẽ nhánh Chiến lược theo Ngày**:

   ##### Nhánh 1: Ngày cuối cùng ($d = D$) $\implies$ `Greedy Stock Scavenger`
   - Mục tiêu: Tối đa hóa Tiêu chí 3 (`total_udons`). Không cần giữ xăng hay rendezvous.
   - Đối với mỗi xe tuần tra còn $\text{rem\_steps} \ge 2$ và $\text{rem\_fuel} \ge 1$:
     - Tìm tất cả các quán Udon trên bản đồ có `current_stock > 0`.
     - Chọn quán gần nhất có chi phí bước $\le \text{rem\_steps}$ và chi phí xăng $\le \text{rem\_fuel}$.
     - Thêm các hành động `MOVE` tới quán đó; cập nhật trữ lượng, trừ xăng và trừ bước.
     - Lặp lại cho đến khi hết bước hoặc hết xăng.
     - Xe tiếp tế còn bước cũng có thể di chuyển áp sát xe tuần tra sắp hết xăng để nạp thêm xăng giúp xe tuần tra ăn thêm tô.

   ##### Nhánh 2: Ngày giữa trận ($1 \le d < D$) $\implies$ `Hybrid Positioning`
   - **Trường hợp A: Xe Tuần Tra có xăng thấp ($\text{rem\_fuel} \le 4$) $\implies$ `End-of-Day Rendezvous`**:
     - Xe tuần tra này có nguy cơ cạn xăng hoặc không đủ xăng hoạt động ở Ngày $d+1$.
     - Tìm ô hẹn gặp $C^*$ giữa xe tuần tra $p$ và xe tiếp tế $r^*(p)$:
       - Tìm đường đi ngắn nhất giữa $p.\text{end\_cell}$ và $r.\text{end\_cell}$.
       - Nếu $r$ có đủ bước di chuyển tới ô $p.\text{end\_cell}$: $r$ di chuyển thẳng tới $p.\text{end\_cell}$.
       - Nếu $p$ có xăng và bước, $p$ di chuyển $k$ bước về phía $r$, và $r$ di chuyển về phía $p$ cho đến khi cùng gặp nhau tại ô $C^*$.
       - Khi cả hai cùng đến ô $C^*$, tại thời điểm kết thúc ngày cả 2 xe đứng cùng ô $\implies$ xe tuần tra được nạp đầy $12/12$ xăng cho Ngày $d+1$.
   - **Trường hợp B: Xe Tuần Tra có xăng dồi dào ($\text{rem\_fuel} \ge 5$) $\implies$ `Forward Staging`**:
     - Xe tuần tra xác định các chuỗi Udon mục tiêu của Ngày $d+1$ (từ `target_chains_by_day[d+1]`).
     - Lọc các quán Udon chưa ghé thăm thuộc các chuỗi này.
     - Tìm quán gần nhất $S^*$.
     - Lập đường đi ngắn nhất từ $p.\text{end\_cell}$ về phía $S^*$.
     - Cho xe tuần tra di chuyển dọc theo đường đi này chừng nào:
       $$\text{used\_steps} + \text{step\_cost} \le \text{max\_steps} \quad \text{và} \quad \text{rem\_fuel} - \text{fuel\_cost} \ge 2$$
       *(Giữ lại ít nhất 2 xăng dự phòng an toàn)*.
     - Xe dừng lại ngay tại ô quán Udon hoặc ô lân cận sát quán Udon.
   - **Trường hợp C: Xe Tiếp Tế $\implies$ `Centroid Staging`**:
     - Nếu xe tiếp tế chưa phải đi rendezvous với xe tuần tra nào ở Trường hợp A:
     - Tính tọa độ trung tâm (Centroid trong hệ Cube Coordinates) của các điểm kết thúc ngày của các xe tuần tra thuộc cụm $P(r)$.
     - Tìm ô hợp lệ gần nhất với tọa độ Centroid này.
     - Xe tiếp tế dùng các bước còn lại di chuyển về ô Centroid đó.
     - Ngày $d+1$, xe tiếp tế nằm ngay giữa cụm tác chiến, sẵn sàng chi viện bất kỳ xe nào trong $1-3$ bước.

4. **Bước 4: San phẳng và Chuẩn hóa (Padding & No-Op Cleanup)**:
   - Nếu sau khi mở rộng kế hoạch mà một xe vẫn chưa dùng hết bước, không cần thêm vô tận các lệnh WAIT vì hệ thống giả lập và server NAPROCK tự động giữ xe đứng yên tại ô cuối cùng.
   - Chạy qua `PreFlightValidator` để đảm bảo:
     - 100% không đi vào ô `POND`.
     - 100% các ô di chuyển kế tiếp là kề nhau (Hexagonal neighbor).
     - Tổng bước $\le \text{max\_steps}$.
     - Mức xăng không âm tại mọi thời điểm.

---

## 4. MA TRẬN TEST & CA KIỂM ĐỊNH TỰ ĐỘNG

| ID | Tên bài kiểm tra | Điều kiện đầu vào | Hành vi kỳ vọng |
|---|---|---|---|
| **TC-CDP-01** | `test_multi_day_chain_partitioning` | Bản đồ có 6 chuỗi Udon, trận đấu 3 ngày | Chuỗi được phân bổ đều cho 3 ngày ($2$ chuỗi/ngày), hợp của 3 ngày bằng toàn bộ 6 chuỗi |
| **TC-CDP-02** | `test_end_of_day_rendezvous_low_fuel` | Patrol kết thúc Day 1 còn 2 fuel và 8 steps dư, Refuel cách 3 bước | Refuel di chuyển tới ô của Patrol, cả 2 kết thúc tại cùng một ô, Patrol được nạp đầy 12 fuel |
| **TC-CDP-03** | `test_forward_staging_high_fuel` | Patrol kết thúc Day 1 còn 8 fuel và 6 steps dư, quán Udon Ngày 2 cách 3 bước | Patrol di chuyển tiếp cận sát quán Udon Ngày 2, dừng lại tại quán với $\text{fuel} \ge 2$ |
| **TC-CDP-04** | `test_final_day_greedy_scavenger` | Day $d = D$ (ngày cuối), Patrol còn 10 steps và 6 fuel, còn quán có stock $> 0$ | Patrol di chuyển ăn thêm Udon ở các quán còn lại dù chuỗi đã ăn, tăng `total_udons` |
| **TC-CDP-05** | `test_refuel_centroid_staging` | 2 Patrols dồi dào xăng ở 2 phía, Refuel ở xa | Refuel di chuyển về ô trung tâm hình học giữa 2 Patrols |
| **TC-CDP-06** | `test_preflight_validation_zero_violation` | Mở rộng kế hoạch trên bản đồ địa hình phức tạp (núi, đầm lầy) | Kế hoạch mở rộng vượt qua 100% kiểm định của `PreFlightValidator` |
| **TC-CDP-07** | `test_cross_day_positioner_latency` | Bản đồ $32 \times 32$ với 8 xe và 20 chuỗi Udon | Thời gian thực thi mở rộng kế hoạch $\le 1.5\text{ ms}$ |

---

## 5. TÍCH HỢP HỆ THỐNG & TƯƠNG THÍCH NGƯỢC

1. **Tích hợp vào `TwoPhaseOrchestrator`**:
   - Trong `run_phase_1`: Sau khi nhận `base_plan` từ `ApexChampionSolver`, gọi ngay `CrossDayPositioner.extend_daily_plans(...)`.
   - Toàn bộ kết quả mở rộng được khóa vào Plan 1 (Safety Lock).
2. **Tương thích 100% với Test Suite hiện tại**:
   - Toàn bộ 78 test hiện tại tiếp tục PASS (0 regression).
   - Các bài test mới sẽ được thêm vào `tests/test_cross_day_positioner.py`.
