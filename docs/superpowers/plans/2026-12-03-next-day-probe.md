# HEXUDON — Thăm dò độ nhạy của ngày mai theo thế cờ cuối ngày

> **For agentic workers:** Một task, dừng sau Step 5. Phần đo (Step 6) chạy trên máy benchmark. Steps dùng checkbox (`- [ ]`).

**Câu hỏi:** từ cùng một ngày `d`, hai kế hoạch có **cùng số lượt loại** nhưng để lại **thế cờ cuối ngày khác nhau** (vị trí, xăng, lượt đứng đường) thì ngày `d+1` — giải bằng solver đầy đủ, trên đường xá thật mà thế cờ đó tạo ra — chênh nhau bao nhiêu lượt loại?

**Bối cảnh:** thăm dò best-of-N (`docs/superpowers/plans/2026-12-03-day-oracle-probe.md`, commit `19d061b`) cho thấy từ cùng trạng thái đầu ngày, 13 seed cho đúng một số lượt loại ở mọi ngày của `final_m1`. Tìm kiếm trong ngày đã bão hoà; dao động `145–151` giữa các trận đến từ trạng thái đầu ngày trôi khác nhau. Nếu thế cờ cuối ngày làm ngày mai chênh từ 2 lượt trở lên, thì đưa một số hạng ngày mai vào chính vòng tìm kiếm (cơ chế nung nhiều ngày của đội vô địch) là đáng làm. Nếu chênh khoảng 0 thì không.

Chặng A đã đo rằng rollout dự báo ngày mai bằng bản xem trước Blitz có sai số `0,89` lượt loại. Probe này **không** dùng bản xem trước: nó giải ngày mai bằng đúng `solve_team0_day` mà arena dùng cho ngày thật.

**Phạm vi:** `rust_v2/src/solver.rs` (một vùng nhớ tĩnh và một khối ghi) và `rust_v2/src/arena.rs` (một khối đo). Mọi mã chỉ chạy khi `HEXUDON_NEXT_DAY_PROBE=1` và không đổi kế hoạch được thực thi. Làm trong worktree `stageA/20261203`, nối tiếp sau `19d061b`.

## Global Constraints

- Cờ chỉ được coi là bật khi giá trị bằng đúng `"1"`. Launcher đo chỉ đặt được giá trị `"1"`.
- Không thêm crate. Không sửa `rust_v2/bin/hexudon.exe`, `env.ps1` hay `launch-with-flags.ps1`.
- PowerShell 5.1: không dùng `2>&1` trên native command, không `&&`, `||`, toán tử ba ngôi hay `??`.
- Dùng đúng tên biến có trong mã thật ở điểm chèn. Nếu tên trong plan khác mã thì theo mã.

---

### Task 1: Ghi các thế cờ thay thế và giải ngày mai từ từng thế cờ

**Files:**
- Modify: `rust_v2/src/solver.rs` — thêm vùng nhớ tĩnh cạnh `experiment_enabled`; thêm khối ghi ngay trước lời gọi `apply_crowd_fast_rollout_stage(` trong nhánh `else if use_crowd_rollout && !valid_cands.is_empty()` (khoảng `solver.rs:11084` trong worktree).
- Modify: `rust_v2/src/arena.rs` — trong `run_multi_team_arena_with_detail`: xoá vùng nhớ trước lời gọi `solve_team0_day` của đội 0, lấy ra ngay sau khối `if was_invalid { invalid_days += 1; }`, và đặt khối đo ngay trước dòng `let mut day_road_stays_sum = 0i64;` — tức sau khi đã có `rival_traces` của ngày `d` và **trước** `tracker.record_stays(d, ...)`.

**Interfaces:**
- Consumes: `solve_team0_day` (`arena.rs:118`); `TrafficTracker::{clone, record_stays, compute_road_state}` (`sim.rs:572-640`); `TeamRuntimeState::{clone, apply_trace}` (`arena.rs:53`).
- Produces:
  ```rust
  // solver.rs
  pub(crate) static NEXT_DAY_PROBE_ALTS:
      std::sync::Mutex<Vec<(FlatPlan, crate::sim::SimTraceResult)>>
  ```
  và dòng stderr, chỉ khi `HEXUDON_NEXT_DAY_PROBE=1`:
  ```
  [next-day-probe] day=<d> alt=<i> executed=<bool> today_chains=<i32> today_new=<i32> today_udons=<i32> next_chains=<i32> next_new=<i32> next_udons=<i32> next_invalid=<bool>
  ```

- [ ] **Step 1: Vùng nhớ tĩnh trong `solver.rs`**

Ngay sau `fn experiment_enabled` (`solver.rs:1426-1428`):

```rust
/// Diagnostic sink for HEXUDON_NEXT_DAY_PROBE. Filled by the team-0 day solve,
/// drained by the arena right after that solve. Empty unless the flag is on.
pub(crate) static NEXT_DAY_PROBE_ALTS: std::sync::Mutex<Vec<(FlatPlan, crate::sim::SimTraceResult)>> =
    std::sync::Mutex::new(Vec::new());
```

- [ ] **Step 2: Ghi các thế cờ thay thế trong `solver.rs`**

Trong nhánh `else if use_crowd_rollout && !valid_cands.is_empty() {`, ngay trước `apply_crowd_fast_rollout_stage(`:

```rust
        if experiment_enabled("HEXUDON_NEXT_DAY_PROBE") {
            // Up to four distinct end states with the same (new, daily) chains as the
            // current best: the exact set the rollout chooses from.
            let na = prob.num_agents;
            let best_key = (
                best_trace.daily_chain_mask.popcount_andnot(match_collected_chains),
                best_trace.daily_chains,
            );
            let mut ranked: Vec<&(i64, FlatPlan, crate::sim::SimTraceResult)> = valid_cands
                .iter()
                .filter(|(_, _, tr)| {
                    tr.valid
                        && (tr.daily_chain_mask.popcount_andnot(match_collected_chains), tr.daily_chains)
                            == best_key
                })
                .collect();
            ranked.sort_by(|a, b| b.0.cmp(&a.0));
            let mut seen: Vec<(Vec<i32>, Vec<i32>)> = Vec::new();
            let mut out = Vec::new();
            for (_, plan, tr) in ranked {
                let key = (
                    tr.end_cells[..na].to_vec(),
                    tr.end_fuels[..na].iter().map(|f| f >> 2).collect::<Vec<i32>>(),
                );
                if seen.contains(&key) {
                    continue;
                }
                seen.push(key);
                out.push((plan.clone(), tr.clone()));
                if out.len() >= 4 {
                    break;
                }
            }
            if let Ok(mut sink) = NEXT_DAY_PROBE_ALTS.lock() {
                *sink = out;
            }
        }
```

- [ ] **Step 3: Xoá và lấy vùng nhớ trong `arena.rs`**

Ngay **trước** lời gọi `solve_team0_day` thật của đội 0:

```rust
        let probe_on = std::env::var_os("HEXUDON_NEXT_DAY_PROBE").as_deref()
            == Some(std::ffi::OsStr::new("1"));
        if probe_on {
            if let Ok(mut sink) = crate::solver::NEXT_DAY_PROBE_ALTS.lock() {
                sink.clear();
            }
        }
```

Ngay **sau** khối `if was_invalid { invalid_days += 1; }`, trước khối `HEXUDON_DAY_ORACLE`:

```rust
        let probe_alts: Vec<(FlatPlan, SimTraceResult)> = if probe_on {
            crate::solver::NEXT_DAY_PROBE_ALTS
                .lock()
                .map(|mut sink| std::mem::take(&mut *sink))
                .unwrap_or_default()
        } else {
            Vec::new()
        };
```

- [ ] **Step 4: Khối đo trong `arena.rs`**

Ngay trước `let mut day_road_stays_sum = 0i64;`:

```rust
        if probe_on && d < n_days {
            // The executed plan first, then the solver's same-coverage alternatives.
            let mut alts: Vec<(bool, SimTraceResult)> = vec![(true, t0_trace.clone())];
            for (_, tr) in &probe_alts {
                alts.push((false, tr.clone()));
            }
            let mut seen: Vec<(Vec<i32>, Vec<i32>)> = Vec::new();
            for (alt_idx, (executed, alt)) in alts.iter().enumerate() {
                let key = (
                    alt.end_cells[..na].to_vec(),
                    alt.end_fuels[..na].iter().map(|f| f >> 2).collect::<Vec<i32>>(),
                );
                if seen.contains(&key) {
                    continue;
                }
                seen.push(key);
                // Day d+1 roads from this alternative's own stays plus the real rival stays.
                // `tracker` has not recorded day d yet at this point.
                let mut alt_tracker = tracker.clone();
                alt_tracker.record_stays(d, &alt.stays, &eff_cfg.is_road);
                for tr in &rival_traces {
                    alt_tracker.record_stays(d, &tr.stays, &eff_cfg.is_road);
                }
                let next_road =
                    alt_tracker.compute_road_state(d + 1, eff_cfg.num_cells, &eff_cfg.is_road, n_teams);
                let next_grid = Box::new(GridInfo::new(
                    eff_cfg.width,
                    eff_cfg.height,
                    &eff_cfg.terrain,
                    &next_road,
                ));
                // Same own-only prev stays the real loop passes on the next day.
                let mut next_prev = vec![0i32; eff_cfg.num_cells];
                for c in 0..eff_cfg.num_cells.min(alt.stays.len()) {
                    if eff_cfg.is_road[c] != 0 {
                        next_prev[c] = alt.stays[c];
                    }
                }
                let mut alt_state = t0_state.clone();
                alt_state.apply_trace(na, alt);
                let (n_trace, _n_plan, _n_score, n_invalid, _n_ms) = solve_team0_day(
                    &eff_cfg,
                    &next_grid,
                    &next_road,
                    Some(&next_prev),
                    &t0_roles,
                    &alt_state,
                    d + 1,
                    budget_sec,
                    eff_threads,
                    0,
                    None,
                );
                eprintln!(
                    "[next-day-probe] day={} alt={} executed={} today_chains={} today_new={} today_udons={} next_chains={} next_new={} next_udons={} next_invalid={}",
                    d,
                    alt_idx,
                    executed,
                    alt.daily_chains,
                    alt.daily_chain_mask.popcount_andnot(&t0_state.match_chains),
                    alt.udons,
                    n_trace.daily_chains,
                    n_trace.daily_chain_mask.popcount_andnot(&alt_state.match_chains),
                    n_trace.udons,
                    n_invalid,
                );
            }
        }
```

`n_days` là tên biến số ngày mà dòng in `--verbose-days` đang dùng; `t0_state` lúc này vẫn là trạng thái đầu ngày `d` vì `t0_state.apply_trace` nằm ở cuối vòng.

- [ ] **Step 5: Kiểm và commit**

```powershell
. .bench/20261203-stageA/env.ps1
Test-Hex -LogName 'nextday-full'
Build-HexCandidate 'nextday'
Set-Location -LiteralPath $Worktree
git add rust_v2/src/solver.rs rust_v2/src/arena.rs
git commit -m "chore(arena): probe next-day chains from alternative end states"
```

Kỳ vọng: `0 failed`, cùng số test với `19d061b` (148). Không chạy benchmark.

- [ ] **Step 6: Đo (máy benchmark)**

Ba lượt `final_m1` (`--budget 2.0 --teams 10 --threads 16 --verbose-days`) với `HEXUDON_NEXT_DAY_PROBE`. Mỗi lượt khoảng 1,5 phút.

**Đối chứng dương trước:** với mỗi ngày `d`, `next_chains` của dòng `executed=true` phải gần bằng số lượt loại thật của ngày `d+1` trong dòng `[final_m1 d=<d+1>/7]` — lệch nhiều nhất 1 do nhiễu thời gian chạy. Nếu lệch nhiều hơn ở phần lớn các ngày, probe đang dựng sai trạng thái ngày mai và mọi số khác vô nghĩa.

**Đọc kết quả:** với mỗi ngày có từ 2 thế cờ trở lên, lấy `max(next_chains) − min(next_chains)`, và ghi thế cờ được thực thi đứng ở đâu trong số đó.

- Chênh trung bình từ 2 trở lên, và thế cờ được thực thi thường không phải tốt nhất: thế cờ cuối ngày là đòn bẩy. Hướng tiếp: đưa số hạng ngày mai vào vòng tìm kiếm chính.
- Chênh khoảng 0: thế cờ cuối ngày, trong phạm vi các kế hoạch cùng số lượt loại mà solver sinh ra, không đổi được ngày mai. Hướng tiếp phải tìm ở chỗ khác: vai xe, hoặc tắc đường do chính đội gây ra qua nhiều ngày.
- Đếm luôn số thế cờ khác nhau mỗi ngày. Nếu thường chỉ có 1, solver gần như không sinh ra thế cờ thay thế, và chính điều đó là phát hiện.

## Kết quả Step 6 (03/12/2026)

Binary `nextday.exe` (`82687887…`, commit `4e401ca`). Ba lượt `final_m1`: `149`, `148`, `148`, nằm trong dải nhiễu của mốc nền. Mỗi ngày đều có 4 thế cờ khác nhau, nên solver có sinh ra thế cờ thay thế.

**Đối chứng dương đạt.** `next_chains` của thế cờ được thực thi khớp đúng số lượt loại thật của ngày `d+1` ở 17/18 ngày. Ngày còn lại (r2, d5→d6) lệch 1.

Độ chênh `max − min` của `next_chains` giữa các thế cờ (ngày 1–6):

| Lượt | d1 | d2 | d3 | d4 | d5 | d6 |
|---|---|---|---|---|---|---|
| r1 | 0 | 1 | 0 | 0 | 2 | 1 |
| r2 | 1 | 0 | 0 | 1 | 1 | 0 |
| r3 | 0 | 1 | 0 | 0 | 0 | 1 |

- Chênh trung bình `0,5`, thấp hơn ngưỡng 2.
- Thế cờ được thực thi tốt nhất hoặc hoà ở 15/18 ngày. Ở 3 ngày còn lại (r2: d1, d4, d5) nó kém thế cờ tốt nhất đúng 1 lượt. Ngày có chênh 2 (r1 d5) là ngày thế cờ được thực thi *tốt hơn* các thế cờ thay thế.
- Lợi tối đa nếu chọn thế cờ hoàn hảo: khoảng +1 lượt mỗi trận, ngang dải nhiễu.

**Quyết định:** trong phạm vi các kế hoạch cùng số lượt loại, thế cờ cuối ngày không phải đòn bẩy. Không đưa số hạng ngày mai vào vòng tìm kiếm chính.

**Manh mối mới:** số lượt loại theo ngày là `22, 21, 21–22, 20–21, 20, 19–20, 23–24`. Ngày 7 không có ngày mai mà vẫn được 23–24 lượt dù `jam` không thấp hơn. Cần kiểm: ở ngày 1–6, solver có đang hy sinh lượt loại hôm nay cho các ràng buộc cuối ngày (dự trữ xăng, vị trí kết thúc) không?
