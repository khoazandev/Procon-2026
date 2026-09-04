# Thiết Kế Tinh Gọn Codebase & Hợp Nhất Hệ Thống Procon-2026 HEXUDON

> **Mục tiêu**: Loại bỏ toàn bộ các solver trung gian lỗi thời, gộp các script chạy rải rác thành một CLI Arena thống nhất, giữ lại **Bộ Não Vô Địch Mạnh Nhất (`ApexChampionSolver`)** cùng **Module Mạng Nơ-ron PyTorch** theo yêu cầu của người dùng.

---

## 1. Hiện trạng & Lý do Tinh gọn

Trong quá trình nghiên cứu và tối ưu qua 10 thế hệ, hệ thống đã tạo ra nhiều solver thử nghiệm (`lns_solver`, `champion_solver`, `god_solver`, `supreme_solver`, `master_solver`, `invincible_solver`, `adaptive_live_solver`) và 7 file script chạy độc lập ở thư mục gốc.

Hiện tại, **`ApexChampionSolver`** đã tích hợp toàn bộ:
- 4 Vũ khí Vô địch (`flying_rendezvous`, `traffic_sabotage`, `mcmf_vrp_optimizer`, `TacticalPlanMode`).
- Bộ gen tối ưu sau 10 thế hệ tiến hóa (`models/invincible_champion_genome.json`).
- Hỗ trợ mọi cấu hình hạm đội xe (1..N xe tiếp tế + xe tuần tra).

Do đó, các solver trung gian cũ không còn giá trị sử dụng trong thi đấu và làm phân mảnh codebase.

---

## 2. Bản Đồ Cấu Trúc File Mới Sau Khi Tinh Gọn

```
procon-2026/
├── core/                           # [GIỮ NGUYÊN] Lõi vật lý & luật thi đấu HEXUDON
│   ├── coordinates.py              # Hình học Lục giác, Axial/Cube mapping, Khoảng cách
│   ├── terrain.py                  # 4 loại địa hình, chi phí theo ô xuất phát
│   ├── map.py                      # GameMap, UdonSpot, kho stock, BFS Reachability
│   ├── agent.py                    # AgentState, AgentAction, quản lý nhiên liệu
│   ├── traffic.py                  # Công thức tính lưu lượng & tắc đường đa ngày
│   └── simulator.py                # Vòng lặp mô phỏng & so sánh điểm 5 tiêu chí
│
├── solver/                         # [TINH GỌN] Chỉ giữ lại Lõi Vô Địch & Mạng Nơ-ron
│   ├── apex_champion_solver.py     # 👑 BỘ NÃO VÔ ĐỊCH MẠNH NHẤT (Sản phẩm chính thức)
│   ├── flying_rendezvous.py        # ⚡ Vũ khí 1: Tiếp tế lướt không gian - thời gian đa xe
│   ├── traffic_sabotage.py         # 💣 Vũ khí 2: Gài bẫy kẹt xe đối thủ Ngày 1
│   ├── mcmf_vrp_optimizer.py       # 📐 Vũ khí 3: Quy hoạch toàn cục tối ưu toán học MCMF
│   ├── clustering.py               # Phân rã chuỗi Udon đa ngày (100% Chain Monopoly)
│   ├── pathfinding.py              # Thuật toán Hex A* đa trọng số
│   ├── evolutionary_optimizer.py   # Quản lý StrategyGenome & nạp invincible genome
│   ├── baseline_solver.py          # Đối thủ mẫu phục vụ kiểm thử
│   ├── neural_net.py               # [GIỮ LẠI] Mạng Nơ-ron PyTorch Dual-Head ResNet
│   ├── neural_solver.py            # [GIỮ LẠI] AI Solver tích hợp Neural Network
│   └── state_encoder.py            # [GIỮ LẠI] Mã hóa Tensor 12 kênh không gian
│
├── visualizer/                     # [CẬP NHẬT] Web Dashboard Port 8000
│   ├── app.py                      # FastAPI Backend chuẩn hóa chỉ dùng Apex & Baseline
│   └── static/                     # HTML5/Canvas UI trực quan, bản đồ nhiệt tắc đường
│
├── models/                         # [GIỮ NGUYÊN] Dữ liệu trọng số
│   ├── invincible_champion_genome.json # Bộ gen chiến thuật tối thượng sau 10 thế hệ
│   └── hexudon_neural_weights.pt       # Trọng số Mạng Nơ-ron PyTorch
│
├── client.py                       # Client kết nối máy chủ thi đấu Procon
├── http_client.py                  # HTTP REST LAN Client với Auto-Retry
├── run_arena.py                    # [HỢP NHẤT MỚI] Đấu trường duy nhất (--mode 8team, 1000, 2map)
├── run_auto_evolution.py           # Vòng lặp tự tiến hóa thế hệ
├── train_offline_ai.py             # Huấn luyện Mạng nơ-ron Offline
└── tests/                          # [TINH GỌN] 15 file test bao phủ 100% hệ thống chuẩn
```

---

## 3. Danh Sách Các File Cần Loại Bỏ

### ❌ 8 Solver cũ cần xóa:
1. `solver/lns_solver.py`
2. `solver/rendezvous.py` (Đã có `flying_rendezvous.py`)
3. `solver/champion_solver.py`
4. `solver/god_solver.py`
5. `solver/supreme_solver.py`
6. `solver/master_solver.py`
7. `solver/invincible_solver.py`
8. `solver/adaptive_live_solver.py` (Đã tích hợp trong `ApexChampionSolver`)

### ❌ 5 Script chạy trùng lặp ở thư mục gốc cần xóa:
1. `benchmark_1000.py` (Chuyển vào `run_arena.py --mode 1000`)
2. `deep_dive_2maps.py` (Chuyển vào `run_arena.py --mode 2map`)
3. `run_8clone_arena.py` (Chuyển vào `run_arena.py --mode 8clone`)
4. `run_8team_tournament.py` (Chuyển vào `run_arena.py --mode 8team`)
5. `run_tournament.py` (Cũ)

### ❌ 6 File test cũ cần xóa:
1. `tests/test_lns_solver.py`
2. `tests/test_champion.py`
3. `tests/test_god.py`
4. `tests/test_master.py`
5. `tests/test_adaptive_live.py`
6. `tests/test_rendezvous.py`

---

## 4. Thiết Kế `run_arena.py` (Unified Arena CLI)

```python
# Cú pháp chạy đa năng:
python run_arena.py --mode 8team      # Đấu trường 8 đội với tắc đường đa ngày
python run_arena.py --mode 1000       # Chạy benchmark 1.000 trận map 32x32 lớn nhất
python run_arena.py --mode 2map       # Thử nghiệm 2 bản đồ chuyên biệt (Núi hiểm trở & Mở)
python run_arena.py --mode 8clone     # 8 biến thể AI tự đối đầu
```

---

## 5. Kế Hoạch Kiểm Thử & Đảm Bảo An Toàn

1. Viết `run_arena.py` hợp nhất tất cả các kịch bản thi đấu.
2. Cập nhật các import trong `visualizer/app.py`, `client.py`, `http_client.py` trỏ chuẩn xác về `ApexChampionSolver`.
3. Xóa các file cũ đã liệt kê.
4. Chạy toàn bộ `pytest tests/ -v` để đảm bảo 100% tests PASS mà không có bất kỳ broken import nào.
5. Cập nhật `README.md` phản ánh cấu trúc sạch và mạnh nhất.
