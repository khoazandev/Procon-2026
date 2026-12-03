# HEXUDON — Thăm dò best-of-N trong một ngày

> **For agentic workers:** Một task, dừng sau Step 4. Phần đo (Step 5) chạy trên máy benchmark. Steps dùng checkbox (`- [ ]`).

**Câu hỏi:** trên `final_m1`, lời giải của solver cho một ngày có bị kẹt ở cực trị cục bộ không? Nếu giải lại **đúng ngày đó từ đúng trạng thái đó** nhiều lần với seed khác mà bản tốt nhất cao hơn hẳn mức thường gặp, thì solver thiếu đa dạng khởi đầu. Nếu bản tốt nhất xấp xỉ mức thường gặp, thì solver thiếu toán tử lân cận.

**Bối cảnh:** Chặng A đã đóng (`docs/superpowers/plans/2026-12-03-cross-day-rollout-activation.md`, commit `b330bfa`). `hexudon diagnose --map final_m1` trên mốc nền cho `UNREACHABLE_STEPS=0`, `UNREACHABLE_FUEL=0`, `REACHABLE_MISSED=25`: cả 25 lượt loại bị bỏ lỡ đều có một patrol tự với tới được (`arena.rs:1649-1768` kiểm với tới **riêng lẻ**). Phần thiếu nằm ở việc ghép tuyến trong ngày. Tăng tính toán 28,5 lần chỉ đổi `149` thành `150`.

**Phạm vi:** chỉ `rust_v2/src/arena.rs`. Mã chỉ chạy khi `HEXUDON_DAY_ORACLE=1`, không đổi kế hoạch được thực thi, không đổi điểm của trận. Làm trong worktree `stageA/20261203`, nối tiếp sau `fc4fdaa`.

## Global Constraints

- Cờ chỉ được coi là bật khi giá trị bằng đúng `"1"`, cùng quy ước với `experiment_enabled` tại `solver.rs:1427`. Launcher đo chỉ đặt được giá trị `"1"`, nên không dùng biến mang giá trị số.
- Không thêm crate. Không sửa `rust_v2/bin/hexudon.exe`, `env.ps1` hay `launch-with-flags.ps1`.
- PowerShell 5.1: không dùng `2>&1` trên native command, không `&&`, `||`, toán tử ba ngôi hay `??`.

---

### Task 1: Giải lại mỗi ngày nhiều lần, chỉ ghi log

**Files:**
- Modify: `rust_v2/src/arena.rs` — trong `run_multi_team_arena_with_detail` (`arena.rs:296`), ngay sau khối `if was_invalid { invalid_days += 1; }` theo sau lời gọi `solve_team0_day` (khoảng `arena.rs:355-369`).

**Interfaces:**
- Consumes: `fn solve_team0_day(eff_cfg, grid, road_state, prev_stays_opt, t0_roles, t0_state, day_1idx, budget_sec, eff_threads, search_variant: u64, previous_spot_tours) -> (SimTraceResult, FlatPlan, i64, bool, f64)` tại `arena.rs:118`. `search_variant` đi vào seed ngày tại `arena.rs:182`; `search_variant % 3 == 2` còn bật `coverage_columns`.
- Produces: dòng stderr, chỉ khi `HEXUDON_DAY_ORACLE=1`:
  ```
  [day-oracle] day=<d> variant=<v> chains=<i32> new=<i32> udons=<i32> invalid=<bool> ms=<f64> executed_chains=<i32>
  ```

- [ ] **Step 1: Thêm khối giải lại**

Ngay sau khối `if was_invalid { invalid_days += 1; }`:

```rust
        if std::env::var_os("HEXUDON_DAY_ORACLE").as_deref() == Some(std::ffi::OsStr::new("1")) {
            // Re-solve the same day from the same start state with different seeds.
            // Results are logged and discarded: the executed plan and the match are unchanged.
            // variant = k * 3 keeps search_variant % 3 == 0, the option set of the real solve;
            // k = 0 repeats the real seed and measures run-to-run noise on its own.
            const ORACLE_RESTARTS: u64 = 12;
            for k in 0..=ORACLE_RESTARTS {
                let variant = k * 3;
                let (o_trace, _o_plan, _o_score, o_invalid, o_ms) = solve_team0_day(
                    &eff_cfg,
                    &grid,
                    &road_state,
                    prev_stays_opt,
                    &t0_roles,
                    &t0_state,
                    d,
                    budget_sec,
                    eff_threads,
                    variant,
                    prev_spot_tours.as_deref(),
                );
                eprintln!(
                    "[day-oracle] day={} variant={} chains={} new={} udons={} invalid={} ms={:.0} executed_chains={}",
                    d,
                    variant,
                    o_trace.daily_chains,
                    o_trace.daily_chain_mask.popcount_andnot(&t0_state.match_chains),
                    o_trace.udons,
                    o_invalid,
                    o_ms,
                    t0_trace.daily_chains,
                );
            }
        }
```

Dùng đúng tên biến đang có ở điểm gọi thật ngay phía trên (`eff_cfg`, `grid`, `road_state`, `prev_stays_opt`, `t0_roles`, `t0_state`, `d`, `budget_sec`, `eff_threads`, `prev_spot_tours`, `t0_trace`). Nếu tên nào khác thì theo mã thật, không theo plan.

- [ ] **Step 2: Kiểm biên dịch và full suite**

```powershell
. .bench/20261203-stageA/env.ps1
Test-Hex -LogName 'oracle-full'
```

Kỳ vọng: `0 failed`, cùng số test với commit `fc4fdaa` (148). Không thêm test: khối mã chỉ chạy sau cờ và chỉ in log.

- [ ] **Step 3: Build**

```powershell
Build-HexCandidate 'oracle'
```

Không chạy benchmark. Chỉ xác nhận build thành công và in hash.

- [ ] **Step 4: Commit**

```powershell
Set-Location -LiteralPath $Worktree
git add rust_v2/src/arena.rs
git commit -m "chore(arena): add day oracle that re-solves each day with other seeds"
```

- [ ] **Step 5: Đo (máy benchmark)**

Hai lượt `final_m1`, `--budget 2.0`, `--teams 10`, `--threads 16`, bật `HEXUDON_DAY_ORACLE` qua `Invoke-HexBench`. Mỗi lượt khoảng 3,5 phút (13 lần giải × 7 ngày).

Với mỗi ngày, so ba số: `executed_chains` (lần giải thật), trung vị `chains` của 13 lần giải lại, và `max chains`. Lần `variant=0` cho biết riêng nhiễu thời gian chạy khi giữ nguyên seed.

Đọc kết quả:

- **`max` cao hơn trung vị từ 2 lượt loại trở lên ở các ngày 4–6:** lời giải tốt hơn tồn tại và solver tìm được khi khởi đầu khác. Hướng tiếp: đa dạng hoá khởi đầu trong cùng ngân sách, kiểu danh mục 7 trọng số của Akashi.
- **`max` xấp xỉ trung vị:** đổi seed không giúp. Hướng tiếp: toán tử lân cận mới, ứng viên đầu là 「迂回給油」 của đội vô địch (chèn quán và tạo điểm tiếp xăng cùng một bước).

Tổng `max` của các ngày **không** phải điểm đạt được của trận, vì chọn ngày khác thì ngày sau có trạng thái khác. Nó chỉ là cận trên thô cho phần chênh trong ngày.
