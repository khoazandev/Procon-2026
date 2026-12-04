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
