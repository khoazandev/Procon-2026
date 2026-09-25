# 🍜 ĐẶC TẢ KIẾN TRÚC GRANDMASTER ARENA STUDIO & HỆ THỐNG ĐẤU TRƯỜNG LUYỆN TẬP
> **Dự án: HEXUDON - NAPROCK 18th International Programming Contest / KOSEN Procon 2026**  
> **Tài liệu: Design Specification (Phiên bản Hoàn thiện sau Code Review)**  
> **Ngày: 2026-09-25**  
> **Trạng thái: Approved & Hardened**

---

## 1. Bối cảnh & Mục tiêu

### 1.1 Vấn đề hiện tại
- Đấu trường mô phỏng cục bộ hiện tại (`visualizer/` và `mock_server/`) còn thô sơ:
  - Canvas 2D vẽ giật cục theo từng tick, vẽ lại toàn bộ bản đồ mỗi frame gây lãng phí tài nguyên CPU/GPU.
  - Không có thanh điều khiển timeline (Play/Pause, Step Back/Forward, Scrubber tua thời gian, chọn tốc độ $0.5\times \dots 10\times$).
  - Chưa trực quan hóa được tư duy AI: không có đường dự kiến (breadcrumbs/trajectories), không đánh dấu điểm hẹn tiếp tế (rendezvous points), không có heatmap cảnh báo các điểm kẹt xe (`JAM`).
  - Chưa hỗ trợ xuất file Replay JSON hoặc kéo thả file Replay JSON từ máy chủ BTC (`https://hexudon.hairbui76.id.vn/`) vào để phát lại.
  - Thiếu kho bot đối thủ phong phú để luyện tập các kịch bản đối đầu thực chiến (bị đối thủ gài kẹt xe, bị đối thủ tranh chấp đường).

### 1.2 Mục tiêu của Grandmaster Arena Studio
1. **Nâng cấp Động cơ Đấu trường & Kho Bot Đối thủ (`mock_server/` & `arena/`)**:
   - Cung cấp sẵn 5 loại bot đối thủ: `GreedyCollectorBot`, `SaboteurBot`, `AStarHeuristicBot`, `RandomWalkBot`, `ApexCloneBot`.
   - Hỗ trợ đấu trường từ 2 đến 8 đội đồng thời, tuân thủ 100% luật kẹt xe đa ngày và thứ bậc xếp hạng từ điển.
   - Cung cấp chuẩn dữ liệu `MatchReplay` hoàn chỉnh có khả năng xuất/nhập file JSON, đảm bảo tính tất định (Determinism).
2. **Nâng cấp Visualizer Studio Đẳng cấp e-Sports (`visualizer/static/`)**:
   - **Multi-Canvas Stacking Architecture**: Tách 3 lớp canvas (Nền tĩnh, Giao thông, HUD động) đảm bảo 60 FPS ổn định trên map lớn $32 \times 32$.
   - **Smooth Lerp Interpolation**: Chuyển động xe lướt mượt mà giữa các ô lục giác với tần số 60 FPS.
   - **Timeline Scrubber**: Kéo thả thời gian tùy ý, tua từng bước để debug thuật toán, điều chỉnh tốc độ từ $0.5\times$ đến $10\times$.
   - **Chiến thuật Trực quan**: Hiệu ứng chớp điện khi tiếp tế lướt (Rendezvous Pulse), cảnh báo xe sắp cạn xăng, cảnh báo tắc đường `JAM`.
   - **Replay Manager**: Xuất file Replay và Kéo thả file Replay JSON vào xem lại tức thì có validation schema và tải bất đồng bộ.

---

## 2. Các Luật Bất Biến & Cơ Chế Xung Đột (Collision & Invariants)

Theo văn bản luật thi đấu chính thức (`Đề thi Procon_Tiếng Việt.pdf`):

1. **Cơ chế Cùng Ô Không Va Chạm (Collision-Free Co-location)**:
   - Theo Mục *Quy tắc di chuyển cơ bản* (Trang 5 PDF): *"Các tác nhân có thể di chuyển đến các ô đang có tác nhân khác chiếm giữ."*
   - $\implies$ **Hoàn toàn KHÔNG CÓ va chạm vật lý (No collision)** giữa các xe (dù cùng đội hay khác đội). Nhiều xe đứng chung một ô là hợp lệ 100% và không bị chặn bước hay phạt lỗi.
   - Khi một xe tuần tra và một xe tiếp tế đứng chung một ô tại bất kỳ step nào, xe tuần tra được nạp đầy $100\%$ xăng ($12/12$) tức thời mà không tốn lượt.
2. **Chu kỳ Lập Kế Hoạch Từng Ngày (Day-by-Day Full-Day Submission)**:
   - Theo Mục *Tiến trình trận đấu* (Trang 6 PDF): Trận đấu vận hành theo chu kỳ **TỪNG NGÀY**.
   - Vào đầu mỗi ngày, client nhận bản đồ cập nhật (vị trí xe của các đội vào cuối ngày hôm trước, trạng thái đường bộ mới tính theo lưu lượng hôm trước).
   - Client nộp chuỗi hành động cho cả ngày. Server mô phỏng trọn vẹn cả ngày và chốt trạng thái cuối ngày. Không có cơ chế re-plan giữa các step trong cùng một ngày.
3. **Cơ Chế Gài Bẫy Kẹt Xe & Né Đường**:
   - `SaboteurBot` dừng chân ở Ngày 1 để ép các ô đường thành `JAM` ở **Ngày 2**.
   - Sang Ngày 2, server cập nhật trạng thái đường sang `JAM` ($4$ steps) và gửi cho tất cả các đội. Các bot thông minh (`ApexChampionSolver`, `AStarHeuristicBot`) khi lập kế hoạch cho Ngày 2 sẽ nhận biết chi phí 4 bước này và tự động né sang đường Đồng bằng ($2$ steps).
4. **Quyền Tiếp Tế Vô Hạn Xăng**:
   - Theo Trang 6 PDF: *"Xe tiếp nhiên liệu không có dung lượng nhiên liệu tối đa và có thể cung cấp nhiên liệu vô hạn, di chuyển không tiêu tốn nhiên liệu."*
   - Đây là luật chính thức áp dụng bình đẳng cho mọi đội, không phải ưu ái riêng cho bất kỳ bot nào.
5. **Thứ Bậc Xếp Hạng Từ Điển Chuẩn BTC (Lexicographical Hierarchy)**:
   - Hạng 1: $\max$ Tổng số chuỗi Udon độc nhất toàn trận (`total_unique_chains`).
   - Hạng 2: $\max$ Tổng số chuỗi độc nhất tích lũy mỗi ngày (`daily_chains_sum`).
   - Hạng 3: $\max$ Tổng số tô Udon thu thập được (`total_udons`).
   - Hạng 4: $\min$ Tổng thời gian phản hồi lũy kế (`total_response_time_ms`).
   - Hạng 5: Bốc thăm / tung xúc xắc.

---

## 3. Đặc tả Kho Bot Đối Thủ (Opponents Pool)

Tất cả các Bot đối thủ đều kế thừa từ lớp trừu tượng `BaseArenaBot` đặt tại `mock_server/bots/base_bot.py`:

```python
class BaseArenaBot:
    def __init__(self, name: str, seed: int = 42):
        self.name = name
        self.seed = seed

    def plan_day(
        self,
        game_map: GameMap,
        agents: Dict[int, AgentState],
        day: int,
        steps: int,
        day_road_states: Dict[int, RoadState],
        opponent_positions: Dict[str, Dict[int, int]],  # Chỉ là vị trí đầu ngày công khai
    ) -> Dict[int, List[AgentAction]]:
        raise NotImplementedError
```

### 3.1 `GreedyCollectorBot`
- **Mục tiêu**: Tìm kiếm quán Udon gần nhất còn trữ lượng $> 0$.
- **Chiến thuật**:
  - Dùng BFS/Hex A* tìm quán Udon gần nhất còn mì và phi thẳng tới ăn.
  - Xe tiếp tế bám theo xe tuần tra gần nhất.
  - *Điểm yếu thực chiến*: Không có tầm nhìn quy hoạch chuỗi đa ngày; dễ cạn xăng giữa đường.

### 3.2 `SaboteurBot` (Kẻ Phá Bĩnh Giao Thông)
- **Mục tiêu**: Phá hoại giao thông đối phương ở Ngày 1 để tạo bẫy `JAM` ở Ngày 2+.
- **Chiến thuật**:
  - Nhận diện các cung đường huyết mạch nối giữa khu vực xuất phát của đối thủ và các cụm quán Udon lớn.
  - Ở Ngày 1, điều động Xe Tiếp Tế di chuyển đến các nút giao đó và đứng yên (`WAIT`) hoặc di chuyển qua lại để tích lũy số lượt dừng xe vượt ngưỡng $\theta_{\text{jam}}$.
  - Sang Ngày 2, các cung đường này biến thành `JAM` (4 steps), làm đối thủ bị giam chân nếu không kịp đổi hướng.

### 3.3 `AStarHeuristicBot` (Đối Thủ Tiêu Chuẩn - Xăng Động)
- **Mục tiêu**: Cân bằng giữa ăn điểm và bảo toàn nhiên liệu.
- **Tính toán Xăng An toàn Động**:
  - Ngưỡng nhiên liệu an toàn **không hardcode**, mà được tính theo khoảng cách thực tế đến xe tiếp tế gần nhất:
    $$\text{ReserveFuel} = \text{hex\_dist}(c_{\text{patrol}}, c_{\text{refuel}}) \times \text{avg\_terrain\_fuel\_cost} + 2$$
  - Khi xăng của xe tuần tra $\le \text{ReserveFuel}$, xe lập tức hủy mục tiêu săn Udon và quay về rendezvous nạp xăng.

### 3.4 `RandomWalkBot` (Nhiễu Loạn Ngẫu Nhiên Tất Định)
- **Mục tiêu**: Sinh các bước di chuyển ngẫu nhiên vào các ô lân cận hợp lệ (loại trừ `POND`).
- **Tất định 100% (Determinism)**: Sử dụng bộ sinh số ngẫu nhiên cô lập `random.Random(self.seed + day * 1000 + agent_id)` để đảm bảo khi chạy lại cùng seed, hành vi hoàn toàn giống hệt 100%.

### 3.5 `ApexCloneBot` (Tự Đấu So Găng với Ngân Sách Giới Hạn)
- Sử dụng trực tiếp `ApexChampionSolver` với các chế độ chiến thuật khác nhau (`PLAN_ALPHA_BLITZ`, `PLAN_BRAVO_SABOTAGE`, `PLAN_CHARLIE_RANGE`, `PLAN_OMEGA_MCTS`).
- **Giới hạn Ngân Sách Tính Toán**: Khi đóng vai trò bot đối thủ trong đấu trường, giới hạn `max_time_ms = 100ms` hoặc `mcts_iterations = 50` để đảm bảo tốc độ mô phỏng toàn trận luôn $< 1.5\text{s}$.

---

## 4. Chuẩn Dữ Liệu Replay JSON (`MatchReplay`)

Cấu trúc file Replay lưu trữ toàn bộ tiến trình trận đấu với versioning và schema validation:

```json
{
  "schema_version": "1.0.0",
  "match_id": "match_1774523900",
  "match_seed": 42,
  "meta": {
    "width": 16,
    "height": 16,
    "num_days": 4,
    "steps_per_day": [25, 25, 25, 25],
    "fuel_limits": 12,
    "busy_threshold": 4,
    "jammed_threshold": 8
  },
  "board": {
    "terrain_grid": [0, 1, 3, 2],
    "spots": [
      { "spot_id": 1, "cell_id": 42, "chain_id": 101, "max_stock": 5 }
    ]
  },
  "teams": [
    { "team_id": "Apex_Team", "color": "#38bdf8", "solver": "ApexChampionSolver" },
    { "team_id": "Saboteur_Team", "color": "#f87171", "solver": "SaboteurBot" }
  ],
  "days": [
    {
      "day": 1,
      "steps": 25,
      "road_states_start": { "15": 0, "16": 0 },
      "ticks": [
        {
          "step": 0,
          "teams": {
            "Apex_Team": {
              "agents": [
                { "agent_id": 1, "type": "PATROL", "cell_id": 10, "fuel": 12, "action": "MOVE", "target_cell": 11 }
              ],
              "daily_chains": 0,
              "total_chains": 0,
              "total_udons": 0
            }
          },
          "traffic_stops": { "15": 2 }
        }
      ]
    }
  ],
  "final_ranking": [
    {
      "rank": 1,
      "team_id": "Apex_Team",
      "total_unique_chains": 8,
      "daily_chains_sum": 18,
      "total_udons": 64,
      "total_response_time_ms": 12.4
    }
  ]
}
```

- **Backward Compatibility**: Bộ đọc `ReplayParser` kiểm tra `schema_version`. Nếu gặp schema cũ hơn, tự động chạy migration adapter.

---

## 5. Thiết Kế Visualizer Studio e-Sports (`visualizer/`)

### 5.1 Kiến trúc Phân Tầng Canvas (Multi-Canvas Stacking)
Để loại bỏ triệt để nghẽn cổ chai hiệu năng, giao diện sử dụng **3 thẻ `<canvas>` xếp chồng tuyệt đối (CSS absolute stacking)**:

```
[ Canvas 3: Dynamic HUD & Sprites ] -> Redraw mỗi requestAnimationFrame (60 FPS): Xe di chuyển (Lerp), vạch xăng, tia điện, breadcrumbs.
[ Canvas 2: Traffic Network       ] -> Redraw mỗi khi sang Ngày mới hoặc Road State thay đổi.
[ Canvas 1: Static Background     ] -> Redraw 1 lần duy nhất: Lưới lục giác, Địa hình, Quán Udon & Chuỗi.
```
$\implies$ Giảm 90% chi phí tính toán GPU/CPU mỗi frame, giữ vững 60 FPS ngay cả trên máy yếu và map lớn $32 \times 32$.

### 5.2 Nội Suy Chuyển Động Mượt Mà (Lerp Interpolation)
- Tọa độ hiển thị xe giữa tick $t$ và $t+1$ với tiến trình $\alpha \in [0, 1]$:
  $$x(\alpha) = (1 - \alpha) \cdot x_t + \alpha \cdot x_{t+1}$$
  $$y(\alpha) = (1 - \alpha) \cdot y_t + \alpha \cdot y_{t+1}$$
- Xe lướt êm ái giữa các tâm ô lục giác mà không giật cục.

### 5.3 Thống Nhất Hệ Tọa Độ & Inspector Tooltip
- Sử dụng duy nhất các công thức chuyển đổi từ [`core/coordinates.py`](file:///C:/Users/Lenovo/Desktop/Procon-2026/core/coordinates.py):
  - Odd-r $(x, y)$ dùng để tính vị trí pixel trên Canvas.
  - Cube $(q, r, s)$ với $q+r+s=0$ hiển thị trên Tooltip Inspector khi hover chuột.
- Tooltip hiển thị: Tọa độ, loại địa hình, chi phí bước/xăng rời ô, trạng thái đường, danh sách xe đang có mặt.

### 5.4 Bộ Điều Khiển Timeline & Kéo Thả Replay An Toàn
- **Điều khiển Playback**: Nút Play/Pause, Step Back/Forward (tua từng bước để debug), Slider tua thời gian, chọn tốc độ $0.5\times, 1\times, 2\times, 5\times, 10\times$.
- **Kéo Thả Replay An Toàn**:
  - Giới hạn kích thước file $< 50\text{ MB}$.
  - Validate cấu trúc JSON trước khi nạp; nếu file lỗi, hiện Toast cảnh báo màu đỏ thân thiện thay vì crash trang.
  - Parse bất đồng bộ qua `FileReader.readAsText` không chặn UI thread.

---

## 6. Kế Hoạch Kiểm Thử & Tiêu Chuẩn Nghiệm Thu

1. **Unit & Integration Tests (`pytest tests/`)**:
   - `tests/test_arena_bots.py`: Kiểm thử 5 bot đối thủ sinh hành động hợp lệ, không đi vào ao hồ, A* tính xăng động chính xác, RandomWalkBot tất định theo seed.
   - `tests/test_arena_engine.py`:
     - Kiểm thử kẹt xe đa ngày tích lũy.
     - Kiểm thử thứ bậc xếp hạng từ điển (4 tiêu chuẩn chính thức của BTC).
     - **Test Co-location Đa Xe**: 2-4 xe cùng lao vào 1 ô cùng lúc không crash, tiếp tế tức thời chuẩn xác.
     - **Test Round-Trip Determinism**: Chạy 2 lần cùng seed $\rightarrow$ File Replay JSON giống nhau từng byte.
   - `tests/test_replay_manager.py`: Kiểm thử đóng gói, giải nén và validate schema của Replay JSON.
   - `tests/test_arena_api.py`: Kiểm thử các API endpoints của FastAPI server.
2. **Benchmark Hiệu Năng Tự Động**:
   - Bài test benchmark tự động: 1 trận đấu 8 đội, 4 ngày, 25 bước trên map $32 \times 32$ phải hoàn tất trong $< 1.5\text{ s}$ (`assert elapsed < 1.5`).
3. **Zero Regressions**:
   - Toàn bộ 78 bài test hiện có phải tiếp tục **PASS 100%**.
