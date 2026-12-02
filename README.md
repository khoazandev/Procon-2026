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
│   ├── bin/hexudon.exe       # Binary solver và CLI thi đấu
│   └── src/
│       ├── main.rs           # CLI: play, games, practice-all, serve, selfplay, diagnose, worker, bench-mock/vn/jp/all
│       ├── lib.rs            # Khai báo 17 module nội bộ (19 file .rs)
│       ├── grid.rs           # Lưới even-r, chi phí địa hình, Dijkstra APSP 3 chế độ
│       ├── sim.rs            # SimulationEngine, BitMask256, TrafficTracker, PreFlightValidator
│       ├── json.rs           # Bộ phân tích & tuần tự hóa JSON zero-dep
│       ├── wire.rs           # Giao thức JSON chính thức VN/JP <-> mô hình nội bộ
│       ├── repr.rs           # Biểu diễn 3-tensor: MacroParetoGraph, CrowdFlow, IslandBridge
│       ├── roles.rs          # Phân bổ vai trò PATROL/REFUEL trước trận (multi-day rollout)
│       ├── seeder.rs         # Phase 1 Safety Lock (< 2 ms: Blitz / Balanced / Eco)
│       ├── pool.rs           # RoutePool & ExactSetPackingStitcher (AVX2)
│       ├── beam.rs           # ChokudaiBeamEngine tìm kiếm lộ trình đa xe
│       ├── hk_vrp.rs         # Held-Karp bitmask TSP & VRP packing + kiểm tra khả thi ngày tiếp theo
│       ├── solver.rs         # Phase 2 Multi-Island ALNS/SA, GTSP Op 9 & 4-Stage Space-Time Decoder
│       ├── polish.rs         # Hậu xử lý: ghép nạp xăng EOD, Stage 2 Free-Fuel Boost, tránh kẹt đường
│       ├── gpu_mc.rs         # OpenCL động (RTX 4060 2048 kịch bản Crowd MC) + AVX2 fallback
│       ├── cluster.rs        # Giao thức TCP nhị phân HXCL 2 máy (Commander + Worker)
│       ├── http_client.rs    # HTTP/HTTPS runner 2 pha cho JP (Procon-Token) & VN (Bearer JWT)
│       ├── server.rs         # Server local (API VN + JP) kèm bot nội bộ cho luyện tập & selfplay offline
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

### Kiểm thử trực tiếp bằng Rust

Chạy unit test qua `cargo test --manifest-path rust_v2/Cargo.toml` trong terminal đã cấu hình toolchain. Chạy trực tiếp `hexudon selfplay` để thu JSON trận.

`hexudon-check` chạy lại các lệnh đã lưu của một replay solo bằng strict simulator. Nó chấm lại điểm và đối chiếu các mốc xăng, vị trí và đường đã có trong replay. Có thể kiểm cả trận hoặc một chuỗi ngày liên tiếp bắt đầu từ ngày 1. Với file wire lưu riêng mảng lệnh theo ngày, truyền tên trường ở `--actions-key`, ví dụ `--actions-key d1_d6_actions`.

```powershell
# Build công cụ riêng trong Rust toolchain hiện tại
cargo build --manifest-path rust_v2/Cargo.toml --profile dev-fast --bin hexudon-check

.\rust_v2\bin\hexudon-check.exe replay <config-solo.json> <replay.json>
.\rust_v2\bin\hexudon-check.exe timed .bench/agy-research/benchmark.lock -- .\rust_v2\bin\hexudon.exe selfplay --map Q03 --clients 2 --day-seconds 4 --budget 2 --out .bench/q03-check.json
```

Lệnh `cargo build` đặt binary trong thư mục target của Cargo. Trên máy nghiên cứu có thể dùng bản `hexudon-check.exe` riêng trong `rust_v2/bin`. Khi khóa đang bận, `timed` trả mã 75 ngay. Người điều phối có thể dùng `timed --wait` nếu muốn chờ. Replay và test xác định chạy trực tiếp.

Xem [mốc tiếp tục nghiên cứu](docs/RESEARCH-BASELINE.md) để tra quyết định nghiệm thu và kết quả đã lưu.
