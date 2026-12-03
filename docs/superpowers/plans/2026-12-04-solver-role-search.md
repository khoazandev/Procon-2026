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
