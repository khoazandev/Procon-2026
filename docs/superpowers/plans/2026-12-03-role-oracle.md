# HEXUDON — Role oracle: thứ hạng thật của các vector vai trên `final_m1`

> **For agentic workers:** Một task, dừng sau Step 6. Phần đo (Step 7) chạy trên máy benchmark. Steps dùng checkbox (`- [ ]`).

**Câu hỏi:**
1. Trên `final_m1`, vector vai nào cho điểm cao nhất khi chạy cả trận?
2. Bộ chia vai offline có xét tới vector đó không? Nếu có, nó xếp hạng vector đó thế nào?

**Bối cảnh:** kiểm chứng phạt tắc đường (`docs/superpowers/plans/2026-12-03-traffic-penalty-validate.md`, kết quả ở commit `c92a0f6`):
- Toàn bộ phần lợi của ×4 đến từ việc đổi vai.
- `PTPPPTP` (vai mặc định) cho trung vị 148, `PPPPPTP` cho 154, `PPTPPPP` cho 150.
- Giữ vai cũ thì phạt tắc đường không có tác dụng.

Bộ chia vai offline (`allocate_fleet_roles_offline`, `roles.rs:1286`) chạy rollout cho từng ứng viên trong 250 ms. Nó xếp hạng bằng `role_rank_key(uniq, daily_sum, udons, r_cnt, idx)` ở ba chỗ: `roles.rs:772`, `roles.rs:1219`, `roles.rs:1679`. Với `final_m1` (`fuel_limit=100`, `max(daySteps)=96`), trần số tanker là 3 (`roles.rs:1309-1314`).

**Phạm vi:** `rust_v2/src/arena.rs` và `rust_v2/src/roles.rs`. Mã chỉ chạy khi có cờ, không đổi hành vi mặc định. Làm trong worktree `stageA/20261203`, nối tiếp sau `940b9bd`.

## Global Constraints

- Launcher đo chỉ đặt được giá trị `"1"` cho biến có tên khớp `^HEXUDON_[A-Z0-9_]+$`. Vì vậy vector vai được mã hoá **trong tên biến**: `HEXUDON_ROLES_PPPPPTP=1`. Không sửa launcher, không thêm tham số CLI.
- Không thêm crate. Không sửa `rust_v2/bin/hexudon.exe` hay `env.ps1`.
- PowerShell 5.1: không dùng `2>&1` trên native command, không `&&`, `||`, toán tử ba ngôi hay `??`.
- Dùng đúng tên biến có trong mã thật. Nếu tên trong plan khác mã thì theo mã.

---

### Task 1: Ép vai đội 0 và log dự đoán của bộ chia vai

**Files:**
- Modify: `rust_v2/src/arena.rs` — `run_multi_team_arena_with_detail`, ngay sau đoạn tính `t0_roles` và `rival_roles`, trước dòng log `[roles]`.
- Modify: `rust_v2/src/roles.rs` — tại ba điểm gọi `role_rank_key`.

**Interfaces:**
- Produces:
  ```rust
  // arena.rs
  /// Roles forced through an env var named HEXUDON_ROLES_<P|T...>=1, one letter per
  /// agent (P = patrol 0, T = tanker 1). None when no such var is set.
  fn forced_roles_from_env(na: usize) -> Option<Vec<i32>>
  ```
- Dòng stderr, chỉ khi `HEXUDON_ROLE_TRACE=1`:
  ```
  [role-cand] site=<772|1219|1679> roles=<PT string> uniq=<i32> daily=<i32> udons=<i32>
  ```

- [ ] **Step 1: Hàm đọc vai ép buộc**

Trong `arena.rs`, cấp module:

```rust
/// Roles forced through an env var named HEXUDON_ROLES_<P|T...>=1, one letter per
/// agent (P = patrol 0, T = tanker 1). None when no such var is set.
fn forced_roles_from_env(na: usize) -> Option<Vec<i32>> {
    for (k, v) in std::env::vars_os() {
        let (Some(k), Some(v)) = (k.to_str(), v.to_str()) else { continue };
        let Some(code) = k.strip_prefix("HEXUDON_ROLES_") else { continue };
        if v != "1" {
            continue;
        }
        let roles: Vec<i32> = code
            .chars()
            .map(|c| match c {
                'P' => 0,
                'T' => 1,
                _ => panic!("{k}: role letters must be P or T"),
            })
            .collect();
        assert_eq!(roles.len(), na, "{k}: expected {na} role letters");
        return Some(roles);
    }
    None
}
```

`panic!` ở đây là cố ý: vector sai trong lúc đo phải làm lượt đó dừng hẳn, không được âm thầm chạy với vai mặc định.

- [ ] **Step 2: Ép vai đội 0 trong arena**

Ngay sau khi có `t0_roles` và `rival_roles` (sau khối tắt `TRAFFIC_PEN_SUSPENDED`), trước dòng log `[roles]`:

```rust
    let t0_roles = forced_roles_from_env(na).unwrap_or(t0_roles);
```

Bộ chia vai vẫn chạy như cũ (để có log dự đoán). Chỉ kết quả của đội 0 bị thay. `rival_roles` giữ nguyên. Nếu `t0_roles` đang được khai báo bằng `let` thì dùng shadowing như trên. Nếu tên biến trong mã thật khác thì theo mã.

- [ ] **Step 3: Log dự đoán của bộ chia vai**

Tại mỗi điểm gọi `role_rank_key` trong `roles.rs` (khoảng dòng 772, 1219, 1679), ngay sau dòng `let key = role_rank_key(...)`:

```rust
        if std::env::var_os("HEXUDON_ROLE_TRACE").as_deref() == Some(std::ffi::OsStr::new("1")) {
            let code: String = roles.iter().map(|&r| if r == 0 { 'P' } else { 'T' }).collect();
            eprintln!(
                "[role-cand] site=772 roles={} uniq={} daily={} udons={}",
                code, uniq_c, daily_chains_sum, total_udons
            );
        }
```

Thay `site=772` bằng đúng nhãn của từng điểm (`772`, `1219`, `1679`), giữ theo số dòng hiện tại kể cả khi mã đã dịch. Tên `roles`, `uniq_c`, `daily_chains_sum`, `total_udons` lấy theo mã thật ở từng điểm. Nếu biến vector vai ở một điểm là tham chiếu hoặc có tên khác thì sửa cho hợp.

- [ ] **Step 4: Test cho hàm đọc vai**

Trong `mod tests` của `arena.rs`. Test này sửa biến môi trường của tiến trình test, nên dùng một tên riêng và xoá ngay sau đó:

```rust
    #[test]
    fn forced_roles_from_env_parses_role_letters() {
        std::env::set_var("HEXUDON_ROLES_PPTP", "1");
        let got = forced_roles_from_env(4);
        std::env::remove_var("HEXUDON_ROLES_PPTP");
        assert_eq!(got, Some(vec![0, 0, 1, 0]));
    }
```

Nếu toolchain đánh dấu `set_var` là `unsafe` (edition 2024) thì bọc trong `unsafe { }` kèm comment lý do.

- [ ] **Step 5: Kiểm biên dịch và full suite**

```powershell
. .bench/20261203-stageA/env.ps1
Test-Hex -LogName 'roleoracle-full'
```

Kỳ vọng: `0 failed`, 150 test (149 của `940b9bd` + 1).

- [ ] **Step 6: Build và commit**

```powershell
Build-HexCandidate 'roleoracle'
Set-Location -LiteralPath $Worktree
git add rust_v2/src/arena.rs rust_v2/src/roles.rs
git commit -m "chore(arena): force team-0 roles and trace role candidate rollouts"
```

Không chạy benchmark. Chỉ xác nhận build thành công và in hash.

- [ ] **Step 7: Đo (máy benchmark)**

Mọi lượt dùng `roleoracle.exe`, `final_m1`, `--budget 2.0 --teams 10 --threads 16`, qua `Invoke-HexBench`. Phạt tắc đường để mặc định (×1).

**7a — Dự đoán của bộ chia vai** (1 lượt, `HEXUDON_ROLE_TRACE`, không ép vai): ghi mọi dòng `[role-cand]`. Kết quả cần có: các vector được xét, điểm rollout của từng vector, và vector thắng (phải là `PTPPPTP`).

**7b — Thứ hạng thật**, chạy xen kẽ theo vòng:
- Vòng 1: 64 vector, mỗi vector 1 lượt (1 vector toàn patrol, 7 vector 1 tanker, 21 vector 2 tanker, 35 vector 3 tanker), khoảng 25 phút.
- Vòng 2–3: chỉ 10 vector có điểm cao nhất ở vòng 1, cùng `PTPPPTP` và `PPPPPTP`, chạy thêm 2 lượt mỗi vector.

**Đối chứng:** `HEXUDON_ROLES_PTPPPTP` phải cho kết quả trong dải 146–150. `HEXUDON_ROLES_PPPPPTP` phải cho kết quả trong dải 151–155. Nếu lệch, đường ép vai đang sai.

**Đọc kết quả:**
- Vector tốt nhất có trung vị cao hơn `PPPPPTP` ít nhất 2: còn dư địa ngoài vector mà ×4 tình cờ chọn được.
- So với 7a:
  - Vector tốt nhất **không có** trong danh sách ứng viên: bộ sinh ứng viên (`compute_k_median_tanker_sets`, `roles.rs:53`) bỏ sót. Hướng sửa là mở rộng tập ứng viên.
  - Vector tốt nhất **có** trong danh sách nhưng xếp dưới `PTPPPTP`: rollout dự đoán sai. Hướng sửa nằm ở mô hình rollout. Đối chiếu với probe tắc đường: rollout dùng `seed_day_fast` và có mô hình lưu lượng đối thủ riêng (`roles.rs:1645-1668`).
- Ghi tương quan thứ hạng (Spearman) giữa điểm rollout của 7a và trung vị thật của 7b, trên các vector có ở cả hai.

## Kết quả Step 7 (04/12/2026)

Binary `roleoracle.exe` (`5E70BD3E…`, commit `0ead187`). Phạt tắc đường để mặc định ×1.

**7a — dự đoán của bộ chia vai:** chỉ có điểm `site=1679` chạy, xét 10 ứng viên, đều là vector 1–2 tanker. Vector được chọn là `PTPPPTP`. Lượt chạy cho 149.

**7b vòng 1 (64 vector, mỗi vector 1 lượt):**
- 0 tanker: 92. Mọi vector 3 tanker: 124–132. Vector 2 tanker tốt nhất: 152 (`TPPPTPP`).
- Vector 1 tanker phụ thuộc mạnh vào vị trí tanker: `PPPPPTP` 154, `TPPPPPP` 153, `PPTPPPP` 153, `PPPPPPT` 147, `PTPPPPP` 147, `PPPTPPP` 145, `PPPPTPP` 137.

**7b vòng 1–3 (3 lượt):**

| Vector | Lượt | Trung vị |
|---|---|---|
| `TPPPPPP` | 153, 150, 153 | 153 |
| `PPTPPPP` | 153, 151, 158 | 153 |
| `TPPPTPP` | 152, 152, 151 | 152 |
| `PPPPPTP` | 154, 150, 151 | 151 |
| `PPPPPTT` | 150, 152, 151 | 151 |
| `PPPPTTP` | 151, 150, 150 | 150 |
| `PPTPTPP` | 150, 151, 150 | 150 |
| `PPPTPPT` | 150, 150, 149 | 150 |
| `PTPPPTP` (mặc định) | 149, 148, 150 | 149 |
| `PPTTPPP` | 149, 149, 146 | 149 |
| `PPTPPTP` | 149, 145, 148 | 148 |

Đối chứng: `PTPPPTP` ép vai cho 148–150, khớp mặc định. `PPPPPTP` ép vai ở ×1 cho trung vị 151, thấp hơn 154 của ×4 (cùng vector). Có thể phạt tắc đường và vector vai cộng hưởng với nhau. Cần đo riêng.

**So dự đoán với thực tế (10 ứng viên của 7a):** Spearman giữa `daily` của rollout và điểm thật trung bình là `−0.11`, tức không tương quan.
- `PPPPPTP` bị rollout chấm thấp nhất (152) nhưng thực tế thuộc nhóm đầu.
- `PPPTPPP` và `PTPPPPP` được chấm 161 (cao nhất) nhưng thực tế chỉ 145–147.
- Rollout chấm mọi ứng viên trong khoảng 152–161 cho `daily`, trong khi thực tế dao động 137–154.
- `TPPPPPP` và `TPPPTPP` không có trong danh sách ứng viên.

**Quyết định:**
1. Cả hai nguyên nhân đều có: bộ sinh ứng viên bỏ sót vector tốt, và rollout xếp hạng không có giá trị. Sửa riêng bộ sinh ứng viên không đủ.
2. Vector tốt nhất ở ×1 hơn mặc định khoảng `+4` (153 so với 149). ×4 cùng `PPPPPTP` đã cho 154. Cần đo tổ hợp vai tốt nhất với ×4 trước khi sửa bộ chia vai.

## Tổ hợp vai × phạt tắc đường (04/12/2026)

`roleoracle.exe`, `final_m1`, 5 lượt mỗi ô, chạy xen kẽ.

| Vector | ×1 | trung vị | ×4 | trung vị |
|---|---|---|---|---|
| `PPPPPTP` | 156, 153, 144, 155, 154 | **154** | 152, 153, 149, 149, 152 | 152 |
| `PPTPPPP` | 155, 142, 155, 156, 150 | **155** | 153, 152, 151, 150, 150 | 151 |
| `TPPPPPP` | 152, 153, 147, 152, 151 | **152** | 150, 141, 152, 142, 153 | 150 |

- Khi vai đã đúng, ×4 không cộng thêm gì mà còn kém ×1 khoảng 2–4. Mức 154 của ×4 trong A/B trước là nhờ ×4 chọn được `PPPPPTP`, không phải nhờ bản thân hệ số phạt.
- **Quyết định:** bỏ hệ số phạt tắc đường. Đòn bẩy duy nhất là chọn vai. Ba vector 1 tanker tốt nhất cho trung vị 152–155 ở ×1, so với 149 của mặc định.
- Dao động mỗi vector khá lớn (tới 142–156), nên mọi so sánh vai cần ít nhất 5 lượt.

## Ép vai trên 14 bản đồ còn lại (04/12/2026)

**Bỏ tanker:** cả 14 bản đồ đều mặc định dùng đúng 1 tanker. Đổi tanker đó thành patrol làm điểm sụt mạnh ở mọi bản đồ (ví dụ `semi_m1` 95 → 55, `r1_m4` 42 → 27). Vì vậy `final_m1` là bản đồ duy nhất bộ chia vai chọn 2 tanker.

**Dời vị trí tanker** (2 lượt mỗi vị trí, so với trung vị mặc định 3 lượt):

| Bản đồ | Mặc định | Tốt nhất | Chênh |
|---|---|---|---|
| `r1_m1` | `PPPT` 41 | `PTPP`/`PPTP` 41 | 0 |
| `r1_m2` | `PPPT` 47 | `PPTP` 48 | +1 |
| `r1_m3` | `TPPP` 43 | `PPPT` 43–44 | 0 |
| `r1_m4` | `PPPT` 42 | `TPPP` 42 | 0 |
| `r1_m5` | `TPPP` 40 | `PPPT` 43 / `PTPP` 42–44 | +3 |
| `r1_m6` | `PPTP` 43 | — | 0 |
| `semi_m1` | `PPPPT` 95 | `TPPPP` 97 | +2 |
| `semi_m2` | `PTPPP` 99 | `TPPPP` 99–100 | 0 |
| `semi_m3` | `TPPPP` 89 | `PPTPP` 93 | +4 |
| `semi_m4` | `PPPTP` 89 | `PPTPP` 92 | +3 |
| `repechage_m1` | `PPTP` 55 | — | 0 |
| `repechage_m2` | `TPPP` 50 | `PPTP` 50 | 0 |
| `repechage_m3` | `PPTP` 53 | — | 0 |
| `rehearsal` | `PPPT` 48 | `PTPP`/`PPTP` 49 | +1 |

Cộng thêm `final_m1` (+4), tổng dư địa khoảng `+18` lượt loại trên 15 bản đồ. Bộ chia vai đặt tanker sai chỗ ở khoảng một nửa số bản đồ. Tiếp theo: `docs/superpowers/plans/2026-12-04-solver-role-search.md`.
