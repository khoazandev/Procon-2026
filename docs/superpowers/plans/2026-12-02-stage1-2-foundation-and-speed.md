# HEXUDON Giai Đoạn 1 + 2 (Vá Đứt Mạch Dữ Liệu & Tăng Tốc Engine) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use `superpowers:subagent-driven-development` (recommended) or `superpowers:executing-plans` to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Vá triệt để 5 lỗi đứt mạch dữ liệu trên cả cấu hình `1-PC` và cụm `2-PC LAN` (`HXCL v2`), đồng thời tăng thông lượng động cơ thực thi lên `1,8x–2,5x iterations/sec` và hạ thời gian khởi động lạnh Ngày 1 từ `~400 ms` xuống `< 150 ms` mà giữ nguyên `0` ngày lỗi và không hồi quy điểm số.

**Architecture:** Giữ nguyên toàn bộ bộ vá `solver-budget` + `akashi-audit` đang có trên working tree (`154` tests) làm mốc nền **`B0`**. Thực hiện theo 2 cụm độc lập và kiểm chứng qua 2 cổng đo tách biệt: **Tasks 1–4 (Giai đoạn 1 — Độ đúng đắn logic)** sửa mẫu số `prev_road_stays` đa đội, đảo thứ tự `CrowdFlowField -> gpu_mc -> MacroParetoGraph` kèm warmup OpenCL, sửa thống trị nhãn Pareto về thời điểm `pop`, cấp `lookahead_reserve_ms` + bảo vệ `rollout_selected`, và nâng cấp `HXCL v2` cho cụm `2-PC`; **Tasks 5–8 (Giai đoạn 2 — Tốc độ)** thay cận trên `screen_ub` bằng hàm lõm chặt an toàn Auto-Refuel với `BitMask1024`, thu gọn `FlatPlan` vừa L1d cache + thêm `SimTraceScratch`, thay 12–20 chu kỳ `std::thread::scope` bằng `rayon::ThreadPool` giới hạn theo `--threads` + `mimalloc` feature + `thread_local!` workspaces, và bổ sung cờ `-Portable` / `-Pgo` vào `build.ps1`.

**Tech Stack:** Rust 2021 (`rayon = "1.10"`, tùy chọn `mimalloc = "0.1"` qua feature `fast-alloc`, `OpenCL.dll` nạp động trên Windows), LLVM-MinGW UCRT (`--target x86_64-pc-windows-gnullvm`, `llvm-profdata.exe`), PowerShell 5.1 (`.\rust_v2\build.ps1`, `hexudon-check.exe timed`).

**Spec:** [`docs/superpowers/specs/2026-12-02-stage1-2-foundation-and-speed-design.md`](../specs/2026-12-02-stage1-2-foundation-and-speed-design.md)

## Global Constraints

- **Toolchain & PATH trong mọi shell:** Luôn giải quyết `clang++` của `LLVM-MinGW.UCRT` và thêm `$ClangDir` cùng `$env:USERPROFILE\.cargo\bin` vào `$env:PATH`, nhắm mục tiêu `--target x86_64-pc-windows-gnullvm` với `-C target-cpu=native -C link-arg=-static` (hoặc `-C target-cpu=x86-64-v3` khi bật `-Portable`).
- **Quản lý `Cargo.lock`:** Chạy với `--locked` ở mọi lệnh trước Task 7; tại Task 7 khi thêm `rayon` và `mimalloc`, cập nhật `rust_v2/Cargo.lock` một lần có chủ đích rồi quay lại khóa `--locked`. Cho phép tắt `mimalloc` bằng `--no-default-features`.
- **Bảo toàn Cache & Kiến trúc nóng:** Giữ nguyên `HK_MAX_K = 13`, `SA_HK_MAX_K = 10`, `VND_HK_MAX_K = 11`, và `std::mem::size_of::<EvalCacheSlot>() == 64` trong `rust_v2/src/hk_vrp.rs`. Không làm phình kích thước `SolverProblem` và không trừ `spot_stock` xuyên ngày trong lookahead.
- **Cô lập benchmark & Bảo vệ binary thi đấu:** Mọi lượt đo thời gian và đấu cặp `AA / AB / BA` bắt buộc chạy đơn lẻ qua `.\rust_v2\bin\hexudon-check.exe timed .bench\agy-research\benchmark.lock` trên CPU rảnh. Không ghi đè [`rust_v2/bin/hexudon.exe`](../../../rust_v2/bin/hexudon.exe) cho đến khi cả Cổng 1 và Cổng 2 đều đạt.
- **Tài nguyên đối chiếu bản đồ & luật:** `official/` là chuẩn tối thượng; không gửi request lên live server khi chưa được yêu cầu.

## File Responsibility Map

- **Tạo mới:**
  - `rust_v2/src/parallel.rs`: Quản lý `rayon::ThreadPool` đệm theo đúng `threads` yêu cầu (không dùng global pool).
- **Sửa đổi:**
  - `rust_v2/Cargo.toml` & `rust_v2/Cargo.lock`: Khai báo `rayon`, `mimalloc` (optional trong `default = ["fast-alloc"]`).
  - `rust_v2/src/lib.rs` & `rust_v2/src/main.rs`: Khai báo `pub mod parallel;` và `#[global_allocator]` có điều kiện `#[cfg(feature = "fast-alloc")]`.
  - `rust_v2/src/grid.rs`: Thêm `BitMask1024([u64; 16])` phục vụ theo dõi tập ô đi qua của Tanker/Patrol trên stack (`128 bytes`).
  - `rust_v2/src/repr.rs`: Cache `last_completed_rival_stays` + `build_effective_prev_road_stays`; tách `DayRepresentation` thành pha `CrowdFlowField` và pha dựng đồ thị `build_from_crowd_until`; sửa `ParetoSearchWorkspace` dùng `settled_min_fuel` lúc `pop`; tái sử dụng `thread_local!` workspace + chạy trên `parallel::with_pool`.
  - `rust_v2/src/gpu_mc.rs`: Thêm `OPENCL_DISABLED: AtomicBool` và `pub fn warmup_opencl()` khởi động trước Ngày 1.
  - `rust_v2/src/roles.rs`: Kích hoạt `gpu_mc::warmup_opencl()` ở Phase-0 khi `cfg.players >= 6`.
  - `rust_v2/src/http_client.rs` & `rust_v2/src/arena.rs`: Truyền `effective_prev_road_stays` vào `SolverProblem`/`score_config_plan` và giữ `own_prev_stays` cho `DayRepresentation`; chấp nhận nâng cấp Phase-2 khi `summary.rollout_selected` bật và không giảm `(new_match_chains, daily_chains, udons)`; bỏ trần cứng `.min(16)` trong `resolve_threads`.
  - `rust_v2/src/cluster.rs`: Nâng `CLUSTER_VERSION = 2`; bổ sung `base_eod_cells`, `base_eod_fuels`, `base_eod_chains` vào `DayBroadcast` và `mode = 0 | 1` toàn đội xe vào `EndgameArchetype`; cập nhật `run_oracle_evaluations` trên PC 2.
  - `rust_v2/src/sim.rs`: Thu gọn `FlatPlan::default()` thành rỗng + `with_day_capacity`/`ensure_len`; thêm `SimTraceScratch` và `simulate_day_summary_with_scratch`.
  - `rust_v2/src/solver.rs`: Đảo thứ tự `CrowdFlowField -> gpu_mc -> DayRepresentation::build_from_crowd_until`; tăng hệ số `road_pen`; cấp `lookahead_reserve_ms` cho `players > 1` + thêm `rollout_selected` vào `DaySolveSummary`; dùng `screen_ub` lõm an toàn Auto-Refuel; dùng `FlatPlan::with_day_capacity`, `SimTraceScratch`, `thread_local!` `DecodeWorkspace`, và `parallel::with_pool` (song song hóa `select_crowd_fast_rollout` + Solo Lookahead).
  - `rust_v2/src/hk_vrp.rs`, `rust_v2/src/beam.rs`, `rust_v2/src/pool.rs`, `rust_v2/src/polish.rs`: Dùng `parallel::with_pool`, `SimTraceScratch`, `FlatPlan::with_day_capacity`, `thread_local!` `HkScratch`, và song song hóa `seed_uncovered_chain_columns_until`.
  - `rust_v2/build.ps1`: Bổ sung `[switch]$Portable` (`x86-64-v3`) và quy trình 3 bước `[switch]$Pgo` với `llvm-profdata.exe`.

---

### Task 0: Đóng Băng Mốc Nền `B0` từ Working Tree & Xác Nhận 154 Tests

**Files:**
- Snapshot dir (không commit git): `.bench/20261202-stage1-2/`
- Read-only verification: `rust_v2/Cargo.toml`, `rust_v2/build.ps1`

**Interfaces:**
- Consumes: Trạng thái working tree hiện tại (`3e21494` + bản vá `+547/-209` và `udon_hunt`).
- Produces: Binary đối chứng `.bench/20261202-stage1-2/bin/b0-base.exe`, bản sao lưu diff `.bench/20261202-stage1-2/b0-working-tree.patch`, và file checksum `SHA256SUMS.txt`.

- [ ] **Step 1: Lưu bản vá working tree hiện tại vào `.bench/20261202-stage1-2/b0-working-tree.patch` và kiểm tra trạng thái git**

```powershell
$BenchRoot = "C:\Users\Lenovo\Desktop\Procon-2026\.bench\20261202-stage1-2"
New-Item -ItemType Directory -Force -Path "$BenchRoot\bin" | Out-Null
git -C "C:\Users\Lenovo\Desktop\Procon-2026" diff > "$BenchRoot\b0-working-tree.patch"
git -C "C:\Users\Lenovo\Desktop\Procon-2026" status --short > "$BenchRoot\b0-git-status.txt"
Get-Content "$BenchRoot\b0-git-status.txt"
```
Expected: Thư mục `.bench\20261202-stage1-2` được tạo, ghi đủ danh sách file `rust_v2` hiện tại không mất thay đổi nào.

- [ ] **Step 2: Chạy toàn bộ test suite Rust hiện tại với `--locked` để xác nhận mốc 154 tests xanh**

```powershell
$Clang = (Get-ChildItem -Path "$env:LOCALAPPDATA\Microsoft\WinGet\Packages\MartinStorsjo.LLVM-MinGW.UCRT*\llvm-mingw*\bin\clang++.exe", "$env:LOCALAPPDATA\Programs\llvm-mingw*\bin\clang++.exe", "C:\llvm-mingw*\bin\clang++.exe" -ErrorAction SilentlyContinue | Select-Object -First 1).FullName
$env:PATH = "$(Split-Path $Clang);$env:USERPROFILE\.cargo\bin;$env:PATH"
cargo +stable-x86_64-pc-windows-gnu test --locked --manifest-path "C:\Users\Lenovo\Desktop\Procon-2026\rust_v2\Cargo.toml" --target x86_64-pc-windows-gnullvm -- --test-threads=1
if ($LASTEXITCODE -ne 0) { throw "Baseline tests failed" }
```
Expected: `148 passed` (`lib`), `5 passed` (`main`), `1 passed` (`hexudon-check`), `0 failed`.

- [ ] **Step 3: Biên dịch binary mốc nền `--release` riêng cho đối chứng Cổng 1 (không ghi đè `rust_v2/bin/hexudon.exe`)**

```powershell
$Clang = (Get-ChildItem -Path "$env:LOCALAPPDATA\Microsoft\WinGet\Packages\MartinStorsjo.LLVM-MinGW.UCRT*\llvm-mingw*\bin\clang++.exe" -ErrorAction SilentlyContinue | Select-Object -First 1).FullName
$env:PATH = "$(Split-Path $Clang);$env:USERPROFILE\.cargo\bin;$env:PATH"
$env:RUSTFLAGS = "-C target-cpu=native -C link-arg=-static"
cargo +stable-x86_64-pc-windows-gnu build --locked --release --bin hexudon --bin hexudon-check --manifest-path "C:\Users\Lenovo\Desktop\Procon-2026\rust_v2\Cargo.toml" --target x86_64-pc-windows-gnullvm
if ($LASTEXITCODE -ne 0) { throw "Baseline release build failed" }
Copy-Item "C:\Users\Lenovo\Desktop\Procon-2026\rust_v2\target\x86_64-pc-windows-gnullvm\release\hexudon.exe" "C:\Users\Lenovo\Desktop\Procon-2026\.bench\20261202-stage1-2\bin\b0-base.exe" -Force
Copy-Item "C:\Users\Lenovo\Desktop\Procon-2026\rust_v2\target\x86_64-pc-windows-gnullvm\release\hexudon-check.exe" "C:\Users\Lenovo\Desktop\Procon-2026\.bench\20261202-stage1-2\bin\hexudon-check.exe" -Force
Get-FileHash "C:\Users\Lenovo\Desktop\Procon-2026\.bench\20261202-stage1-2\bin\b0-base.exe" | Format-List
```
Expected: `b0-base.exe` và `hexudon-check.exe` được lưu trong `.bench/20261202-stage1-2/bin/`.

- [ ] **Step 4: Commit mốc nền working tree trên nhánh hiện tại (chỉ các file nguồn `rust_v2` và `udon_hunt` trước khi vào Task 1)**

```powershell
git -C "C:\Users\Lenovo\Desktop\Procon-2026" add rust_v2/src/
git -C "C:\Users\Lenovo\Desktop\Procon-2026" commit -m "chore(baseline): snapshot solver-budget and akashi-audit baseline B0"
```
Expected: Working tree sạch để mọi thay đổi TDD của Tasks 1–8 có lịch sử diff tách bạch từng task.

---

### Task 1: Đồng Bộ Lưu Lượng Đường Đa Đội `effective_prev_road_stays` (Spec 2.1)

**Files:**
- Modify: `rust_v2/src/repr.rs:35-65, 220-236`
- Modify: `rust_v2/src/http_client.rs:1530-1542, 1680-1735, 1878-1886`
- Modify: `rust_v2/src/arena.rs:118-245, 470-496`
- Modify: `rust_v2/src/solver.rs:8849-9035` (`MatheuristicOptions` + `solve_day_matheuristic_with_seed`)
- Test: `rust_v2/src/repr.rs` (`mod tests`)

**Interfaces:**
- Consumes: `CrowdStateHistory::prev_expected_rival_stays`, `exec_trace.stays` / `t0_trace.stays`, `rival_traces`.
- Produces:
  - `CrowdStateHistory::last_completed_rival_stays: [f32; MAX_CELLS]` và `last_completed_m_eff: f32`.
  - `pub fn build_effective_prev_road_stays(cfg: &MatchConfig, own_prev: Option<&[i32]>, crowd_hist: Option<&CrowdStateHistory>, rival_stays_sum: Option<&[i32]>) -> Option<Vec<i32>>`.
  - Giữ `own_prev_stays` làm đầu vào cho `DayRepresentation` (để không cộng trùng `expected_rival_stays` hai lần), trong khi `SolverProblem.prev_road_stays` và `score_config_plan` nhận `effective_prev_road_stays`.

- [ ] **Step 1: Viết unit test kiểm chứng `build_effective_prev_road_stays` cho 1 đội và 20 đội (đỏ trước khi sửa)**

Thêm vào `mod tests` trong `rust_v2/src/repr.rs`:
```rust
    #[test]
    fn effective_prev_road_stays_includes_rival_traffic_and_preserves_solo() {
        let mut cfg = make_synthetic_corridor_cfg();
        cfg.players = 20;
        let mut own = vec![0i32; cfg.num_cells];
        let road_cell = (0..cfg.num_cells).find(|&c| cfg.is_road[c] != 0).unwrap();
        own[road_cell] = 3;

        let mut hist = CrowdStateHistory::new();
        hist.m_eff = 10.0;
        hist.last_completed_m_eff = 10.0;
        hist.last_completed_rival_stays[road_cell] = 19.0; // ~19 active rival units scaled over 10 effective teams

        let eff = build_effective_prev_road_stays(&cfg, Some(&own), Some(&hist), None).unwrap();
        // 3 + round(19.0 * (20.0 / 10.0)) = 3 + 38 = 41
        assert_eq!(eff[road_cell], 41);

        let mut solo = cfg.clone();
        solo.players = 1;
        let eff_solo = build_effective_prev_road_stays(&solo, Some(&own), Some(&hist), None).unwrap();
        assert_eq!(eff_solo[road_cell], 3);
    }
```

- [ ] **Step 2: Chạy test mới để xác nhận lỗi biên dịch (hàm chưa tồn tại)**

Run: `cargo +stable-x86_64-pc-windows-gnu test --locked --manifest-path "C:\Users\Lenovo\Desktop\Procon-2026\rust_v2\Cargo.toml" --target x86_64-pc-windows-gnullvm effective_prev_road_stays_includes_rival_traffic`
Expected: FAIL với lỗi `cannot find function build_effective_prev_road_stays` / missing field `last_completed_rival_stays`.

- [ ] **Step 3: Triển khai `last_completed_rival_stays` và `build_effective_prev_road_stays` trong `repr.rs`**

Sửa `CrowdStateHistory` trong `rust_v2/src/repr.rs`:
```rust
#[derive(Clone, Debug)]
pub struct CrowdStateHistory {
    pub teams: Vec<OpponentTeamRecord>,
    pub active_teams_ema: f32,
    pub jam_drift_bias: f32,
    pub m_eff: f32,
    pub prev_road_state: [i32; MAX_CELLS],
    pub prev_expected_rival_stays: [f32; MAX_CELLS],
    pub last_completed_rival_stays: [f32; MAX_CELLS],
    pub last_completed_m_eff: f32,
    pub has_prev: bool,
}
```
Trong `CrowdStateHistory::default()`, khởi tạo `last_completed_rival_stays: [0.0; MAX_CELLS]`, `last_completed_m_eff: 1.0`.
Trong `CrowdStateHistory::update` (`repr.rs:73-75` và ngay trước dòng `225`):
```rust
        self.last_completed_rival_stays = self.prev_expected_rival_stays;
        self.last_completed_m_eff = prev_m_eff;
```
(Chú ý: đặt gán `self.last_completed_rival_stays` ngay trước dòng `225: self.prev_expected_rival_stays = compute_expected_rival_stays(...)`, và giữ phép tính `pred_congested` ở dòng `201-212` đọc `self.prev_expected_rival_stays[c]` trước khi bị ghi đè!)

Và thêm hàm dùng chung ngay sau `CrowdStateHistory` trong `rust_v2/src/repr.rs`:
```rust
pub fn build_effective_prev_road_stays(
    cfg: &MatchConfig,
    own_prev: Option<&[i32]>,
    crowd_hist: Option<&CrowdStateHistory>,
    rival_stays_sum: Option<&[i32]>,
) -> Option<Vec<i32>> {
    let own = own_prev?;
    let nc = cfg.num_cells.min(own.len()).min(MAX_CELLS);
    if cfg.players <= 1 {
        return Some(own[..nc].to_vec());
    }
    let mut out = vec![0i32; nc];
    if let Some(rivals) = rival_stays_sum {
        for c in 0..nc {
            if cfg.is_road.get(c).copied().unwrap_or(0) != 0 {
                out[c] = own[c].saturating_add(rivals.get(c).copied().unwrap_or(0).max(0));
            }
        }
        return Some(out);
    }
    let players_f = cfg.players.max(1) as f32;
    let hist_scale = crowd_hist
        .filter(|h| h.has_prev)
        .map(|h| players_f / h.last_completed_m_eff.max(1.0))
        .unwrap_or(1.0);
    for c in 0..nc {
        if cfg.is_road.get(c).copied().unwrap_or(0) != 0 {
            let rival_est = crowd_hist
                .filter(|h| h.has_prev)
                .map(|h| (h.last_completed_rival_stays[c].max(0.0) * hist_scale).round() as i32)
                .unwrap_or(0);
            out[c] = own[c].saturating_add(rival_est.max(0));
        }
    }
    Some(out)
}
```

- [ ] **Step 4: Nối `effective_prev_road_stays` vào `http_client.rs`, `arena.rs`, và `solver.rs` mà không cộng trùng trong `DayRepresentation`**

1. Trong `rust_v2/src/solver.rs` (`MatheuristicOptions<'a>` tại dòng `8680` và hàm `solve_day_matheuristic_with_seed` tại dòng `8852, 9021`):
   - Thêm trường `pub own_prev_road_stays: Option<&'a [i32]>` vào `MatheuristicOptions` (mặc định `None`, khi `None` rơi về `prev_road_stays` để tương thích ngược mọi test cũ).
   - Tại dòng `9021` truyền `opts.own_prev_road_stays.or(prev_road_stays)` vào `DayRepresentation`.
2. Trong `rust_v2/src/http_client.rs` (tại dòng `1531-1612, 1680-1735`):
   - Sau `if model_ready { crowd_hist.update(&cfg, day, &road_state, &parsed_others, prev_stays_opt); }`, tính:
     ```rust
     let effective_prev_vec = crate::repr::build_effective_prev_road_stays(
         &cfg,
         prev_stays_opt,
         model_ready.then_some(&crowd_hist),
         None,
     );
     let eff_prev_opt = effective_prev_vec.as_deref();
     ```
   - Truyền `eff_prev_opt` vào `score_config_plan` (`base_score`, `fb_trace`, `p2_score`) và vào tham số `prev_road_stays` của `solve_day_matheuristic_with_seed`; gán `own_prev_road_stays: prev_stays_opt` trong `MatheuristicOptions`.
3. Trong `rust_v2/src/arena.rs` (`solve_team0_day` và vòng lặp `for d in 0..n_days` tại `470-496`):
   - Giữ `prev_rival_stays: Vec<i32>` cộng dồn từ `rival_traces` của ngày `d-1`; tạo `effective_prev_vec = crate::repr::build_effective_prev_road_stays(&eff_cfg, prev_stays_opt, None, has_prev_stays.then_some(&prev_rival_stays[..]))`, truyền `effective_prev_vec.as_deref()` vào `solve_team0_day` (vào `SolverProblem`/`score_config_plan`) và truyền `prev_stays_opt` riêng cho `own_prev_road_stays`.

- [ ] **Step 5: Chạy toàn bộ test suite kiểm tra Task 1**

Run: `cargo +stable-x86_64-pc-windows-gnu test --locked --manifest-path "C:\Users\Lenovo\Desktop\Procon-2026\rust_v2\Cargo.toml" --target x86_64-pc-windows-gnullvm -- --test-threads=1`
Expected: Tất cả `155+` tests PASS (`0 failed`), bao gồm `effective_prev_road_stays_includes_rival_traffic_and_preserves_solo`.

- [ ] **Step 6: Commit Task 1**

```powershell
git -C "C:\Users\Lenovo\Desktop\Procon-2026" add rust_v2/src/repr.rs rust_v2/src/http_client.rs rust_v2/src/arena.rs rust_v2/src/solver.rs
git -C "C:\Users\Lenovo\Desktop\Procon-2026" commit -m "fix(traffic): align multi-team prev_road_stays numerator with players denominator"
```

---

### Task 2: Đảo Luồng `CrowdFlowField -> gpu_mc -> MacroParetoGraph`, Warmup `OpenCL` & Pop-Time Pareto Dominance (Spec 2.2 & 2.3)

**Files:**
- Modify: `rust_v2/src/repr.rs:549-585, 778-965, 1265-1415`
- Modify: `rust_v2/src/gpu_mc.rs:1561-1665` (thêm `OPENCL_DISABLED` + `warmup_opencl`)
- Modify: `rust_v2/src/roles.rs:413-445` (gọi `warmup_opencl` khi `cfg.players >= 6`)
- Modify: `rust_v2/src/http_client.rs:1266-1294` (warm OpenCL sau `submit_kinds` khi cần)
- Modify: `rust_v2/src/solver.rs:9015-9073` (đảo thứ tự và nâng `road_pen`)
- Test: `rust_v2/src/repr.rs` (`mod tests`)

**Interfaces:**
- Consumes: `CrowdFlowField::build_until`, `gpu_mc::run_crowd_monte_carlo`, `ParetoSearchWorkspace`.
- Produces:
  - `CrowdFlowField::build(...) -> CrowdFlowField`
  - `DayRepresentation::build_from_crowd_until(cfg, road_state, spot_stocks, agent_cells, current_day_1idx, crowd, max_threads, deadline) -> Option<Box<DayRepresentation>>`
  - `gpu_mc::warmup_opencl() -> bool`
  - `ParetoSearchWorkspace::settled_min_fuel: [u16; MAX_CELLS]` cập nhật tại pop time.

- [ ] **Step 1: Viết 2 unit test cho lỗi Pop-Time Dominance trên `MacroParetoGraph` và luồng `gpu_mc -> MacroParetoGraph` (đỏ trước khi sửa)**

Thêm vào `mod tests` trong `rust_v2/src/repr.rs`:
```rust
    #[test]
    fn macro_pareto_graph_pop_time_dominance_keeps_faster_road_when_slower_mountain_pushes_first() {
        // 6x3 even-r grid: Path A (slow, cheap fuel) via (0,0)->(1,0)->(2,0)->(3,0) = 8 steps, 5 fuel (pushed at cur_step=5).
        // Path B (fast, higher fuel) via (0,0)->(0,1)->(1,1)->(2,1)->(3,1)->(3,0) = 7 steps, 8 fuel (pushed at cur_step=6).
        let w = 6i32;
        let h = 3i32;
        let n = (w * h) as usize;
        let mut terrain = vec![2i32; n]; // internal POND = 2
        terrain[0] = 0; // (0,0) Plain  (2s, 1f)
        terrain[1] = 1; // (1,0) Mtn    (3s, 2f)
        terrain[2] = 1; // (2,0) Mtn    (3s, 2f)
        terrain[3] = 0; // (3,0) Plain  (dst spot)
        terrain[6] = 0; // (0,1) Plain  (2s, 1f)
        terrain[7] = 3; // (1,1) Road   (1s, 2f)
        terrain[8] = 3; // (2,1) Road   (1s, 2f)
        terrain[9] = 3; // (3,1) Road   (1s, 2f)

        let raw = format!(
            "{{\"map\":{{\"width\":6,\"height\":3,\"cells\":[{}]}},\"agents\":[0],\"spots\":[{{\"pos\":3,\"brand\":1,\"stocks\":1}}],\"daySteps\":[12],\"fuelLimits\":20,\"busyThreshold\":4,\"jammedThreshold\":8}}",
            terrain.iter().map(|&t| match t { 0 => "0", 1 => "2", 3 => "1", _ => "3" }).collect::<Vec<_>>().join(",")
        );
        let cfg = parse_match_config(&parse_json(&raw).unwrap()).unwrap();
        let rs = vec![0i32; cfg.num_cells];
        let repr = DayRepresentation::build(
            &cfg, &rs, None, &cfg.spot_stock, &BitMask256::default(), &[0], &cfg.agent_starts, 1, None,
        );
        let u = repr.pareto.agent_to_node[0] as usize;
        let v = repr.pareto.spot_to_node[0] as usize;
        let arcs = repr.pareto.arcs_between(u, v);
        assert!(
            arcs.iter().any(|a| a.steps == 7 && a.fuel == 8),
            "Pop-time dominance must retain faster (7s, 8f) arc alongside slower (8s, 5f) arc; got {:?}",
            arcs
        );
        assert!(
            arcs.iter().any(|a| a.steps == 8 && a.fuel == 5),
            "Must also retain slower fuel-optimal (8s, 5f) arc; got {:?}",
            arcs
        );
    }

    #[test]
    fn gpu_mc_updates_crowd_before_macro_pareto_graph_builds() {
        let s = std::fs::read_to_string(
            crate::wire::test_repo_root().join(".bench/vn/mock_contest_maps.json"),
        )
        .unwrap();
        let j = parse_json(&s).unwrap();
        let m = &j.get("maps").unwrap().as_arr().unwrap()[0];
        let cfg = parse_match_config(m).unwrap();
        let rs = vec![0i32; cfg.num_cells];
        let mut crowd = CrowdFlowField::build(&cfg, &rs, None, &cfg.spot_stock, &[], 1, None);
        let grid = GridInfo::new(cfg.width, cfg.height, &cfg.terrain, &rs);
        let mc = crate::gpu_mc::run_crowd_monte_carlo(&cfg, &grid, &[], crowd.m_eff, cfg.day_steps[0], 42, true, 50.0);
        crowd.apply_mc_summary(&cfg, &mc);
        let expected_s0 = crowd.scenarios[0].p_jam_pct;
        let repr = DayRepresentation::build_from_crowd_until(
            &cfg, &rs, &cfg.spot_stock, &cfg.agent_starts, 1, crowd, 2, None,
        ).unwrap();
        assert_eq!(repr.crowd.scenarios[0].p_jam_pct, expected_s0);
        assert!(repr.potential.num_islands >= 1);
    }
```

- [ ] **Step 2: Chạy test mới để xác nhận trạng thái ĐỎ (failed)**

Run: `cargo +stable-x86_64-pc-windows-gnu test --locked --manifest-path "C:\Users\Lenovo\Desktop\Procon-2026\rust_v2\Cargo.toml" --target x86_64-pc-windows-gnullvm macro_pareto_graph_pop_time_dominance`
Expected: FAIL (hiện tại cung `(7s, 7f)` bị push-time pruning ở `repr.rs:1305` xóa mất, và `CrowdFlowField::build` / `build_from_crowd_until` chưa tồn tại).

- [ ] **Step 3: Tách pha `CrowdFlowField::build` + `DayRepresentation::build_from_crowd_until` và sửa Pop-Time Dominance trong `repr.rs`**

Trong `rust_v2/src/repr.rs`:
1. Đổi tên `ws.min_fuel` thành `ws.settled_min_fuel: [u16; MAX_CELLS]` trong `ParetoSearchWorkspace` (`repr.rs:556, 570, 581`).
2. Trong `MacroParetoGraph::build_until` (`repr.rs:1265-1415`), khi **pop** nhãn `cur_lab` tại dòng `1284`:
   ```rust
   if cur_lab.pruned {
       continue;
   }
   let c = cur_lab.cell as usize;
   if cur_lab.fuel < ws.settled_min_fuel[c] {
       ws.settled_min_fuel[c] = cur_lab.fuel;
   }
   ```
   (Với `src_cell`, giữ `ws.settled_min_fuel[src_cell] = u16::MAX;` lúc khởi tạo trước vòng lặp và đặt bằng `0` ngay khi pop nhãn gốc `0` tại `cur_step = 0`.)
3. Tại thời điểm **push** tới `nid` (`repr.rs:1305-1414`), bỏ hoàn toàn ghi vào `settled_min_fuel[nid]`, thay toàn bộ logic nhánh `if cand_fuel < ws.min_fuel[nid]` cũ bằng chuẩn kiểm tra trội đa mục tiêu trên `ws.cell_labels[nid][0..k]`:
   ```rust
   if cand_fuel >= ws.settled_min_fuel[nid] || ws.arena_len >= PARETO_ARENA_CAP {
       continue;
   }
   let mut k = ws.cell_label_cnt[nid] as usize;
   let mut dominated = false;
   let mut write_idx = 0usize;
   for i in 0..k {
       let exist_idx = ws.cell_labels[nid][i] as usize;
       let exist = arena[exist_idx];
       if exist.pruned {
           continue;
       }
       let exist_beats_cand = exist.steps <= cand_steps
           && exist.fuel <= cand_fuel
           && (exist.steps < cand_steps
               || exist.fuel < cand_fuel
               || (exist.jam_exposure, exist.road_stays) <= (cand_jam, cand_stays));
       if exist_beats_cand {
           dominated = true;
           ws.cell_labels[nid][write_idx] = exist_idx as u32;
           write_idx += 1;
           continue;
       }
       let cand_beats_exist = cand_steps <= exist.steps
           && cand_fuel <= exist.fuel
           && (cand_steps < exist.steps
               || cand_fuel < exist.fuel
               || (cand_jam, cand_stays) < (exist.jam_exposure, exist.road_stays));
       if cand_beats_exist {
           arena[exist_idx].pruned = true;
       } else {
           ws.cell_labels[nid][write_idx] = exist_idx as u32;
           write_idx += 1;
       }
   }
   ws.cell_label_cnt[nid] = write_idx as u8;
   k = write_idx;
   if dominated {
       continue;
   }
   if k >= MAX_PARETO_K {
       // Keep up to MAX_PARETO_K non-dominated labels; drop the worst-fuel/slowest only if cand improves steps or fuel
       let mut worst_i = k - 1;
       for i in 0..k {
           let e = arena[ws.cell_labels[nid][i] as usize];
           let w = arena[ws.cell_labels[nid][worst_i] as usize];
           if (e.steps, e.fuel, e.jam_exposure) > (w.steps, w.fuel, w.jam_exposure) {
               worst_i = i;
           }
       }
       let w = arena[ws.cell_labels[nid][worst_i] as usize];
       if (cand_steps, cand_fuel, cand_jam) >= (w.steps, w.fuel, w.jam_exposure) {
           continue;
       }
       arena[ws.cell_labels[nid][worst_i] as usize].pruned = true;
       ws.cell_labels[nid][worst_i] = ws.arena_len as u32;
   } else {
       ws.cell_labels[nid][k] = ws.arena_len as u32;
       ws.cell_label_cnt[nid] = (k + 1) as u8;
   }
   let new_idx = ws.arena_len;
   arena[new_idx] = SearchLabel {
       cell: nid as u16,
       steps: cand_steps,
       fuel: cand_fuel,
       jam_exposure: cand_jam,
       road_stays: cand_stays,
       prev_label: cur_idx as u32,
       dir_from_prev: dir as u8,
       pruned: false,
   };
   q_next[new_idx] = ws.bucket_head[cand_steps as usize];
   ws.bucket_head[cand_steps as usize] = new_idx as i32;
   ws.arena_len = new_idx + 1;
   ws.queue_len += 1;
   if (cand_steps as usize) > ws.max_step_seen {
       ws.max_step_seen = cand_steps as usize;
   }
   ```
4. Tách phần tính `crowd` trong `DayRepresentation::build_until` thành `CrowdFlowField::build(...)` và phần dựng `potential` + `pareto` thành `DayRepresentation::build_from_crowd_until(..., crowd: CrowdFlowField, ...)`, giữ `DayRepresentation::build_until` gọi tuần tự hai hàm đó để tương thích mọi test hiện có.

- [ ] **Step 4: Thêm `warmup_opencl()` trong `gpu_mc.rs`, gọi từ `roles.rs`/`http_client.rs`, và đảo luồng trong `solver.rs`**

1. Trong `rust_v2/src/gpu_mc.rs`:
   - Thêm `static OPENCL_DISABLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);`.
   - Thêm:
     ```rust
     pub fn warmup_opencl() -> bool {
         if OPENCL_DISABLED.load(std::sync::atomic::Ordering::Acquire) {
             return false;
         }
         if get_opencl_runner().is_some() {
             true
         } else {
             OPENCL_DISABLED.store(true, std::sync::atomic::Ordering::Release);
             false
         }
     }
     ```
   - Trong `run_crowd_monte_carlo`: kiểm tra `if !force_cpu && !OPENCL_DISABLED.load(Ordering::Acquire) && timeout_ms > 0.0` trước khi gọi `get_opencl_runner()`. Nếu `get_opencl_runner()` trả `None`, đặt `OPENCL_DISABLED.store(true, Ordering::Release)`.
2. Trong `rust_v2/src/roles.rs` (`allocate_fleet_roles_bounded`) và `rust_v2/src/http_client.rs` (sau `submit_kinds_with_retry` trước khi vào vòng lặp `for day in 0..n_days`): khi `cfg.players >= 6`, gọi `std::thread::spawn(|| { let _ = crate::gpu_mc::warmup_opencl(); });` để biên dịch kernel song song trong thời gian Phase-0 / chờ Ngày 1 mở (không chặn `alloc_deadline`).
3. Trong `rust_v2/src/solver.rs` (`9015-9073`):
   - Khi `use_repr == true`:
     1. Dựng `let mut crowd = crate::repr::CrowdFlowField::build(cfg, road_state, opts.own_prev_road_stays.or(prev_road_stays), spot_stocks, opts.parsed_others, current_day_1idx, opts.crowd_hist);`
     2. Nếu `opts.enable_gpu_mc && cfg.players >= 6 && remaining_ms() >= 80.0`, chạy `gpu_mc::run_crowd_monte_carlo` và gọi `crowd.apply_mc_summary(cfg, &mc);`
     3. Gọi `crate::repr::DayRepresentation::build_from_crowd_until(cfg, road_state, spot_stocks, agent_cells, current_day_1idx, crowd, threads, Some(search_deadline))` (trả `summarize_available(&seed_plans)` nếu hết hạn).
   - Tại `solver.rs:9056`, đổi `(repr.crowd.marginal_road_risk[c] / 120).min(900)` thành `(repr.crowd.marginal_road_risk[c] / 25).min(4_000)`.

- [ ] **Step 5: Chạy lại các test mới và toàn bộ test suite**

Run: `cargo +stable-x86_64-pc-windows-gnu test --locked --manifest-path "C:\Users\Lenovo\Desktop\Procon-2026\rust_v2\Cargo.toml" --target x86_64-pc-windows-gnullvm -- --test-threads=1`
Expected: Tất cả `157+` tests PASS (gồm cả 2 test mới ở Step 1 và `test_macro_pareto_graph_retains_multiple_nondominated_arcs_and_valid_dirs`).

- [ ] **Step 6: Commit Task 2**

```powershell
git -C "C:\Users\Lenovo\Desktop\Procon-2026" add rust_v2/src/repr.rs rust_v2/src/gpu_mc.rs rust_v2/src/roles.rs rust_v2/src/http_client.rs rust_v2/src/solver.rs
git -C "C:\Users\Lenovo\Desktop\Procon-2026" commit -m "fix(repr,gpu_mc): run Monte Carlo before Pareto graph, warm OpenCL, and use pop-time Pareto dominance"
```

---

### Task 3: Quỹ Thời Gian `lookahead_reserve_ms` Đa Đội & Bảo Vệ Cờ `rollout_selected` (Spec 2.4)

**Files:**
- Modify: `rust_v2/src/solver.rs:8670-8678, 8898-8906, 9154-9172, 9820-9835, 11080-11215`
- Modify: `rust_v2/src/http_client.rs:1720-1755`
- Modify: `rust_v2/src/arena.rs:215-240`
- Test: `rust_v2/src/solver.rs` & `rust_v2/src/http_client.rs`

**Interfaces:**
- Consumes: `DaySolveSummary`, `apply_crowd_fast_rollout_stage`.
- Produces: `DaySolveSummary::rollout_selected: bool`, `lookahead_reserve_ms` cho `players > 1`.

- [ ] **Step 1: Viết unit test cho cờ `rollout_selected` bảo vệ Phase-2 thắng khi hòa `(new_match_chains, daily_chains, udons)`**

Thêm helper & test vào `mod tests` trong `rust_v2/src/http_client.rs`:
```rust
    #[test]
    fn rollout_selected_upgrade_accepted_when_day_metrics_tie_p1() {
        let p1 = (1i32, 3i32, 4i32); // (new_match_chains, daily_chains, udons)
        let p2_same = (1i32, 3i32, 4i32);
        let p2_drop = (1i32, 3i32, 3i32);
        assert!(should_accept_phase2_upgrade(100, 100, p1, p2_same, true));
        assert!(!should_accept_phase2_upgrade(100, 100, p1, p2_same, false));
        assert!(!should_accept_phase2_upgrade(105, 100, p1, p2_drop, true));
        assert!(should_accept_phase2_upgrade(105, 100, p1, p2_drop, false)); // strict canonical_score gain
    }
```

- [ ] **Step 2: Chạy test mới để xác nhận FAIL (hàm `should_accept_phase2_upgrade` chưa có)**

Run: `cargo +stable-x86_64-pc-windows-gnu test --locked --manifest-path "C:\Users\Lenovo\Desktop\Procon-2026\rust_v2\Cargo.toml" --target x86_64-pc-windows-gnullvm rollout_selected_upgrade_accepted`
Expected: FAIL (`cannot find function should_accept_phase2_upgrade`).

- [ ] **Step 3: Thêm `rollout_selected: bool` vào `DaySolveSummary`, cấp `lookahead_reserve_ms` cho multi-team và cập nhật `should_accept_phase2_upgrade`**

1. Trong `rust_v2/src/solver.rs`:
   - Thêm `pub rollout_selected: bool` vào `DaySolveSummary` (`dòng 8670`); đặt `false` ở `summarize_available`, đặt `rollout_selected = true` nếu `apply_crowd_fast_rollout_stage` thay đổi `best_plan` (trả `bool` từ `apply_crowd_fast_rollout_stage`) hoặc Solo Lookahead tìm thấy ứng viên thay thế khác chỉ số đầu tiên.
   - Tại `dòng 9161-9169`:
     ```rust
     let use_crowd_rollout_plan = !use_solo_lookahead
         && !prob.is_last_day
         && prob.players > 1
         && time_budget_ms >= 300.0
         && !experiment_enabled("HEXUDON_DISABLE_CROWD_ROLLOUT");
     let lookahead_reserve_ms = if use_solo_lookahead {
         if prob.next_day_steps <= 70 {
             (time_budget_ms * 0.165).clamp(90.0, 340.0)
         } else {
             (time_budget_ms * 0.115).clamp(60.0, 260.0)
         }
     } else if use_crowd_rollout_plan {
         (time_budget_ms * 0.08).clamp(15.0, 180.0)
     } else {
         0.0
     };
     ```
2. Trong `rust_v2/src/http_client.rs`:
   - Định nghĩa hàm `pub(crate) fn should_accept_phase2_upgrade(p2_score: i64, base_score: i64, p1_tuple: (i32, i32, i32), p2_tuple: (i32, i32, i32), rollout_selected: bool) -> bool`:
     ```rust
     pub(crate) fn should_accept_phase2_upgrade(
         p2_score: i64,
         base_score: i64,
         p1_tuple: (i32, i32, i32),
         p2_tuple: (i32, i32, i32),
         rollout_selected: bool,
     ) -> bool {
         p2_score > base_score || (rollout_selected && p2_tuple >= p1_tuple)
     }
     ```
   - Dùng `should_accept_phase2_upgrade` tại `http_client.rs:1749-1753` (lấy `p1_tuple` từ `&p1_trace` với `&match_collected_chains` và `p2_tuple` từ `&tr2`) và tại `arena.rs:234` khi `summary.rollout_selected` là `true`.

- [ ] **Step 4: Chạy toàn bộ test suite xác nhận PASS**

Run: `cargo +stable-x86_64-pc-windows-gnu test --locked --manifest-path "C:\Users\Lenovo\Desktop\Procon-2026\rust_v2\Cargo.toml" --target x86_64-pc-windows-gnullvm -- --test-threads=1`
Expected: `158+` tests PASS.

- [ ] **Step 5: Commit Task 3**

```powershell
git -C "C:\Users\Lenovo\Desktop\Procon-2026" add rust_v2/src/solver.rs rust_v2/src/http_client.rs rust_v2/src/arena.rs
git -C "C:\Users\Lenovo\Desktop\Procon-2026" commit -m "fix(lookahead): reserve crowd rollout budget and protect rollout_selected Phase-2 upgrades"
```

---

### Task 4: Giao Thức `HXCL v2` Toàn Đội Xe (`cluster.rs`) & Cổng Kiểm Chứng Giai Đoạn 1 (Spec 2.5 & Gate 1)

**Files:**
- Modify: `rust_v2/src/cluster.rs:23-61, 362-480, 950-989, 1856-2027, 2500-2954`
- Modify: `rust_v2/src/solver.rs:8708-8792, 9078-9087`
- Test: `rust_v2/src/cluster.rs` (`mod tests`)

**Interfaces:**
- Consumes: `ClusterHeader`, `DayBroadcast` codec, `EndgameArchetype`, `build_endgame_archetypes`.
- Produces:
  - `CLUSTER_VERSION: u16 = 2`
  - `EndgameArchetype { archetype_id, mode, target_agent, end_cell, end_fuel, fleet_cells, fleet_fuels, eod_chains }`
  - `ClusterCommander::broadcast_day` nhận thêm `base_eod_cells: &[i32]`, `base_eod_fuels: &[i32]`, `base_eod_chains: &BitMask256`.

- [ ] **Step 1: Viết unit test cho giao thức `HXCL v2` (truyền toàn đội xe `mode = 0 & 1` và từ chối gói `CLUSTER_VERSION = 1`)**

Thêm vào `mod tests` trong `rust_v2/src/cluster.rs`:
```rust
    #[test]
    fn hxcl_v2_broadcast_and_full_fleet_archetypes_roundtrip_and_reject_v1() {
        let bad_v1 = encode_frame(MSG_HEARTBEAT, 1, 0, 0, &[])
            .into_iter()
            .enumerate()
            .map(|(i, b)| if i == 4 { 1 } else if i == 5 { 0 } else { b })
            .collect::<Vec<u8>>();
        let hdr: [u8; 24] = bad_v1[..24].try_into().unwrap();
        assert!(decode_header(&hdr).is_err(), "v1 header must be rejected by v2");

        let mut base_chains = BitMask256::default();
        base_chains.set(3);
        let mut fleet_chains = base_chains;
        fleet_chains.set(7);
        let archs = vec![
            EndgameArchetype {
                archetype_id: 0,
                mode: 0,
                target_agent: 2,
                end_cell: 45,
                end_fuel: 80,
                fleet_cells: [0; MAX_AGENTS],
                fleet_fuels: [0; MAX_AGENTS],
                eod_chains: BitMask256::default(),
            },
            EndgameArchetype {
                archetype_id: 1,
                mode: 1,
                target_agent: 0,
                end_cell: 12,
                end_fuel: 55,
                fleet_cells: [12, 23, 34, 45, 0, 0, 0, 0],
                fleet_fuels: [55, 60, 100, 30, 0, 0, 0, 0],
                eod_chains: fleet_chains,
            },
        ];
        let payload = encode_day_broadcast_payload(
            2, 500, &[0; 16], &[1; 4], &BitMask256::default(),
            &[1, 2, 3, 4], &[90, 90, 90, 90],
            &[10, 20, 30, 40], &[50, 60, 70, 80], &base_chains,
            &[RoadScenario::default(); 3], &archs,
        );
        let decoded = decode_day_broadcast_payload(&payload).unwrap();
        assert_eq!(decoded.base_eod_cells, vec![10, 20, 30, 40]);
        assert_eq!(decoded.base_eod_fuels, vec![50, 60, 70, 80]);
        assert!(decoded.base_eod_chains.get(3));
        assert_eq!(decoded.archetypes[1].mode, 1);
        assert_eq!(decoded.archetypes[1].fleet_cells[2], 34);
        assert!(decoded.archetypes[1].eod_chains.get(7));
    }
```

- [ ] **Step 2: Chạy test mới để xác nhận FAIL (vì `CLUSTER_VERSION == 1` và các trường mới chưa có)**

Run: `cargo +stable-x86_64-pc-windows-gnu test --locked --manifest-path "C:\Users\Lenovo\Desktop\Procon-2026\rust_v2\Cargo.toml" --target x86_64-pc-windows-gnullvm hxcl_v2_broadcast_and_full_fleet`
Expected: FAIL.

- [ ] **Step 3: Cập nhật `CLUSTER_VERSION = 2`, `EndgameArchetype`, `DayBroadcast`, `run_oracle_evaluations` và các điểm gọi trong `cluster.rs` + `solver.rs`**

1. Trong `rust_v2/src/cluster.rs`:
   - Đặt `pub const CLUSTER_VERSION: u16 = 2;` (`dòng 24`).
   - Mở rộng `EndgameArchetype` (`dòng 56-60`) với các trường `mode: u8`, `target_agent: u8`, `fleet_cells: [u16; MAX_AGENTS]`, `fleet_fuels: [i16; MAX_AGENTS]`, `eod_chains: BitMask256`.
   - Mở rộng `DecodedDayBroadcast`, `encode_day_broadcast_payload`, `decode_day_broadcast_payload`, và `ClusterCommander::broadcast_day` mang thêm `base_eod_cells`, `base_eod_fuels`, `base_eod_chains`. Khi `arch.mode == 0`, chỉ ghi 8 byte (`archetype_id, mode, target_agent, end_cell, end_fuel`); khi `arch.mode == 1`, ghi thêm `na = MAX_AGENTS`, `fleet_cells[..na]`, `fleet_fuels[..na]` và `eod_chains.w[0..4]`.
   - Trong `run_oracle_evaluations` (`dòng 1947-1965`):
     - Nếu `arch.mode == 1`: chép toàn bộ `arch.fleet_cells[..na]` vào `eval_cells`, `arch.fleet_fuels[..na]` (kẹp `0..=fuel_limit`, riêng Tanker = `fuel_limit`) vào `eval_fuels`, và dùng `arch.eod_chains` (OR với `day_msg.match_chains`).
     - Nếu `arch.mode == 0`: khởi tạo từ `day_msg.base_eod_cells` / `day_msg.base_eod_fuels` / `day_msg.base_eod_chains`, rồi ghi đè `target_agent` (nếu là Patrol) tới `(arch.end_cell, arch.end_fuel)`.
   - Cập nhật mọi test cũ trong `cluster.rs` khởi tạo `EndgameArchetype` và gọi `broadcast_day` theo chữ ký mới.
2. Trong `rust_v2/src/solver.rs`:
   - Trong `solve_day_matheuristic_with_seed` (`dòng 9078-9087`), mô phỏng nhanh `seed_blitz.plan` (hoặc truyền `seed_blitz_eod_cells`, `seed_blitz_eod_fuels`, `seed_blitz_eod_chains` trích xuất sẵn) vào `cmd.broadcast_day(...)` và nâng cấp `build_endgame_archetypes` điền đầy đủ `mode: 0`, `target_agent` là Patrol chính.

- [ ] **Step 4: Chạy toàn bộ test suite xác nhận `>= 159` tests PASS (kể cả E2E loopback 2-PC)**

Run: `cargo +stable-x86_64-pc-windows-gnu test --locked --manifest-path "C:\Users\Lenovo\Desktop\Procon-2026\rust_v2\Cargo.toml" --target x86_64-pc-windows-gnullvm -- --test-threads=1`
Expected: ALL PASS (`0 failed`), bao gồm `test_run_live_match_with_cluster_2pc_loopback_e2e` và `hxcl_v2_broadcast_and_full_fleet_archetypes_roundtrip_and_reject_v1`.

- [ ] **Step 5: Commit Task 4**

```powershell
git -C "C:\Users\Lenovo\Desktop\Procon-2026" add rust_v2/src/cluster.rs rust_v2/src/solver.rs
git -C "C:\Users\Lenovo\Desktop\Procon-2026" commit -m "feat(cluster): upgrade HXCL to v2 with full-fleet EOD snapshots and baseline state"
```

- [ ] **Step 6: Build & Chạy Cổng Kiểm Chứng Giai Đoạn 1 (Gate 1 — Độ đúng đắn logic trước khi vào Giai đoạn 2)**

```powershell
$Clang = (Get-ChildItem -Path "$env:LOCALAPPDATA\Microsoft\WinGet\Packages\MartinStorsjo.LLVM-MinGW.UCRT*\llvm-mingw*\bin\clang++.exe" -ErrorAction SilentlyContinue | Select-Object -First 1).FullName
$env:PATH = "$(Split-Path $Clang);$env:USERPROFILE\.cargo\bin;$env:PATH"
$env:RUSTFLAGS = "-C target-cpu=native -C link-arg=-static"
cargo +stable-x86_64-pc-windows-gnu build --locked --release --bin hexudon --manifest-path "C:\Users\Lenovo\Desktop\Procon-2026\rust_v2\Cargo.toml" --target x86_64-pc-windows-gnullvm
Copy-Item "C:\Users\Lenovo\Desktop\Procon-2026\rust_v2\target\x86_64-pc-windows-gnullvm\release\hexudon.exe" "C:\Users\Lenovo\Desktop\Procon-2026\.bench\20261202-stage1-2\bin\s1-cand.exe" -Force

$Lock = "C:\Users\Lenovo\Desktop\Procon-2026\.bench\agy-research\benchmark.lock"
$Check = "C:\Users\Lenovo\Desktop\Procon-2026\.bench\20261202-stage1-2\bin\hexudon-check.exe"
$B0 = "C:\Users\Lenovo\Desktop\Procon-2026\.bench\20261202-stage1-2\bin\b0-base.exe"
$S1 = "C:\Users\Lenovo\Desktop\Procon-2026\.bench\20261202-stage1-2\bin\s1-cand.exe"
$Out = "C:\Users\Lenovo\Desktop\Procon-2026\.bench\20261202-stage1-2\gate1"
New-Item -ItemType Directory -Force -Path $Out | Out-Null

& $Check timed --wait $Lock -- $S1 bench-vn --budget 1.5 --threads 16 --out "$Out\s1-vn-solo-detail.json"
& $Check timed --wait $Lock -- $S1 selfplay --map Q11 --server vn --clients 2 --bots 4 --budget 2.0 --day-seconds 3.5 --threads 4 --baseline-exe $B0 --candidate-exe $S1 --out "$Out\q11-ab-res.json"
& $Check timed --wait $Lock -- $S1 selfplay --map Q11 --server vn --clients 2 --bots 4 --budget 2.0 --day-seconds 3.5 --threads 4 --baseline-exe $B0 --candidate-exe $S1 --swap-slots --out "$Out\q11-ba-res.json"
& $Check timed --wait $Lock -- $S1 selfplay --map final_m1 --server jp --clients 2 --bots 8 --budget 2.0 --day-seconds 4.0 --threads 4 --baseline-exe $B0 --candidate-exe $S1 --out "$Out\final_m1-ab-res.json"
& $Check timed --wait $Lock -- $S1 selfplay --map final_m1 --server jp --clients 2 --bots 8 --budget 2.0 --day-seconds 4.0 --threads 4 --baseline-exe $B0 --candidate-exe $S1 --swap-slots --out "$Out\final_m1-ba-res.json"
```
Expected: `0` ngày lỗi, `0` trễ hạn, điểm VN Solo giữ `>= 1.594/1.600`, đấu cặp `AB/BA` trên `Q11` & `final_m1` không tụt dưới biên nhiễu trước khi bước sang Giai đoạn 2.

---

### Task 5: Cận Trên Lõm `screen_ub` An Toàn Auto-Refuel với `BitMask1024` (Spec 3.1)

**Files:**
- Modify: `rust_v2/src/grid.rs:115-170` (thêm `BitMask1024`)
- Modify: `rust_v2/src/solver.rs:3715-5345` (`decode_and_score_screened` + `eval_patrol_fuel_piecewise`)
- Test: `rust_v2/src/solver.rs` (`mod tests`)

**Interfaces:**
- Consumes: `DecodedMetrics`, `eval_patrol_fuel_piecewise`, `min_ef_bonus_capped`.
- Produces:
  - `pub struct BitMask1024 { pub w: [u64; 16] }` trong `grid.rs`.
  - `eval_patrol_fuel_piecewise(f: i64, stl: i64, dl: i64, sl: i64, mid_f_w: i64) -> i64` dùng chung giữa `screen_ub` (`solver.rs:5317`) và hàm chấm thật (`solver.rs:5490`) để không bao giờ lệch hệ số.

- [ ] **Step 1: Viết property test kiểm chứng bất biến `screen_ub >= actual_obj` trên 5.000 đột biến ngẫu nhiên có 1–2 Tanker**

Thêm vào `mod tests` trong `rust_v2/src/solver.rs`:
```rust
    #[test]
    fn screen_ub_never_underestimates_actual_objective_across_5000_tanker_mutations() {
        let s = std::fs::read_to_string(
            crate::wire::test_repo_root().join("official/jp/maps/final_m1.json"),
        )
        .unwrap();
        let cfg = crate::wire::parse_match_config(&crate::json::parse_json(&s).unwrap()).unwrap();
        let rs = vec![0i32; cfg.num_cells];
        let roles = vec![0, 0, 1, 1, 0, 0, 0];
        let mut prob = SolverProblem::from_slices(
            cfg.width, cfg.height, cfg.day_steps[0], cfg.fuel_limit, cfg.num_spots, cfg.num_chains,
            cfg.num_agents, 1, cfg.day_steps.len() as i32, &cfg.terrain, &rs, &cfg.cell_spot,
            &cfg.spot_cell, &cfg.spot_chain, &cfg.spot_stock, BitMask256::default(), &roles,
            &cfg.agent_starts, &vec![cfg.fuel_limit; cfg.num_agents], &vec![BitMask256::default(); cfg.num_agents],
            &cfg.day_steps[1..], None, cfg.busy, cfg.jammed, 10, 2,
        );
        prob.matheuristic_mode = true;
        prob.precompute_apsp(2);

        let mut ws = DecodeWorkspace::new();
        let mut plan = FlatPlan::default();
        let mut rng = SplitMix64::new(20261202);
        let mut st = init_regret2_candidate(&prob, &mut rng);

        for iter in 0..5_000usize {
            let mut m_ub = DecodedMetrics::default();
            decode_and_score_screened(&prob, &st, &mut ws, &mut plan, &mut m_ub, i64::MAX / 2);
            let mut m_real = DecodedMetrics::default();
            decode_and_score(&prob, &st, &mut ws, &mut plan, &mut m_real);
            if m_real.valid {
                assert!(
                    m_ub.objective >= m_real.objective,
                    "iter {iter}: screen_ub ({}) < actual_obj ({})",
                    m_ub.objective,
                    m_real.objective
                );
            }
            let op = rng.rand_int(8);
            let _ = mutate_candidate(&prob, &mut st, op, &mut rng);
        }
    }
```

- [ ] **Step 2: Chạy test mới để xác nhận FAIL (`screen_ub` cũ nhỏ hơn `actual_obj` ở một số ca hoặc tắt lọc)**

Run: `cargo +stable-x86_64-pc-windows-gnu test --locked --manifest-path "C:\Users\Lenovo\Desktop\Procon-2026\rust_v2\Cargo.toml" --target x86_64-pc-windows-gnullvm screen_ub_never_underestimates`
Expected: FAIL hoặc phát hiện sai lệch khi dùng hàm `screen_ub` chặt chưa xét `BitMask1024` (hoặc xác nhận điểm nghẽn trước khi thay đổi ở Step 3).

- [ ] **Step 3: Thêm `BitMask1024` vào `grid.rs` và viết `eval_patrol_fuel_piecewise` + `screen_ub` an toàn Auto-Refuel vào `solver.rs`**

1. Trong `rust_v2/src/grid.rs` (ngay sau `BitMask256`):
   ```rust
   #[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
   pub struct BitMask1024 {
       pub w: [u64; 16],
   }

   impl BitMask1024 {
       #[inline(always)]
       pub fn clear(&mut self) {
           self.w = [0; 16];
       }
       #[inline(always)]
       pub fn set_cell(&mut self, cell: i32) {
           if (0..MAX_CELLS as i32).contains(&cell) {
               let u = cell as usize;
               self.w[u >> 6] |= 1u64 << (u & 63);
           }
       }
       #[inline(always)]
       pub fn intersects(&self, rhs: &Self) -> bool {
           let mut acc = 0u64;
           for i in 0..16 {
               acc |= self.w[i] & rhs.w[i];
           }
           acc != 0
       }
   }
   ```
2. Trong `rust_v2/src/solver.rs`:
   - Tách helper `#[inline(always)] fn eval_patrol_fuel_piecewise(f: i64, stl: i64, dl: i64, sl: i64, mid_f_w: i64) -> i64` dùng chung ở cả `compute_screen_ub` lẫn `dòng 5490-5499`.
   - Trong `decode_and_score_screened` (`3680-5340`), duy trì `patrol_masks: [BitMask1024; MAX_AGENTS]` và `tanker_mask: BitMask1024` đánh dấu tất cả ô đi qua ở `t >= 1` (theo từng hướng hành động đã phát ra vào `ws.p_kind`/`ws.p_val` và `ws.tk_kind`/`ws.tk_val`, chi phí < 15 ns vì chỉ đọc `grid.neigh`).
   - Xây dựng hàm `compute_screen_ub(prob: &SolverProblem, cov_chains: &BitMask256, rem_stock: &[i32; MAX_SPOTS], p_f: &[i32; MAX_AGENTS], patrol_masks: &[BitMask1024; MAX_AGENTS], tanker_mask: &BitMask1024, rescue_ub_bonus: i64) -> i64`:
     ```rust
     let udons: i64 = (0..prob.num_spots).map(|s| i64::from(prob.spot_stock[s] - rem_stock[s])).sum();
     let base = i64::from(cov_chains.popcount_andnot(&prob.match_chain_mask)) * 600_000_000
         + i64::from(cov_chains.popcount()) * 16_000_000
         + rescue_ub_bonus;
     if prob.is_last_day {
         let mut fuel_sum = 0i64;
         for &aid in &prob.patrol_ids[..prob.num_patrols] {
             let may_refuel = prob.num_tankers > 0 && patrol_masks[aid].intersects(tanker_mask);
             fuel_sum += i64::from(if may_refuel { prob.fuel_limit } else { p_f[aid].clamp(0, prob.fuel_limit) });
         }
         return base + udons * 100_000 + fuel_sum;
     }
     let tight_horizon = prob.fuel_limit < 85;
     let eff_players = (prob.players.max(1)) as f64;
     let hyper_jam_eve = prob.eve_of_bottleneck && (prob.jam_th * eff_players <= 2.5);
     let udon_w = if hyper_jam_eve { 6_000i64 }
         else if tight_horizon { 22_000i64 }
         else if prob.fragile_roads { if prob.horizon_min_steps <= 76 || prob.next_day_steps <= 75 { 18_000 } else { 82_000 } }
         else { 85_000i64 };
     let mid_f_w = if tight_horizon { 4_200i64 }
         else if (hyper_jam_eve || prob.fragile_roads) && (prob.horizon_min_steps <= 76 || prob.next_day_steps <= 75) { 3_800 }
         else { 1_800i64 };
     let stl = prob.starve_fuel_line as i64;
     let dl = prob.danger_fuel_line as i64;
     let sl = prob.safe_fuel_line as i64;

     let mut fuel_score_ub = 0i64;
     let mut min_ef_ub = if prob.num_patrols > 0 { prob.fuel_limit } else { 0 };
     for &aid in &prob.patrol_ids[..prob.num_patrols] {
         let may_refuel = prob.num_tankers > 0 && patrol_masks[aid].intersects(tanker_mask);
         let ef_ub = if may_refuel { prob.fuel_limit } else { p_f[aid].clamp(0, prob.fuel_limit) };
         min_ef_ub = min_ef_ub.min(ef_ub);
         fuel_score_ub += eval_patrol_fuel_piecewise(ef_ub as i64, stl, dl, sl, mid_f_w);
     }
     let min_ef_bonus_ub = if prob.num_patrols > 0 {
         crate::polish::min_ef_bonus_capped(
             prob.is_last_day, prob.fuel_limit, prob.danger_fuel_line, prob.next_day_steps, min_ef_ub,
         )
     } else {
         0
     };
     base + udons * udon_w
         + fuel_score_ub
         + min_ef_bonus_ub
         + (prob.num_patrols as i64) * 370_000
     ```
   - Khi `reject_floor_obj > i64::MIN / 4 && screen_ub < reject_floor_obj`, trả về `metrics.valid = false; metrics.objective = screen_ub; return;`. (Nhờ đó trong unit test Step 1, truyền `reject_floor_obj = i64::MAX / 2` vào `decode_and_score_screened` sẽ trả về đúng `m_ub.objective == screen_ub` mà không cần viết thêm hàm trùng lặp!).
   - Thêm `debug_assert!(screen_ub >= obj, ...)` sau khi tính xong `obj` ở cuối `decode_and_score_screened`.

- [ ] **Step 4: Chạy test fuzz 5.000 đột biến và toàn bộ test suite**

Run: `cargo +stable-x86_64-pc-windows-gnu test --locked --manifest-path "C:\Users\Lenovo\Desktop\Procon-2026\rust_v2\Cargo.toml" --target x86_64-pc-windows-gnullvm -- --test-threads=1`
Expected: Tất cả `160+` tests PASS với `0` vi phạm `screen_ub < actual_obj`.

- [ ] **Step 5: Commit Task 5**

```powershell
git -C "C:\Users\Lenovo\Desktop\Procon-2026" add rust_v2/src/grid.rs rust_v2/src/solver.rs
git -C "C:\Users\Lenovo\Desktop\Procon-2026" commit -m "perf(solver): replace loose 55k screen_ub with exact concave piecewise bound and BitMask1024 refuel guard"
```

---

### Task 6: Thu Gọn `FlatPlan` Vừa L1d Cache & `SimTraceScratch` Không Cấp Phát (Spec 3.2)

**Files:**
- Modify: `rust_v2/src/sim.rs:1-32, 278-571`
- Modify: `rust_v2/src/solver.rs` (các điểm tạo `FlatPlan` trong SA/HK/pool và các điểm gọi summary-only tại `9391, 9452, 9500, 9700`)
- Modify: `rust_v2/src/polish.rs` & `rust_v2/src/hk_vrp.rs` (dùng `FlatPlan::with_day_capacity` + `simulate_day_summary_with_scratch`)
- Test: `rust_v2/src/sim.rs` (`mod tests`)

**Interfaces:**
- Consumes: `FlatPlan`, `SimTraceResult`, `simulate_day_trace`.
- Produces:
  - `FlatPlan::with_day_capacity(num_agents: usize, day_steps: i32) -> Self` và `FlatPlan::ensure_len(&mut self, needed: usize)`
  - `pub struct SimTraceScratch { pub stays: Vec<i32>, pub spot_stock: Vec<i32> }`
  - `pub fn simulate_day_summary_with_scratch(..., out: &mut SimTraceResult, scratch: &mut SimTraceScratch)`

- [ ] **Step 1: Viết unit test kiểm tra `FlatPlan::default()` cấp phát 0 byte và `simulate_day_summary_with_scratch` khớp bit-exact với `simulate_day_trace`**

Thêm vào `mod tests` trong `rust_v2/src/sim.rs`:
```rust
    #[test]
    fn compact_flat_plan_and_sim_summary_scratch_match_strict_trace_exactly() {
        let p0 = FlatPlan::default();
        assert_eq!(p0.kinds.capacity(), 0);
        assert_eq!(p0.vals.capacity(), 0);

        let p_day = FlatPlan::with_day_capacity(6, 72);
        assert!(p_day.kinds.len() <= 6 * 80 && p_day.kinds.len() >= 6 * 72);

        let raw = std::fs::read_to_string(
            crate::wire::test_repo_root().join("official/jp/maps/final_m1.json"),
        )
        .unwrap();
        let cfg = crate::wire::parse_match_config(&crate::json::parse_json(&raw).unwrap()).unwrap();
        let rs = vec![0i32; cfg.num_cells];
        let grid = GridInfo::new(cfg.width, cfg.height, &cfg.terrain, &rs);
        let roles = vec![0, 0, 1, 0, 0, 0, 0];
        let seed = crate::seeder::seed_day_fast(
            &cfg, &rs, &cfg.spot_stock, &BitMask256::default(), &roles,
            &cfg.agent_starts, &vec![cfg.fuel_limit; cfg.num_agents], 1, crate::seeder::TacticalStyle::Balanced,
        );

        let full = simulate_day_trace(
            &grid, cfg.day_steps[0], cfg.fuel_limit, cfg.num_spots, cfg.num_agents,
            &cfg.cell_spot, &cfg.spot_chain, &cfg.spot_stock, &roles,
            &cfg.agent_starts, &vec![cfg.fuel_limit; cfg.num_agents], None, &seed.plan, true,
        );
        let mut scratch = SimTraceScratch::new();
        let mut summary = SimTraceResult::default();
        simulate_day_summary_with_scratch(
            &grid, cfg.day_steps[0], cfg.fuel_limit, cfg.num_spots, cfg.num_agents,
            &cfg.cell_spot, &cfg.spot_chain, &cfg.spot_stock, &roles,
            &cfg.agent_starts, &vec![cfg.fuel_limit; cfg.num_agents], None, &seed.plan, true,
            &mut summary, &mut scratch,
        );
        assert_eq!(summary.valid, full.valid);
        assert_eq!(summary.error_code, full.error_code);
        assert_eq!(summary.udons, full.udons);
        assert_eq!(summary.daily_chains, full.daily_chains);
        assert_eq!(summary.daily_chain_mask, full.daily_chain_mask);
        assert_eq!(summary.end_cells, full.end_cells);
        assert_eq!(summary.end_fuels, full.end_fuels);
        assert_eq!(summary.stays, full.stays);
        assert!(summary.trace_cells.is_empty());
        assert!(summary.trace_fuels.is_empty());
    }
```

- [ ] **Step 2: Chạy test mới để xác nhận FAIL (`with_day_capacity`, `SimTraceScratch` chưa có)**

Run: `cargo +stable-x86_64-pc-windows-gnu test --locked --manifest-path "C:\Users\Lenovo\Desktop\Procon-2026\rust_v2\Cargo.toml" --target x86_64-pc-windows-gnullvm compact_flat_plan_and_sim_summary`
Expected: FAIL.

- [ ] **Step 3: Sửa `FlatPlan`, thêm `SimTraceScratch` + `simulate_day_summary_with_scratch` trong `sim.rs`, và cập nhật điểm gọi trong `solver.rs` / `polish.rs` / `hk_vrp.rs` / `wire.rs`**

1. Trong `rust_v2/src/sim.rs`:
   - `FlatPlan::default()`: khởi tạo `kinds: Vec::new(), vals: Vec::new(), offsets: [0; MAX_AGENTS + 1], total_len: 0`.
   - Thêm `FlatPlan::with_day_capacity(num_agents: usize, day_steps: i32) -> Self` cấp phát `cap = (num_agents.clamp(1, MAX_AGENTS) * (day_steps.max(0) as usize + 4)).min(MAX_AGENTS * MAX_ACT_PER_AGENT)` (`vec![0; cap]`).
   - Thêm `FlatPlan::ensure_len(&mut self, needed: usize)` và gọi trong `copy_active_from` + decoder + `decode_wire_plan` (`wire.rs`) / `pack_flat_plan` (`solver.rs`, `seeder.rs`). (Lưu ý kiểm tra mọi chỗ ghi trực tiếp `plan.kinds[cursor]` trong `solver.rs:5248-5295` và `pool.rs` phải gọi `plan.ensure_len(prob.num_agents * (prob.day_steps.max(0) as usize + 4))` trước vòng lặp ghi!)
   - Định nghĩa `pub struct SimTraceScratch { pub stays: Vec<i32>, pub spot_stock: Vec<i32> }` và trích lõi chung `simulate_day_core(..., record_traces: bool, out: &mut SimTraceResult, scratch_opt: Option<&mut SimTraceScratch>)` dùng chung cho cả `simulate_day_trace` (không nhân đôi logic) lẫn `simulate_day_summary_with_scratch`.
2. Cập nhật các điểm chỉ đọc summary (không đọc `trace_cells`/`trace_fuels`) trong `solver.rs` (`9391, 9452, 9500, 9700`), `hk_vrp.rs` (`5143, 5197, 5257`), và `polish.rs` (`score_config_plan` / vòng duyệt ứng viên chỉ lấy `valid/udons/chains/stays`) chuyển sang dùng `simulate_day_summary_with_scratch` với một `SimTraceScratch` dùng lại.

- [ ] **Step 4: Chạy toàn bộ test suite kiểm chứng parity bit-exact**

Run: `cargo +stable-x86_64-pc-windows-gnu test --locked --manifest-path "C:\Users\Lenovo\Desktop\Procon-2026\rust_v2\Cargo.toml" --target x86_64-pc-windows-gnullvm -- --test-threads=1`
Expected: ALL PASS (`161+` tests), `0` lỗi kích thước hay thiếu dung lượng trên mọi map `255` bước (`Q01`).

- [ ] **Step 5: Commit Task 6**

```powershell
git -C "C:\Users\Lenovo\Desktop\Procon-2026" add rust_v2/src/sim.rs rust_v2/src/wire.rs rust_v2/src/seeder.rs rust_v2/src/solver.rs rust_v2/src/polish.rs rust_v2/src/hk_vrp.rs rust_v2/src/pool.rs
git -C "C:\Users\Lenovo\Desktop\Procon-2026" commit -m "perf(sim): shrink FlatPlan to day capacity and add zero-alloc SimTraceScratch summary path"
```

---

### Task 7: `rayon` Persistent Thread Pool Giới Hạn Luồng, `mimalloc` Feature & `thread_local!` Workspaces (Spec 3.3)

**Files:**
- Modify: `rust_v2/Cargo.toml`, `rust_v2/Cargo.lock`
- Create: `rust_v2/src/parallel.rs`
- Modify: `rust_v2/src/lib.rs`, `rust_v2/src/main.rs`, `rust_v2/src/arena.rs:83-92`
- Modify: `rust_v2/src/solver.rs`, `rust_v2/src/repr.rs`, `rust_v2/src/hk_vrp.rs`, `rust_v2/src/beam.rs`, `rust_v2/src/pool.rs`, `rust_v2/src/polish.rs`
- Test: `rust_v2/src/parallel.rs` & `rust_v2/src/hk_vrp.rs`

**Interfaces:**
- Consumes: `HkScratch`, `DecodeWorkspace`, `ParetoSearchWorkspace`, `threads: usize`.
- Produces:
  - `parallel::with_pool<R: Send>(threads: usize, f: impl FnOnce() -> R + Send) -> R`
  - `HkScratch::reset(&mut self)` & `DecodeWorkspace::reset(&mut self)` + `thread_local!` reuse.
  - Cargo feature `default = ["fast-alloc"]` gắn `mimalloc`.

- [ ] **Step 1: Cập nhật `rust_v2/Cargo.toml` thêm `rayon` và optional `mimalloc`, tạo `Cargo.lock` và viết `rust_v2/src/parallel.rs` kèm unit test cô lập số luồng**

Trong `rust_v2/Cargo.toml`:
```toml
[features]
default = ["fast-alloc"]
fast-alloc = ["dep:mimalloc"]

[dependencies]
rayon = "1.10"
mimalloc = { version = "0.1", default-features = false, optional = true }
```
Trong `rust_v2/src/lib.rs`:
```rust
#[cfg(feature = "fast-alloc")]
#[global_allocator]
static GLOBAL_ALLOC: mimalloc::MiMalloc = mimalloc::MiMalloc;

pub mod parallel;
```
Tạo `rust_v2/src/parallel.rs`:
```rust
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

fn pool_cache() -> &'static Mutex<HashMap<usize, Arc<rayon::ThreadPool>>> {
    static CACHE: OnceLock<Mutex<HashMap<usize, Arc<rayon::ThreadPool>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn with_pool<R: Send>(threads: usize, f: impl FnOnce() -> R + Send) -> R {
    let t = threads.max(1);
    if t <= 1 {
        return f();
    }
    let pool = {
        let mut guard = pool_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = guard.get(&t) {
            Arc::clone(existing)
        } else {
            let built = Arc::new(
                rayon::ThreadPoolBuilder::new()
                    .num_threads(t)
                    .thread_name(move |i| format!("hx-{t}-{i}"))
                    .build()
                    .expect("failed to build bounded rayon pool"),
            );
            guard.insert(t, Arc::clone(&built));
            built
        }
    };
    pool.install(f)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_pool_never_exceeds_requested_thread_count() {
        let res_1 = with_pool(1, || rayon::current_num_threads());
        assert_eq!(res_1, 1);
        let res_3 = with_pool(3, || {
            rayon::scope(|s| {
                let n = rayon::current_num_threads();
                let mut seen = false;
                s.spawn(|_| {
                    seen = rayon::current_num_threads() == 3;
                });
                (n, seen)
            })
        });
        assert_eq!(res_3.0, 3);
    }
}
```

- [ ] **Step 2: Chạy test mới để xác nhận biên dịch `rayon` + `mimalloc` (cập nhật `Cargo.lock`) và test `bounded_pool_never_exceeds_requested_thread_count` PASS**

Run:
```powershell
$Clang = (Get-ChildItem -Path "$env:LOCALAPPDATA\Microsoft\WinGet\Packages\MartinStorsjo.LLVM-MinGW.UCRT*\llvm-mingw*\bin\clang++.exe" -ErrorAction SilentlyContinue | Select-Object -First 1).FullName
$env:PATH = "$(Split-Path $Clang);$env:USERPROFILE\.cargo\bin;$env:PATH"
cargo +stable-x86_64-pc-windows-gnu test --manifest-path "C:\Users\Lenovo\Desktop\Procon-2026\rust_v2\Cargo.toml" --target x86_64-pc-windows-gnullvm bounded_pool_never_exceeds
cargo +stable-x86_64-pc-windows-gnu test --locked --no-default-features --manifest-path "C:\Users\Lenovo\Desktop\Procon-2026\rust_v2\Cargo.toml" --target x86_64-pc-windows-gnullvm bounded_pool_never_exceeds
```
Expected: Cả bản mặc định (`mimalloc`) lẫn bản `--no-default-features` đều PASS.

- [ ] **Step 3: Thay thế `std::thread::scope` bằng `parallel::with_pool` và đưa workspace vào `thread_local!`**

1. **`arena.rs:83-92` (`resolve_threads`):** bỏ `.min(16)` khi `threads == 0`, chỉ giữ `.max(1)`.
2. **Thay `thread::scope` bằng `crate::parallel::with_pool(n_workers, || rayon::scope(|scope| { ... }))`** tại tất cả 9 vị trí nóng: `seeder` parallel (`solver.rs:8955`), `MacroParetoGraph` (`repr.rs:1518`), `precompute_apsp_until` (`solver.rs:724`), `solve_day_core_ext` (`solver.rs:8286`), `hk_vrp.rs:4187` & `5403`, `ChokudaiBeamEngine` (`beam.rs:1200`), `ExactSetPackingStitcher` (`pool.rs:2427` & `2652`), và `polish.rs:5142` & `5261`.
3. **Song song hóa 3 khâu đơn luồng từng bị kìm:**
   - `ChokudaiBeamEngine::seed_uncovered_chain_columns_until` (`beam.rs:1244+`): nhận thêm `max_threads: usize`; khi `max_threads > 1`, chia mảng các chuỗi cần sinh thành các tác vụ cho `parallel::with_pool(max_threads, || ...)` rồi thu thập theo thứ tự chỉ số chuỗi tất định.
   - `select_crowd_fast_rollout` (`solver.rs:11242+`): bỏ `let _ = threads;`, chấm song song các ứng viên `selected` bằng `parallel::with_pool(threads, || rayon::scope(...))`, giảm về cùng bộ quy tắc `max_by_key((score_tuple, Reverse(orig_idx)))`.
   - Solo Lookahead (`solver.rs:10985-11029`): trích các ứng viên duy nhất sau lọc `seen` (`<= max_evals`), chạy `forecast` song song trên `parallel::with_pool(threads, ...)` và chọn phần tử tốt nhất tất định theo `(predicted, score, Reverse(idx))`.
4. **Đưa `HkScratch`, `DecodeWorkspace`, và `ParetoSearchWorkspace` vào `thread_local!`:**
   - Thêm `.reset()` vào `HkScratch` (`hk_vrp.rs`: dọn `dp_s.fill(HK_INF_U16)`, tăng `cache_epoch: u64` trên `EvalCacheSlot` hoặc xóa nhanh không đụng cấu trúc `size_of::<EvalCacheSlot>() == 64`!), `DecodeWorkspace` (`solver.rs`: reset `touched_road_cnt = 0`, `road_stays_cell.fill(0)`), và dùng lại `ParetoSearchWorkspace` qua `thread_local! { static PARETO_WS: RefCell<ParetoSearchWorkspace> = ... }`.

- [ ] **Step 4: Chạy toàn bộ test suite (bao gồm `test_eval_cache_slot_size_is_64_bytes` và kiểm tra `--locked`)**

Run: `cargo +stable-x86_64-pc-windows-gnu test --locked --manifest-path "C:\Users\Lenovo\Desktop\Procon-2026\rust_v2\Cargo.toml" --target x86_64-pc-windows-gnullvm -- --test-threads=1`
Expected: Tất cả `162+` tests PASS.

- [ ] **Step 5: Commit Task 7**

```powershell
git -C "C:\Users\Lenovo\Desktop\Procon-2026" add rust_v2/Cargo.toml rust_v2/Cargo.lock rust_v2/src/parallel.rs rust_v2/src/lib.rs rust_v2/src/arena.rs rust_v2/src/solver.rs rust_v2/src/repr.rs rust_v2/src/hk_vrp.rs rust_v2/src/beam.rs rust_v2/src/pool.rs rust_v2/src/polish.rs
git -C "C:\Users\Lenovo\Desktop\Procon-2026" commit -m "perf(parallel): use bounded rayon ThreadPool, optional mimalloc, and thread_local workspaces"
```

---

### Task 8: Tự Động Hóa Build `-Pgo` & `-Portable` (`build.ps1`) + Cổng Kiểm Chứng Giai Đoạn 2 (Spec 3.4 & Gate 2)

**Files:**
- Modify: `rust_v2/build.ps1:1-43`
- Release binary output (chỉ cập nhật khi Gate 2 PASS): `rust_v2/bin/hexudon.exe`

**Interfaces:**
- Consumes: `$ClangDir\llvm-profdata.exe`, các map benchmark `Q1`, `Q11`, `final_m1`.
- Produces: Script build `.\rust_v2\build.ps1 [-Test] [-Fast] [-Portable] [-Pgo]`, các báo cáo tốc độ + đối chứng `AA/AB/BA` trong `.bench/20261202-stage1-2/gate2/`.

- [ ] **Step 1: Mở rộng `rust_v2/build.ps1` hỗ trợ `-Portable` (`x86-64-v3`) và `-Pgo` (3 pha tự động bằng `llvm-profdata.exe`)**

Cập nhật `rust_v2/build.ps1`:
```powershell
param([switch]$Test, [switch]$Fast, [switch]$Portable, [switch]$Pgo)
$ErrorActionPreference = "Stop"
if ($Fast -and $Pgo) { throw "-Fast and -Pgo cannot be combined." }

$RustRoot = Split-Path -Parent $MyInvocation.MyCommand.Path
$RepoRoot = Split-Path -Parent $RustRoot
$BinDir = Join-Path $RustRoot "bin"
New-Item -ItemType Directory -Force -Path $BinDir | Out-Null

$Clang = (Get-Command clang++ -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source -First 1)
if (-not $Clang) {
    $Found = Get-ChildItem -Path "$env:LOCALAPPDATA\Microsoft\WinGet\Packages\MartinStorsjo.LLVM-MinGW.UCRT*\llvm-mingw*\bin\clang++.exe", "$env:LOCALAPPDATA\Programs\llvm-mingw*\bin\clang++.exe", "C:\llvm-mingw*\bin\clang++.exe" -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($Found) { $Clang = $Found.FullName }
}
if (-not $Clang) { throw "clang++ (LLVM-MinGW UCRT) not found." }

$ClangDir = Split-Path -Parent $Clang
$CargoBin = Join-Path $env:USERPROFILE ".cargo\bin"
$env:PATH = "$ClangDir;$CargoBin;$env:PATH"
$CargoToml = Join-Path $RustRoot "Cargo.toml"

if ($Test) {
    & cargo +stable-x86_64-pc-windows-gnu test --locked --target x86_64-pc-windows-gnullvm --manifest-path $CargoToml -- --test-threads=1
    if ($LASTEXITCODE -ne 0) { throw "cargo test failed with exit code $LASTEXITCODE" }
}

$sw = [System.Diagnostics.Stopwatch]::StartNew()
$ProfileArg = if ($Fast) { "--profile=dev-fast" } else { "--release" }
$ProfileDir = if ($Fast) { "dev-fast" } else { "release" }
$TargetCpu = if ($Portable) { "x86-64-v3" } else { "native" }
$BaseFlags = "-C target-cpu=$TargetCpu -C link-arg=-static"
$prevFlags = $env:RUSTFLAGS

try {
    if ($Pgo) {
        $LlvmProfdata = Join-Path $ClangDir "llvm-profdata.exe"
        if (-not (Test-Path $LlvmProfdata)) { throw "llvm-profdata.exe not found in $ClangDir" }
        $PgoDir = Join-Path $RustRoot "target\pgo-data"
        if (Test-Path $PgoDir) { Remove-Item $PgoDir -Recurse -Force }
        New-Item -ItemType Directory -Force -Path $PgoDir | Out-Null
        $ProfMerged = Join-Path $PgoDir "merged.profdata"

        Write-Host "[PGO 1/3] Building instrumented release binary ($TargetCpu)..."
        $env:RUSTFLAGS = "$BaseFlags -C profile-generate=$PgoDir"
        & cargo +stable-x86_64-pc-windows-gnu build --locked --release --bin hexudon --target x86_64-pc-windows-gnullvm --manifest-path $CargoToml
        if ($LASTEXITCODE -ne 0) { throw "PGO instrumented build failed" }

        $InstExe = Join-Path $RustRoot "target\x86_64-pc-windows-gnullvm\release\hexudon.exe"
        Write-Host "[PGO 2/3] Running representative training workload (Q1, Q11, final_m1)..."
        & $InstExe diagnose --map Q1 --teams 1 --budget 1.0 --threads 8 --out (Join-Path $PgoDir "q1.json") | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "PGO training Q1 failed" }
        & $InstExe selfplay --map Q11 --server vn --clients 1 --bots 3 --budget 0.8 --day-seconds 2.0 --threads 4 --out (Join-Path $PgoDir "q11.json") | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "PGO training Q11 failed" }
        & $InstExe diagnose --map final_m1 --teams 10 --budget 1.0 --threads 8 --out (Join-Path $PgoDir "fm1.json") | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "PGO training final_m1 failed" }

        Write-Host "[PGO 3/3] Merging profile data and compiling final PGO binary..."
        $RawFiles = Get-ChildItem -Path $PgoDir -Filter "*.profraw" | Select-Object -ExpandProperty FullName
        if (-not $RawFiles) { throw "No .profraw files produced during PGO workload" }
        & $LlvmProfdata merge -o $ProfMerged $RawFiles
        if ($LASTEXITCODE -ne 0) { throw "llvm-profdata merge failed" }

        $env:RUSTFLAGS = "$BaseFlags -C profile-use=$ProfMerged -C llvm-args=-pgo-warn-missing-function=false"
        & cargo +stable-x86_64-pc-windows-gnu build --locked --release --bin hexudon --target x86_64-pc-windows-gnullvm --manifest-path $CargoToml
        if ($LASTEXITCODE -ne 0) { throw "PGO final build failed" }
        Remove-Item $PgoDir -Recurse -Force -ErrorAction SilentlyContinue
    } else {
        $env:RUSTFLAGS = $BaseFlags
        & cargo +stable-x86_64-pc-windows-gnu build --locked $ProfileArg --bin hexudon --target x86_64-pc-windows-gnullvm --manifest-path $CargoToml
        if ($LASTEXITCODE -ne 0) { throw "rust_v2 build failed with exit code $LASTEXITCODE" }
    }
} finally {
    $env:RUSTFLAGS = $prevFlags
}

$RelDir = Join-Path $RustRoot "target\x86_64-pc-windows-gnullvm\$ProfileDir"
$OldDll = Join-Path $BinDir "hexudon_v2.dll"
if (Test-Path $OldDll) { Remove-Item $OldDll -Force }
$ExeOut = Join-Path $BinDir "hexudon.exe"
Copy-Item (Join-Path $RelDir "hexudon.exe") $ExeOut -Force
$sw.Stop()
Write-Host ("Built {0} ({1:N0} B, cpu={2}, pgo={3}) in {4:N2}s" -f $ExeOut, (Get-Item $ExeOut).Length, $TargetCpu, [bool]$Pgo, $sw.Elapsed.TotalSeconds)
```

- [ ] **Step 2: Kiểm thử các cấu hình build `-Fast`, `-Portable` và `-Pgo` (đặt bản build vào `.bench/20261202-stage1-2/bin/s2-pgo.exe` để đo Cổng 2 trước khi chốt phát hành)**

```powershell
# Lưu lại bản hexudon.exe hiện tại trước khi chạy build.ps1
Copy-Item "C:\Users\Lenovo\Desktop\Procon-2026\rust_v2\bin\hexudon.exe" "C:\Users\Lenovo\Desktop\Procon-2026\.bench\20261202-stage1-2\bin\prev-prod-hexudon.exe" -Force
& "C:\Users\Lenovo\Desktop\Procon-2026\rust_v2\build.ps1" -Test -Fast
& "C:\Users\Lenovo\Desktop\Procon-2026\rust_v2\build.ps1" -Portable -Pgo
Copy-Item "C:\Users\Lenovo\Desktop\Procon-2026\rust_v2\bin\hexudon.exe" "C:\Users\Lenovo\Desktop\Procon-2026\.bench\20261202-stage1-2\bin\s2-pgo-portable.exe" -Force
```
Expected: Biên dịch PGO thành công cả 3 pha, `llvm-profdata merge` hoàn tất không lỗi, `s2-pgo-portable.exe` chạy ổn định.

- [ ] **Step 3: Chạy Cổng Kiểm Chứng Giai Đoạn 2 (Gate 2 — Đo Speedup `iterations/sec`, Cold-Start Ngày 1 & Đối Chứng `AB/BA`)**

```powershell
$Lock = "C:\Users\Lenovo\Desktop\Procon-2026\.bench\agy-research\benchmark.lock"
$Check = "C:\Users\Lenovo\Desktop\Procon-2026\.bench\20261202-stage1-2\bin\hexudon-check.exe"
$S1 = "C:\Users\Lenovo\Desktop\Procon-2026\.bench\20261202-stage1-2\bin\s1-cand.exe"
$S2 = "C:\Users\Lenovo\Desktop\Procon-2026\.bench\20261202-stage1-2\bin\s2-pgo-portable.exe"
$Out = "C:\Users\Lenovo\Desktop\Procon-2026\.bench\20261202-stage1-2\gate2"
New-Item -ItemType Directory -Force -Path $Out | Out-Null

# 1. Đo throughput & phase timings (S1 vs S2-PGO)
$env:HEXUDON_PHASE_TRACE = "1"
& $Check timed --wait $Lock -- $S1 diagnose --map Q1 --teams 1 --budget 1.5 --threads 16 --out "$Out\s1-q1-diag.json" 2> "$Out\s1-q1.stderr.log"
& $Check timed --wait $Lock -- $S2 diagnose --map Q1 --teams 1 --budget 1.5 --threads 16 --out "$Out\s2-q1-diag.json" 2> "$Out\s2-q1.stderr.log"
& $Check timed --wait $Lock -- $S1 diagnose --map final_m1 --teams 10 --budget 1.5 --threads 16 --out "$Out\s1-fm1-diag.json" 2> "$Out\s1-fm1.stderr.log"
& $Check timed --wait $Lock -- $S2 diagnose --map final_m1 --teams 10 --budget 1.5 --threads 16 --out "$Out\s2-fm1-diag.json" 2> "$Out\s2-fm1.stderr.log"
Remove-Item Env:HEXUDON_PHASE_TRACE -ErrorAction SilentlyContinue

# 2. Đo điểm & độ ổn định AB/BA không có tracing overhead
& $Check timed --wait $Lock -- $S2 bench-vn --budget 1.5 --threads 16 --out "$Out\s2-vn-solo-detail.json"
& $Check timed --wait $Lock -- $S2 selfplay --map Q11 --server vn --clients 2 --bots 4 --budget 2.0 --day-seconds 3.5 --threads 4 --baseline-exe $S1 --candidate-exe $S2 --out "$Out\q11-ab-res.json"
& $Check timed --wait $Lock -- $S2 selfplay --map Q11 --server vn --clients 2 --bots 4 --budget 2.0 --day-seconds 3.5 --threads 4 --baseline-exe $S1 --candidate-exe $S2 --swap-slots --out "$Out\q11-ba-res.json"
& $Check timed --wait $Lock -- $S2 selfplay --map final_m1 --server jp --clients 2 --bots 8 --budget 2.0 --day-seconds 4.0 --threads 4 --baseline-exe $S1 --candidate-exe $S2 --out "$Out\fm1-ab-res.json"
& $Check timed --wait $Lock -- $S2 selfplay --map final_m1 --server jp --clients 2 --bots 8 --budget 2.0 --day-seconds 4.0 --threads 4 --baseline-exe $S1 --candidate-exe $S2 --swap-slots --out "$Out\fm1-ba-res.json"
```
Expected: `iterations/sec` của `S2` tăng `>= 1,8x` so với `S1` (mục tiêu `2x–3x`), cold-start Ngày 1 tới Wave 1 `< 150 ms`, `0` ngày lỗi, và không hồi quy điểm số; khi đạt, giữ bản thắng `rust_v2/bin/hexudon.exe` (nếu Gate 2 chưa đạt, khôi phục từ `prev-prod-hexudon.exe` và điều tra).

- [ ] **Step 4: Commit Task 8 (chỉ `rust_v2/build.ps1`)**

```powershell
git -C "C:\Users\Lenovo\Desktop\Procon-2026" add rust_v2/build.ps1
git -C "C:\Users\Lenovo\Desktop\Procon-2026" commit -m "build(pgo): add -Portable (x86-64-v3) and automated 3-step -Pgo flags to build.ps1"
```

---

## Tổng Hợp Tiêu Chí Nghiệm Thu Toàn Plan Giai Đoạn 1 + 2

1. Toàn bộ `>= 162` unit & property tests Rust pass với `--locked` (cả default `fast-alloc` lẫn `--no-default-features`).
2. `0` ngày lỗi, `0` ngày lỡ hạn, `0` lỗi giao thức `HXCL v2`, `0` vi phạm `screen_ub < actual_obj`.
3. Thông lượng `iterations/sec` tăng `>= 1,8x` so với `B0`/`S1`; cold-start Ngày 1 `< 150 ms`.
4. Điểm VN Solo (`Q1..Q5`), VN Crowd (`Q11`), và JP (`final_m1`) không hồi quy so với `B0` trên các cặp đảo ghế `AA / AB / BA`.
