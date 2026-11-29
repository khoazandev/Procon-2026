# 🍜 HEXUDON — Procon 2026 Native Rust Engine & Client

> **NAPROCK 18th International Programming Contest & Procon Việt Nam 2026 — Phần thi đối kháng "HEXUDON"**  
> Tài liệu chính thức: `official/vn/2026_Procon_Problem_VI.pdf` · `official/jp/docs/` · `official/README.md`

---

## 1. Tổng quan & Luật chuẩn

Hệ thống **100% Native Rust độc lập (`zero external crates`)** điều khiển đội xe **tuần tra** (`PATROL`, thu thập mì udon) và **tiếp nhiên liệu** (`REFUEL`, nạp đầy bình xăng khi đứng chung ô) trên lưới lục giác **even-r** (hàng chẵn lệch phải), tối ưu trực tiếp theo 4 tiêu chí xếp hạng chính thức:

1. **Tiêu chí 1:** Tổng số thương hiệu (chuỗi) udon khác nhau thu thập được trong cả trận (`unique_chains`).
2. **Tiêu chí 2:** Tổng lũy kế số chuỗi udon khác nhau thu thập được mỗi ngày (`daily_chains_sum`).
3. **Tiêu chí 3:** Tổng số phần udon thu thập được trong cả trận (`total_udons`).
4. **Tiêu chí 4:** Tổng thời gian phản hồi hợp lệ cuối cùng thấp nhất mỗi ngày.

Quy tắc mô phỏng khớp tuyệt đối với server Việt Nam & Nhật Bản:
- **Chi phí theo ô xuất phát:** Đồng bằng `2 bước / 1 xăng`, Núi `3 bước / 2 xăng`, Đường `1 / 2 / 4 bước` (Thông thoáng / Đông / Tắc) và `2 xăng`, Ao không thể đi vào.
- **Thứ tự xử lý mỗi bước (`Q6`):** Kết thúc di chuyển & trừ xăng → Thu thập udon (ưu tiên `agent_id` nhỏ hơn) → Tiếp đầy bình xăng nếu có xe tiếp nhiên liệu chung ô → Cộng lượt lưu trú đường (`stays`).
- **Liên ngày:** Kho udon nạp lại đầu mỗi ngày; xăng xe giữ nguyên qua ngày mới; trạng thái đường tính chung trên tất cả các đội trong cửa sổ trượt 2 ngày gần nhất.

---

## 2. Cấu trúc thư mục & Kiến trúc Rust (`rust_v2/`)

```text
Procon-2026/
├── rust_v2/
│   ├── Cargo.toml            # Thuần std (0 crate ngoài), fat LTO, target-cpu=native
│   ├── build.ps1             # Script build static binary & chạy toàn bộ unit/integration tests
│   ├── bin/hexudon.exe       # Binary CLI độc lập duy nhất (~1.3 MB)
│   └── src/
│       ├── main.rs           # CLI: play (VN/JP), worker (2-PC), bench-mock/vn/jp/all
│       ├── lib.rs            # Khai báo 15 module nội bộ
│       ├── grid.rs           # Lưới even-r, chi phí địa hình, Dijkstra APSP 3 chế độ
│       ├── sim.rs            # SimulationEngine, BitMask256, TrafficTracker, PreFlightValidator
│       ├── json.rs           # Bộ phân tích & tuần tự hóa JSON zero-dep
│       ├── wire.rs           # Giao thức JSON chính thức VN/JP <-> mô hình nội bộ
│       ├── repr.rs           # Biểu diễn 3-tensor: MacroParetoGraph, CrowdFlow, IslandBridge
│       ├── roles.rs          # Phân bổ vai trò PATROL/REFUEL trước trận (multi-day rollout)
│       ├── seeder.rs         # Phase 1 Safety Lock (< 2 ms: Blitz / Balanced / Eco)
│       ├── pool.rs           # RoutePool & ExactSetPackingStitcher (AVX2)
│       ├── beam.rs           # ChokudaiBeamEngine tìm kiếm lộ trình đa xe
│       ├── solver.rs         # Phase 2 Multi-Island ALNS/SA, GTSP Op 9 & 4-Stage Space-Time Decoder
│       ├── polish.rs         # Hậu xử lý: ghép nạp xăng EOD, Stage 2 Free-Fuel Boost, tránh kẹt đường
│       ├── gpu_mc.rs         # OpenCL động (RTX 4060 2048 kịch bản Crowd MC) + AVX2 fallback
│       ├── cluster.rs        # Giao thức TCP nhị phân HXCL 2 máy (Commander + Worker)
│       ├── http_client.rs    # HTTP/HTTPS runner 2 pha cho JP (Procon-Token) & VN (Bearer JWT)
│       └── arena.rs          # Đấu trường giả lập 20 đội dùng chung lưu lượng đường
├── official/                 # Đề thi, Q&A Q1–Q62, OpenAPI VN, 18 bản đồ & server Nhật
├── .bench/vn/                # Dữ liệu bản đồ offline VN Mock Contest (8 map) & Practice (5 map)
└── docs/superpowers/         # Tài liệu thiết kế kiến trúc Rust & Cluster 2-PC
```

---

## 3. Hiệu năng kiểm chứng (`31/31` hạng `#1`, `0` ngày lỗi)

| Bộ bản đồ | Số map | Hạng | Unique Chains | Daily Chains / Trần | Tổng Udon | Ngày lỗi |
|---|---:|---:|---:|---:|---:|---:|
| **VN Mock Contest** (`Q01..Q06, Q11, Q18`) | 8 | **8/8 `#1`** | `142 / 142` | **`1324 / 1324` (`100.00%`)** | `5,279` | `0` |
| **VN Practice** (`Q1..Q5`) | 5 | **5/5 `#1`** | `160 / 160` | **`1594 / 1600` (`99.63%`)** | `2,270` | `0` |
| **JP Official** (18 map giải Nhật) | 18 | **18/18 `#1`** | `257 / 257` | **`1214 / 1407` (`85.85%`)** | `1,521` | `0` |

---

## 4. Hướng dẫn Build & Sử dụng (`hexudon.exe`)

```powershell
# 1. Build binary độc lập + chạy toàn bộ bộ kiểm thử Rust
powershell -ExecutionPolicy Bypass -File rust_v2\build.ps1 -Test

# 2. Thi đấu trên Server Việt Nam: điền .secrets/vn_account.txt (url/username/password, đã gitignore)
.\rust_v2\bin\hexudon.exe games                       # liệt kê match / câu / game_id / trạng thái
.\rust_v2\bin\hexudon.exe play -q Q1                  # tự tìm game_id, practice tự nhận mode
.\rust_v2\bin\hexudon.exe play --game-id <GAME_ID> --mode competitive --margin 3.0 --verbose
.\rust_v2\bin\hexudon.exe practice-all                # reset + đánh Q1..Q5, so với top-1 đã lưu

# 3. Server local bằng Rust (API VN + JP, có bot): luyện offline, không đụng server thật
.\rust_v2\bin\hexudon.exe serve --map Q1 --bots 19 --practice          # VN practice, 20 đội
.\rust_v2\bin\hexudon.exe play --url http://127.0.0.1:8080 --username me --password x -q Q1
.\rust_v2\bin\hexudon.exe serve --map Q01 --bots 9 --day-seconds 4     # chế độ deadline
.\rust_v2\bin\hexudon.exe play --server jp --url http://127.0.0.1:8080 --token t1
.\rust_v2\bin\hexudon.exe play --server jp --url http://127.0.0.1:3000 --token <PROCON_TOKEN>   # server Go JP chính thức

# 4. Chế độ Cụm 2 Máy (Commander mở cổng --cluster-bind, máy phụ chạy worker)
.\rust_v2\bin\hexudon.exe play --server vn --url https://hexudon.hairbui76.id.vn --token <JWT> --game-id <GAME_ID> --cluster-bind 0.0.0.0:9737 --verbose
.\rust_v2\bin\hexudon.exe worker --connect <COMMANDER_IP>:9737

# 5. Chạy Benchmark Offline, Tự đấu 20 tiến trình & Chẩn đoán lỗ hổng JP
.\rust_v2\bin\hexudon.exe bench-mock --budget 2.0
.\rust_v2\bin\hexudon.exe bench-vn   --budget 2.0
.\rust_v2\bin\hexudon.exe bench-jp   --budget 2.0 --teams 10
.\rust_v2\bin\hexudon.exe bench-all  --budget 2.0
.\rust_v2\bin\hexudon.exe selfplay   --map Q01 --clients 20 --budget 0.5 --threads 1 --day-seconds 6
.\rust_v2\bin\hexudon.exe diagnose   --map final_m1 --budget 2.0 --teams 10
```

---

## 5. Sinh map `32x32` & Chạy vét cạn Tanker qua đêm (`role-sweep`)

Dùng để tìm điểm yếu của bộ chọn Tanker ([`roles.rs`](rust_v2/src/roles.rs)) bằng cách chạy **tất cả tổ hợp Tanker (`0..=2`)** trên các map `32x32` và đối chiếu với lựa chọn tự động của `roles.rs`.

### Bước 1: Build binary Rust (chạy 1 lần sau khi sửa code)
```powershell
# Cách 1 (nếu máy có sẵn clang++ / LLVM-MinGW):
powershell -ExecutionPolicy Bypass -File rust_v2\build.ps1

# Cách 2 (dùng trực tiếp toolchain GNU mặc định của Rust trên Windows):
cargo +stable-x86_64-pc-windows-gnu build --release --manifest-path rust_v2\Cargo.toml
Copy-Item rust_v2\target\release\hexudon.exe rust_v2\bin\hexudon.exe -Force
```

### Bước 2: Sinh thêm map `32x32` (đã có sẵn 80 map trong `generated_maps/`)
```powershell
python tools\gen_maps.py --count 80 --out-dir generated_maps
```

### Bước 3: Chạy test nhanh 1 map trước khi đi ngủ (~3–7 phút)
```powershell
.\rust_v2\bin\hexudon.exe role-sweep --map gen32_001 --teams 10 --budget 1.5 --max-r 2
```

### Bước 4: Treo máy chạy full toàn bộ 80 map qua đêm (tự lưu liên tục + hỗ trợ chạy tiếp)
```powershell
# Budget 1.2s/ngày (~5-6 tiếng cho cả 80 map 32x32 x 29-37 cấu hình Tanker)
.\rust_v2\bin\hexudon.exe role-sweep --maps-dir generated_maps --teams 10 --budget 1.2 --max-r 2 --out .bench\role_sweep.jsonl

# Nếu bị ngắt giữa chừng, chạy lại đúng lệnh trên kèm --resume để làm tiếp phần còn thiếu:
.\rust_v2\bin\hexudon.exe role-sweep --maps-dir generated_maps --teams 10 --budget 1.2 --max-r 2 --out .bench\role_sweep.jsonl --resume

# Hoặc chạy riêng trên map giải Nhật (ví dụ final_m1) với budget 2.0s/ngày:
.\rust_v2\bin\hexudon.exe role-sweep --map official\jp\maps\final_m1.json --teams 10 --budget 2.0 --max-r 2 --out .bench\role_sweep_final_m1.jsonl
```

### Cách đọc log kết quả (`role_sweep.jsonl` & `role_sweep.summary.csv`)
- **Mỗi cấu hình xong** ghi ngay 1 dòng vào `.bench/role_sweep.jsonl` (không sợ mất dữ liệu nếu tắt máy) và in ra console:
  - `pick=*` đánh dấu cấu hình mà `roles.rs` tự chọn; `eval=Y/N` cho biết cấu hình đó có lọt vào danh sách lọc `eval_cands` của `roles.rs` hay bị loại từ đầu.
  - `uniq / daily / ud`: điểm thật khi chạy `solve_day_matheuristic`.
  - `minF`: lượng xăng thấp nhất của các Patrol cuối mỗi ngày; `jam`: số ô đường tắc đầu mỗi ngày.
  - `miss(S/F/R)`: số chuỗi-ngày bị mất do `UNREACHABLE_STEPS` / `UNREACHABLE_FUEL` / `REACHABLE_MISSED`.
- **Tổng hợp từng map** được lưu tự động vào `.bench/role_sweep.summary.csv`:
  - Nếu `gap_daily > 0` (hoặc `gap_uniq > 0`) và `best_in_eval_cands = false` → lỗi do bộ lọc `compute_k_median_tanker_sets` / `allowed_r` loại mất Tanker xịn.
  - Nếu `best_in_eval_cands = true` nhưng `pick_rank_in_sweep > 1` → lỗi do hàm rollout trong `roles.rs` đánh giá sai thứ hạng.
