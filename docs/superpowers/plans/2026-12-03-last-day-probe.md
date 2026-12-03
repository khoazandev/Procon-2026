# HEXUDON — Thăm dò "giải như ngày cuối"

> **For agentic workers:** Một task, dừng sau Step 5. Phần đo (Step 6) chạy trên máy benchmark. Steps dùng checkbox (`- [ ]`).

**Câu hỏi:** ở ngày `d` = 1–6 của `final_m1`, nếu solver giải ngày đó **như thể đó là ngày cuối** (bỏ mọi ràng buộc và phần thưởng cho ngày mai: dự trữ xăng, giữ đường, vị trí kết thúc), thì hôm nay được thêm bao nhiêu lượt loại, và ngày mai mất bao nhiêu?

**Bối cảnh:** probe ngày mai (`docs/superpowers/plans/2026-12-03-next-day-probe.md`, kết quả ở commit `a32dfa7`) cho thấy các thế cờ cuối ngày cùng số lượt loại chỉ làm ngày mai chênh trung bình `0,5`. Trong khi đó số lượt loại theo ngày là `22, 21, 21–22, 20–21, 20, 19–20, 23–24`: ngày 7 không lo ngày mai và cao hơn ngày 4–6 khoảng 3–4 lượt, dù `jam` không thấp hơn. Có thể ngày 1–6 đang trả giá cho những ràng buộc cuối ngày không mang lại gì.

**Cơ chế:** mọi nhánh "ngày cuối" trong solver đều suy ra từ `cfg.day_steps.len()`: `solver.rs:304` (`is_last = current_day >= total_days`), `seeder.rs:932`, `polish.rs:384`, `repr.rs:788`, `solver.rs:11350`. Vì vậy cắt `day_steps` (và `day_seconds`) của **một bản sao** `eff_cfg` còn `d` phần tử là đủ để ngày `d` được giải như ngày cuối. `t0_roles` giữ nguyên vì đã tính một lần từ cfg đầy đủ.

**Phạm vi:** chỉ `rust_v2/src/arena.rs`. Mã chỉ chạy khi `HEXUDON_LAST_DAY_PROBE=1`, không đổi kế hoạch được thực thi. Làm trong worktree `stageA/20261203`, nối tiếp sau `4e401ca`.

## Global Constraints

- Cờ chỉ được coi là bật khi giá trị bằng đúng `"1"`. Launcher đo chỉ đặt được giá trị `"1"`.
- Không thêm crate. Không sửa `rust_v2/bin/hexudon.exe`, `env.ps1` hay `launch-with-flags.ps1`.
- PowerShell 5.1: không dùng `2>&1` trên native command, không `&&`, `||`, toán tử ba ngôi hay `??`.
- Dùng đúng tên biến có trong mã thật. Nếu tên trong plan khác mã thì theo mã.

---

### Task 1: Giải ngày `d` như ngày cuối, rồi giải ngày `d+1` từ thế cờ đó

**Files:**
- Modify: `rust_v2/src/arena.rs`
  - Tách phần thân "dựng ngày mai và giải" của khối `[next-day-probe]` (`arena.rs:519-588`) thành một hàm riêng, để cả hai probe dùng chung.
  - Thêm khối `[last-day-probe]` ngay sau khối `[next-day-probe]`, tức vẫn trước `let mut day_road_stays_sum = 0i64;` và trước `tracker.record_stays(d, ...)`.

**Interfaces:**
- Produces:
  ```rust
  /// Solve day d+1 for team 0 starting from `alt`, the team's day-d trace.
  /// Rebuilds day d+1 roads from `alt` plus the real rival stays on a clone of
  /// `tracker`, which must not have recorded day d yet.
  #[allow(clippy::too_many_arguments)]
  fn probe_solve_next_day(
      eff_cfg: &MatchConfig,
      tracker: &TrafficTracker,
      rival_traces: &[SimTraceResult],
      alt: &SimTraceResult,
      t0_state: &TeamRuntimeState,
      t0_roles: &[i32],
      d: usize,
      n_teams: i32,
      budget_sec: f64,
      eff_threads: usize,
  ) -> (SimTraceResult, TeamRuntimeState, bool) // (next trace, state after `alt`, next_invalid)
  ```
- Dòng stderr, chỉ khi `HEXUDON_LAST_DAY_PROBE=1`:
  ```
  [last-day-probe] day=<d> exec_chains=<i32> exec_new=<i32> exec_udons=<i32> exec_end_fuel=<i32> greedy_chains=<i32> greedy_new=<i32> greedy_udons=<i32> greedy_end_fuel=<i32> greedy_invalid=<bool> greedy_next_chains=<i32> greedy_next_new=<i32> greedy_next_invalid=<bool>
  ```
  `*_end_fuel` là tổng `end_fuels[..na]`.

- [ ] **Step 1: Tách hàm `probe_solve_next_day`**

Chuyển nguyên phần thân của vòng lặp trong khối `[next-day-probe]`, từ `let mut alt_tracker = tracker.clone();` tới lời gọi `solve_team0_day(..., d + 1, ...)`, vào hàm mới ở cấp module (đặt ngay sau `solve_team0_day`). Hàm trả về `(n_trace, alt_state, n_invalid)`. Khối `[next-day-probe]` gọi hàm này và in **đúng** dòng log như cũ. Kiểu của `rival_traces` lấy theo mã thật (nếu là `Vec<SimTraceResult>` thì truyền `&rival_traces`).

Đây là refactor thuần: với `HEXUDON_NEXT_DAY_PROBE=1`, log phải giữ nguyên định dạng.

- [ ] **Step 2: Thêm khối `[last-day-probe]`**

Ngay sau khối `[next-day-probe]`:

```rust
        if d < n_days
            && std::env::var_os("HEXUDON_LAST_DAY_PROBE").as_deref()
                == Some(std::ffi::OsStr::new("1"))
        {
            // Solve day d as if it were the last day: every is_last_day branch
            // derives from cfg.day_steps.len(). Same seed (variant 0) as the real
            // solve, so the difference comes from the end-of-day terms alone.
            let mut last_cfg = eff_cfg.clone();
            last_cfg.day_steps.truncate(d);
            last_cfg.day_seconds.truncate(d);
            let (g_trace, _g_plan, _g_score, g_invalid, _g_ms) = solve_team0_day(
                &last_cfg,
                &grid,
                &road_state,
                prev_stays_opt,
                &t0_roles,
                &t0_state,
                d,
                budget_sec,
                eff_threads,
                0,
                prev_spot_tours.as_deref(),
            );
            // Tomorrow is solved with the real config, from the greedy end state.
            let (n_trace, g_state, n_invalid) = probe_solve_next_day(
                &eff_cfg,
                &tracker,
                &rival_traces,
                &g_trace,
                &t0_state,
                &t0_roles,
                d,
                n_teams,
                budget_sec,
                eff_threads,
            );
            let fuel_sum = |t: &SimTraceResult| t.end_fuels[..na].iter().sum::<i32>();
            eprintln!(
                "[last-day-probe] day={} exec_chains={} exec_new={} exec_udons={} exec_end_fuel={} greedy_chains={} greedy_new={} greedy_udons={} greedy_end_fuel={} greedy_invalid={} greedy_next_chains={} greedy_next_new={} greedy_next_invalid={}",
                d,
                t0_trace.daily_chains,
                t0_trace.daily_chain_mask.popcount_andnot(&t0_state.match_chains),
                t0_trace.udons,
                fuel_sum(&t0_trace),
                g_trace.daily_chains,
                g_trace.daily_chain_mask.popcount_andnot(&t0_state.match_chains),
                g_trace.udons,
                fuel_sum(&g_trace),
                g_invalid,
                n_trace.daily_chains,
                n_trace.daily_chain_mask.popcount_andnot(&g_state.match_chains),
                n_invalid,
            );
        }
```

Nếu `day_seconds` có độ dài khác `day_steps` thì vẫn `truncate(d)`: `truncate` không làm gì khi vector ngắn hơn. Nếu `end_fuels` không phải `Vec<i32>` thì đổi phép cộng cho hợp kiểu.

- [ ] **Step 3: Kiểm biên dịch và full suite**

```powershell
. .bench/20261203-stageA/env.ps1
Test-Hex -LogName 'lastday-full'
```

Kỳ vọng: `0 failed`, cùng số test với commit `4e401ca` (148). Không thêm test: khối mã chỉ chạy sau cờ và chỉ in log.

- [ ] **Step 4: Build**

```powershell
Build-HexCandidate 'lastday'
```

Không chạy benchmark. Chỉ xác nhận build thành công và in hash.

- [ ] **Step 5: Commit**

```powershell
Set-Location -LiteralPath $Worktree
git add rust_v2/src/arena.rs
git commit -m "chore(arena): probe each day solved as the last day"
```

- [ ] **Step 6: Đo (máy benchmark)**

Ba lượt `final_m1` (`--budget 2.0 --teams 10 --threads 16 --verbose-days`), bật **riêng** `HEXUDON_LAST_DAY_PROBE`. Mỗi lượt khoảng 1,5 phút.

**Đối chứng:** day oracle đã cho thấy cùng seed và cùng trạng thái thì cho cùng số lượt loại. Vì vậy mọi chênh giữa `greedy_chains` và `exec_chains` đến từ các nhánh ngày cuối. `exec_*` phải khớp dòng `[final_m1 d=<d>/7]`.

**Đọc kết quả:** với mỗi ngày tính
- `gain_today = greedy_chains − exec_chains`
- `loss_next = exec_next − greedy_next_chains`, trong đó `exec_next` là số lượt loại thật của ngày `d+1` (dòng `[final_m1 d=<d+1>/7]`)
- `net = gain_today − loss_next`

Quy tắc đọc:
- **`gain_today` trung bình ≥ 2 và `net` trung bình ≥ 1:** ràng buộc cuối ngày đang quá tay. Hướng tiếp: chia đôi các nhánh `is_last_day` (xăng, giữ đường, vị trí kết thúc) để tìm nhánh gây tốn. Dùng chính probe này, mỗi lần chỉ tắt một nhóm nhánh.
- **`gain_today` ≥ 2 nhưng `net` ≈ 0:** ràng buộc cuối ngày đang làm đúng việc của nó, vì phần lợi hôm nay bị ngày mai lấy lại. Ngày 7 cao hơn chỉ vì được tiêu hết. Hướng tiếp: tìm ở chỗ khác (vai xe, tắc đường do chính đội gây ra).
- **`gain_today` ≈ 0:** chênh của ngày 7 không do ràng buộc cuối ngày, mà do đường xá hoặc số bước của ngày 7. Đối chiếu `day_steps` của `final_m1`.

Ghi kèm `exec_end_fuel` và `greedy_end_fuel` để biết phần dự trữ xăng chiếm bao nhiêu trong phần chênh.

## Kết quả Step 6 (03/12/2026)

Binary `lastday.exe` (`14E52038…`, commit `e2f9a6c`). Ba lượt `final_m1`: `149`, `148`, `148`. Mọi `exec_*` khớp dòng `[final_m1 d=<d>/7]`. Không có lần giải nào invalid.

`gain_today / loss_next / net` theo ngày:

| Lượt | d1 | d2 | d3 | d4 | d5 | d6 | Σnet |
|---|---|---|---|---|---|---|---|
| r1 | 0/1/−1 | 0/−1/+1 | +1/1/0 | 0/1/−1 | 0/0/0 | 0/0/0 | −1 |
| r2 | 0/0/0 | 0/0/0 | 0/0/0 | +1/1/0 | 0/1/−1 | 0/0/0 | −1 |
| r3 | 0/−1/+1 | 0/−1/+1 | +1/2/−1 | 0/0/0 | 0/2/−2 | 0/1/−1 | −2 |

- `gain_today` trung bình `0,17`. Bỏ ràng buộc cuối ngày gần như không thêm được lượt loại nào trong ngày.
- `net` trung bình `−0,22` mỗi ngày. Ở ngày 3, chế độ "ngày cuối" tiêu thêm nhiều xăng (tổng xăng cuối ngày `386–486`, so với `546–600` khi giải thật) để lấy +1 lượt, rồi ngày 4 mất lại 1–2 lượt.

**Quyết định:** các ràng buộc cuối ngày không gây thất thoát. Chúng đang làm đúng việc, và ngân sách xăng dự trữ có giá trị.

**Giải thích chênh của ngày 7:** `daySteps` của `final_m1` là `[64,72,80,80,72,64,96]`. Ngày 7 có 96 bước, các ngày khác 64–80, nên chênh của ngày 7 là do số bước. Đối chiếu giữa các ngày cùng 64 bước: ngày 1 (`jam=0`) đạt 22, ngày 6 (`jam` 37–59) chỉ 19–20. Ngày 3–4 có 80 bước nhưng chỉ đạt 20–22/25. Phần thiếu ở ngày 3–6 trùng với lúc tắc đường tăng.
