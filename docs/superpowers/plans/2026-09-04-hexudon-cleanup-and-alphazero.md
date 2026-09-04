# Kế Hoạch Triển Khai: Tinh Gọn Codebase & Xây Dựng Hệ Thống AlphaZero Deep MCTS

> **Mục tiêu**: Thực hiện dọn dẹp sạch sẽ toàn bộ các file rác/cũ theo bản thiết kế đã duyệt, đồng thời xây dựng hệ thống **AlphaZero Deep MCTS (Monte Carlo Tree Search + Deep ResNet)** để AI có khả năng nhìn thấu mọi bản đồ và tự động học qua Self-Play.

---

## Task 1: Xây Dựng Unified CLI Arena (`run_arena.py`)
- **Mô tả**: Hợp nhất toàn bộ các kịch bản thi đấu (`8team`, `1000`, `2map`, `8clone`) vào một công cụ dòng lệnh duy nhất với giao diện chuyên nghiệp.
- **File**: `run_arena.py`
- **Các cờ lệnh**:
  - `--mode 8team`: Đấu trường 8 đội với tắc đường đa ngày
  - `--mode 1000`: Chạy benchmark 1.000 trận map 32x32 lớn nhất
  - `--mode 2map`: Kiểm tra 2 bản đồ chuyên biệt (Núi hiểm trở & Mở)
  - `--mode 8clone`: 8 biến thể AI tự đối đầu

## Task 2: Dọn Dẹp File Cũ & Chuẩn Hóa Imports
- **Mô tả**:
  - Xóa 8 solver trung gian cũ: `lns_solver.py`, `rendezvous.py`, `champion_solver.py`, `god_solver.py`, `supreme_solver.py`, `master_solver.py`, `invincible_solver.py`, `adaptive_live_solver.py`.
  - Xóa 5 script chạy rải rác: `benchmark_1000.py`, `deep_dive_2maps.py`, `run_8clone_arena.py`, `run_8team_tournament.py`, `run_tournament.py`.
  - Cập nhật chuẩn hóa imports trong `client.py`, `http_client.py`, `visualizer/app.py`.

## Task 3: Dọn Dẹp Bộ Test & Xác Nhận 100% PASS
- **Mô tả**:
  - Xóa các test của solver cũ: `test_lns_solver.py`, `test_champion.py`, `test_god.py`, `test_master.py`, `test_adaptive_live.py`, `test_rendezvous.py`.
  - Chạy `pytest tests/ -v` để đảm bảo toàn bộ các bài test của Core, Apex, Client, Multi-Team đều PASS 100%.

## Task 4: Xây Dựng Cây Tìm Kiếm Không Gian Monte Carlo Tree Search (`solver/mcts_engine.py`)
- **Mô tả**:
  - Xây dựng thuật toán MCTS cho bàn cờ Hexagon với công thức PUCT chuẩn AlphaZero.
  - Sử dụng mạng nơ-ron Dual-Head (`solver/neural_net.py`) để dẫn đường Policy $\pi$ và Value $V(s)$.
  - Viết test kiểm thử tại `tests/test_mcts.py`.

## Task 5: Xây Dựng Pipeline Tự Học Self-Play AlphaZero (`train_alphazero_procon.py`)
- **Mô tả**:
  - Vòng lặp tự động sinh bản đồ $32 \times 32$ với đủ thế đất dị.
  - Tự chơi đối kháng giữa các phiên bản MCTS, lưu replay buffer $(s, \pi, z)$.
  - Tự động huấn luyện Backpropagation (Policy Loss + Value Loss) và tự đánh giá thăng hạng Champion mới.

## Task 6: Tích Hợp Chế Độ MCTS Vào `ApexChampionSolver` & Web Visualizer
- **Mô tả**:
  - Thêm chế độ tác chiến `TacticalPlanMode.PLAN_OMEGA_MCTS` (Chế độ Tính Toán Sâu / Deep Thinking) vào `ApexChampionSolver`.
  - Cập nhật Web Dashboard và tài liệu `README.md`.
