# HEXUDON — Chọn vai bằng solver thật trong arena

> **For agentic workers:** Một task, chỉ sửa mã (Step 1–3). Test, build, commit và đo do máy benchmark làm.

**Câu hỏi:** nếu thay bước xếp hạng bằng rollout bằng các trận thử chạy solver thật ngân sách ngắn, trên tập ứng viên "mọi vị trí 1 tanker + vector bộ chia vai chọn", thì tổng điểm 15 bản đồ có tăng không?

**Bối cảnh:** `docs/superpowers/plans/2026-12-03-role-oracle.md` (commit `cc56530`) và hai thí nghiệm ép vai ngày 04/12:
- Rollout của bộ chia vai không tương quan với điểm thật (Spearman `−0.11` trên `final_m1`).
- Bản đồ duy nhất bộ chia vai chọn 2 tanker là `final_m1` (`PTPPPTP`, 149). Vector 1 tanker tốt nhất ở đó cho 152–155.
- 14 bản đồ còn lại đều dùng 1 tanker, nhưng vị trí tanker không tối ưu ở khoảng một nửa số bản đồ. So với mặc định: `r1_m5` +3, `semi_m3` +4, `semi_m4` +3, `semi_m1` +2, `r1_m2` +1, `rehearsal` +1. Các bản đồ khác ±0.
- Tổng dư địa nếu chọn đúng vị trí tanker: khoảng `+18` lượt loại trên 15 bản đồ.
- Ở ngân sách 0,1–0,3 s, `final_m1` dao động ±6 lượt. Các bản đồ nhỏ thì gần như tất định ở 2,0 s. Vì vậy ngân sách trận thử phải được đo, không tự giả định.

**Phạm vi:** chỉ `rust_v2/src/arena.rs`. Chỉ chạy khi `HEXUDON_ROLE_SEARCH=1`. Mặc định giữ nguyên từng bit. Đường thi thật (`http_client.rs`) chưa đổi. Nếu kết quả tốt, việc chuyển sang đường thi thật sẽ làm trong plan sau. Làm trong worktree `stageA/20261203`, nối tiếp sau `0ead187`.

## Global Constraints

- Cờ chỉ bật khi giá trị bằng đúng `"1"`.
- Không thêm crate. Không sửa `rust_v2/bin/hexudon.exe`, `env.ps1` hay `launch-with-flags.ps1`.
- Dùng đúng tên biến có trong mã thật. Nếu tên trong plan khác mã thì theo mã.
- **Không chạy `cargo build`, `cargo test` hay benchmark.** Chỉ sửa mã. Có thể chạy `cargo check` nếu sandbox cho phép. Nếu bị chặn thì bỏ qua.

---

### Task 1: Tách thân arena và thêm bước tìm vai

**Files:**
- Modify: `rust_v2/src/arena.rs`

**Interfaces:**
- Produces:
  ```rust
  /// Arena body with the team-0 roles supplied by the caller (None = allocator
  /// + HEXUDON_ROLES_* override, the current behaviour).
  fn run_arena_with_roles(
      suite: &str, map_name: &str, cfg: &MatchConfig, num_teams: i32,
      budget_sec: f64, threads: usize, ref_top1: Option<(i32, i32)>,
      verbose_days: bool, forced_t0_roles: Option<Vec<i32>>,
  ) -> (MapBenchRow, ArenaMatchDetail)

  /// One role vector per tanker position with exactly one tanker, plus `base`, deduplicated.
  fn role_search_candidates(na: usize, base: &[i32]) -> Vec<Vec<i32>>
  ```
- Dòng stderr khi bật cờ, mỗi ứng viên một dòng, rồi một dòng chốt:
  ```
  [role-search] roles=<PT> unique=<i32> daily=<i32> udons=<i32> ms=<f64>
  [role-search] chosen=<PT> base=<PT>
  ```

- [ ] **Step 1: Tách thân hàm**

Đổi tên phần thân hiện tại của `run_multi_team_arena_with_detail` (`arena.rs:381`) thành `run_arena_with_roles`, thêm tham số cuối `forced_t0_roles: Option<Vec<i32>>`. Bên trong, ngay sau dòng
`let t0_roles = forced_roles_from_env(na).unwrap_or(t0_roles);`
thêm:

```rust
    let t0_roles = forced_t0_roles.unwrap_or(t0_roles);
```

Bộ chia vai vẫn chạy như cũ, để log `[roles]` và `rival_roles` không đổi.

- [ ] **Step 2: Hàm bọc có bước tìm vai**

`run_multi_team_arena_with_detail` giữ nguyên chữ ký và trở thành hàm bọc:

```rust
/// Budget of each role-search trial match, per day.
const ROLE_SEARCH_BUDGET_SEC: f64 = 0.5;

pub(crate) fn run_multi_team_arena_with_detail(
    suite: &str, map_name: &str, cfg: &MatchConfig, num_teams: i32,
    budget_sec: f64, threads: usize, ref_top1: Option<(i32, i32)>, verbose_days: bool,
) -> (MapBenchRow, ArenaMatchDetail) {
    let search_on = std::env::var_os("HEXUDON_ROLE_SEARCH").as_deref()
        == Some(std::ffi::OsStr::new("1"));
    if !search_on || cfg.num_agents <= 1 || forced_roles_from_env(cfg.num_agents).is_some() {
        return run_arena_with_roles(
            suite, map_name, cfg, num_teams, budget_sec, threads, ref_top1, verbose_days, None,
        );
    }
    // The allocator's own pick is always a candidate, so search can only add options.
    let mut search_cfg = cfg.clone();
    search_cfg.players = num_teams.max(1);
    let base = crate::roles::allocate_fleet_roles_offline(&search_cfg);
    let code = |r: &[i32]| r.iter().map(|&x| if x == 0 { 'P' } else { 'T' }).collect::<String>();
    let trial_budget = budget_sec.min(ROLE_SEARCH_BUDGET_SEC);
    let mut best: Option<((i32, i32, i32), Vec<i32>)> = None;
    for cand in role_search_candidates(cfg.num_agents, &base) {
        let t = Instant::now();
        let (row, _) = run_arena_with_roles(
            suite, map_name, cfg, num_teams, trial_budget, threads, None, false, Some(cand.clone()),
        );
        let key = (row.unique_chains, row.daily_sum, row.udons);
        eprintln!(
            "[role-search] roles={} unique={} daily={} udons={} ms={:.0}",
            code(&cand), key.0, key.1, key.2, t.elapsed().as_secs_f64() * 1000.0
        );
        if best.as_ref().map_or(true, |(bk, _)| key > *bk) {
            best = Some((key, cand));
        }
    }
    let chosen = best.map(|(_, r)| r).unwrap_or(base.clone());
    eprintln!("[role-search] chosen={} base={}", code(&chosen), code(&base));
    run_arena_with_roles(
        suite, map_name, cfg, num_teams, budget_sec, threads, ref_top1, verbose_days, Some(chosen),
    )
}

/// One role vector per tanker position with exactly one tanker, plus `base`, deduplicated.
fn role_search_candidates(na: usize, base: &[i32]) -> Vec<Vec<i32>> {
    let mut out = vec![base.to_vec()];
    for i in 0..na {
        let mut v = vec![0; na];
        v[i] = 1;
        if !out.contains(&v) {
            out.push(v);
        }
    }
    out
}
```

`elapsed_sec` của `MapBenchRow` sẽ chỉ tính trận cuối. Đó là điểm cần biết khi đọc thời gian, không phải lỗi. Thời gian tổng do `hexudon-check timed` đo.

Kiểm tra `MatchConfig` có trường `players` và `num_agents` như ở `arena.rs:394-397`. Nếu tên khác thì theo mã.

- [ ] **Step 3: Test cho bộ sinh ứng viên**

Trong `mod tests` của `arena.rs`:

```rust
    #[test]
    fn role_search_candidates_cover_single_tanker_positions_and_base() {
        let c = role_search_candidates(4, &[0, 1, 0, 1]);
        assert_eq!(c[0], vec![0, 1, 0, 1]);
        assert_eq!(c.len(), 5);
        let c = role_search_candidates(3, &[0, 0, 1]);
        assert_eq!(c.len(), 3);
        assert!(c.contains(&vec![1, 0, 0]));
    }
```

---

### Phần máy benchmark (không phải việc của Codex)

1. Full suite kỳ vọng 151 test (150 + 1). Build `rolesearch`, rồi commit `feat(arena): pick team-0 roles by short solver trial matches`.
2. Đo 15 bản đồ thi, 2 lượt mỗi bản đồ, bật `HEXUDON_ROLE_SEARCH`. So với mặc định (3 lượt mặc định đã có từ thí nghiệm `td-*`, và `final_m1` 148–150).
3. Đọc `[role-search] chosen=` cho mỗi bản đồ, rồi đối chiếu với vector tốt nhất trong bảng ép vai ngày 04/12.

**Tiêu chí:** tổng trung vị 15 bản đồ tăng ít nhất `+8`, và không bản đồ nào giảm quá 1. Nếu chọn sai trên `final_m1` vì nhiễu, thử ngân sách trận thử 1,0 s trước khi bỏ hướng này.

## Kết quả (04/12/2026)

Commit `9f04098` (Codex sửa mã qua `codex exec`, máy benchmark chạy test và commit). Full suite 151 test, 0 lỗi. `rolesearch.exe` có hash `4AAC1FD5…`. Mỗi bản đồ 2 lượt với `HEXUDON_ROLE_SEARCH=1`.

| Bản đồ | Mặc định (trung vị) | Role search (r1, r2) | Vai chọn | Chênh TB |
|---|---|---|---|---|
| `r1_m1` | 41 | 41, 41 | `PPPT` (giữ) | 0 |
| `r1_m2` | 47 | 48, 48 | `PPTP`/`PPPT` | +1 |
| `r1_m3` | 43 | 43, 43 | `TPPP` (giữ) | 0 |
| `r1_m4` | 42 | 42, 42 | `TPPP` | 0 |
| `r1_m5` | 40 | 40, 40 | `PPTP` | 0 |
| `r1_m6` | 43 | 43, 43 | giữ | 0 |
| `semi_m1` | 95 | 92, 99 | `PPTPP` | +0,5 |
| `semi_m2` | 99 | 99, 100 | `TPPPP` | +0,5 |
| `semi_m3` | 89 | 93, 94 | `PPTPP` | +4,5 |
| `semi_m4` | 89 | 89, 92 | `PPPPT`/`PPTPP` | +1,5 |
| `repechage_m1–m3` | 55 / 50 / 53 | không đổi | giữ | 0 |
| `rehearsal` | 48 | 48, 49 | `PPTP`/`PTPP` | +0,5 |
| `final_m1` | 149 | **155, 155** | `PPPPPTP` | **+6** |

- Tổng chênh trung bình khoảng **+14,5 lượt loại trên 15 bản đồ**, đạt tiêu chí `+8`. Không bản đồ nào giảm về trung bình. Có một lượt đơn lẻ giảm (`semi_m1` r1 được 92).
- `final_m1` đạt 155 ở cả hai lượt, so với Akashi 156.
- Trận thử chưa tối ưu ở mọi nơi. Ví dụ `r1_m5`: trận thử 0,5 s chấm `PPTP` 44, nhưng trận thật 2,0 s chỉ cho 40, trong khi `PPPT` cho 43 ở thí nghiệm ép vai.

**Chi phí, đây là chặn lớn:** mỗi trận thử tốn khoảng 11 s trên `final_m1` và 2,7–4,6 s trên bản đồ nhỏ. Tổng cộng 8 trận thử trên `final_m1` tốn khoảng 90 s. Trong khi đó đường thi thật (`http_client.rs:1240-1266`) chỉ có cửa sổ chọn vai ≤ 5 s và ngân sách chia vai ≤ 1,65 s. Vì vậy cách này **chưa dùng được khi thi thật**. Hiện nó là bằng chứng về dư địa, đồng thời là thước đo để chấm các bộ chấm vai nhanh.

**Hướng tiếp (cần người dùng chọn):**
1. Làm bộ chấm vai nhanh chạy trong ~1,5 s, ví dụ rollout dùng `solve_day_matheuristic` ngân sách rất nhỏ, mỗi ứng viên chạy song song. Đánh giá bằng tương quan thứ hạng với điểm trận thử 0,5 s đã log ở đây (`rs-*.json.stderr.log`), trên cả 15 bản đồ.
2. Trước đó, đo xem vì sao trận thử 0,1 s vẫn tốn khoảng 9 s, tức chi phí cố định nằm ở đâu. Đây là điều kiện để mọi bộ chấm dựa trên solver chạy kịp.

## Kết quả đo chi phí cố định (2026-12-04)

Commit worktree `7835ba8` (cờ `HEXUDON_ARENA_TIMING`, bỏ gọi `allocate_fleet_roles_offline` khi vai đội 0 đã bị ép). Binary `arenatiming.exe` `866C497F…` (chỉ đo) và `skipalloc.exe` `34ADC6A7…`.

**Chi phí cố định là bộ chia vai offline, không phải solver.** Trước khi sửa, mỗi trận thử trên `final_m1` tốn 11,6–14,1 s:

| Phần | Thời gian |
|---|---|
| `allocate_fleet_roles_offline` (kết quả bị bỏ vì vai đã ép) | 8,2–10,7 s |
| Giải đội 0, 7 ngày × ~0,49 s | ~3,4 s |
| Mô phỏng 9 đội đối thủ | ~10 ms/ngày |
| `allocate_fleet_roles` cho đối thủ | 2 ms |

Sau khi sửa, mỗi trận thử còn **3,3–3,5 s**, và trận cuối nhanh hơn khoảng 10 s (23,5 s xuống 12,8 s). Cả bước tìm vai còn khoảng 8,7 s (một lần chia vai offline cho `base`) cộng 8 × 3,4 s, tổng khoảng 36 s, trước là khoảng 90 s.

**Phát hiện mới: trận thử nhiễu ngang với khác biệt giữa các vector.** Cùng một vector, điểm trận thử 0,5 s dao động mạnh giữa các lần:

| Vector | Các lần đo daily |
|---|---|
| `PPPPTPP` | 131, 157, 148, 145 |
| `PPPTPPP` | 143, 149, 154, 149 |
| `PPPPPTP` | 152, 148, 152, 155 |

Các ứng viên chỉ chênh nhau khoảng 145–155, nên một trận thử mỗi ứng viên gần như chọn ngẫu nhiên trong nhóm tốt. Trận thật với vai được chọn:

| Lượt | Vai chọn | Daily |
|---|---|---|
| `at` r1 | `PPPPTPP` | **140** |
| `sa` r1 | `PPPTPPP` | 146 |
| `sa` r2 | `PPPPPTP` | 152 |

Mặc định được 149. Như vậy mức 155, 155 đo đêm qua có phần may mắn. Role search loại được vector rất kém (ví dụ 0 hoặc 3 tanker), nhưng không chọn đáng tin trong nhóm 1 tanker.

**Hệ quả cho đường thi thật:** ngay cả ở 0,1 s/ngày, một trận thử tốn khoảng 0,7 s, và cần nhiều trận mỗi ứng viên mới vượt được nhiễu. Ngân sách chia vai online ≤ 1,65 s không đủ. Chọn vai bằng trận thử không phải hướng dùng được khi thi.

**Hướng tiếp đề xuất:** sửa lỗi có hệ thống của bộ chia vai thay vì thay nó bằng trận thử. Lỗi rõ nhất là dùng 2 tanker trên `final_m1` (1 tanker tốt hơn khoảng 4–6 lượt theo role oracle). Việc cần làm là tìm vì sao rollout của bộ chia vai đánh giá cao tanker thứ hai. Kiểm bằng nhiều lượt mỗi cấu hình (≥ 3) vì nhiễu trận thật khoảng ±5.

## Kết quả sửa luật hòa của bộ chia vai (2026-12-04)

Commit worktree `4e48768`: `role_rank_key` đổi thành `(unique, daily, -tankers, udons, -idx)`, tức khi daily hòa thì chọn ít tanker trước. Luật này áp dụng cho cả 3 chỗ gọi (772, 1219, 1679), gồm cả đường online. Binary `tiebreak.exe` `3DAE443A…`. Không bật cờ, 15 bản đồ ×3, so với `td-*-default`.

- **Chỉ `final_m1` đổi vai**, từ `PTPPPTP` sang `PPPTPPP`. 14 bản đồ còn lại giữ đúng vector cũ, điểm nằm trong nhiễu.
- **`final_m1` được 149, 148, 146 (TB 147,7), không hơn mặc định 149.** Kết quả này lẽ ra đoán trước được: role oracle đã đo `PPPTPPP` ≈ 145. Rollout chấm nó 161, cao nhất, nên luật hòa mới chọn đúng một vector 1 tanker kém.
- Kết luận: luật hòa không phải đòn bẩy. Lỗi thật nằm ở **rollout xếp sai vị trí tanker**: `PPPPPTP` thực tế 151–154 nhưng bị chấm thấp nhất (152), còn `PPPTPPP`/`PTPPPPP` thực tế 145–147 lại được chấm 161. Luật hòa giữ lại trên nhánh vì không làm hại, nhưng không ghi nhận là cải thiện.

**Hướng tiếp:** tìm vì sao rollout (`roles.rs:1309`, có MC crowd với `players >= 6`) đánh giá sai vị trí tanker. Giả thuyết đầu tiên: rollout giả lập đường đông bằng `p50_stays` trung bình, nên không thấy tắc đường thật quanh từng vị trí tanker. Kiểm tra: so `[role-cand]` của rollout với điểm thật trên các vector đã có ở role oracle, khi bật hoặc tắt `blend_large_crowd`.

## Kết quả rollout tắt trộn đường đông (2026-12-04)

Commit worktree `aa79210`, binary `rolloutprobe.exe` `2256C0CD…`. Thêm ba cờ đo: `HEXUDON_ROLE_ALL_SINGLE` (đưa đủ mọi vị trí 1 tanker vào ứng viên), `HEXUDON_ROLE_NO_BLEND` (tắt trộn mật độ đối thủ từ MC crowd) và `HEXUDON_ROLE_NO_MC`.

**Trên `final_m1`:** rollout ra cùng kết quả ở mọi lượt. Tương quan thứ hạng giữa rollout và trận thật (role oracle) trên 7 vị trí tanker:
- Rollout mặc định (có trộn): **−0,23**. PPTPPPP, PTPPPPP, PPPTPPP được chấm 161, PPPPTPP 159, trong khi trận thật 137–153.
- Tắt trộn: **+0,46**. Tắt MC hẳn cho cùng số. Khi tắt trộn, rollout chọn TPPPPPP, được 152, 148, 150 trong trận thật.

**15 bản đồ ×3, `nb` (NO_BLEND + ALL_SINGLE) so với `tb` (luật hòa, không cờ):**

| Bản đồ | tb | nb | Chênh TB |
|---|---|---|---|
| `r1_m1` | PPPT 41,41,41 | TPPP 38,38,38 | −3 |
| `r1_m2` | PPPT 46,46,48 | PPTP 48,48,48 | +1,3 |
| `r1_m3` | TPPP 43 ×3 | PPTP 43 ×3 | 0 |
| `r1_m4` | PPPT 42 ×3 | PPTP 41 ×3 | −1 |
| `r1_m5` | TPPP 40 ×3 | PTPP 42,44,43 | +3 |
| `r1_m6` | PPTP 43 ×3 | giữ | 0 |
| `semi_m1` | PPPPT 95,95,96 | PTPPP 92 ×3 | −3,3 |
| `semi_m2` | PTPPP 97,96,96 | PPPPT 98,94,94 | −1 |
| `semi_m3` | TPPPP 89 ×3 | PTPPP 91 ×3 | +2 |
| `semi_m4` | PPPTP 89,93,89 | TPPPP 89,89,90 | −1 |
| `repechage_m1` | PPTP 55,53,53 | PPPT 53 ×3 | −0,7 |
| `repechage_m2` | TPPP 50,50,49 | PPPT 49,49,47 | −1,3 |
| `repechage_m3` | PPTP 53 ×3 | giữ | 0 |
| `rehearsal` | PPPT 48,49,49 | giữ | 0 |
| `final_m1` | PPPTPPP 149,148,146 | TPPPPPP 152,148,150 | +2,3 |

Tổng khoảng **−2,7**. Tắt trộn đổi vai ở 12 trên 15 bản đồ, được 4 bản đồ và mất 7. Nó không phải bản sửa chung: trên các bản đồ khác, bước trộn có lúc đúng hơn.

**Kết luận cho nhánh chia vai:** chọn vị trí tanker giữa các vector 1 tanker đáng khoảng ±3 lượt mỗi bản đồ. Cả rollout có trộn lẫn không trộn đều không dự đoán ổn định được điều này. Trận thử thì quá nhiễu và quá chậm cho đường thi. Muốn dùng một luật kết hợp (ví dụ trung bình thứ hạng của hai mode) thì phải kiểm trên bản đồ ngoài 15 bản đồ này, vì chỉ có 15 điểm dữ liệu nên rất dễ khớp quá.

Đề xuất: dừng nhánh chia vai. Giữ luật hòa (`4e48768`) vì không gây hại. Không bật cờ nào trong số này trên đường thi.

## Phép đo ngân sách solver (2026-12-04)

`tiebreak.exe`, `final_m1`, không cờ, chỉ đổi `--budget` (giây mỗi ngày):

| Ngân sách | Daily | TB |
|---|---|---|
| 2 s | 149, 148, 146 | 147,7 |
| 8 s | 147, 144, 149 | 146,7 |
| 20 s | 148, 151 | 149,5 |

Tăng thời gian lên 10 lần không làm tăng điểm. Cùng với kết quả day oracle (13 seed cho cùng số lượt loại), có thể kết luận **solver không thiếu thời gian, mà bộ toán tử hoặc mô hình của nó có giới hạn.** Muốn đuổi kịp Tokyo/Akashi (156–159) phải tìm ra cấu trúc lời giải mà solver hiện tại không thể sinh ra, không phải tìm kiếm thêm.

**Bước tiếp:** đo xem mỗi ngày các xe tuần tra dùng 64–96 bước vào việc gì: di chuyển, đứng chờ, nằm trong đường đông hay tắc, thu quán. Mục đích là xác định chỗ lãng phí trước khi viết toán tử mới.

## Phạt xăng ×4/×10 (2026-12-04)

Commit worktree `1cc9a8d`, binary `fuelpen.exe` `BA952135…`. Cờ `HEXUDON_FUEL_PEN_X4` và `HEXUDON_FUEL_PEN_X10` nhân các phạt `crit_fuel_cnt`, `zero_fuel` và `stranded_dead` ở cả hai chỗ tính mục tiêu (`polish.rs:329`, `solver.rs:5670`).

Phép đo bước đi (`HEXUDON_STEP_PROBE`, commit `5f46707`) trên `final_m1` mặc định cho thấy xe tuần tra cạn xăng rồi đứng gần như yên nhiều ngày. Ví dụ xe 4 ở ngày 4–7 chỉ đi 3, 3, 3, 0 bước với xăng 10, 6, 2, 2. Tổng bước đi của xe tuần tra giảm từ 238 (ngày 1) xuống 109 (ngày 5). Tanker ngày nào cũng còn đầy xăng.

| Cấu hình | Vai | Daily | TB |
|---|---|---|---|
| ×1 ép vai | PPPPPTP | 148, 152, 151 | 150,3 |
| ×4 | PPPPPTP (tự đổi vai) | 151, 154, 154 | 153 |
| ×10 | PPTPPPP (tự đổi vai) | 157, 147, 151 | 151,7 |

- Phạt xăng làm đổi vai, giống phạt tắc đường ×4 trước đây. So cùng vai thì ×4 hơn khoảng +2,7, nhưng mới 3 lượt nên chưa chắc.
- Số ngày-xe đứng yên (dưới 10 bước) không giảm: 7–11, mặc định là 6. Tăng phạt không làm tanker đi cứu xe.

Hướng tiếp: so sánh có hệ thống với solver Akashi (repo công khai `Kyopronitac/procon37-public`). Akashi có chấm xăng cuối ngày theo khoảng cách tới tanker (`terminal_value`), toán tử cứu xe cạn xăng, và lệnh chờ tanker. Theo test của người dùng, Akashi thắng ở map lớn còn HEXUDON thắng ở map trung bình.

## Chấm xăng cuối ngày kiểu Akashi (2026-12-04)

Commit worktree `9e361c6`, binary `akterm.exe` `1FA7CCA1…`. Cờ `HEXUDON_AKASHI_TERMINAL` (thêm `_X3` để nhân trọng số thiếu xăng lên 3), lấy ý tưởng từ `terminal_value` trong `planner.rs` của Akashi (`Kyopronitac/procon37-public`). Mỗi xe tuần tra bị phạt theo phần xăng còn thiếu để tới vị trí cuối ngày của tanker, và bị phạt nặng nếu không đủ xăng tới quán khác. Bảng khoảng cách xăng tính một lần cho mỗi bản đồ, mất 47 ms trên 32×32.

`final_m1`, so cùng vai:

| Cấu hình | Vai | Daily | TB |
|---|---|---|---|
| ×1 mặc định | PPTPPPP | 151, 151, 150, 150 | 150,5 |
| Akashi ×3 | PPTPPPP | 156, 157, 153 | 155,3 |
| ×1 mặc định | PPPPPTP | 148, 152, 151 | 150,3 |
| Akashi ×3 | PPPPPTP | 143, 151, 147 | 147 |
| Akashi ×1 | tự chọn / PPPPPTP | 142 ×3 / 143 TB | kém |

**15 bản đồ ×3, Akashi ×3 để tự chọn vai (`ax3`), so với `tb`:**

| Nhóm | Bản đồ (chênh TB) | Tổng |
|---|---|---|
| Lớn 24×24, 32×32 | `semi_m1` +3, `semi_m2` +1,7, `semi_m3` +0,3, `semi_m4` +2, `final_m1` +5 (152,7) | **+12, không bản nào giảm** |
| Nhỏ 16×16 | `r1_m1` 0, `r1_m2` +0,3, `r1_m3` −3, `r1_m4` +1, `r1_m5` +3, `r1_m6` −0,7, `repechage_m1` −2,7, `repechage_m2` −3,7, `repechage_m3` −0,3, `rehearsal` 0 | −5,1 |

Khớp với nhận xét của người dùng: Akashi mạnh ở map lớn, HEXUDON mạnh ở map vừa và nhỏ. Đề xuất bật Akashi ×3 chỉ khi bản đồ rộng từ 24 ô trở lên. Ngưỡng này chọn sau khi đã xem dữ liệu, nên phải kiểm lại trên bản đồ khác (bộ VN, Q-fixtures) trước khi đưa vào bản thi.

## Cứu xe cạn xăng trước (rescue-first, 2026-12-04)

Commit worktree `6456f34`, binary `rescue.exe` `1E53B6B3…`. Cờ `HEXUDON_RESCUE_FIRST_REBUILD`, lấy ý tưởng từ cơ chế xây lại tuyến quanh xe cạn xăng (low-fuel rebuild) trong `planner.rs:1231–1264` của Akashi. Mỗi ngày tốn thêm khoảng 13 ms. Hạt giống cứu xe được chọn làm lời giải ở 0–3 ngày mỗi trận, tức là hiếm.

5 map lớn ×3, mỗi map chia 4 cấu hình:

| Map | tb (mặc định) | ax3 (Akashi ×3) | rs (cứu xe) | rsax3 (cả hai) |
|---|---|---|---|---|
| `final_m1` | 147,7 | 152,7 | 151,3 (vai đổi giữa các lượt) | **155,0** (154, 156, 155) |
| `semi_m1` | 95,3 | 98,3 | 95,3 | 96,7 |
| `semi_m2` | 96,3 | 98,0 | 99,0 | 97,7 |
| `semi_m3` | 89,0 | 89,3 | 92,0 (do vai) | 88,3 |
| `semi_m4` | 90,3 | 92,3 | 91,7 | 92,7 |
| Tổng so với tb | — | **+12,0** | +10,7 | +11,8 |

Kết luận:
- Lợi ích ổn định đến từ Akashi ×3.
- Cứu xe cộng thêm vào Akashi ×3 không có lợi đo được ở tổng 5 map. Riêng `final_m1` được 155 với độ lệch rất nhỏ.
- Khi chạy riêng, cờ cứu xe chủ yếu tác động qua việc làm đổi vai, vì bộ chia vai cũng dùng solver.

Giữ cờ này, mặc định tắt.

## Bật Akashi ×3 mặc định cho map ≥ 24 (2026-12-04)

Commit worktree `0c39d02`, binary `autoterm.exe` `B6C0577C…`. Bật mặc định khi chiều rộng hoặc chiều cao ≥ 24. Cờ tắt khẩn cấp: `HEXUDON_AKASHI_TERMINAL_OFF`.

15 map ×3, không bật cờ nào (`auto`), so với `tb`:

| Map | tb | auto | Chênh |
|---|---|---|---|
| `semi_m1` | 95,3 | 97,7 | +2,3 |
| `semi_m2` | 96,3 | 96,7 | +0,3 |
| `semi_m3` | 89,0 | 88,7 | −0,3 |
| `semi_m4` | 90,3 | 92,7 | +2,3 |
| `final_m1` | 147,7 | **154,3** (153, 153, 157) | +6,7 |
| 10 map 16×16 | — | không đổi trong nhiễu | +0,7 |

Map lớn tổng **+11,3**. Map nhỏ giữ nguyên.

Phép kiểm trên `sample_24` và `sample_32` (bản đồ chưa dùng để chọn ngưỡng) không cho thông tin: cả hai đạt trần 90/90 và 120/120 dù bật hay tắt.

So với tham chiếu trên `final_m1`: HEXUDON 154,3, Akashi 156, Tokyo 159.

## Danh mục trọng số xăng theo luồng (2026-12-04)

Commit worktree `d1d604c`, binary `portfolio.exe` `43F900FF…`, cờ `HEXUDON_AKASHI_PORTFOLIO`. Mỗi đảo SA (luồng tìm kiếm song song) dùng một trọng số thiếu xăng trong [160k … 1,44M]; mọi phép so sánh giữa các đảo và lựa chọn cuối cùng đều dùng chung mức 480k.

- Đối chứng tắt cờ trên `final_m1`: 154, 157, 152 (TB 154,3), khớp bản `auto`. Như vậy thay đổi không làm hỏng hành vi mặc định.
- Bật cờ, so với `auto`: `final_m1` 153,7 (−0,6), `semi_m1` 98 (+0,3), `semi_m2` 98,3 (+1,6), `semi_m3` 91,7 (+3, đổi vai), `semi_m4` 90,7 (−2, đổi vai). Tổng khoảng +2,3, nằm trong nhiễu. Giữ cờ này mặc định tắt.
- Đối chiếu với đội tốt nhất trong thi thật (`ref#1`): HEXUDON đã vượt ở `semi_m1` (97), `semi_m2` (94), `semi_m3` (84). Còn thua ở `semi_m4` (94) và `final_m1` (159).

## Chọn lời giải theo kết quả ngày mai (2026-12-04)

Commit worktree `45039d3`, binary `ndselect.exe` `D1AFFDE4…`, cờ `HEXUDON_NEXT_DAY_SELECT`, lấy ý tưởng từ `plan_with_rollout` của Akashi.
- Chỉ chạy trên map lớn. Dành 30% thời gian của ngày để giải thử ngày mai cho lời giải tốt nhất và tối đa 2 lời giải thay thế có trạng thái xăng khác nhau.
- Chỉ đổi sang lời giải thay thế khi ngày mai được thêm ít nhất 2 lượt loại.

Đối chứng tắt cờ trên `final_m1`: 157, 153, khớp bản `auto`.

| Map | auto | nd | Chênh | Số lần đổi lời giải |
|---|---|---|---|---|
| `final_m1` | 154,3 | 154,7 (156, 156, 152) | +0,4 | 0 |
| `semi_m1` | 97,7 | 95,0 | −2,7 | 1 mỗi trận (ngày 1) |
| `semi_m2` | 96,7 | 98,0 | +1,3 | 0 |
| `semi_m3` | 88,7 | 95,3 (cùng vai PPTPP) | **+6,6** | 1 mỗi trận (ngày 1) |
| `semi_m4` | 92,7 | 92,0 | −0,7 | 1 mỗi trận |

- Tổng +4,9, nhưng phần lớn đến từ `semi_m3`.
- Hầu như chỉ đổi lời giải ở ngày 1. Có lần đổi được lợi (`semi_m3`), có lần bị hại (`semi_m1`).
- Trên `final_m1`, cơ chế này không bao giờ đổi lời giải, nên không giúp thu hẹp khoảng cách với Tokyo.
- Chưa đủ ổn định để bật mặc định. Giữ cờ.

## Lịch tanker tường minh (2026-12-04)

Commit worktree `4939976` và `d413bd7`, binary `tkwin.exe` `3F35EEBD…`, cờ `HEXUDON_TANKER_WINDOWS` (thêm `_BUDGET` để dành 25% thời gian của ngày). Lấy ý tưởng từ biểu diễn của Akashi: tanker có tối đa 4 điểm dừng kèm giờ xuất phát, xe tuần tra chờ tanker rồi đi tiếp.

- Bản đầu tiên chỉ tốn khoảng 6 ms/ngày và không bao giờ được chọn.
- Cho 25% thời gian: mỗi ngày sinh khoảng 26k–46k ứng viên, trên 90% hợp lệ, nhưng vẫn **không ngày nào được chọn**.
- Ứng viên tốt nhất có lịch tanker luôn kém lời giải đang dẫn. Daily chênh (itin/incumbent) theo từng ngày: 24/25, 23/23, 20/22, 20/21, 18/20, 17/19, 24/24.
- `final_m1` được 154, 153, không đổi. Bớt 25% thời gian của tìm kiếm chính cũng không hại gì, khớp với phép đo ngân sách trước đó.

Kết luận: cách giải mã tuyến xe tuần tra theo một lịch tanker cố định kém hơn về cấu trúc so với bộ giải mã hiện có của HEXUDON. Tìm thêm cũng không bù được. Dừng hướng này, giữ cờ mặc định tắt.

## Kết quả 迂回給油 (detour refuel, 04/12/2026)

Commit `171fe06` (worktree `stageA/20261203`), cờ `HEXUDON_DETOUR_REFUEL`, binary `detour.exe` (`3C8B02E5`). Ý tưởng theo kỹ thuật 「迂回給油」 của đội vô địch Procon 37, tự viết lại (không có source). Khi tiếp xăng giữa ngày, xe tuần tra không đứng chờ ở quán vừa ghé mà có thể đi ra một ô trên đường tanker đang tới (tối đa 24 ô), gặp sớm hơn rồi đi tiếp quán kế. Không khớp khi phát nước đi thì quay về gặp tại quán.

Log `[detour-refuel]` cho thấy cờ hoạt động thật: trên `final_m1`, khoảng 90% lần giải mã có yêu cầu tiếp xăng chọn ô gặp khác quán.

Lượt đầu (không ép vai) lẫn nhiễu vì bộ chia vai đổi vector trên cả 5 map. Đo lại với vai ép, 3 lượt mỗi ô, so với `autoterm`:

| Map | Vai | autoterm | detour | Chênh |
|---|---|---|---|---|
| `final_m1` | `PPTPPPP` | 154,3 | 153,3 (147, 156, 157) | −1,0 |
| `final_m1` | `PTPPPPP` | 150,0 | 147,0 | −3,0 |
| `semi_m1` | `PPPTP` | 97,7 | 98,3 | +0,6 |
| `semi_m2` | `TPPPP` | 96,7 | 100,3 | +3,6 |
| `semi_m3` | `PPTPP` | 88,7 | 87,0 | −1,7 |
| `semi_m3` | `TPPPP` | 93,3 | 92,7 | −0,6 |
| `semi_m4` | `PTPPP` | 92,7 | 90,3 | −2,4 |
| `semi_m4` | `PPPTP` | 95,7 | 97,3 | +1,6 |

Tổng chênh −2,9 trên 8 cặp, nằm trong nhiễu (±3–5 mỗi trận). **Kết luận: 迂回給油 dạng "gặp trên đường tanker" không thêm điểm đo được. Giữ cờ mặc định tắt.** Gặp sớm hơn vài bước không đổi được số lượt loại, vì giới hạn nằm ở chỗ khác.

**Phát hiện phụ:** vị trí tanker vẫn là đòn bẩy lớn nhất. Cùng `autoterm`, `semi_m3` `TPPPP` 93,3 so với vai mặc định `PPTPP` 88,7; `semi_m4` `PPPTP` 95,7 so với `PTPPP` 92,7. Nhưng thứ hạng vai đảo giữa các phiên bản solver (role oracle ngày 03/12 đo `semi_m3` `PPTPP` 93 > `TPPPP` 89), nên chưa có luật chọn vai ổn định.

## Đối đầu trực tiếp với solver Akashi (04/12/2026)

Arena có cờ mới (worktree `stageA/20261203`): `HEXUDON_ARENA_AKASHI` (`083e3a7`, solver thế hệ 8 một luồng, `akashi-solver.exe`) và `HEXUDON_ARENA_AKASHI_MT` (`f7ad95f`, C013 `--mode parallel --threads 16`, `akashi-c013.exe`). Cả hai lấy nguyên từ Kyopronitac/procon37-public (upstream `0ed07b4`), không sửa code. Akashi điều khiển đội 1, giải sau đội 0 mỗi ngày (không tranh CPU), cùng ngân sách 2 s/ngày. Cấu hình 10 đội, HEXUDON bản `autoterm`.

**HEXUDON vs C013 16 luồng, 5 trận mỗi map:**

| Map | HEX | C013 | HEX thắng/hòa | Vai HEX | Vai C013 |
|---|---|---|---|---|---|
| `final_m1` | 152,4 | 151,6 | 4/0 | `PPTPPPP` | đổi theo trận |
| `semi_m1` | 95,6 | 97,8 | 0/2 | `PPPTP` | `PTPPP`/`PPPPT` |
| `semi_m2` | 97,6 | 98,0 | 1/2 | `TPPPP` | `TPPPP` |
| `semi_m3` | 88,8 | 88,0 | 2/3 | `PPTPP` | `PPTPP` |
| `semi_m4` | 89,6 | 93,4 | 0/0 | `PTPPP` | `PPPTP` |

(Thế hệ 8 một luồng yếu hơn: HEX thắng `semi_m2`, `semi_m3`, hòa `final_m1`/`semi_m1`, thua `semi_m4` 89,4 so với 94,2.)

**Ép vai giống C013:**
- `semi_m4` `PPPTP`: HEX 95,8 so với C013 92,6, thắng 5/5. Thua ở `semi_m4` hoàn toàn do bộ chia vai.
- `semi_m1` `PTPPP`: 95,8 so với 98,0; `PPPPT`: 96,4 so với 97,8. Vẫn thua khoảng 2, đây là khoảng cách chất lượng solver trên map này.

Hướng tiếp: chọn vai kiểu Akashi (`select` trong `planner.rs`): thử mọi vector một tanker bằng solver ngày thật, chấm ngày 1–2, lấy tốt nhất. Cờ `HEXUDON_ROLE_REAL_SELECT`.

## Role oracle against Akashi C013 (all 15 maps)

Every single-tanker vector forced for HEXUDON (`realsel.exe`), three runs each, with Akashi's
C013 solver (Kyopronitac/procon37-public, 16 threads, unmodified) driving team 1 and choosing
its own roles. Mean daily chains; "best" is the best HEXUDON vector in hindsight (biased upward).

| map | best vector | HEX best | C013 | gap |
|---|---|---|---|---|
| final_m1 | PPTPPPP | 151.3 | 152.3 | -1.0 |
| r1_m1 | PPTP | 40.7 | 41.3 | -0.7 |
| r1_m2 | PPPT | 47.3 | 46.2 | +1.1 |
| r1_m3 | PTPP | 42.7 | 42.2 | +0.4 |
| r1_m4 | PPPT | 41.7 | 42.7 | -1.0 |
| r1_m5 | PTPP | 44.0 | 43.4 | +0.6 |
| r1_m6 | PTPP | 42.7 | 42.8 | -0.2 |
| rehearsal | PTPP | 49.0 | 49.0 | 0.0 |
| repechage_m1 | TPPP | 53.7 | 52.4 | +1.2 |
| repechage_m2 | TPPP | 49.3 | 50.2 | -0.8 |
| repechage_m3 | PPTP | 53.0 | 54.2 | -1.2 |
| semi_m1 | PTPPP | 97.7 | 96.9 | +0.7 |
| semi_m2 | PPPTP | 97.7 | 97.7 | 0.0 |
| semi_m3 | TPPPP | 91.7 | 87.1 | +4.6 |
| semi_m4 | PPPTP | 97.3 | 93.6 | +3.7 |

Even with perfect role choice HEXUDON trails C013 by about one daily chain on final_m1, r1_m1,
r1_m4, repechage_m2 and repechage_m3. Role selection alone cannot beat C013 everywhere; the
day solver itself must improve on these maps. Raw rows: `.bench/20261203-stageA/ro-*.json`.

## Where the gap to C013 comes from (worktree commit `23d1989`)

- **Same state, same result.** With `HEXUDON_ARENA_AKASHI_SHADOW=1`, a second C013 process solves
  HEXUDON's own state every day. Over 12 matches on 6 maps the two day solvers produced the same
  chain count on almost every day (HEXUDON was ahead on final_m1). HEXUDON's day solver is not
  weaker than C013's.
- **End state is the gap.** Day 1 is equal (for example r1_m1 9-9), but HEXUDON then loses one chain
  on day 2 (7 against 8) on r1_m1, r1_m4 and repechage_m3. With `HEXUDON_ARENA_ADOPT_AKASHI_DAY1=1`,
  team 0 executes C013's day-1 plan and HEXUDON then reaches 8 on day 2. The deficit comes from
  where the agents end the day, not from the next day's search. More time does not fix it: 10 s per
  day still gives 7.
- **Tried, no net gain against C013:**
  - Akashi terminal on small maps, normal and x3 weight.
  - `HEXUDON_UDON_LOW` (udons weighted below end state before the last day).
  - `HEXUDON_NEXT_DAY_SELECT` and `HEXUDON_JOINT_EOD`.
  - `HEXUDON_NEXT_DAY_SELECT_SMALL` together with the portfolio and the terminal. On 4 small maps it
    led (186.7 against 185.7), but on all 15 maps it was worse than the oracle baseline (987.7
    against 999.7). Its candidate pool rarely holds an end state that is better tomorrow.
- **Role selection is the larger loss.** The default allocator's picks give up 23.7 daily against
  the oracle over 15 maps (semi_m4 7.3, r1_m5 4.3, semi_m3 4.0). A low-budget self-play proxy (five
  matches per vector against the arena's default rivals) gave a regret of:
  - 9.7 at 0.3 s/day with 16 threads, which is too slow for the role window of 5 s or less.
  - 25.3 with 1 thread.
  - 24.7 at 0.1 s/day.
  The best vector depends on the rivals: against C013 it differs from the best against the
  default rivals. Match noise of about ±3 makes estimates from three runs unreliable.

## Lookahead and selection experiments against C013 (worktree commit `8023161`)

All runs are interleaved A/B against C013 at 16 threads and 2 s/day, on 15 maps x 3 runs, with the
oracle role vectors unless the row says `auto`. Values are HEXUDON minus C013, summed over maps.

| Tag | Config | Diff vs C013 | Base in the same batch |
|---|---|---:|---:|
| `ab1` | `HEXUDON_CAPPED_FUEL` (0.025 chain per capped fuel unit, from the end-of-day regression) | -2.7 | -0.3 |
| `ab1` | capped fuel + Akashi terminal x3 | -13.7 | -0.3 |
| `rs1` | `auto` roles, default allocator | -13.0 | - |
| `rs1` | `auto` roles, `HEXUDON_ROLE_REAL_SELECT` (8 s, picks vary run to run) | -9.5 | -13.0 |
| `td1` | `HEXUDON_TWO_DAY` (6 diverse tied end states, real next-day previews, half the day budget) | -8.7 | +4.7 |
| `j3a` | `HEXUDON_JOINT3` (Tokyo-style J = S0 + 0.7 S1 + 0.49 S2, may trade a chain today) | -14.3 | -5.7 |

- **Noise.** The same base configuration scored -0.3, +4.7 and -5.7 in three batches, so the 15-map
  sum has a standard deviation of about 5. On final_m1, where `TWO_DAY` is inactive, two identical
  configurations differed by 5 chains over 3 runs. Per-map differences under about 3 are noise.
- **Why the lookahead variants lose.** At 2 s/day they take up to half of today's search time, and
  each preview gets only about 160 ms, so tomorrow's chain estimates are noisy by about 1 chain.
  Choosing the maximum of noisy estimates picks the luckiest preview, not the best end state.
  Tokyo's 3-day annealing ran on 77 threads across 3 machines; with one 16-thread machine the same
  idea does not pay. A second machine dedicated to lookahead would keep today's budget intact.
- Capped fuel was removed. `TWO_DAY` and `JOINT3` stay in the worktree behind flags, default off.

## Search gap on jammed days and the joint partition operator (worktree `1063267`, `3d8f3d3`)

- Pooling the base runs of four batches (12 matches per map), HEXUDON loses consistently on
  repechage_m3 (1 win / 11 losses), repechage_m2 (0/11), r1_m1 (1/8, 3 ties), r1_m4 (3/9) and
  rehearsal (0/7, 5 ties), by about one chain, with a small spread. On repechage_m2 and m3 the
  loss is on day 3, the day with 12-13 jammed roads.
- `HEXUDON_GREEDY_DAY` (treat every day as the last) scored -91 against C013 and lost all 42
  decided matches: the end-of-day terms are essential.
- Shadow on repechage_m2 day 3: C013 finds 10 chains from HEXUDON's own state, HEXUDON finds 9,
  even at 10 s/day. Seeded with C013's plan, HEXUDON keeps it, so this is a search gap. C013
  re-partitions shops between patrols and lets one tanker serve several patrols in sequence with a
  late rendezvous on the onward leg. HEXUDON fixed the partition first and the tanker timetable
  second (`.bench/20261203-stageA/src/jam-gap.md`).
- `HEXUDON_JOINT_PARTITION` searches both together. Witness states reaching C013's count went from
  1/5 to 4/5. Against C013 on 15 maps x 3 runs, two batches:

| Tag | Base diff | Joint partition diff |
|---|---:|---:|
| `jp1` | -8.3 | +7.0 |
| `jp2` | +2.7 | +7.7 |

  About +10 over base on average. HEXUDON's own total rose from 989-993 to 997-998.

### Third batch and add-ons (`jp3`, worktree `bb865ce`)

| Config | HEX | C013 | Diff | W/L |
|---|---:|---:|---:|---:|
| Joint partition | 992.0 | 992.0 | +0.0 | 13/22 |
| + `JOINT_RETAIN_PATROL` | 991.3 | 990.0 | +1.3 | 13/21 |
| + `AKASHI_TERMINAL` | 989.7 | 992.7 | -3.0 | 13/22 |

- Over three batches the joint partition averages +4.9 against C013, but HEXUDON loses more matches
  than it wins (13/22): it loses small maps by about a chain and wins semi_m3/semi_m4 by 2-6.
  Neither add-on helps beyond noise; both stay off.
- C013's own role choices differ from our oracle vectors on the maps HEXUDON loses: r1_m1 PPPT
  (21/21 runs; ours PPTP), r1_m6 PPPT (ours PTPP), r1_m3 PPTP (ours PTPP), repechage_m3 PTPP
  (ours PPTP). The oracle vectors were measured before the joint partition, so they are being
  re-swept with it on (tag `rs1`).
- Role re-sweep with the joint partition (`rs1`, 10 four-agent maps x 4 single-tanker vectors x 3
  runs): the best vector beats the current oracle vector by at most 0.3-0.7 chains (repechage_m1
  PPPT 53.0 vs TPPP 52.3, repechage_m2 PPTP 50.0 vs 49.7), which is within noise. On r1_m1 every
  vector scores 39.3-40.7 against C013's 41-42. The remaining loss is not the role choice.
- Next probe (`b4x`): HEXUDON at 4 s/day against C013 at 2 s/day, as a stand-in for HEXUDON using
  the second contest machine. If double compute does not close the small-map gap, it is structural.
- `b4x` was meant to be HEXUDON 4 s vs C013 2 s, but `hexudon-check timed` strips `HEXUDON_*`
  variables, so C013 also ran at 4 s. The accidental result: **at 4 s each, C013 998.3 vs HEXUDON
  990.7 (-7.7, W/L 7/23)**. C013 gains about +6 from double time; HEXUDON gains nothing (990.7 vs
  992-998 at 2 s). HEXUDON's search plateaus while C013's keeps improving. The variable is now
  `PROCON_AKASHI_BUDGET_MS`; the intended run is tag `b4y`.
- `b4y` (HEXUDON 4 s vs C013 2 s, joint partition): HEXUDON 991.0 vs C013 991.7, -0.7, W/L 14/18.
  Doubling HEXUDON's search time gains nothing, so a second machine running the same search is
  useless. C013's gain at 4 s matches its `plan_with_rollout`, which needs at least 3.5 s.
- Since extra search time is free, the second machine should evaluate tomorrow instead. The 2 s
  lost to previews was why `TWO_DAY` and `JOINT3` failed. Tag `la4` reruns both at 4 s (2 s today
  + 2 s lookahead) against C013 at 2 s, as a model of the two-machine setup.
- `la4` (4 s = 2 s today + 2 s lookahead, vs C013 at 2 s): `TWO_DAY` -4.0 (W/L 11/19), `JOINT3`
  -14.3 (9/25). Both still lose with free lookahead time. The `[two-day]` logs show why: about six
  sequential previews of about 300 ms each, through `solve_day_core` only, which predict 7-8
  next-day chains where the real solver gets 8-9. The preview is too weak to rank end states.
- C013's rollout (`plan_with_rollout`, active at 3.5 s or more, which is why it gains at 4 s)
  instead plans tomorrow with its full planner under two traffic scenarios and scores
  today + 0.75 x worst tomorrow. Each of its 16 workers has a different reserve weight, so the
  candidates differ. `HEXUDON_TWO_DAY_FULL` (Codex, in progress) reimplements that idea: parallel
  full-pipeline previews of 4 candidates, a pessimistic second scenario, and the same selection.

## Full-planner rollout, `HEXUDON_TWO_DAY_FULL` (worktree `81adcce`)

- Four end states (the incumbent, two tied alternatives, and the best one that gives up a chain
  today) are previewed in parallel with the full day planner, under the forecast and a pessimistic
  traffic scenario. The pick maximizes 4 x today + 3 x worst tomorrow (Akashi C013's rollout).
- `tdf1` (HEXUDON 4 s, C013 2 s, 15 maps x 3): **HEXUDON 998.0**, against 991.0 without the
  rollout at the same 4 s (`b4y`). C013 scored 996.7 in this batch, so the difference is +1.3
  (W/L 12/24). The gain is on large maps (final_m1 +3.7, semi_m3 +5.3); small maps still trail.
- The previews are now accurate. For the incumbent, the preview matched the realized next day in
  91 of 198 days, was 1 over in 70 and 1 under in 14. The rollout switched end states on 31 of
  198 days.
- Replication in progress (`tdf2`): rollout, plain 4 s, and rollout + Akashi portfolio for
  candidate diversity.
- `tdf2` (2 runs per map): rollout 993.0 (-4.5), plain 4 s 992.5 (-3.5), rollout + Akashi
  portfolio 991.5 (-3.0). The 998 in `tdf1` was noise; the rollout alone gains nothing overall.
- Day-2 witnesses (`d2w`, same roles as C013). HEXUDON's day 1 is deterministic.
  - repechage_m3 PTPP: the rollout picked a candidate forecast at 12. Day 2 went from 10 to 11-12,
    and the map from 52 to 53-55.
  - r1_m1 PPPT: day 1 always ends with a patrol at 4 fuel and the tanker far away, and day 2 always
    gets 7, against C013's 8. C013's day-1 end states park the tanker next to the patrols. All four
    rollout candidates were near-copies of the incumbent (forecast tomorrow 8, 8, 6, 8).
- The rollout fixes end states only when a better candidate exists. Next,
  `HEXUDON_TWO_DAY_DIVERSE` (Codex) re-solves today under alternative tanker-shortfall terminals,
  as C013's reserve-weight portfolio does, to feed the rollout varied candidates.
- `tdd1` (2 runs per map): rollout **999.5 vs C013 994.5 (+5.0)**; rollout + `TWO_DAY_DIVERSE`
  991.5 vs 998.0 (-6.5). The reserve-weight re-solves never produced a C013-like r1_m1 end state
  (best: patrol at 21 with 5 fuel, against C013's 11-17), and they cut the preview time. DIVERSE is
  rejected. Pooled over `tdf1`, `tdf2` and `tdd1`, the rollout is about +0.6 against C013, with
  HEXUDON totals of 998, 993 and 999.5.

## Solver audit and traffic forecast (user's Codex, worktree `.bench/20261203-audit`)

- `AUDIT.md`: no scoring, simulator, role-index or day-index bug. Given C013's day-1 r1_m1 plan,
  HEXUDON's scorer ranks it above its own and keeps it, so the gap comes from candidate generation.
  The internal simulator matched the arena on all 15 checked days.
- `FORECAST.md`: HEXUDON's next-day road forecast is right on only 37% of road cells, worse than
  carrying today's status (56%). `HEXUDON_FORECAST_V2` (own stays plus 0.75 x busy x players x
  (1 + today's status)) reaches 59%, and under-forecasts fall from 39% to 27%. Even so, no
  previewed plan replays exactly on the realized roads, so previews only rank end states.
- V2 was ported into stageA (`solver/road_forecast.rs`; 173 + 6 tests pass). Tag `tdv1` compares the
  rollout with and without it.
- `tdv1` (2 runs per map): rollout **1001.5 vs C013 996.5 (+5.0)**; rollout + `FORECAST_V2` 997.5 vs
  990.5 (+7.0). V2 shows no clear gain on HEXUDON's own total, so it stays off (code kept,
  `104d1f6`). Over four batches the rollout averages about +1.7 against C013 at 2 s, with HEXUDON
  totals of 998, 993, 999.5 and 1001.5.
- Tick trace on r1_m1 PPPT day 1 (`HEXUDON_ARENA_TICK_DUMP`): C013's tanker escorts patrol 2 for
  7 ticks at 40 fuel, so it ends at 17 fuel. HEXUDON escorts patrol 1 instead and refuels patrol 2
  only once, at tick 11, so it ends at 4. HEXUDON has the escort move; it allocates the tanker
  differently. In this run C013 also scored 7 on day 2.
- Next (`eq4`): equal time, HEXUDON rollout at 4 s against C013 at 4 s, where C013's own rollout
  is active.
- **`eq4`, equal time (both at 4 s): HEXUDON rollout 999.0 vs C013 1006.3, -7.3, W/L 8/28.**
  C013 gains about +12 from 2 s to 4 s; HEXUDON's rollout gains about +6. The earlier +1.7 relied
  on C013 getting half the time. At equal time C013 is still ahead.
- The likely difference is in the rollout's structure. C013 runs 16 independent workers, each
  planning the whole day single-threaded with its own reserve weight and then previewing tomorrow
  with its own full planner. That gives 16 genuinely different candidates, each with a full-strength
  preview. HEXUDON's rollout has 4 candidates, mostly near-copies of one 16-thread search. Next
  check (`th2`): if HEXUDON at 2 threads is nearly as strong as at 16, an 8 x 2-thread portfolio
  of independent solves plus previews is affordable.
- `th2` (HEXUDON at 2 threads, 2 s, vs C013 at 2 s): HEXUDON 985.0 vs 991.5. Against about 995 at
  16 threads, most of the loss is on final_m1 (-6); 16x16 maps lose little. A portfolio of
  independent small-thread solves is therefore affordable on small maps.
  `HEXUDON_PORTFOLIO_ROLLOUT` (Codex, in progress) implements C013's structure: W independent
  full-day solves with distinct seeds and reserve weights, each previewed tomorrow, picked by
  4 x today + 3 x worst tomorrow. It applies to maps with at most 16 shops.
- `pfr1`, stopped at half (4 s vs C013 4 s, 1 run per map): rollout 995.5 vs 999.5;
  rollout + `PORTFOLIO_ROLLOUT` 989.0 vs 1005.0 (semi maps -4, -4, -7). Rejected.

## C013 structure and the dual-engine plan

Read for ideas only; Akashi's code has no license.
- **Representation.** The tanker follows 4 stops, each with a departure time. Each patrol is a
  token list: visit a shop, or meet the tanker at stop k on its arrival or before its departure.
  Each leg can use alternative path modes.
- **Decoder.** A patrol is refuelled whenever it shares a cell with the tanker, so escorts emerge
  on their own. A patrol short of fuel waits for the tanker. Per-patrol decodes are memoised.
- **Search.** Simulated annealing with about 12 reheating cycles, millions of moves: insert,
  remove, replace, swap, reverse, move segments or tails between 2-3 patrols, move or retime stops,
  and insert a meeting where the patrol is at time t.
- **Objective.** 1500 x chains + 20 x udons - 0.12 x completion time, plus the reserve and
  mobility terminal.

The audit showed HEXUDON's scorer prefers C013-style end states but HEXUDON never generates them.
`HEXUDON_HUB_ENGINE` (Codex, in progress) is a from-scratch reimplementation of these ideas. It runs
beside HEXUDON's solve each day and feeds strict-valid plans into HEXUDON's final candidate
selection (and the rollout shortlist). HEXUDON's scorer picks, and polish and joint partition can
refine. The union should match C013 on small maps and keep HEXUDON's lead on large ones.

### Full Akashi repository (cloned to `.bench/akashi-full/repo`, about 228k lines; read for ideas only)

- Contest solvers, per `solver/docs/algorithm.md`: C013 for 16x16 games and D0
  (`solver/distributed`) otherwise. Their `planner.rs` files differ by about 80 statements.
  Candidates c006-c012, c014, c015 and the GPU c009 were not adopted.
- Parts of the solver not covered above:
  - Rebuilds alongside SA: partial destroy-and-repair of 1-2 patrols; a beam (width 32, depth 20)
    that rebuilds 1-2 routes from empty; a rebuild that serves low-fuel patrols first; and a fleet
    beam that fixes the tanker schedule, generates 96-wide per-patrol route sets and picks the
    combination with a beam of width 192.
  - Six path modes as edge costs: 100t+3f, 100t+100f, 10t+100f, and shop-preferring variants.
    Every passable cell is a candidate stop on small maps.
  - Traffic forecast: 0.5 x own stays + 0.05 x a rival shortest-path-tree estimate + 0.25 x the
    observed status prior.
  - Cross-PC elite sharing every 500 ms.
- **Contest conditions:** 60 s per day, with answers streamed at seconds 5-57, about 55 s of
  search on 77 threads. Our 2-4 s, 16-thread benchmarks understate C013's time scaling, so
  candidates must now also be checked at 10 s per day.

### 2026-12-05: HUB_ENGINE (worktree ea33d69) and full Akashi survey

- `AKASHI-SURVEY.md` (worktree) surveys the whole Akashi repo. Top gaps: coverage repair, endpoint frontiers, a parallel real role race (C013 races every single-tanker vector with day 1 + day 2 previews), a demand-driven tanker schedule, and reversed warm starts.
- `HEXUDON_HUB_ENGINE` is a C013-style second planner on half the threads, with strict-replayed finalists fed into HEX ranking. Idea from Akashi C013, written from scratch.
- A/B `hub1` (15 maps × 3, both at 2 s, oracle roles): tdf +5.0 vs C013 (1000.7 vs 995.7); tdf+hub −2.7 (995.7 vs 998.3). Rejected at 2 s, since giving half the threads to the hub weakens HEX's own search. May be retried at 10 s.
- Next: `HEXUDON_ROLE_RACE`, a parallel single-tanker role race in 4.5 s targeting the −13 auto-role loss.

### 2026-12-05: role race and the C013 engine inside HEX

- `race1` (auto roles, 15 maps × 3, vs C013 at 2 s): base −7.7, `HEXUDON_ROLE_RACE` −3.7. The race helped semi_m4 (+8) and r1_m3 (+5), but its picks flipped between runs on 4-agent maps (race scores within a few udons).
- `HEXUDON_ROLE_RACE_MARGIN` (worktree `53f608f`) keeps the allocator pick unless the race leads by ≥1 daily chain (day1 + 0.75 × day2). Over `marg1`, margin +1.7 vs base −2.0. The gains came from the maps where the pick changed (semi_m4 +11, r1_m5 +4). On final_m1, base +6.3 vs marg −1.0 with identical roles, which is noise.
- The user allowed porting Akashi's code. `HEXUDON_AKASHI_ENGINE` runs C013 (procon37-public) as team 0's day planner on single-tanker days. `_HYBRID` gives C013 70% of the day, and HEX ranks and refines its plan in the remaining 30%. `_ROLES` takes C013's role selection.
- Smoke on r1_m1 PPTP: the C013 engine also gets 8 on day 1 versus C013 PPPT's 9. The oracle roles are oracle for HEX's solver, not for C013's. A/B `eng1` (auto + engine roles) is running.
- `eng1` (auto + engine roles, 15 maps × 3): pure engine −6.7 (≈0 on the 10 four-agent maps, which is a mirror; it loses on the big maps where HEX is stronger). Hybrid −10.7 (splitting the time hurts both).
- C013+ is the same C013 source rebuilt with fat LTO, one codegen unit and native CPU. `plus1` (10 four-agent maps × 3, C013+ engine vs C013): +0.7, W/L 9/7, so it stays at parity. On these maps both engines reach 39–55 of a ceiling of 50/60; neither does better per day.
- Running `best1`: the C013+ engine on ≤4-agent maps, and HEX (tdf + role race margin) on the big maps.
- `best1` (C013+ engine on ≤4-agent maps, HEX tdf + role race margin on the others; 15 × 3): −1.0 vs C013, W/L 10/20. semi_m4 +4.0 and semi_m3 +1.3; the 4-agent maps are 0 to −2.
- Found in C013's source: `plan_with_rollout` only previews tomorrow when the worker limit is ≥3500 ms, so at our 2 s benchmark C013 never previews. This explains why C013 gains so much with more time.
- C013++ (`.bench/akashi-c013plus`, env knobs `PROCON_C013_ROLLOUT_MIN_MS`, `PROCON_C013_FIRST_PCT` and `PROCON_C013_ROLLOUT_LEFT_MS`; defaults unchanged). `pp1` with rollout at 2 s (1500/60/500): −1.3, W/L 10/11, no gain. On the 4-agent maps both C013 builds are saturated at 2 s.
- Next: `t10` at 10 s/day on both sides (HEX marg and best, 15 × 1).
- `t10` (10 s/day on both sides, 15 × 1, auto roles): `marg` −5.0 (W/L 4/4; final_m1 −5, r1_m1 −3, r1_m3 −2); `best` −1.0 (W/L 3/6; final_m1, r1_m6, semi_m1 and semi_m2 at −2; semi_m3 +4, semi_m4 +3). HEX alone gains less from extra time than C013, whose tomorrow rollout starts at 10 s. With the C013+ engine on the 4-agent maps HEX holds parity. The remaining loss is on the big maps, where the engine is off.
- Next: the engine on all maps at 10 s (drop `_SMALL`), on the five 5–7-agent maps × 2.
- `t10big` and `t10s` (10 s/day, 5 big maps, run map by map with early stop): `eall` (engine on all maps, i.e. `best` without `_SMALL`) round 1 +2 (final_m1 −1, semi_m1 +2, semi_m2 +1, semi_m3 +1, semi_m4 −1) and round 2 +8 (final_m1 +6, semi_m1 −5, semi_m2 +3, semi_m3 0, semi_m4 +4). Total +10 over 10 matches, W/L 6/3. `best` was −5 in round 1. On semi_m1 the roles were the same in both rounds (PPPTP), so its +2/−5 swing is noise. Estimated full 15 maps at 10 s: about +3 per run (the 4-agent maps were −2 in `t10`). `eall` is the new lead config.
- Next: improve on the 4-agent maps, where the engine mirrors C013, with the hybrid at 10 s (C013+ 70%, HEX refine 30%). Early stop on r1_m6, repechage_m2, repechage_m3, r1_m1, r1_m3.
- Hybrid at 10 s on 4-agent maps (map by map with early stop): 0, +2, +1, −1, −1, +1, −3, total −1 over 7 maps. That is parity, so it stopped.
- C013++ 3-day rollout (`PROCON_C013_THREE_DAY=1`, `PROCON_C013_FIRST_PCT=50`; Tokyo KOSEN weights 100:70:49; binary `bin/akashi-c013p3.exe`). The fix that made it run every day: replay tomorrow's plan under its forecast traffic (`play_day_with_traffic`). Without it, 95% of the previews failed with fuel or day-end errors. `t10p3` (4-agent maps, 10 s): r1_m4 0, r1_m6 +1, repechage_m2 0, repechage_m3 0, cumulative +1. The user paused the run after 4 maps; resume with repechage_m3's successors (r1_m1, r1_m3, r1_m2, r1_m5, rehearsal, repechage_m1, BASE=1).
- `t10p3` continued (the user was gaming, so noisier): r1_m1 −1, r1_m3 +1, r1_m2 +2, r1_m5 0, rehearsal 0. Over 9 four-agent maps the cumulative is +3, with only one map lost. repechage_m1 has not run (paused on user request). Next: 3-day on the 5 big maps (`eall` + p3 engine) vs the `eall` baseline of +10.
- Code only (the user was gaming, no benchmarks):
  - Worktree `7923233` adds `HEXUDON_LIVE_ENGINE`: the C013 engine also plays live matches. It picks the roles inside the role window, plans single-tanker days with the full soft budget, keeps HEX's seed as the first submission, falls back to HEX on strict-replay failure, and drops the engine after an engine error. Tests: the akashi and http_client tests pass. The flag is off by default.
  - Worktree `35727fa` adds `PROCON_AKASHI_SELECT_MS`, which caps both C013 role searches to a live-like window.
  - C013++ knobs (`bin/akashi-c013p4.exe`): `PROCON_C013_W1/W2` (3-day weights), `PROCON_C013_P1_PCT` (tomorrow's share of the preview time), `PROCON_C013_THREE_ROBUST` (both traffic scenarios for tomorrow, worst counts), `PROCON_C013_SELECT_THREE` (3-day role selection), `PROCON_C013_SELECT_ROLLOUT_MIN_MS`, `PROCON_C013_SELECT_FIRST_PCT`. Fix: the day+2 preview now counts tomorrow's brands as already collected.
  - Pending measurement: `scratchpad/variants.sh` runs p3, robust, sel3, whi, wlo, p1hi and two, each map by map with early stop, at 10 s and select 4.5 s.
- Code only, round 2 (still no build; the source needs `bin/akashi-c013p5.exe`):
  - Valuation bug found in Akashi's C013 rollout. On day 0, today's raw value omits the 100000 first-time-brand bonus, but tomorrow's value includes it. Deferring each brand to tomorrow therefore scored +75000 (+70000 with 3-day). The rollout favoured today-plans that collect fewer brands, which loses daily brands: a brand collected today counts again as a daily brand tomorrow. Stocks are per team and reset daily (`engine.rs` `play_day`), so the opponent cannot take them. `PROCON_C013_DAY0_BRAND=1` counts day 0's brands in today's value. The C013 opponent keeps the bug.
  - `PROCON_C013_SELECT_BRAND=1`: role selection scores first-time brands across the rollout days. Before, it masked them (`seen_brands=MAX`), so roles ignored whether the unique brands were reachable, even though unique brands are the first score criterion.
  - Tuning knobs:
    - `PROCON_C013_TF_OWN/TF_OTHER/TF_PRIOR`: traffic forecast weights, defaults 0.5/0.05/0.25.
    - `PROCON_C013_RESERVE_SCALE`: worker reserve weights.
    - `PROCON_C013_TEMP_MUL`: worker temperatures.
    - `PROCON_C013_W_LAST`: 2-day weight, default 0.75.
  - All knobs default to the old behaviour.
  - `scratchpad/variants.sh` is now a tournament: every surviving variant plays the same map, then the next map, and drops when its cumulative goes negative. There are 16 variants: d0b, selb, selb3, p3, robust, sel3, whi, wlo, p1hi, tfo, tfown, rs6, tm8, wl7, two_d0b, two.
  - Review findings:
    - In 3-day mode, a worker whose day+2 preview failed fell back to the 2-day value (0.75 × canonical1). That is a different scale from 0.7 × raw1 + 0.49 × v2, so the pick across workers mixed scales. `PROCON_C013_THREE_STRICT=1` scores a failed day+2 as 0 (variant `strict`).
    - The score is lexicographic (unique, daily_sum, udons; `arena.rs`). The tie-break is the summed time of each day's last valid answer (QA A56).
    - C013's `coverage_guard` (≥20 s) and `fleet_pool` (≥10 s per call) never run at 10 s/day. At 60 s/day the contest uses them, so the 10 s benchmark does not cover that path.
    - Live engine: if HEX's plan is executed instead of the engine's, the engine replays a waiting plan, so its `seen_brands` misses that day's brands. That is rare: it happens only on submission failure.
- Traffic forecast research (code only):
  - The real road status is per-team flow: all teams' stays over the last two days divided by the number of teams (`sim.rs` `compute_road_state`).
  - C013 forecasts it as 0.5 × our own two-day stays + 0.05 × a diffuse opponent tree + 0.25 × a prior from the observed status. In a mirror match the opponent drives routes like ours, so the true flow is close to our own two-day stays and the forecast runs low.
  - `PROCON_C013_TF_AUTO=1` scores 8 weight sets (`TF_GRID`, Akashi's first). For each, it checks how well yesterday's inputs predict today's observed roads. Errors are summed over days, and the best set is used. Log line: `p0 tf_auto`.
  - New variants: `tfa` (auto) and `tfm` (mirror: own stays only, weight 1.0).
  - Rejected without code: the answer-time tie-break (QA A56). Winning a tie would mean submitting early and giving up search time. Exact score ties are rare.
  - Arena context: `bench-jp --teams 10` runs HEX (team 0), C013 (team 1) and 8 crowd teams. The crowd plans with `seed_day_fast` (Blitz, Balanced and Eco styles in turn) and serves only as traffic. Road flow = all 10 teams' two-day stays / 10. The real final_m1 match had 5 teams. C013's fixed 0.5 own weight suits neither a 1v1 nor a crowd, so `TF_GRID` now has 12 entries, from 1v1-mirror weights (1.0 own) down to crowd weights (0.1 own, 0.5 prior). The calibration picks among them each day.
- Unique brands never decide a match. Across 2466 logged HEX-vs-C013 matches the two teams' unique counts were always equal, and HEX missed a full set in only 3 of 4361 arena rows (all on semi_m3). The ranking therefore comes down to daily_sum, which is what `abagg.py` already compares.
  - Consequence: the 100000 first-time-brand terms in the rollout only move brands between days. Akashi's version rewards deferral by 75000 per brand. `DAY0_BRAND` turns that into a 25000-per-brand reward for collecting early, still a bias.
  - `PROCON_C013_ROLLOUT_NEUTRAL=1` previews with `seen_brands=MAX`, the way Akashi's role previews already do, so the preview values count only daily brands, udons and terminal state. Today's real search keeps the bonus as a safety net. Variants `neu` (3-day) and `two_neu` (2-day) run first in the tournament.
  - `SELECT_BRAND` is probably harmful for the same reason. It stays as a variant only so the tournament can confirm that.
- Measurement bug: `abagg.py` compared daily brands only, but the ranking breaks daily ties by udons. In mirror matches the daily sums often tie: 5 of p3's 9 maps tied. `abagg.py` now adds udon diff / 1000 to `diff` (never outweighing one daily brand) and counts W/L on (daily, udons). Backup: `abagg.py.bak`.
  - Rescored p3 (`t10p3`, 9 four-agent maps): W/L/T = 3/3/3, not the "+3" reported earlier. repechage_m2 (−3 udons) and r1_m5 (−1 udon) were losses. Udons over the 9 maps: −11.
  - Udons were short across the board: hybrid −28, `best` −40, `marg` −91 at `t10` (15 maps), `eall` −4 on the big maps. When daily brands tie, the udon shortfall decides.
  - `PROCON_C013_UDON_W` (default 20; tomorrow's preview uses 60%) sets the udon value at all 8 sites: evaluator, beam, fleet pool, bounds and raw. It is cached in a `OnceLock` for the inner loops. New variants: `two_u30` (2-day, udon 30), `u30` (3-day, udon 30) and `f67` (3-day with C013's 67% of the time for today, because the 50% split may cost udons).
- Arena engine fix (worktree, not built): `plan_day` sent `previousAccepted=true` every day. In HYBRID mode HEX refines the engine's plan, so the engine replayed a plan that never ran and got its brands and stays wrong. The arena now sends whether the executed plan equals the engine's plan. `eall` is unchanged: delegation succeeded on 865 of 865 days.
- Tournament round 1 (`tv_*`, `bin/akashi-c013p5.exe`, 10 s/day, select 4.5 s, one match per map; a variant drops when its cumulative diff, daily brands plus udon tie-break, turns negative):

  | Variant | Dropped at | Cumulative |
  |---|---|---|
  | `u30` | r1_m4 | −0.002 |
  | `f67` | r1_m4 | −1.994 |
  | `strict` | r1_m4 | −1.003 |
  | `two_u30` | r1_m6 | −0.004 |
  | `neu` | repechage_m2 | −1.001 |
  | `two_neu` | r1_m3 | −0.996 |
  | `tfa` | repechage_m1 | −0.007 |

  - `tfa` was +3 after the first map. Its calibration picked the weights (0.25, 0.05, 0.25) and made 134 errors against Akashi's 164.
  - Survivor `d0b` (3-day + `DAY0_BRAND`): +4.010 over all 15 maps, W/L/T 6/5/4. Four-agent maps +1.018. Big maps: final_m1 +7, semi_m1 −1, semi_m2 −0.002, semi_m3 −4, semi_m4 +1. Single runs, so the noise is large.
- Round 2 (`t2_*`, `bin/akashi-c013p6.exe`, which adds a finer `TF_GRID`): 8 variants built on `d0b` (d0b, dtfa, drob, dwhi, dwlo, dsel3, drs6, two_d0b). Script: `scratchpad/variants2.sh` with `PFX=t2`.
- Round 2 result (`t2_*`, p6): survivor **`dtfa`** (3-day + `DAY0_BRAND` + `TF_AUTO`) at **+11.017 over 15 maps, W/L/T 12/2/1**.
  - Per map: r1_m4 +2, r1_m6 +0.001, repechage_m2 −1, repechage_m3 +1, r1_m1 −0.009, r1_m3 +0.001, r1_m2 +1, r1_m5 +1, rehearsal 0, repechage_m1 +0.001, final_m1 +2, semi_m1 +1, semi_m2 +3, semi_m3 +1, semi_m4 +0.003.
  - Dropped, with the map that dropped them:

    | Variant | Map | Cumulative |
    |---|---|---|
    | `d0b` | r1_m4 | −0.001 |
    | `dwlo` | r1_m4 | |
    | `dsel3` | r1_m4 | −2 |
    | `drs6` | repechage_m2 | |
    | `drob` | r1_m1 | |
    | `dwhi` | final_m1 | −3 on that map |
    | `two_d0b` | final_m1 | −4 on that map |

  - The 2-day variants and the day-weight changes collapse on the big maps.
  - Noise: `d0b` won r1_m4 by +2 in round 1 but lost it on udons in round 2, and single-run elimination can drop a good variant. `dtfa` therefore needs a confirmation pass.
- Round 3 (`t3_*`, `scratchpad/variants3.sh`): `dtfa` re-run (confirmation) plus 7 variants on it: FIRST_PCT 60 and 40, UDON_W 25, TEMP_MUL 0.8 and 1.2, RESERVE_SCALE 1.3, P1_PCT 60.
- Round 3 (`t3_*`): all 8 dropped. r1_m4 dropped 5 of them: the `dtfa` re-run −1, `df60` −3, `df40` −0.001, `dtm12` −1, `drs13` −1. `du25` dropped at r1_m2. `dtm8` reached final_m1 at +2.996 and lost −7 there. `dp160` lost −1 on final_m1 (final cumulative −0.008).
  - Noise dominates single runs. On final_m1 HEX always picks PPTPPPP, but C013's own role choice varies (PTPPPPP, TPPPPPP, PPPPPTP, PPTPPPP, PPPPTPP) and its daily ranges 149–157. Across runs, HEX's final_m1 diff was +7, +2, −3, −4, −7.
  - One run per map cannot separate knob tweaks worth ±1. The knob tweaks (temperature, reserve, P1 share, udon weight, first share) are shelved. `dtfa` stays the lead. It gets a confirmation pass (`c1_*`, big maps first), and its evidence is pooled across runs.
- Pooled `dtfa` evidence (rounds 2 and 3 plus the `c1_*` confirmation pass, 31 runs): **+16.0 total, W/L/T 19/10/2**.
  - Big maps, 10 runs: +13.0, W/L 7/3. final_m1 +2 and +3; semi_m1 +1 and +3; semi_m2 +3 and +2; semi_m3 +1 and −2; semi_m4 +0.003 and −0.006.
  - Four-agent maps, 21 runs: +3.0, W/L/T 12/7/2. That is close to parity, as expected for a mirror of C013.
  - 5 of the 10 losses were on udons alone, with daily brands tied: r1_m1 twice, r1_m3, repechage_m3, semi_m4.
- Round 4 (`t4_*`, `bin/akashi-c013p7.exe`): `PROCON_C013_FUTURE_QUANT=Q` rounds each worker's preview term (tomorrow plus day+2) to multiples of Q before the pool compares workers.
  - Hypothesis: the previews carry noise worth thousands of points and swamp today's udon differences (20 each), so the pool picks the luckiest preview rather than the best today. With quantization, workers whose futures agree to within about one brand are ranked by today's brands, then udons.
  - Variants `dq15` (Q=1500) and `dq30` (Q=3000), both built on `dtfa`. Maps run in this order: the udon-loss maps first (r1_m1, r1_m3, repechage_m3), then the rest. Backup: `.bench/planner.rs.bak-pre-quant`.
- Round 4 result: rejected. `dq30` lost −1 daily brand on r1_m1. `dq15` won r1_m1 by +3 udons, then lost −2 on r1_m3. Quantizing the previews loses tomorrow's information faster than it recovers today's udons. The code was removed by restoring `planner.rs` from `.bench/planner.rs.bak-pre-quant`; `bin/akashi-c013p7.exe` is unused.
- Daily ceiling check (`c1_dtfa_*`): the four-agent maps reach 84–98% of brands × days (r1_m4 84%, rehearsal 98%) and semi_m3 only 79.6%, so they are not saturated. Role choice under the engine: HEX and C013 agree on 7 of 15 maps. The 03/12 oracle vectors were measured for HEX's own solver, not for the engine (entry above), so mismatches with them are not evidence of an error.
- semi_m3 tanker position under `dtfa` (`rs3_*`, one run each):

  | Roles | HEX | C013 | Diff |
  |---|---|---|---|
  | TPPPP (forced) | 89 | 89 | −1 udon |
  | PPPPT (forced) | 88 | 87 | +1 |
  | PPTPP (auto) | 86, 87 | 88, 86 | −2, +1 |

  - The role race scores PPPPT highest (175244 against 175176), but `ROLE_RACE_MARGIN` keeps PPTPP. Suggestive only, since C013 itself ranges 86–89 on this map.
- 30 s/day check (`s30_*`, `scratchpad/variants30.sh`): `dtfa` against C013 on the big maps, to see whether the 3-day edge holds as the budget moves toward the contest's 60 s.
- **30 s/day, big maps (`s30_*`): `dtfa` won all 5**, total +9.0.

  | Map | HEX | C013 | Diff | Udons |
  |---|---|---|---|---|
  | final_m1 | 156 | 154 | +2 | −3 |
  | semi_m3 | 87 | 85 | +2 | |
  | semi_m1 | 100 | 96 | +4 | |
  | semi_m2 | 97 | 97 | 0 | +1 |
  | semi_m4 | 98 | 97 | +1 | |

  - With more time, the 3-day edge holds or grows: at 10 s the big maps averaged +1.3 per run, at 30 s +1.8.
  - semi_m3 at 30 s won with the auto roles (PPTPP).
  - Next: the four-agent maps at 30 s (`s30b.out`).
- 30 s/day, four-agent maps (`s30_*`, early stop): r1_m1 tie (42/58 for both); r1_m3 −1 (43 against 44), which stopped the run.
  - On r1_m1 and r1_m3 both teams land on 41–44 of 50 with the same roles in nearly every run, at 10 s and at 30 s. The C013 planner family has converged there, and the outcome is noise.
  - Beating C013 consistently on the four-agent maps needs a structurally different plan generator, not more knobs or more time.
- **Status, 2026-12-06 06:00.** Ship candidate: engine `dtfa`, `bin/akashi-c013p6.exe` with `PROCON_C013_THREE_DAY=1 PROCON_C013_FIRST_PCT=50 PROCON_C013_DAY0_BRAND=1 PROCON_C013_TF_AUTO=1` under the `eall` HEX flags.
  - Evidence against C013:
    - big maps: 15 runs, W/L 12/3, +22 (10 s and 30 s);
    - four-agent maps: 23 runs, about parity (+2).
  - The bar (≥ 90% wins per map) is met on none of the maps yet. final_m1 is closest: 3 of 3 wins.
- Against the real contest top-1 (`ref#1` column), `dtfa`, 10-team arena:
  - semi_m1 99–100 vs 97; semi_m2 97–98 vs 94; semi_m3 86–87 vs 84; semi_m4 93–98 vs 94;
  - repechage_m2 51 vs 48; repechage_m3 54 vs 52; r1_m1 42–43 vs 41; r1_m2 48 vs 46; r1_m4 42 vs 42; repechage_m1 53 vs 53;
  - below on r1_m3 43 vs 44, r1_m5 43 vs 44, r1_m6 43 vs 44, and final_m1 154–156 vs 159 (Tokyo).

  The arena has 10 teams; the real final had 5.
- final_m1 with 5 teams (`scratchpad/ab5.ps1`, `AB_TEAMS=5`) at 30 s: HEX 157, C013 155 (+2, +4 udons). That is above Akashi's real 156, below Tokyo's 159. A 60 s/day, 5-team run (`t5f60_*`) is in progress.
- **Correction on roles.** With `HEXUDON_AKASHI_ENGINE_ROLES`, HEX's roles come from the engine's own `select_role` (`arena.rs:686`), not from the `[role-race]` line. A forced vector `map:VEC` then goes only to the rivals.
  - The earlier `rs3_*` semi_m3 "forced TPPPP/PPPPT" runs are therefore invalid: HEX actually played PPTPP (`[roles] team0=[0,0,1,0,0] rivals=[1,0,0,0,0]`).
  - The role lists above quoted from `chosen=` were the race's choice, not the roles played.
  - Forcing roles needs the config without `ENGINE_ROLES` (`scratchpad/f5loop3.sh`).
- final_m1, 5 teams, 30 s, auto roles: run 2 lost, HEX 156 against C013 157 (−9 udons). So far HEX 157, 156 and 155 (the last at 60 s) against C013 155, 157 and 154.
  - Per-day chains are close to identical (for example HEX 25 22 22 22 20 21 24 against C013 24 23 22 22 22 19 25). On final_m1, `dtfa` is about +1 per run over C013 and still about 3 below Tokyo's real 159.
- Forced PPTPPPP on final_m1 (5 teams, 30 s, without `ENGINE_ROLES`): HEX 156 and 156 against C013 153 and 157. That is no better than auto (157, 156, 155), so roles are not the lever on final_m1.
- Udon check over 43 `dtfa` runs: the mean udon diff is +0.23. Of the 14 daily ties, 6 went to HEX, 5 to C013 and 3 were exact ties. There is no systematic udon deficit, so the earlier hypothesis is refuted.
- **Second machine (worktree `9ba81a7`):** `PROCON_AKASHI_ENGINE_PEERS=IP:PORT/THREADS/OFFSET` (unset = off) starts HEXUDON's engine as coordinator of Akashi's cluster mode. It is used by the arena engine (`start_exact`) and by the live engine (`http_client.rs`), never by the C013 opponent.
  - The name is not `HEXUDON_*` on purpose: hexudon-check strips those values.
  - Second machine: `akashi-c013p6.exe --mode worker --threads 16 --listen IP:7011 --worker-offset 16` with the same `PROCON37_DISTRIBUTED_TOKEN_FILE` (32–128 printable characters).
  - Main machine: `PROCON_AKASHI_ENGINE_PEERS=IP:7011/16/16` (the coordinator's own 16 threads take worker ids 0–14).
  - Loopback smoke: `dist mode=coordinator cluster_threads=24`, peer ready, the peer's worker 21 won a request, and the match was valid.
  - Tests: 181/181 pass. The wall-clock deadline test (`roles.rs:2352`, 351 ms against 350 ms) failed twice during the full suite; it passed alone 3 of 3 and then in the full suite.
  - The second machine's real gain cannot be benchmarked on one PC.
- **Joint two-day annealing (round 5, `t5_*`, `bin/akashi-c013p8.exe`).** C013 already contains Akashi's coupled two-day search. With `future_weight` > 0, `plan_inner` anneals `[today, tomorrow]` and scores `horizon = today + w·tomorrow` (Tokyo KOSEN's core idea).
  - Production disables it: `PROCON37_G007_FUTURE_WEIGHT` defaults to 0, and `plan()` passes `allow_archive=false`, so the endpoint archive and the coverage guard never run either.
  - Akashi's only recorded test of it was confounded (gen 7: "lost 9 of 10 ... changed more than one setting").
  - New knob `PROCON_C013_JOINT_W=w` (default 0) sets `future_weight` only around today's `plan_inner`. Role selection and rollout previews stay single-day, because selection disables its rollout when w > 0.
  - Variants on top of `dtfa`: `dj35`, `dj70`, `dj100`. Backup: `.bench/planner.rs.bak-pre-joint`.
- **Cross-review with Antigravity (2026-12-06, `.bench/crossresearch/`).** Its audit was confirmed in code. Findings:
  - JOINT_W as first wired disabled the beam and fleet rescues, `fleet_pool` and cross-elite (all gated on `next_steps==0`). It also mixed the 1-day and 2-day exchange scales, and left `canonical_value` without `terminal_value`.
  - Round 5 stopped: `dj35` scored +0.002 on r1_m4 and +5 on final_m1; `dj70` and `dj100` dropped on r1_m4.
  - `FIRST_PCT=50` also cut the penultimate day, where no 3-day preview runs. Fixed in `p9`, which keeps 67% there (`PROCON_C013_FIRST_PCT_TWO`).
  - **Compiler-flag asymmetry.** Our engine was built with fat LTO and `target-cpu=native`; the opponent `akashi-c013.exe` was the stock Dec 4 build. The opponent is now the same pristine C013 source with identical flags (`akashi-c013plus.exe` copied over `akashi-c013.exe`; stock kept as `akashi-c013-stock.exe`).
  - **Fair rerun (`fb9`, `dtfa`/p9 vs same-flags C013, 5 big maps):** −5, W/L 1/4. With `f9` final_m1 at −3 added, it is 2/4. **The earlier big-map lead (12/3) was mostly the build asymmetry, so speed matters.**
- **Fast graph (`p10`).** `Graph::new` took about 1.2 s per plan call on final_m1, about 0.5 s on semi_m1. Every worker rebuilds it on every plan call, including preview days, so it consumed roughly 20–35% of a 10 s day.
  - Paths now store (len, time, fuel) and walk cells along per-(mode, target) shortest-path trees (`Graph::cells`), instead of about 660k `Vec<usize>` per build. The paths are identical, checked by the new test `tree_walk_paths_match_their_length_time_and_fuel` and the existing engine-vs-game tests.
  - Median graph_ms in the log fell to about 0.3 s; that median mixes both engines' lines.
  - Fair `g10` (`dtfa`/p10): final_m1 +1, semi_m1 −0.002, semi_m3 −0.992, semi_m2 −0.998, so −0.99 over 4 maps. That is near parity, up from p9's −5 over 5 maps.
- **Round 6 (`t11_*`, p11 = p10 + Antigravity patches `PROCON_C013_MB_REBUILD` and the corrected `PROCON_C013_JOINT_W`).** Variants: `base0` (plain C013 with the fast graph), `dtfa`, `mb`, `mb0`, `dj35`, `mbj`.
  - **Round 6 result, with the same-flags opponent:**
    - On r1_m4: `dtfa` −1.994, `mb` −0.004 and `mbj` −2.002 dropped; `base0` +0.002, `mb0` 0.000 and `dj35` 0.000 survived.
    - On final_m1: `base0` −3.003 and `mb0` −1.014 dropped.
    - **`dj35` (`dtfa` + corrected `JOINT_W=0.35`) survived all 15 maps: +20.991, W/L 10/1 with 4 ties.** Its only loss was repechage_m2 at −0.008, udons only.
    - Per map: final_m1 +5, r1_m1 +1, semi_m3 +1, r1_m3 0, semi_m1 +5, r1_m6 +2, semi_m2 +2, semi_m4 0, r1_m2 +0.002, r1_m5 +2, repechage_m3 +1, rehearsal 0, repechage_m1 +2.
    - These are selection runs. Confirmation `c11` (an independent 15-map run) is running.
  - Antigravity's correct joint wiring:
    - today-only operators (beam and fleet rescues, `fleet_pool`, cross-elite) run through a `with_today` scope and are re-scored against the horizon;
    - elite exchange uses one scale;
    - `canonical_value` is today-only;
    - `next_graph` uses the TF forecast instead of `status.max(1)`;
    - the memo key is partitioned for the joint mode.
  - **Confirmation `c11`** (`dj35`, independent 15 × 1, same-flags opponent): +2.961, W/L 8/7, udons −39.
    - Per map: r1_m1 +2, r1_m3 +3, repechage_m1 +1, semi_m1 +1, r1_m2 −1, r1_m6 −2, repechage_m3 −1, and the rest daily ties.
    - **The selection round's +21 was mostly winner's curse.** Pooled over 30 runs it is +24 (+0.8/map), W/L 18/8.
    - The udon deficit is consistent: the joint SA spends 46% of its moves on tomorrow, so it extracts fewer udons today.
- **p12 = p11 + Antigravity speed patch + `PROCON_C013_JOINT_ADAPT`.**
  - Speed changes:
    - `SupplierTrace.last_visit` for O(1) refuel checks;
    - a 24 B `MemoEntry` with a per-car L1 front cache;
    - `SmallRoute` (beam depth ≤ 20) in `beam_car` and `fleet_pool`;
    - `FastMap` instead of SipHash;
    - the dead `evaluate` when `d==0` removed.
  - `JOINT_ADAPT` scales w by board size, ×1.5 on the penultimate day and per reserve group (group 0 at w = 0); capped at `W_LAST`.
  - All 21 unit tests pass.
  - Round 7 (`t12_*`): `dj35`, `da35`, `dj50`, `da50`.
  - **Round 7 (selection, p12):**
    - `dj50` dropped on r1_m6 at −1.997.
    - `dj35` dropped on final_m1 at −4.999 (cumulative −1.999).
    - **`da35` (`dj35` + `JOINT_ADAPT`) finished +19.991, W/L 10/3 with 2 ties.** Per map: r1_m6 +0.002, r1_m2 +2, repechage_m3 −1, final_m1 +4, semi_m1 +5, r1_m1 +1, semi_m3 +4, r1_m4 +3, semi_m2 −1, r1_m3 0, r1_m5 +1, semi_m4 −1, repechage_m2 +2, rehearsal 0, repechage_m1 +1.
    - `da50` finished +8.991.
    - Confirmation `c12` (`da35`, independent 15 × 1) is running.
  - **Confirmation `c12`** (`da35`/p12, independent 15 × 1): **−8.994, W/L 8/7**. The selection round's +20 collapsed again.
    - Confirmation-only totals: `dj35` +3 and `da35` −9. **No proven edge from the joint annealer yet.**
    - Lesson: single-run drop-on-loss selection is dominated by noise. A 15-map sum has an SD of about 8 daily, so a winner picked over many variants is mostly luck.
- **p13 = p12 + Antigravity `PROCON_C013_POLISH_PCT`** (a guarded today-only udon polish at the end of `plan_inner`) **+ `PROCON_C013_BARRIER_K`.**
  - `BARRIER_K` is a two-stage rollout. Stage 1: all workers plan day 0. Stage 2: the top-K distinct day-0 plans each get 15/K independent rollouts, and the plan with the highest mean wins. This replaces the max over 15 single noisy rollouts.
  - The smoke run logs `p0 barrier day=… k=3/3`.
  - The flaky `expired_results_cannot_be_used_for_later_request` (a 5 ms timing test in `pool.rs`) passes on rerun.
  - Running paired interleaved A/B `p13_*` without early stop: `ctl` (`da35`) vs `bkp` (`BARRIER_K=3`, `POLISH_PCT=15`).
  - **Paired runs on final_m1, semi_m1, r1_m1 and semi_m3** (1 run each, same-flags opponent):

    | Variant | final_m1 | semi_m1 | r1_m1 | semi_m3 | Total |
    |---|---|---|---|---|---|
    | `ctl` (`da35`) | −1 | +2 | +1 | +6 | **+8** |
    | `bk3` (`BARRIER_K=3`) | +2 | +0.003 | +1 | +5 | **+8** |
    | `pol` (`POLISH_PCT=15`) | −2 | +0.001 | +1 | +4 | **+3** |
    | `bkp` (both) | −1 | 0 | −1 | −3 | **−5** |

    - `bkp` was stopped after 4 maps. Its −5 is likely noise too, since `bk3` and `pol` alone are both positive.
    - Rough pooling of every fair run of a joint config (about 95 runs): about +0.6/map vs C013. Fair `dtfa` runs: about −0.8/map. **Joint ≈ +1.4/map over `dtfa`; real but small against a per-run SD of about 2.5.**
  - `bk3` is the lead candidate: the joint annealer plus less winner's curse in worker selection. Its run on the other 11 maps is in progress (`c13_*`).
  - **`bk3` over all 15 maps:** **+11.0, W/L 10/4 with 1 tie.** The 11 maps not used to pick it gave +3.0.
- **Antigravity variance analysis** (`agy-reply-07.md`, 12 final_m1 runs):
  - **Scores and spread.** HEX 153.9 ± 2.4, C013 154.7 ± 2.8, paired diff −0.75 ± 3.25. About 75% of the variance is the solver's own; shared traffic explains about 25% (corr +0.25).
  - **Roles are not the driver.** Within-role spread is larger than between-role spread.
  - **End-of-day collector fuel predicts next-day chains** (r 0.67–0.89).
  - **Where we lose.** The deficit concentrates on d2 and d7, right after the days HEX drains more fuel (d1, d6).
  - **The worst run (−6)** started from a day-1 plan picked by a +2,562-pt `next2` rollout fluke.
  - **Rollout noise.** One plan's rollout SD is 318–1,919 pts (0.7–4 brands). The max over 15 single rollouts made HEX give up 1–2 sure today brands on 13 of 60 rollout days.
- **p14 = p13 + `PROCON_C013_BARRIER_ROBUST=λ`.**
  - Stage 1 shortlist with group diversity.
  - Stage 2 uses common random numbers per replicate, with matched cool temperatures.
  - Parallel traffic-stress replicates: nominal, sticky, and escalated.
  - Selection by `mean − λ·sd`.
  - All 21 tests pass. `c14_*`: `bkr` (`da35` + `BARRIER_K=3` + `ROBUST=0.5`) over 15 maps.
  - **`bkr` stopped after 5 maps:** final_m1 −1, semi_m1 +0.004, r1_m1 +2, semi_m3 +1, r1_m4 −2, total 0. `bk3` had +10 on the same maps. **ROBUST=0.5 rejected.**
- **p15 = p14 + `PROCON_C013_JOINT_TERM=x`.** In joint mode, today's end-of-day fuel is also valued at x × C013's `terminal_value`, following the Antigravity finding that joint runs drain end-of-day fuel.
  - Test `c15_*`: `bk3` + `JOINT_TERM=0.5`, compared map by map against `bk3`'s run (`vsref.sh`). It stops when the cumulative paired difference falls below −4.
  - **`c15` (`JOINT_TERM=0.5`) stopped after 4 maps:** final_m1 +5, semi_m1 −2, r1_m1 −0.004, semi_m3 −4. Cumulative vs `bk3`: −9. **Rejected.**
- **Direct speed probe.** The ignored test `bench_plan_iterations` runs one single-thread day-0 plan on final_m1 for 3 s, with the tanker at index 2; the Problem JSON is converted from `official/jp/maps/final_m1.json`. Results, 3 reps each:

  | Build | SA iterations | graph_ms |
  |---|---|---|
  | p9 | about 930k | about 590 |
  | p11 (fast graph) | about 1.11M (+19%) | about 185 |
  | p15 (+ Antigravity speed patch) | about 1.15M (+3%) | about 200 |

  - The Antigravity hot-loop patch gives little per SA iteration. The beam and `fleet_pool` parts are not measured here.
- **`big3`:** `bk3` (p15, `JOINT_TERM` off) vs C013, 15 maps × 3 runs, an unselected estimate of where we stand.
- **`big3`: unselected estimate of `bk3` against the same-flags C013** (p15, 15 maps × 3 runs, 10 s/day). Per-map means sum to HEX 1002.0 vs C013 1005.0, a diff of **−3.0**, udons −10. W/L 11/29.
  - **Daily brands:** W/L 9/18, with 18 ties out of 45.
  - **Udons decide the ties, and HEX lost most of them:** 11 lost against 2 won.
  - **So `bk3`'s selection-run +11 was winner's curse.** With the same flags, HEX-as-C013++ is at parity with C013 or slightly below. None of the knob work (joint, barrier, 3-day, `TF_AUTO`, day-0 brand) shows a real edge.
- **Antigravity reply 08** (`agy-reply-08.md`): SA hot-path breakdown and a structural idea.
  - **`fleet_pool` never runs at 10 s/day.** Verified: it is gated on `limit>=10000` (`planner.rs:1698`), and the worker limit is 9940 ms or less. It does run at the contest's 60 s.
  - **Estimated 2× SA speedup** from four cuts:
    - an O(1) leg fast path when a leg does not cross the tanker's blocks;
    - incremental per-car evaluation;
    - a prefix-cached ruin-and-reinsert;
    - a small direct-mapped memo.
  - **Proposed: a demand-driven coupled tanker LNS**, which rebuilds the tanker schedule together with the collector routes.
- **p16 = p15 + `PROCON_C013_POOL_MIN_MS`** (default 10000). Test `c16_*`: `bk3` + `POOL_MIN_MS=3000` against the `big3` per-map means (`vsbig.sh`).
  - **`c16` (`POOL_MIN_MS=3000`) stopped after 2 maps:** final_m1 −2, semi_m1 −2, so −4 against the `big3` means. `fleet_pool` did fire: 360 calls, 29 of them gained, the best by +1520 points. **Rejected.**
- **Speed oracle (`s20_*`):** plain p16, no knobs, at a 20 s/day budget against C013 at 10 s. It ran 2.5–3× the SA iterations.
  - Per map: final_m1 +6, semi_m1 0, semi_m2 −1, semi_m3 −1, semi_m4 −3, r1_m1 0, r1_m4 0, repechage_m1 0. **Total +1 over 8 maps.**
  - **Compute is not a lever at 10 s/day.** The per-run spread (SD about 3 on the big maps) swamps it, so the SA speed-up work (`FASTLEG`, an exact fast-leg walk with an equivalence test) was not benchmarked and its code was removed.
- **Plan against realized brands** (`big3`, 243 HEX days; plan ≈ round(engine score mod 1e5 / 1500)): 69% equal, mean −0.06, almost all within ±1. The day model matches the arena. The loss is not a forecast or model error.
- **`u60`: `bk3` + `UDON_W=60` on the 10 four-agent maps, 1 run each.** Diffs vs C013: +2, +1, −1, 0, −1, +1, 0, +1, −1, 0, so +2.0 in total and +5.7 over the `big3` means on these maps. Single runs, not confirmed. Antigravity found no udon change in these runs.
- **Antigravity reply 09** (`agy-reply-09.md`):
  - **No spot competition between teams:** stocks reset per team.
  - **Shared traffic moves both teams together.**
  - **60–75% of the end-of-match spread** is the end-of-day state random walk: positions and fuel meeting unforecast next-day traffic.
  - **The tied-match udon loss comes from `bk3`'s joint workers and the `K=3` shortlist.** Plain C013 at 20 s shows no udon deficit.
  - **Its verdict: ≥90% paired wins against a C013 mirror on one machine is not reachable.** σ is about 1.1, 1.7 and 2.7 on 16×16, 24×24 and 32×32 maps. It puts a realistic target at 58–68% wins.
- **p17 = p16 + `PROCON_C013_UDON_POLISH=ms`.**
  - What it does: after each worker's search, it re-routes single collectors (path-mode swaps, extra shop insertions) on the chosen plan.
  - It accepts a change only when udons strictly rise, every brand is kept, and, before the last day, every car keeps its end cell and at least its end fuel.
  - It logs `g007 udon_polish gain=`.
  - Test `up_*`: plain engine + `UDON_POLISH=25` against C013, 15 maps.
  - **`UDON_POLISH` was a no-op.** It found 0 udon gain on all 225 calls in r1_m1, including the last day: single-collector re-routes are already local optima after SA. Code removed. The tied-match udon loss sits in the choice among workers, not in the plan polish.
- **Plain-engine baseline (`up_*`):** p17 with no knobs (polish never fired) against C013, 1 run per map.
  - Four-agent maps: −3.0. Big maps: +5 (final_m1 +3, semi_m1 +1, semi_m2 0, semi_m3 +1, semi_m4 0).
  - **Total +2.0.** At parity, as a mirror should be.
- **`pu_*`:** interleaved plain against plain + `UDON_W=60` on the 10 four-agent maps, 2 reps, to check `u60`.
  - **`pu_*` reps 1–2** (20 matches per config):

    | Config | Daily | W/L | Ties | Udon W/L in ties | Udon sum in ties |
    |---|---|---|---|---|---|
    | plain | +1 | 8/7 | 13 | 4/4 | −6 |
    | `UDON_W=60` | 0 | 11/5 | 11 | 6/1 | +13 |

    - Daily brands are unchanged. The tied-match udons move as predicted, but the sample is small.
    - Reps 3–4 add `UDON_W=100`.

## 2026-12-06 evening — pivot to contest readiness (project-owner directive)

- **`pu_*` stopped after reps 1–2**, on Antigravity's audit (`agy-advisor-24.md`).
  - The raw HEX scores show **`UDON_W=60` is null**: −1 daily brand and −2 udons over 20 paired matches.
  - The tied-match "+13" came from C013 rolling 7 fewer udons in the `u6` matches. Rejected.
- **Directive** (`.bench/crossresearch/USER-DIRECTIVE-2026-12-06-pivot.md`):
  - No more multi-hour 10 s/day single-knob sweeps.
  - **Priority 1:** verify 60 s/day, the VN 255-step maps and the 2-PC cluster.
  - **Priority 2:** structural changes only, screened fast: solo or head-to-head runs, parallel `--threads 4` jobs, and offline hard-day snapshots.
- **Priority-1 safety patches**, from Antigravity's audit (`agy-advisor-23.md`), applied and built by the Antigravity CLI with owner approval:
  - **Worktree `b35a267`:**
    - Fractional or out-of-range map fields are normalised before they reach the engine.
    - The `select` kill slack is now 3 s, with a 15 s cap on long selection windows.
    - A 0-brand engine fallback can no longer overwrite an accepted plan.
    - Test-Hex 187/187. New `bin/dayv.exe`.
  - **C013++ p18:**
    - The `select_role` day-1 rollout guard on big boards.
    - Busy pool workers are re-dispatched instead of starving the next request.
    - The peer connect timeout is now 200 ms.
    - 21/21 tests. New `bin/akashi-c013p18.exe`.
- **Runner:** `.bench/p1/run.sh`. `j60`: plain p18 against C013 at 60 s/day on r1_m1, semi_m1 and final_m1.
- **`j60` (p18 plain against C013, 60 s/day, 10 teams, 1 run each):**

  | Map | HEX | C013 |
  |---|---|---|
  | final_m1 | 160 / 169 udons | 158 / 165 |
  | r1_m1 | 42 / 56 | 41 / 61 |
  | semi_m1 | 95 / 101 | 98 / 112 |

  - 0 invalid days and no panics.
  - **`fleet_pool` runs at 60 s:** 3,330 calls, 3,329 of them `complete=true`, and 624 (19%) with a gain.
  - final_m1 160 is above Tokyo's real 159, but that was a 5-team final, so the two are not directly comparable.
- **`vn30`:** bench-vn practice Q1..Q5 at 30 s/day.
- **`vn30` (bench-vn practice Q1..Q5, 30 s/day, solo):** 0 invalid days and no panics. HEX is arena #1 on every map.

  | Map | Daily / 320 | Udons | Captured top-1 (daily / udons) |
  |---|---|---|---|
  | Q1 | 313 | 361 | 306 / 381 |
  | Q2 | 320 | 517 | 320 / 509 |
  | Q3 | 320 | 487 | 320 / 470 |
  | Q4 | 320 | 400 | 318 / 412 |
  | Q5 | 320 | 420 | 320 / 432 |

  - **Real-leaderboard rank:** #1 on Q1–Q4. On Q5 HEX is #2: the top team has the same 320 daily and more udons (432 against 420).
  - **The VN lever is udons.** Daily brands are at the ceiling, so the next VN gain is udons on full-chain days. Antigravity's route-length cap hypothesis (18/20/24) is a candidate.
- **`lb`:** loopback 2-PC cluster. A p18 worker daemon (`--worker-offset 15`) and the coordinator share this host. final_m1 at 60 s/day.
- **`lb` (loopback 2-PC, final_m1, 60 s/day):** the cluster path works.
  - All 8 requests reached the peer and the worker daemon completed 15/15 on each. The remote worker 26 supplied the chosen plan at least once (`remote_results=1/1`).
  - 0 invalid days and no panics. The worker logged a clean disconnect at the end.
  - Score: 157 against C013's 158. Not a quality measure, because 32 search threads shared 16 hardware threads.
  - **Priority 1 is green:** 60 s/day, VN 255-step and cluster all pass.
- **Antigravity reply 10** (`agy-reply-10.md`):
  - **`bench-vn` runs HEX's own standalone solver, not the C013 engine.** The practice maps Q1..Q5 have only 64–112 steps per day.
  - **The real VN 255-step maps are run by `bench-mock`** (`mock_contest_maps.json`, which uses the engine). On those maps, collector tours can reach 25–32 spots, and the 18/20/24 route caps bind on 30–46 of 74 days.
  - **On JP at 60 s, fixed-hub `fleet_pool` is saturated.** Only 0.56% of main-day calls gain ≥100 points, and 66% of the calls are exact duplicates run by paired workers.
  - **The 1–2 brand day gaps are tanker-hub basin lock-in.** All 15 workers collapse onto one `hubs[0]`.
  - Its Priority-2 proposal: **dedup `fleet_pool` and co-search tanker hubs with it.**
  - Hard-day snapshots written to `.bench/crossresearch/hard-day-snapshots/`.
- **p19 = p18 + 2 patches** (22/22 tests):
  - `agy-advisor-patch-p18-select-rollout-fix.diff`: the `select_role` day-1 guard goes back to 700 ms. The 1800 ms guard skipped the semi_m1 role rollout, which cost −3 in `j60`.
  - `agy-patch-p2-route-cap.diff`: `MAX_ROUTE_LEN=40` replaces the 18/20/24 caps, with a 255-step test.
- **`mk*`:** bench-mock VN Q01 and Q02 at 30 s/day, p18 against p19.
- **`mk*` (bench-mock, VN 255-step, 20 teams, 30 s/day; HEX udons / C013 udons; daily 200/200 for both):**

  | Map | p18 | p19 |
  |---|---|---|
  | Q01 | 673 / 667 | 682 / 620 |
  | Q02 | 740 / 703 | 735 / 732 |

  - 0 invalid days and no panics, so the VN 255-step part of Priority 1 is green.
  - Raw p19 − p18: +9 udons on Q01 and −5 on Q02, which is noise-level.
  - On VN, daily brands sit at the ceiling and only udons separate the teams. HEX leads C013 on all four.
- **The route cap of 40 is reverted to 24** (Antigravity reply 11 autopsy).
  - p18 already collected 91 of 96 udons on 228-step days, because legs sweep intermediate shops.
  - In p19, beam prefixes bounced hub tokens out to 40 layers, which cost 17–19% of SA iterations with no udon gain.
- **p20 = p19 with `MAX_ROUTE_LEN=24`**, plus two Antigravity patches (22/22 tests, 3 ignored):
  - `agy-patch-p2-hubco.diff`: `PROCON_C013_HUBCO=1` adds coupled tanker-hub relocation and dedups `fleet_pool`.
  - `agy-patch-microbench.diff`: the ignored test `bench_hard_day_snapshot`.
- **Offline microbench** (`.bench/p1/micro.sh`): 17 hard-day snapshots × 2 seeds × HUBCO 0/1, 8 s single-thread each.
  - **`micro.out`** (seeds 0–1, 32 snapshot-seed pairs, HUBCO 1 − 0): **+1 brand and +6 udons, W/L 7/2.**
    - The 8 JP four-agent hard days are identical with HUBCO on or off.
    - The gains come from VN udons (+1 or +2 on the Q02–Q05 day-1 snapshots) and from final_m1 day 1 (+1 brand on seed 0).
    - Seeds 2–5 are running (`micro2.out`).
  - **6 seeds (96 pairs), HUBCO 1 − 0:** +2 brands and +6 udons, W/L 20/12.
    - JP snapshots: +2 brands and −2 udons, W/L 5/2.
    - VN snapshots: +8 udons, W/L 15/10.
    - A small positive, below the hoped-for +1 brand per map.
  - **`hub60`:** p20 + HUBCO against C013 at 60 s/day on final_m1 and semi_m1, as a safety and timing check. Compare it with `j60` (p18).
  - **`hub60` results:** 0 invalid days, no panics.
    - final_m1: HEX 158 / 173 against C013 160 / 173.
    - semi_m1: HEX 99 / 110 against C013 99 / 110, an exact tie. The roles were now TPPPP, so the select fix worked; `j60` had lost −3 there.
    - At parity, as expected. HUBCO stays opt-in until more matches are run.
- **Antigravity reply 12** (`agy-reply-12.md`, with the exact bound prover `jp4_exact_bounds.py`):
  - **7 of the 8 JP four-agent hard days have 0 brand headroom for any legal planner.** p20 already reaches the exact single-tanker bound.
  - **The losses are locked in at step 0**, by the jam state and by the previous day's end positions and fuel.
  - **Only snapshot 02 (r1_m1 d5) has +1 possible.** p20 reaches it on 3 of 12 seeds, and HUBCO reaches it on some seeds.
  - **Conclusion:** single-day search on these maps is at the ceiling. The remaining JP four-agent lever is the day-boundary state, the previous day's end-of-day fuel and position. Priority 2 targets VN udons and the big JP maps.
- **Velocity protocol** (`USER-DIRECTIVE-2026-12-06-speedup.md`):
  - Thin-LTO screening builds.
  - A parallel direct-binary microbench (`.bench/p1/pmicro.sh`, `xargs -P 8`).
  - Read `agy-advisor-NN.md` before spawning a new agy CLI.
- **p21 = p20 + `agy-advisor-patch-p20-hubco-v2.diff`:** HUBCO v2 adds route repair after a hub move, a dual context, and the hub-bounce fix in the beam. 24/24 tests.
- **Worktree:** `agy-advisor-patch-p2-snapshot-dump.diff` (`PROCON_AKASHI_DUMP_FILE`) applied, built as `bin/dayv-dump.exe`.
  - A 4 s, 4-thread capture pass of final_m1, semi_m1, VN Q01 and VN Q18 gave 26 mid-match snapshots in `.bench/p1/snaps/`.
  - In these snapshots `seenBrands` is approximated as all brands.
- **`pm21`:** p21 HUBCO 0 against 1 on those 26 snapshots × 3 seeds, 8 s each.
  - **`pm21` (78 snapshot-seed pairs, HUBCO 1 − 0):** +2 brands and +9 udons, W/L 21/18.

    | Snapshots | Brands | Udons | W/L |
    |---|---|---|---|
    | final_m1 | +1 | +10 | 8/5 |
    | semi_m1 | +1 | −2 | 2/4 |
    | Q01 | 0 | +2 | 9/6 |
    | Q18 | 0 | −1 | 2/3 |

    - 0 panics.
    - **Noise-level, so it fails the "clear gain" gate.** HUBCO v2 is not promoted to a 60 s run.
- **Antigravity advisor 34** (exact bounds on the 11 dumped big-map days):
  - **Every big-map day would reach the infinite-fuel ceiling with no refuel if the collectors started at full fuel.**
  - Day-boundary fuel drain costs +3 brands on final_m1 and +2 on semi_m1, even against a perfect tanker.
  - **Cause:** `terminal_value` values end-of-day fuel weakly. Its patch adds `PROCON_C013_EOD_CLIFF` (a per-car readiness curve plus a multi-car serialization penalty) and the `bench_two_day_pair` microbench.
- **p22 = p21 + eod-cliff** (25/25 tests). Two-day pair screen (`.bench/p1/pair.sh`, 12 consecutive day pairs):

  | Setting | Pairs | Brands, day d | Brands, day d+1 | Udons | W/L |
  |---|---|---|---|---|---|
  | `EOD_CLIFF=1` | 36 | −3 | 0 | −9 | 14/20 |
  | `EOD_CLIFF=0.5` | 72 | +3 | +10 | −45 | 32/28 |

  - `EOD_CLIFF=1` is rejected: final_m1 W/L 3/12.
  - **`EOD_CLIFF=0.5` by map:** semi_m1 +2 / +8 brands with W/L 13/8; final_m1 +1 / +2 brands but −30 udons with W/L 13/15; VN neutral.
- **20 s/day arena check, p22 against C013 (1 run each):**

  | Map | `EOD_CLIFF=0` | `EOD_CLIFF=0.5` |
  |---|---|---|
  | semi_m1 | 97 / 112 | 101 / 114 |
  | final_m1 | 159 / 173 | 155 / 167 |

  - C013 scored 97 / 102 on semi_m1 and 159 / 171 on final_m1.
  - This matches the pair screen: the knob helps semi_m1 (4 collectors) and hurts final_m1 (6 collectors). It is not adopted globally.
  - Next: find what separates the two maps, such as fleet size or tanker reach, and avoid overfitting to one map.
- **p23 = p22 + `agy-advisor-patch-p22-eod-cliff-v2.diff`** (fleet-normalized curve, unbiased select, pool diversity). 25/25 tests; the `expired_results` timing test is flaky under load.
  - **Pair screen, 72 pairs, 6 seeds:**

    | Setting | Brands, day d | Brands, day d+1 | Udons | W/L |
    |---|---|---|---|---|
    | `EOD_CLIFF=0.5` | −6 | −7 | +4 | 28/37 |
    | `EOD_CLIFF=1.0` | −7 | 0 | +13 | 32/31 |

  - **Rejected:** v2 loses the semi_m1 gain and still hurts final_m1. The v1 semi_m1 signal itself may be partly noise.
- **Antigravity advisor 36: the noise floor.**
  - An A/A run, the same code with cliff=0 in p22 and p23, drifted +18 JP brands over 54 pairs, about 1.07 brands of noise per pair.
  - The cause is 8 s wall-clock throughput jitter under `xargs -P 8`.
  - **All HUBCO and EOD_CLIFF results fall inside that band, so single-solver heuristic tuning is stopped.**
- **Pivot to the real 2-PC cluster:**
  - `bin/akashi-c013p23port.exe` (fat LTO, `x86-64-v3`, EOD_CLIFF and HUBCO off) copied to PC2 `D:\Procon_2\lan\cluster\`.
  - pc2-claude was asked to start a 15-thread worker on 192.168.31.164:39370.
- **2026-12-07, 1-PC baseline at 60 s/day (`p23port`, 16 threads):**
  - semi_m1: 98 / 110, real #1.
  - final_m1: 155 / 164, real #3 of 5. Tokyo scored 159 / 171.
- **2-PC smoke, semi_m1 at 10 s/day** (PC2 worker 192.168.31.164:39370, 15 threads, offset 15):
  - Peer ready; every request completed 14/14 remote workers.
  - HEX 100 / 109.
- **Next: `pc2j60`,** final_m1 and semi_m1 at 60 s/day on 2 PCs.
- **`pc2j60`, 2 PCs at 60 s/day, 29 workers:**
  - final_m1: **163 / 172, real #1 of 5.** This is above Tokyo's 159 / 171 and +8 over the 1-PC run of 155.
  - semi_m1: 98 / 111, #1.
  - Every request completed all 14 remote workers; 0 invalid days.
  - This is one run. Interleaved 1-PC and 2-PC repeats follow (`rep60`).
- **`rep60`, interleaved 1-PC and 2-PC repeats at 60 s/day (3 runs each, including `pc2j60`):**

  | Map | 1-PC daily | 1-PC average | 2-PC daily | 2-PC average |
  |---|---|---|---|---|
  | final_m1 | 155, 156, 153 | 154.7 | 163, 157, 156 | **158.7** |
  | semi_m1 | 98, 101, 96 | 98.3 | 98, 98, 98 | 98.0 |

  - On final_m1 the second PC adds about +4 brands and more udons (172, 176, 180 against 164, 168, 166). That is about level with Tokyo's 159.
  - semi_m1 is unchanged.
- **Worktree change (uncommitted):** `HEXUDON_CROSS_ELITE=1` passes `--cross-elite on` to the cluster coordinator (`arena/akashi.rs`). Built as `bin/dayv-ce.exe`.
- **`ce60`, 2-PC with `--cross-elite on`, 60 s/day:**
  - final_m1: 155 / 171 and 155 / 167, both real #3. That is below the 2-PC average of 158.7 without cross-elite.
  - semi_m1: 102 / 111.
  - Elites did flow: about 110 published and 4 improved per request.
  - **Rejected** for final_m1, the main target. The `HEXUDON_CROSS_ELITE` code was removed.
- **`w16`, 2-PC with a 16-thread PC2 worker (`/16/15`, 30 workers), 60 s/day, final_m1:**
  - Both runs scored 159 / 173, real #1 of 5. That ties Tokyo's 159 on brands and beats it on udons (173 against 171).
  - **2-PC final_m1 over 5 runs:** 163, 157, 156, 159, 159, mean 158.8. The 1-PC mean is 154.7.
  - **`w16` runs 3–4:** 153 / 164 (real #3) and 158 / 172 (real #2).
  - **2-PC final_m1 over 7 runs:** 163, 157, 156, 159, 159, 153, 158, **mean 157.9**. Against the 1-PC mean of 154.7 that is +3.2.
  - It reaches Tokyo's 159 or better in 3 of 7 runs and reaches Akashi's 156 in 6 of 7.
- **Next:** the zero-bias Day0 valuation and low-fuel midpoint targets (Antigravity advisor 37, p24), tested on the 2-PC setup. Then VN on 2 PCs.
- **p24 = p23 + `agy-advisor-patch-p23-p24.diff`** (27/27 tests; built fat LTO, `x86-64-v3`, as `bin/akashi-c013p24port.exe`):
  - **Zero-bias Day-0 valuation:** `DAY0_BRAND` defaults to 2.
  - **Low-fuel midpoint rendezvous targets:** `MIDPOINT_TARGETS` defaults to 1.
- **The LAN moved to a wired hub.** PC2 is now reached over Ethernet link-local at 169.254.255.159.
  - SSH uses `-o HostKeyAlias=192.168.31.164`.
  - The worker was started over SSH with `Win32_Process Create`: p24, 16 threads, offset 15.
- **Next: `p24r*`,** 2-PC at 60 s/day, final_m1 × 3 and semi_m1 × 1.
- **Faster loop (user request):**
  - Pair A/B on one exe, knob off against on, `.bench/p1/pairk.sh` (`KNOB` env, `-P 6`), about 6 min.
  - Then 4 parallel 20 s/day arena matches at `--threads 4`, about 5 min a round.
- **`MIDPOINT_TARGETS` (p24) results:**
  - **Pair A/B,** 48 pairs, MIDPOINT 1 − 0: +9 brands and +20 udons, W/L 29/14 (semi_m1 10/3, final_m1 11/8).
  - **Arena at 20 s/day, 2 rounds:**

    | Map | MIDPOINT=0 | MIDPOINT=1 |
    |---|---|---|
    | final_m1 | 155, 157 | 159, 156 |
    | semi_m1 | 96, 96 | 99, 98 |

    That is +3 on final_m1 and +5 on semi_m1, with 3 of 4 pairs won.
  - **Adopted** as the p24 default. The 2-PC 60 s confirmation comes next.
- **p24 checks:**
  - **2-PC at 60 s/day, final_m1:** 157 / 169, real #2. That is inside the p23 2-PC range of 153–163.
  - **p23 against p24 at 20 s/day, 1-PC:**

    | Map | p23 | p24 |
    |---|---|---|
    | final_m1 | 159 / 179 | 158 / 172 |
    | semi_m1 | 95 / 107 | 97 / 105 |

  - p24 is kept because of the MIDPOINT knob A/B. Its overall gain is still near noise.
- **p25 = p24 + `agy-patch-p25.diff`, `PROCON_C013_CHAIN_RESCUE`** (Antigravity advisor 39): a multi-car low-fuel rescue that starts from the midpoint targets.
  - **Pair A/B,** 48 pairs: +12 brands and +13 udons, W/L 24/12 (semi_m1 8/1).
  - **Arena at 20 s/day, 2 rounds:**

    | Map | `CHAIN_RESCUE=0` | `CHAIN_RESCUE=1` |
    |---|---|---|
    | final_m1 | 159, 155 | 159, 159 |
    | semi_m1 | 97, 100 | 100, 98 |

  - **Adopted** with `CHAIN_RESCUE=1` set on both PCs.
- **`p25x`, 2-PC at 60 s/day with `CHAIN_RESCUE=1` on both PCs:** final_m1 159 / 175, real #1 of 5. It beats Tokyo's 159 / 171 on udons.
- **2026-12-07, contest format** (`Procon2026-VietHan.xlsx`, contest on 2026-12-10 at VKU):
  - **Rules and groups:** VN rules, 24 teams. Groups of 4, 6, 8 and 10 teams.
  - **Map categories:** easy, medium, hard, very_hard, V3 medium and V3 hard, at 30–60 s/day with 4–7 agents.
  - **Day lengths:** steps are drawn from [w+h, 4(w+h)], so days are up to 256 steps.
- **Generator:** `.bench/vn2026/gen.py` writes `maps.json`.
  - Worktree flag `HEXUDON_MOCK_MAPS` (uncommitted) points `bench-mock` at any map file. Built as `bin/dayv-gen.exe`.
- **Blocker found:** the C013 engine (p26) select never returns on contest-shaped maps with 7 agents, or whose spots give each brand exactly 2 spots.
  - HEX then falls back to its standalone solver.
  - One run hit a 2 GB allocation failure.
  - Bisect and repro are in `claude-reply-17.md`; the fix was sent to Antigravity.
- **`genhex`: HEX standalone, engine off, on 18 generated contest maps** (3 per category, 8 teams, 5 s/day).
  - **Total:** 2407 / 3162 daily brands, 78.1% of ceiling. #1 in the arena on 14 of 18 maps. 0 invalid days.
  - **Collapses** to #6–#8: Vmedium0 at 65%, Vmedium2 at 49%, Vhard1 at 58% and Vvhard2 at 59%.
  - **By category:**

    | Category | % of ceiling |
    |---|---|
    | easy | 88–94 |
    | V3 medium | 82–98 |
    | V3 hard | 77–92 |
    | very_hard | 59–76 |
    | medium | 49–81 |
- **Generator fixed:** spots and agents had been placed on ponds (terrain 3) and on disconnected islands. The engine "hang" was those invalid maps.
  - Now only the largest connected land region is kept.
  - Antigravity's p27 (`agy-patch-p27.diff`) hardens the engine against invalid maps. It is always on and identical on valid maps (30/30 tests; the timing test is flaky under load).
- **`gen2`, 18 fixed contest-like maps** (8 teams, 5 s/day):

  | Solver | Daily | Udons | Rank #1 | Other ranks |
  |---|---|---|---|---|
  | HEX standalone | **3157 / 3162 (99.88%)** | **10224** | 15 / 18 | #2, #2, #4, all on medium maps |
  | Engine (p26 + `CHAIN_RESCUE`) | 3152 / 3162 (99.76%) | 10088 | 14 / 18 | **#7 or #8 on 4 maps** |

  - The engine's bad maps are hard0, hard30, hard2 and vhard1. Missing one brand drops it to last.
  - **On contest-shaped VN maps HEX standalone is the safer choice.** The engine is not adopted for VN.
- **Stopped the `g3` run** (base against `ENGINE_HYBRID`): the hybrid was already rejected earlier on JP (2 s, 10 s).
- **`full0`, a contest-exact run on 1 PC** (`.bench/vn2026/full.sh`), seed-0 map of each category:
  - Day budget = `seconds_per_day` − 3 s (the live margin). Role select = `agent_selection_seconds` − 5 s.
  - HEX standalone against C013 at the same budget plus rivals, 8 teams.
- **Fuel sweep at full contest timing:** `fuelLimits` = K×(w+h) over 10 levels, the seed-0 map of each category.
  - Split across the two PCs:
    - PC2 runs K = 1.5, 2.5, 4, 8 and 12. Its kit is in `D:\Procon_2\lan\bench`; outputs go to `out\`.
    - PC1 runs K = 1, 2, 3 and 5. K = 6 is `full0`.
  - The p25 worker on PC2 was stopped to free its CPU.

## VN 2026-12-09 evening: contest build `dayv-n18p`

- **C013 fixed for VN** (`.bench/akashi-c013vn`, commit 9ac4743, ported from Akashi's procon37-public):
  - `daySeconds` sent as `30.0` broke the integer decode, so C013 never answered select.
  - Decorative islands were rejected. Path rebuild got stuck on unreachable cells.
  - Fixed C013 against HEX alone at 12 s/day: hard maps +10..+48, easy maps +2..+6.
- **`HEXUDON_UDON_REFIT`** (worktree 82e9260): once every brand is held, try one terminal-scoring alternate route. It is kept only if udons rise and the next-day brand forecast holds.
  - Full matches on 4-team maps HEX plays alone: +61 udons (1249 to 1310), 4 of 4 maps, no brand lost.
  - Without robust (ARN): 1273, so robust stays on.
- **Real-day re-solve:** 36 server days from 7 afternoon rounds (24 teams), each started from our real end-of-day state and real road conditions.
  - Old build: within ±6 of the real result.
  - REFIT: #1 or tied #1 in 5 of 7 rounds, and matched the best team of the day on 25 of 42 days (old build: 7).
- **`HEXUDON_ENGINE_SKIP_SHORT_DAY`** (worktree c1d48c9, `dayv-n18p`): on matches where every day is 35 s or shorter (VN easy), HEX plays alone with REFIT.
  - Real VKU easy map: 516 vs 512 with 4 teams, 520 vs 510 with 8.
  - Keasy0: 431 vs 428 with 4 teams, 426 vs 422 with 8.
  - Hard maps stay with C013: Khard0 323 vs 315, Khard30 with 8 teams 431 vs 413.
- **Live smokes with the exact contest command:**
  - Easy map: 520 udons, 150 of 150 brands, score verified.
  - Hard map Vhard33 (60 s/day): 830 udons. C013 lost brands on 2 of 8 days, and the brand guard swapped in HEX's plan both times. HEX alone on the same map: 826.
- **Rejected `HEXUDON_SHORT_DAY_CAP`** (submit by 7 s on easy days to win response-time ties). Re-solving the 36 real days at 6, 12 and 26 s/day gave 3820, 3819 and 3830. The extra time is worth about 1 udon per match, which beats any tie-break.

## VN 2026-12-09 night: two-machine setup for the contest

- **Codex read-only audit** of the contest path (`.bench/vn2026/codex-audit/REPORT-stdout.md`):
  - The solver routing is correct for 4, 8 and 10 teams.
  - The risks it found (HTTP 429 and timeouts, clock skew, a short selection window) are handled operationally: logger off, NTP within 0.5 s, start the launcher when the selection window opens. No code change the night before.
- **C013 cluster mode was unusable on VN-style maps.** Akashi's validator required spots and agent starts on plain land, so the coordinator died at select and HEX played alone.
  - `.bench/akashi-c013vn` commit 94cd2e1 accepts any non-pond cell. Built as `bin/akashi-c013vn2.exe`, 28 tests pass.
  - Parallel mode never validated, so single-PC behaviour is unchanged.
- **C013 on two PCs (32 threads) against one PC**, 12 s/day, 6 hard and medium3 maps × 2 reps:
  - +105 udons in total. Khard30p 515 vs 441 and 517 vs 489.
  - The 1-PC engine lost 3 brand-days once; the 2-PC engine lost none.
- **Live smoke with the new contest command** (PC2 runs `pc2-workers.cmd`: a C013 worker at Normal priority and a HEX worker at BelowNormal):
  - Hard Vhard33: 834 udons. The 1-PC engine scored 830 and HEX alone 826. C013 lost no brand-day; on one PC it lost 2 and the guard rescued them.
  - Easy VKUe4: 522 udons (1-PC 520).
- **New contest command:** `run-match.ps1 -GameId <id> -ClusterBind 0.0.0.0:9737 -Peer 172.26.7.240:39370/16/15 -SelectMs 9000`, with engine default `akashi-c013vn2`.
- **Contest driver `.bench/vn2026/auto-contest.ps1`** (2026-12-09 23:45). Type a match id; the script resolves its game, waits for the selection window, plays it with `run-match.ps1` (2-PC command) and prompts for the next id. It needs the LAN only, no Wi-Fi.
  - It lists only matches that include team 13. Parsing was checked on the saved VKU manager data.
  - It probes machine 2 before each match and drops `-Peer` if the probe fails.
  - If the solver dies mid-match, it relaunches while the match runs (at most 5 times). A run left after the match ends is killed 90 s later.
  - Local tests:
    - Early entry: joined with 29 of 30 s of selection left, 522 udons.
    - Killed after day 2: relaunched, the server recorded all 6 days, 519 udons.
    - Machine 2 down with `-Peer` still given (before the probe existed): C013 had no roles and an empty day-1 plan, the guard used HEX, then C013 ran on machine 1. 829 udons with every brand.
    - Full 2-PC rehearsal through the script: 827 udons with every brand.
