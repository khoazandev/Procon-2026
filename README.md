# 🍜 HEXUDON - Procon 2026 Solver
> **NAPROCK 18th International Programming Contest (Takamatsu, Kagawa, Japan), Competition Section "HEXUDON"**
> Official statement: `Đề thi Procon_Tiếng Việt.pdf`

---

## 1. Tổng quan

Client thi đấu cho bài HEXUDON: điều khiển xe tuần tra (thu udon) và xe tiếp nhiên liệu trên bản đồ lục giác, tối đa hóa theo đúng thứ tự xếp hạng của đề:

1. Số loại udon (chuỗi) khác nhau trong cả trận
2. Tổng số loại udon khác nhau theo từng ngày
3. Tổng số phần udon
4. Tổng thời gian phản hồi (thấp hơn thắng)

Các luật then chốt mà code tuân theo:
- Chi phí di chuyển tính theo **ô đang đứng**: Đồng bằng 2 bước/1 xăng, Núi 3/2, Đường 1/2/4 bước (thông thoáng/đông/tắc) và 2 xăng, Ao không đi được.
- Kho udon tại mỗi điểm **độc lập theo từng đội** và **nạp đầy lại mỗi ngày**. Đối thủ chỉ ảnh hưởng tới ta qua mức kẹt đường (chung cho mọi đội).
- Nhiên liệu **không** tự nạp lại sang ngày mới; xe tiếp nhiên liệu đứng chung ô ≥ 1 bước sẽ nạp đầy bình.

## 2. Luồng thi đấu thật

```
http_client.py (ProconHTTPClient)
  └─ client.py (ProconClient, PLAN_AUTO_ADAPTIVE)
       └─ solver/two_phase_orchestrator.py
            ├─ Phase 1 (< 50 ms): apex_champion_solver → flying_rendezvous
            │                     (+ dynamic_intercept_planner, pathfinding)
            │                     → cross_day_positioner (định vị cuối ngày)
            └─ Phase 2 (thời gian còn lại): anytime_local_search
                 chỉ gửi đè khi (chuỗi, tô) tốt hơn hẳn Phase 1
```

## 3. Cấu trúc mã nguồn

```
procon-2026/
├── core/                         # Luật & mô phỏng
│   ├── coordinates.py            # Tọa độ lục giác (odd-r, cube), láng giềng, khoảng cách
│   ├── terrain.py                # Địa hình & chi phí theo ô xuất phát (Bảng 1 của đề)
│   ├── map.py                    # GameMap, UdonSpot
│   ├── agent.py                  # AgentState, AgentAction
│   ├── traffic.py                # Lưu lượng giao thông 2 ngày / số đội → trạng thái đường
│   ├── simulator.py              # Mô phỏng & chấm điểm theo tiêu chí của đề
│   ├── match_cache.py            # PreFlightValidator, lưu trạng thái mỗi ngày
│   └── time_budget.py            # Ngân sách thời gian phản hồi
├── solver/
│   ├── two_phase_orchestrator.py # Điều phối Phase 1 / Phase 2
│   ├── apex_champion_solver.py   # Lập kế hoạch ngày (PLAN_ALPHA_BLITZ, PLAN_AUTO_ADAPTIVE)
│   ├── flying_rendezvous.py      # Săn nhiều điểm + tiếp nhiên liệu giữa ngày
│   ├── dynamic_intercept_planner.py # Lịch hẹn gặp xe tiếp nhiên liệu
│   ├── cross_day_positioner.py   # Định vị cuối ngày, vét kho ngày cuối
│   ├── anytime_local_search.py   # Phase 2: tìm kiếm cục bộ
│   ├── fleet_role_allocator.py   # Chọn vai trò xe trước trận
│   ├── pathfinding.py            # A* lục giác có ràng buộc bước/xăng
│   └── baseline_solver.py        # Đối thủ mẫu cho benchmark
├── mock_server/                  # Giả lập server nhiều đội
│   ├── multi_team_engine.py      # Mô phỏng nhiều đội, kẹt đường dùng chung, kho riêng
│   ├── map_generator.py          # Sinh bản đồ liên thông 8x8..32x32
│   ├── replay_manager.py         # Xuất/nạp replay JSON
│   └── bots/                     # Đối thủ: random, greedy, A*, Apex clone
├── visualizer/                   # Web arena (FastAPI + Canvas)
├── docs/superpowers/specs/       # Thiết kế đã duyệt
├── tests/                        # PyTest
├── run_arena.py                  # Đấu trường CLI
├── client.py                     # Client thi đấu
└── http_client.py                # HTTP client tới server chính thức
```

## 4. Sử dụng

```bash
# Server Việt Nam (luyện tập tự chơi)
python http_client.py --server vn --url https://hexudon.hairbui76.id.vn --token <JWT> --game-id <ID> --practice
# Server Việt Nam (trận thật)
python http_client.py --server vn --url <URL> --token <JWT> --game-id <ID>
# Server chính thức của Nhật chạy local (xem tools/jp_e2e.py)
python http_client.py --server jp --url http://127.0.0.1:8080 --token token-p0

# Đấu trường CLI
python run_arena.py --mode 8team     # 7 đội đồng thời trên map 32x32
python run_arena.py --mode 1000      # 1000 trận với BaselineSolver
python run_arena.py --mode 2map      # 2 bản đồ 32x32 với A* bot

# Web arena
python -m uvicorn visualizer.app:app --reload --port 8000

# Kiểm thử
python -m pytest -q
```

> Lưu ý: `--mode 1000` đang dùng 3 ngày/trận, ngoài khoảng 4–10 ngày của đề, và đối thủ BaselineSolver quá yếu nên tỉ lệ thắng ở đó không phản ánh thực chiến.
