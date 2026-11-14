# 🍜 HEXUDON — Procon 2026 Official Client & Solver

> **NAPROCK 18th International Programming Contest & Procon Việt Nam 2026 — Phần thi đối kháng "HEXUDON"**
> Tài liệu chính thức: `official/vn/2026_Procon_Problem_VI.pdf` · `official/jp/docs/` · `official/README.md`

---

## 1. Tổng quan & Luật chuẩn

Hệ thống điều khiển đội xe **tuần tra** (`PATROL`, thu thập mì udon) và **tiếp nhiên liệu** (`REFUEL`, nạp xăng khi đứng chung ô) trên lưới lục giác **even-r** (hàng chẵn lệch phải, theo Q1 chính thức), tối ưu theo đúng thứ tự xếp hạng của đề thi:

1. **Tiêu chí 1**: Tổng số thương hiệu (chuỗi) udon khác nhau thu thập được trong cả trận.
2. **Tiêu chí 2**: Tổng lũy kế số chuỗi udon khác nhau thu thập được mỗi ngày.
3. **Tiêu chí 3**: Tổng số phần udon thu thập được trong cả trận.
4. **Tiêu chí 4**: Tổng thời gian phản hồi lũy kế thấp nhất cho phương án hợp lệ cuối cùng mỗi ngày.

Các quy tắc cốt lõi được kiểm chứng khớp 100% từng bước với server chính thức Việt Nam & Nhật Bản:
- **Chi phí theo ô xuất phát**: Đồng bằng `2 bước / 1 xăng`, Núi `3 bước / 2 xăng`, Đường `1 / 2 / 4 bước` (Thông thoáng / Đông / Tắc) và `2 xăng`, Ao không thể đi vào.
- **Thứ tự xử lý mỗi bước** (Q6): Trừ xăng khi cập đích → Di chuyển → Nhận udon (ưu tiên ID xe nhỏ hơn) → Tiếp đầy bình xăng nếu có xe tiếp nhiên liệu chung ô → Cộng lượt lưu trú đường.
- **Tồn kho & Nhiên liệu**: Tồn kho udon riêng biệt cho từng đội và nạp lại đầu ngày; xăng xe tuần tra giữ nguyên qua ngày mới; trạng thái kẹt đường tính chung trên toàn bộ các đội trong 2 ngày gần nhất.

---

## 2. Kiến trúc luồng thi đấu

```text
http_client.py (run_match) + server_api.py (VNServer / JPServer / login_vn)
  ├─ Chọn vai trò đội xe trước trận: solver/fleet_role_allocator.py (BFS 1-median / 2-median)
  └─ client.py (ProconClient)
       └─ solver/two_phase_orchestrator.py
            ├─ Phase 1 (< 50 ms): apex_champion_solver → flying_rendezvous
            │                     + dynamic_intercept_planner + cross_day_positioner
            └─ Phase 2 (Anytime): anytime_local_search (Cheapest Insertion + Multi-Wave SA)
                                  + dynamic_intercept_planner + cross_day_positioner
                                  (chỉ gửi đè khi cải thiện thực sự thứ hạng ngày)
```

---

## 3. Cấu trúc mã nguồn

```text
Procon-2026/
├── core/                             # Mô hình luật chuẩn & giao thức wire
│   ├── coordinates.py                # Tọa độ lục giác even-r, cube, hướng 0..5, khoảng cách
│   ├── terrain.py                    # Địa hình & bảng chi phí theo ô xuất phát
│   ├── map.py                        # GameMap, UdonSpot
│   ├── agent.py                      # AgentState, AgentAction, AgentType
│   ├── traffic.py                    # Tính trạng thái đường (SMOOTH / CONGESTED / JAM)
│   ├── simulator.py                  # Bộ mô phỏng chuẩn duy nhất (simulate_day, SimulationEngine)
│   ├── wire.py                       # Chuyển đổi JSON chính thức <-> mô hình nội bộ
│   └── match_cache.py                # PreFlightValidator kiểm tra hợp lệ tuyệt đối trước khi gửi
├── solver/                           # Bộ giải VRP đa xe kết hợp tiếp nhiên liệu
│   ├── fleet_role_allocator.py       # Phân bổ PATROL / REFUEL trước trận (1-median / 2-median)
│   ├── two_phase_orchestrator.py     # Điều phối 2 pha theo ngân sách thời gian & chốt an toàn
│   ├── apex_champion_solver.py       # Bộ lập kế hoạch cơ sở (PLAN_ALPHA_BLITZ / PLAN_AUTO_ADAPTIVE)
│   ├── flying_rendezvous.py          # Săn chuỗi đa điểm + hẹn gặp tiếp xăng lưu động
│   ├── dynamic_intercept_planner.py  # Đón lõng quỹ đạo & nối chuyến tiếp xăng đa xe
│   ├── cross_day_positioner.py       # Định vị liên ngày, ghép cặp nạp xăng cuối ngày & vét kho ngày cuối
│   ├── anytime_local_search.py       # Tối ưu VRP / Simulated Annealing đa đợt theo deadline
│   ├── pathfinding.py                # A* lục giác có ràng buộc bước đi & nhiên liệu
│   └── baseline_solver.py            # Đối thủ cơ sở dùng trong giả lập
├── tools/                            # Công cụ benchmark & kiểm chứng E2E
│   ├── bench_official.py             # Benchmark trên 18 bản đồ chính thức (so với điểm đội vô địch)
│   ├── jp_e2e.py                     # Chạy trận E2E trực tiếp với binary server Nhật Bản
│   └── verify_replay.py              # Đối chiếu replay server Việt Nam từng bước với simulate_day
├── official/                         # Đề thi, Q&A Q1–Q62, OpenAPI VN, 18 bản đồ & server Nhật
├── mock_server/                      # Giả lập đấu trường nhiều đội & xuất/nạp replay
├── visualizer/                       # Giao diện Web Arena trực quan hóa trận đấu (FastAPI + Canvas)
├── tests/                            # Bộ kiểm thử đơn vị, tích hợp & E2E
├── server_api.py                     # Adapter HTTP chuẩn cho VNServer, JPServer và đăng nhập JWT
├── client.py                         # Cầu nối trạng thái trận đấu & tiền kiểm phương án
├── http_client.py                    # Trình chạy trận đấu chính thức (CLI)
└── run_arena.py                      # Đấu trường giả lập CLI (8team / 2map / 1000)
```

---

## 4. Hướng dẫn sử dụng

```powershell
# 1. Thi đấu trên Server Việt Nam (đăng nhập bằng tài khoản đội hoặc truyền --token <JWT>)
# Chế độ luyện tập tự chơi (--practice):
python http_client.py --server vn --url https://hexudon.hairbui76.id.vn --username <TK> --password <MK> --game-id <GAME_ID> --practice --practice-budget 2.0

# Chế độ luyện tập đối kháng chung (--competitive):
python http_client.py --server vn --url https://hexudon.hairbui76.id.vn --username <TK> --password <MK> --game-id <GAME_ID> --competitive

# Chế độ thi đấu chính thức (live):
python http_client.py --server vn --url https://hexudon.hairbui76.id.vn --token <JWT> --game-id <GAME_ID>

# 2. Thi đấu với Server chính thức Nhật Bản chạy local
python http_client.py --server jp --url http://127.0.0.1:8080 --token <PROCON_TOKEN>

# 3. Kiểm chứng độ khớp 100% từng bước giữa Replay Server VN và simulate_day
python tools/verify_replay.py --url https://hexudon.hairbui76.id.vn --username <TK> --password <MK> --game-id <GAME_ID>

# 4. Benchmark trên toàn bộ 18 bản đồ chính thức & E2E Server Nhật
python tools/bench_official.py --budget 2.0
python tools/jp_e2e.py

# 5. Đấu trường giả lập & Giao diện trực quan Web Arena
python run_arena.py --mode 8team
python -m uvicorn visualizer.app:app --reload --port 8000

# 6. Chạy toàn bộ bộ kiểm thử (bao gồm E2E với binary server Nhật)
$env:HEXUDON_E2E="1"; python -m pytest -q
```
