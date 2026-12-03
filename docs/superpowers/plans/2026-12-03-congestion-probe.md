# HEXUDON — Thăm dò thiệt hại do tắc đường

> **For agentic workers:** Một task, dừng sau Step 5. Phần đo (Step 6) chạy trên máy benchmark. Steps dùng checkbox (`- [ ]`).

**Câu hỏi:** ở mỗi ngày `d` = 2–7 của `final_m1`, tắc đường lấy mất bao nhiêu lượt loại, và bao nhiêu trong số đó do chính đội 0 gây ra?

**Bối cảnh:** probe "giải như ngày cuối" (`docs/superpowers/plans/2026-12-03-last-day-probe.md`, kết quả ở commit `100f533`) loại giả thuyết ràng buộc cuối ngày. Chênh của ngày 7 đến từ số bước (`daySteps=[64,72,80,80,72,64,96]`). So hai ngày cùng 64 bước: ngày 1 (`jam=0`) đạt 22 lượt, ngày 6 (`jam` 37–59) chỉ 19–20. Ngày 3–4 có 80 bước mà chỉ đạt 20–22/25.

**Cơ chế:** `TrafficTracker::compute_road_state` (`sim.rs:603`) cộng lượt đứng trên đường của mọi đội ở ngày `d−1` và `d−2`, chia cho số đội, rồi so với `busy`/`jammed`. Trạng thái đường của ngày `d` chỉ phụ thuộc lượt đứng của các ngày trước. Vì vậy có thể dựng lại đường của ngày `d` theo hai cách:
- **`free`:** mọi ô bằng 0, tức không tắc.
- **`noself`:** chỉ tính lượt đứng của đối thủ. Dùng một `TrafficTracker` riêng, chỉ ghi `rival_traces`, và vẫn chia cho `n_teams`.

Giải lại ngày `d` trên mỗi đường xá đó với cùng seed (`variant=0`). Day oracle đã cho thấy cùng seed và cùng trạng thái thì cho cùng kết quả, nên phần chênh so với lần giải thật là do đường xá.

**Phạm vi:** chỉ `rust_v2/src/arena.rs`. Mã chỉ chạy khi `HEXUDON_CONGESTION_PROBE=1`, không đổi kế hoạch được thực thi. Làm trong worktree `stageA/20261203`, nối tiếp sau `e2f9a6c`.

## Global Constraints

- Cờ chỉ được coi là bật khi giá trị bằng đúng `"1"`. Launcher đo chỉ đặt được giá trị `"1"`.
- Không thêm crate. Không sửa `rust_v2/bin/hexudon.exe`, `env.ps1` hay `launch-with-flags.ps1`.
- PowerShell 5.1: không dùng `2>&1` trên native command, không `&&`, `||`, toán tử ba ngôi hay `??`.
- Dùng đúng tên biến có trong mã thật. Nếu tên trong plan khác mã thì theo mã.

---

### Task 1: Giải lại mỗi ngày trên đường không tắc và trên đường chỉ có đối thủ

**Files:**
- Modify: `rust_v2/src/arena.rs`, trong `run_multi_team_arena_with_detail`:
  1. Cạnh `let mut tracker = TrafficTracker::new(...)` (khoảng `arena.rs:380`), thêm tracker chỉ ghi đối thủ cùng cờ của probe.
  2. Ngay sau khối `[last-day-probe]` (kết thúc khoảng `arena.rs:672`), tức trước `let mut day_road_stays_sum = 0i64;`, thêm khối `[congestion-probe]`.
  3. Trong vòng `for tr in &rival_traces` có `tracker.record_stays(d, &tr.stays, ...)` (khoảng `arena.rs:687`), ghi thêm vào tracker đối thủ khi probe bật.

**Interfaces:**
- Dòng stderr, chỉ khi `HEXUDON_CONGESTION_PROBE=1`, với mọi `d >= 2` (kể cả ngày cuối):
  ```
  [congestion-probe] day=<d> exec_chains=<i32> exec_udons=<i32> real_jam=<usize> real_cong=<usize> free_chains=<i32> free_udons=<i32> free_invalid=<bool> noself_chains=<i32> noself_udons=<i32> noself_invalid=<bool> noself_jam=<usize> noself_cong=<usize>
  ```

- [ ] **Step 1: Tracker chỉ ghi đối thủ**

Ngay sau dòng tạo `tracker`:

```rust
    let congestion_probe = std::env::var_os("HEXUDON_CONGESTION_PROBE").as_deref()
        == Some(std::ffi::OsStr::new("1"));
    // Rival-only traffic, so the probe can rebuild a day's roads without team 0.
    let mut rival_tracker = TrafficTracker::new(eff_cfg.busy, eff_cfg.jammed);
```

Trong vòng ghi lượt đứng của đối thủ, ngay sau `tracker.record_stays(d, &tr.stays, &eff_cfg.is_road);`:

```rust
            if congestion_probe {
                rival_tracker.record_stays(d, &tr.stays, &eff_cfg.is_road);
            }
```

- [ ] **Step 2: Thêm khối `[congestion-probe]`**

Ngay sau khối `[last-day-probe]`:

```rust
        if congestion_probe && d >= 2 {
            // Same seed and start state as the executed solve; only the roads change.
            let count = |rs: &[i32], v: i32| rs.iter().filter(|&&s| s == v).count();
            let solve_on = |rs: &[i32]| {
                let g = Box::new(GridInfo::new(
                    eff_cfg.width,
                    eff_cfg.height,
                    &eff_cfg.terrain,
                    rs,
                ));
                solve_team0_day(
                    &eff_cfg,
                    &g,
                    rs,
                    prev_stays_opt,
                    &t0_roles,
                    &t0_state,
                    d,
                    budget_sec,
                    eff_threads,
                    0,
                    prev_spot_tours.as_deref(),
                )
            };
            let free_road = vec![0i32; eff_cfg.num_cells];
            let (f_trace, _, _, f_invalid, _) = solve_on(&free_road);
            let noself_road =
                rival_tracker.compute_road_state(d, eff_cfg.num_cells, &eff_cfg.is_road, n_teams);
            let (s_trace, _, _, s_invalid, _) = solve_on(&noself_road);
            eprintln!(
                "[congestion-probe] day={} exec_chains={} exec_udons={} real_jam={} real_cong={} free_chains={} free_udons={} free_invalid={} noself_chains={} noself_udons={} noself_invalid={} noself_jam={} noself_cong={}",
                d,
                t0_trace.daily_chains,
                t0_trace.udons,
                count(&road_state, 2),
                count(&road_state, 1),
                f_trace.daily_chains,
                f_trace.udons,
                f_invalid,
                s_trace.daily_chains,
                s_trace.udons,
                s_invalid,
                count(&noself_road, 2),
                count(&noself_road, 1),
            );
        }
```

`GridInfo::new` nhận `&[i32]` hay `&Vec<i32>` thì theo mã thật. Nếu closure gặp lỗi mượn (borrow), chuyển nó thành vòng `for rs in [&free_road, &noself_road]` cũng được, miễn định dạng log giữ nguyên.

- [ ] **Step 3: Kiểm biên dịch và full suite**

```powershell
. .bench/20261203-stageA/env.ps1
Test-Hex -LogName 'congestion-full'
```

Kỳ vọng: `0 failed`, cùng số test với commit `e2f9a6c` (148). Không thêm test: khối mã chỉ chạy sau cờ và chỉ in log.

- [ ] **Step 4: Build**

```powershell
Build-HexCandidate 'congestion'
```

Không chạy benchmark. Chỉ xác nhận build thành công và in hash.

- [ ] **Step 5: Commit**

```powershell
Set-Location -LiteralPath $Worktree
git add rust_v2/src/arena.rs
git commit -m "chore(arena): probe chains lost to congestion and to own congestion"
```

- [ ] **Step 6: Đo (máy benchmark)**

Ba lượt `final_m1` (`--budget 2.0 --teams 10 --threads 16 --verbose-days`), bật **riêng** `HEXUDON_CONGESTION_PROBE`. Mỗi lượt khoảng 1,5 phút.

**Đối chứng:** `real_jam` và `real_cong` phải khớp `jam`/`cong` của dòng `[final_m1 d=<d>/7]`, và `exec_*` khớp `chains`/`udons` của dòng đó. `noself_jam` phải nhỏ hơn hoặc bằng `real_jam`.

**Đọc kết quả:** với mỗi ngày tính
- `cost_total = free_chains − exec_chains`: tổng thiệt do tắc.
- `cost_self = noself_chains − exec_chains`: phần thiệt do chính đội 0 gây ra.

Quy tắc đọc:
- **`cost_total` trung bình < 1:** tắc đường không phải nút thắt. Phần thiếu ở ngày 3–6 do hình học bản đồ và tài nguyên (xăng, quán). Hướng tiếp: phân rã 25 lượt loại bỏ lỡ theo vai xe.
- **`cost_total` ≥ 2 và `cost_self` chiếm từ một nửa trở lên:** đội đang tự làm tắc đường của mình qua các ngày. Hướng tiếp: trong hàm mục tiêu, phạt lượt đứng trên đường theo ảnh hưởng thật của nó tới `road_state` của 2 ngày sau, thay cho trọng số kinh nghiệm hiện tại (`hyper_road_save`, `prefer_plains_over_busy_rd`).
- **`cost_total` ≥ 2 nhưng `cost_self` ≈ 0:** tắc do đối thủ. Hướng tiếp: đo xem solver định tuyến né đường tắc tốt tới đâu, bằng cách so `free` với `real` trên cùng tuyến.

Đối chiếu thêm `real_jam` với `noself_jam` để biết bao nhiêu ô tắc chuyển trạng thái chỉ vì đội 0.

## Kết quả Step 6 (03/12/2026)

Binary `congestion.exe` (`F9BB16DD…`, commit `2bd7749`). Ba lượt `final_m1`: `150`, `149`, `150`. Đối chứng đạt: `real_jam`/`real_cong` và `exec_*` khớp dòng `[final_m1 d=<d>/7]`, `noself_jam ≤ real_jam` ở mọi ngày, không có lần giải nào invalid.

`cost_total / cost_self` theo ngày (`free − exec` / `noself − exec`):

| Lượt | d2 | d3 | d4 | d5 | d6 | d7 | Σ |
|---|---|---|---|---|---|---|---|
| r1 | 3/1 | 4/2 | 4/0 | 4/1 | 4/0 | 1/0 | 20/4 |
| r2 | 4/2 | 3/1 | 5/1 | 4/0 | 3/0 | 1/0 | 20/4 |
| r3 | 4/2 | 3/0 | 4/0 | 4/1 | 3/0 | 1/0 | 19/3 |

- `cost_total` trung bình `3,3` lượt mỗi ngày, khoảng 20 lượt mỗi trận. Đường không tắc cho 23–25/25 ở mọi ngày. Tắc đường là nút thắt chính của ngày 2–6.
- `cost_self` trung bình `0,6` lượt mỗi ngày, khoảng 3–4 lượt mỗi trận (khoảng 19% tổng). Phần này dồn vào ngày 2–3. Riêng ngày 2, lượt đứng ngày 1 của đội 0 đẩy `jam` từ 1 lên 9 và `cong` từ 45 lên 68.
- Phần còn lại, khoảng 16 lượt mỗi trận, do đối thủ gây ra. `free` là trường hợp không đạt được trong thực tế, nên con số này chỉ là cận trên.

**Đối chiếu với hàm mục tiêu:** trong SA (`solver.rs:5556-5606`), một ô bị đẩy sang `jam` bị phạt 8k–420k, trong khi một lượt loại trong ngày được 16M. Như vậy một ô tắc chỉ được tính bằng ≤2,6% một lượt loại. Ngưỡng tắc cũng chỉ tính từ lượt đứng của riêng đội 0 (`flow_base = prev_c / players`), bỏ qua lưu lượng nền của 9 đối thủ. Với `players=10` và `jammed=2`, đội 0 cần tự đứng 20 lượt trên một ô mới làm ô đó chuyển sang `jam`, nên phạt `newly_jammed` hầu như không bao giờ kích hoạt. Đo được thì ngày 2 mất 1–2 lượt loại vì 8 ô `jam` cùng 23 ô `cong` do đội 0 gây ra.

**Quyết định:** tắc đường do chính đội 0 gây ra là đòn bẩy có thật, khoảng 3–4 lượt mỗi trận, tức gần một nửa khoảng cách 149 → 156 tới Akashi. Mô hình phạt hiện tại vừa quá nhẹ, vừa không thấy lưu lượng nền của đối thủ.
