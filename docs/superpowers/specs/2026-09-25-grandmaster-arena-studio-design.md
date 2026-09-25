# 🍜 ĐẶC TẢ KIẾN TRÚC GRANDMASTER ARENA STUDIO & HỆ THỐNG ĐẤU TRƯỜNG LUYỆN TẬP
> **Dự án: HEXUDON - NAPROCK 18th International Programming Contest / KOSEN Procon 2026**  
> **Tài liệu: Design Specification**  
> **Ngày: 2026-09-25**  
> **Trạng thái: Approved by User**

---

## 1. Bối cảnh & Mục tiêu

### 1.1 Vấn đề hiện tại
- Đấu trường mô phỏng cục bộ hiện tại (`visualizer/` và `mock_server/`) còn thô sơ:
  - Canvas 2D vẽ giật cục theo từng tick, không có hoạt ảnh chuyển động mượt mà (smooth tweening/interpolation).
  - Không có thanh điều khiển timeline (Play/Pause, Step Back/Forward, Scrubber tua thời gian, chọn tốc độ $0.5\times \dots 10\times$).
  - Chưa trực quan hóa được tư duy AI: không có đường dự kiến (breadcrumbs/trajectories), không đánh dấu điểm hẹn tiếp tế (rendezvous points), không có heatmap cảnh báo các điểm kẹt xe (`JAM`).
  - Chưa hỗ trợ xuất file Replay JSON hoặc kéo thả file Replay JSON từ máy chủ BTC (`https://hexudon.hairbui76.id.vn/`) vào để phát lại.
  - Thiếu kho bot đối thủ phong phú để luyện tập các kịch bản đối đầu thực chiến (bị đối thủ gài kẹt xe, bị đối thủ tranh chấp đường).

### 1.2 Mục tiêu của Grandmaster Arena Studio
1. **Nâng cấp Động cơ Đấu trường & Kho Bot Đối thủ (`mock_server/` & `arena/`)**:
   - Cung cấp sẵn 5 loại bot đối thủ: `GreedyCollectorBot`, `SaboteurBot`, `AStarHeuristicBot`, `RandomWalkBot`, `ApexCloneBot`.
   - Hỗ trợ đấu trường từ 2 đến 8 đội đồng thời, tuân thủ 100% luật kẹt xe đa ngày và thứ bậc xếp hạng từ điển.
   - Cung cấp chuẩn dữ liệu `MatchReplay` hoàn chỉnh có khả năng xuất/nhập file JSON.
2. **Nâng cấp Visualizer Studio Đẳng cấp e-Sports (`visualizer/static/`)**:
   - **Layered Canvas Renderer**: Phân tầng 5 lớp vẽ (Lưới địa hình, Heatmap tắc đường, Quán Udon & Chuỗi, Đường dự kiến chiến thuật, Hạm đội xe & Thanh xăng).
   - **Smooth Lerp Interpolation**: Chuyển động xe lướt mượt mà giữa các ô lục giác với tần số 60 FPS.
   - **Timeline Scrubber**: Kéo thả thời gian tùy ý, tua từng bước để debug thuật toán, điều chỉnh tốc độ từ $0.5\times$ đến $10\times$.
   - **Chiến thuật Trực quan**: Hiệu ứng chớp điện khi tiếp tế lướt (Rendezvous Pulse), cảnh báo xe sắp cạn xăng, cảnh báo tắc đường `JAM`.
   - **Replay Manager**: Xuất file Replay và Kéo thả file Replay JSON vào xem lại tức thì.

---

## 2. Kiến trúc Hệ thống & Dòng Dữ liệu

```
                                  ┌──────────────────────────────────────────────┐
                                  │       WEB VISUALIZER STUDIO (Port 8000)      │
                                  │  - Layered Canvas Renderer (60 FPS)          │
                                  │  - Playback Scrubber & Speed Controls        │
                                  │  - Tactics Overlay (Breadcrumbs, JAM, Pulse) │
                                  │  - Drag & Drop Replay Player                 │
                                  └──────────────────────┬───────────────────────┘
                                                         │ REST API
                                                         ▼
┌────────────────────────────────────────────────────────────────────────────────────────┐
│                        LOCAL TOURNAMENT ARENA SERVER (FastAPI)                         │
│                                                                                        │
│  ┌────────────────────────┐  ┌───────────────────────────┐  ┌───────────────────────┐  │
│  │  Official BTC Mock API │  │ Multi-Team Match Runner   │  │ Replay Manager        │  │
│  │  - /api/game/board     │  │ - 2 đến 8 đội đồng thời   │  │ - Schema chuẩn 100%   │  │
│  │  - /api/game/day       │  │ - Tắc đường đa ngày       │  │ - Export / Import     │  │
│  │  - /api/game/actions   │  │ - Lexicographical scoring │  │   Replay JSON         │  │
│  └───────────▲────────────┘  └─────────────┬─────────────┘  └───────────────────────┘  │
└──────────────┼─────────────────────────────┼───────────────────────────────────────────┘
               │ (Localhost)                 ▼
 ┌─────────────┴───────────┐   ┌─────────────────────────────────────────────────────────┐
 │ ĐỘI TA: client.py       │   │ KHO BOT ĐỐI THỦ (OPPONENTS POOL)                        │
 │ - TwoPhaseOrchestrator  │   │ 1. GreedyCollectorBot: Tham ăn điểm Udon gần nhất       │
 │ - ApexChampionSolver    │   │ 2. SaboteurBot: Cố tình đi chậm chặn đường gây JAM      │
 │ - AlphaZero MCTS        │   │ 3. AStarHeuristicBot: Tìm đường tối ưu xăng tiêu chuẩn  │
 │                         │   │ 4. RandomWalkBot: Đi lang thang ngẫu nhiên               │
 │                         │   │ 5. ApexClones: Bản sao AI của ta để tự đấu chính mình   │
 └─────────────────────────┘   └─────────────────────────────────────────────────────────┘
```

---

## 3. Đặc tả Kho Bot Đối Thủ (Opponents Pool)

Tất cả các Bot đối thủ đều kế thừa từ lớp trừu tượng `BaseArenaBot` đặt tại `mock_server/bots/base_bot.py`:

```python
class BaseArenaBot:
    def __init__(self, name: str):
        self.name = name

    def plan_day(
        self,
        game_map: GameMap,
        agents: Dict[int, AgentState],
        day: int,
        steps: int,
        day_road_states: Dict[int, RoadState],
        opponent_positions: Dict[str, Dict[int, int]],
    ) -> Dict[int, List[AgentAction]]:
        raise NotImplementedError
```

### 3.1 `GreedyCollectorBot`
- **Mục tiêu**: Tìm kiếm quán Udon gần nhất còn trữ lượng $> 0$.
- **Chiến thuật**:
  - Dùng BFS/Hex A* tính đường đi ngắn nhất đến quán Udon gần nhất.
  - Xe tuần tra chạy thẳng tới quán để ăn.
  - Xe tiếp tế chạy theo sau xe tuần tra gần nhất.
  - *Điểm mù chiến thuật*: Không quy hoạch phủ chuỗi đa ngày, dễ cạn xăng nếu quán ở quá xa.

### 3.2 `SaboteurBot` (Kẻ Phá Bĩnh Giao Thông)
- **Mục tiêu**: Phá hoại giao thông đối phương ở Ngày 1 để tạo bẫy `JAM` ở Ngày 2+.
- **Chiến thuật**:
  - Nhận diện các cung đường huyết mạch nối giữa khu vực xuất phát của đối thủ và các cụm quán Udon lớn.
  - Ở Ngày 1, điều động Xe Tiếp Tế (vô hạn xăng) di chuyển đến các nút giao đó và đứng yên (`WAIT`) hoặc di chuyển qua lại để tích lũy số lượt dừng xe vượt ngưỡng $\theta_{\text{jam}}$.
  - Sang Ngày 2, các cung đường này biến thành `JAM` (4 steps), làm đối thủ bị giam chân.

### 3.3 `AStarHeuristicBot` (Đối Thủ Tiêu Chuẩn)
- **Mục tiêu**: Cân bằng giữa ăn điểm và bảo toàn nhiên liệu.
- **Chiến thuật**:
  - Sử dụng A* tính chi phí theo đúng định luật ô xuất phát.
  - Khi xe tuần tra còn $\le 3$ lít xăng, tự động chuyển mục tiêu di chuyển về vị trí xe tiếp tế để nạp xăng.

### 3.4 `RandomWalkBot` (Nhiễu Loạn Ngẫu Nhiên)
- **Mục tiêu**: Sinh các bước di chuyển ngẫu nhiên vào các ô lân cận hợp lệ (loại trừ `POND`).
- **Tác dụng**: Tạo môi trường giao thông phức tạp, kiểm tra độ bền của AI khi gặp tình huống bất ngờ.

### 3.5 `ApexCloneBot` (Tự Đấu So Găng)
- Sử dụng trực tiếp `ApexChampionSolver` với các chế độ chiến thuật khác nhau (`PLAN_ALPHA_BLITZ`, `PLAN_BRAVO_SABOTAGE`, `PLAN_CHARLIE_RANGE`, `PLAN_OMEGA_MCTS`) để benchmark đối đầu nội bộ.

---

## 4. Chuẩn Dữ Liệu Replay JSON (`MatchReplay`)

Cấu trúc file Replay lưu trữ toàn bộ tiến trình trận đấu:

```json
{
  "version": "1.0.0",
  "match_id": "match_1774523900",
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
    "terrain_grid": [0, 1, 3, 2, ...],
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

---

## 5. Thiết Kế Visualizer Studio e-Sports (`visualizer/`)

### 5.1 Kiến trúc Phân Tầng Vẽ Canvas (Layered Canvas Engine)
Toàn bộ chu trình vẽ trên Canvas được chia thành 5 tầng độc lập:
1. **Layer 0 - Grid & Terrain**: Lưới lục giác Odd-r, tô màu theo địa hình: Plain (xanh lục pastel), Mountain (nâu xám), Pond (xanh dương đậm có sóng nhẹ), Road (xám đen asphalt).
2. **Layer 1 - Dynamic Traffic**: Hiển thị trạng thái đường:
   - `SMOOTH`: Vạch kẻ xám mờ.
   - `CONGESTED`: Vạch kẻ vàng cam.
   - `JAM`: Vạch kẻ đỏ thẫm viền phát sáng (glow animation) cảnh báo điểm nghẽn.
3. **Layer 2 - Udon Spots & Franchise Badges**:
   - Biểu tượng tô mì Udon.
   - Vòng tròn màu viền đại diện cho `chain_id`.
   - Vạch trữ lượng (stock bar) co lại khi bị ăn.
4. **Layer 3 - Tactical Breadcrumbs & Rendezvous Flags**:
   - Đường nét đứt màu sắc tương ứng của từng đội thể hiện lộ trình dự kiến.
   - Cờ/icon lá cờ nhỏ đánh dấu ô hẹn tiếp tế lướt.
5. **Layer 4 - Vehicles & HUD**:
   - Biểu tượng xe hơi / xe tiếp tế được tô màu theo đội.
   - Thanh xăng mini trên nóc xe ($0 \dots 12$ vạch). Nếu xăng $\le 2$, viền xe chớp đỏ.
   - Hiệu ứng phát sáng tia điện xanh lan tỏa khi có sự kiện Tiếp tế lướt tức thời.

### 5.2 Nội Suy Chuyển Động Mượt Mà (Lerp Interpolation)
- Tần số vẽ: $60\text{ FPS}$ qua `requestAnimationFrame`.
- Vị trí xe tại thời gian nội suy $t \in [0, 1]$:
  $$x(t) = (1 - t) \cdot x_{\text{from}} + t \cdot x_{\text{to}}$$
  $$y(t) = (1 - t) \cdot y_{\text{from}} + t \cdot y_{\text{to}}$$
- Khi người dùng kéo thanh tua nhanh hoặc bấm nhảy tick, animation cập nhật tức thì.

### 5.3 Bộ Điều Khiển Timeline & Tương Tác
- **Timeline Slider**: Thanh trượt kéo thả tua trực tiếp đến bất kỳ Ngày $d$, Bước $s$.
- **Nút điều khiển**: `[ |< First ]`, `[ < Prev Step ]`, `[ ▶ Play / ⏸ Pause ]`, `[ Next Step > ]`, `[ Last >| ]`.
- **Nút chọn tốc độ**: $0.5\times$, $1\times$ (chuẩn), $2\times$, $5\times$, $10\times$ (turbo).
- **Inspector Tooltip**: Hover vào ô lục giác bất kỳ hiển thị popup thông tin:
  - Tọa độ $(x, y)$ và Cube $(q, r, s)$.
  - Loại địa hình & Chi phí bước/xăng khi rời ô này.
  - Trạng thái đường và lưu lượng dừng xe tích lũy.
  - Danh sách các xe đang hiện diện trong ô.
- **Kéo Thả Replay**: Hỗ trợ kéo file `.json` thả vào bất kỳ đâu trên màn hình để load trận đấu.

---

## 6. Kế Hoạch Kiểm Thử & Tiêu Chuẩn Nghiệm Thu

1. **Unit Tests (`pytest tests/`)**:
   - `tests/test_arena_bots.py`: Kiểm thử 5 bot đối thủ sinh hành động hợp lệ, không đi vào ao hồ, xử lý an toàn khi cạn xăng.
   - `tests/test_arena_engine.py`: Kiểm thử động cơ đấu trường tính kẹt xe đa ngày, tính điểm từ điển, kho độc lập và tiếp tế tức thời.
   - `tests/test_replay_manager.py`: Kiểm thử đóng gói và giải nén Replay JSON, đảm bảo tính toàn vẹn 100%.
   - `tests/test_arena_api.py`: Kiểm thử các API endpoints của FastAPI server.
2. **Zero Regressions**:
   - Toàn bộ 78 bài test hiện có phải tiếp tục **PASS 100%**.
3. **Hiệu năng & Trải nghiệm**:
   - Mô phỏng 1 trận đấu 8 đội, 4 ngày, 25 bước trên map $32 \times 32$ hoàn tất trong $< 1.5\text{ s}$.
   - Giao diện Canvas chạy mượt mà ở 60 FPS.
