# HEXUDON — Kiểm chứng phạt tắc đường ×4: tách hiệu ứng, chỉnh liều, kiểm hồi quy rộng

> **For agentic workers:** Một task, dừng sau Step 6. Phần đo (Step 7) chạy trên máy benchmark. Steps dùng checkbox (`- [ ]`).

**Câu hỏi:**
1. Phần `+4` của ×4 trên `final_m1` đến từ việc định tuyến trong ngày, hay từ việc đổi vector vai (`PTPPPTP` → `PPPPPTP`)?
2. Liều nào tốt nhất trong ×2, ×4, ×8?
3. ×4 có làm hồi quy bản đồ JP nào khác không?

**Bối cảnh:** A/B ở `docs/superpowers/plans/2026-12-03-traffic-penalty-ab.md` (kết quả ở commit `5d63b39`):
- `final_m1`: đối chứng có trung vị 148, ×4 có trung vị 152 (151–154).
- `semi_m2`: không giảm.
- Hệ số đổi luôn vector vai, vì `allocate_fleet_roles_offline` (`roles.rs:1286`) chấm ứng viên bằng `score_config_plan` (`roles.rs:659`, `roles.rs:705`).

Đối thủ trong arena dùng `seed_day_fast` (`arena.rs:508`), không gọi hai hàm có `traffic_pen`. Vai của đối thủ đến từ `allocate_fleet_roles(cfg, 0.0)`. Cần log để xác nhận vai đối thủ không đổi theo cờ.

**Phạm vi:** `rust_v2/src/polish.rs` và `rust_v2/src/arena.rs`. Mặc định (không bật cờ) phải giữ nguyên hành vi từng bit. Làm trong worktree `stageA/20261203`, nối tiếp sau `50e4fd3`.

## Global Constraints

- Cờ chỉ được coi là bật khi giá trị bằng đúng `"1"`. Launcher đo chỉ đặt được giá trị `"1"`.
- Hàm mục tiêu SA chạy trong vòng nóng. Kiểm thêm chỉ được là một lần đọc `AtomicBool` với `Ordering::Relaxed`, không đọc biến môi trường.
- Không thêm crate. Không sửa `rust_v2/bin/hexudon.exe`, `env.ps1` hay `launch-with-flags.ps1`.
- PowerShell 5.1: không dùng `2>&1` trên native command, không `&&`, `||`, toán tử ba ngôi hay `??`.
- Dùng đúng tên biến có trong mã thật. Nếu tên trong plan khác mã thì theo mã.

---

### Task 1: Thêm liều ×2, cờ "chỉ trong ngày", và log vai

**Files:**
- Modify: `rust_v2/src/polish.rs` — `traffic_pen_mult` (thêm ở commit `50e4fd3`).
- Modify: `rust_v2/src/arena.rs` — `run_multi_team_arena_with_detail`, quanh lời gọi `allocate_fleet_roles_offline` và `allocate_fleet_roles` (`arena.rs:314-319` ở `2bd7749`, có thể đã dịch dòng).

**Interfaces:**
- Produces:
  ```rust
  // polish.rs
  /// While true, traffic_pen_mult() returns 1. Set by the arena around role
  /// allocation when HEXUDON_TRAFFIC_PEN_DAY_ONLY=1.
  pub(crate) static TRAFFIC_PEN_SUSPENDED: std::sync::atomic::AtomicBool;
  ```
  Cờ mới:
  - `HEXUDON_TRAFFIC_PEN_X2`: nhân 2, dùng chung với các cờ cũ. Như vậy `X2`+`X4` cho ×8.
  - `HEXUDON_TRAFFIC_PEN_DAY_ONLY`: bộ chia vai dùng ×1, lời giải từng ngày dùng hệ số đã chọn.
- Dòng stdout, chỉ khi `--verbose-days`:
  ```
  [roles] team0=<vec> rivals=<vec>
  ```

- [ ] **Step 1: Thêm liều ×2 và công tắc tạm dừng**

Trong `polish.rs`, cạnh `traffic_pen_mult`:

```rust
/// While true, traffic_pen_mult() returns 1. Set by the arena around role
/// allocation when HEXUDON_TRAFFIC_PEN_DAY_ONLY=1.
pub(crate) static TRAFFIC_PEN_SUSPENDED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
```

Sửa `traffic_pen_mult`:

```rust
pub(crate) fn traffic_pen_mult() -> i64 {
    static MULT: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
    if TRAFFIC_PEN_SUSPENDED.load(std::sync::atomic::Ordering::Relaxed) {
        return 1;
    }
    *MULT.get_or_init(|| {
        let on = |n: &str| std::env::var_os(n).as_deref() == Some(std::ffi::OsStr::new("1"));
        let mut m = 1i64;
        if on("HEXUDON_TRAFFIC_PEN_X2") {
            m *= 2;
        }
        if on("HEXUDON_TRAFFIC_PEN_X4") {
            m *= 4;
        }
        if on("HEXUDON_TRAFFIC_PEN_X16") {
            m *= 16;
        }
        m
    })
}
```

Cập nhật doc comment của hàm để ghi cả `X2`.

- [ ] **Step 2: Tạm dừng hệ số quanh bước chia vai trong arena**

Trong `run_multi_team_arena_with_detail`, bọc hai lời gọi chia vai:

```rust
    let pen_day_only = std::env::var_os("HEXUDON_TRAFFIC_PEN_DAY_ONLY").as_deref()
        == Some(std::ffi::OsStr::new("1"));
    // Role allocation runs before any day solve, so a global switch is enough here.
    if pen_day_only {
        crate::polish::TRAFFIC_PEN_SUSPENDED.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    let t0_roles = crate::roles::allocate_fleet_roles_offline(&eff_cfg);
    let rival_roles = if n_teams > 1 {
        allocate_fleet_roles(&eff_cfg, 0.0)
    } else {
        Vec::new()
    };
    if pen_day_only {
        crate::polish::TRAFFIC_PEN_SUSPENDED.store(false, std::sync::atomic::Ordering::Relaxed);
    }
    if verbose_days {
        println!("  [roles] team0={:?} rivals={:?}", t0_roles, rival_roles);
    }
```

Giữ nguyên hai lời gọi chia vai như mã thật. Chỉ thêm phần bọc và dòng log.

**Giới hạn đã biết:** công tắc là biến toàn cục. Nó đúng trong `bench-jp`, vì mỗi tiến trình chạy tuần tự một trận và bước chia vai luôn chạy trước mọi ngày. Đường thi thật (`http_client.rs`) không dùng cờ này.

- [ ] **Step 3: Kiểm biên dịch và full suite**

```powershell
. .bench/20261203-stageA/env.ps1
Test-Hex -LogName 'trafficval-full'
```

Kỳ vọng: `0 failed`, cùng số test với commit `50e4fd3` (148).

- [ ] **Step 4: Thêm test cho công tắc**

Trong `mod tests` của `polish.rs`:

```rust
    #[test]
    fn traffic_pen_mult_is_one_while_suspended() {
        use std::sync::atomic::Ordering;
        TRAFFIC_PEN_SUSPENDED.store(true, Ordering::Relaxed);
        let m = traffic_pen_mult();
        TRAFFIC_PEN_SUSPENDED.store(false, Ordering::Relaxed);
        assert_eq!(m, 1);
    }
```

Chạy lại `Test-Hex -LogName 'trafficval-full'`. Kỳ vọng: 149 test, 0 lỗi.

- [ ] **Step 5: Build**

```powershell
Build-HexCandidate 'trafficval'
```

Không chạy benchmark. Chỉ xác nhận build thành công và in hash.

- [ ] **Step 6: Commit**

```powershell
Set-Location -LiteralPath $Worktree
git add rust_v2/src/polish.rs rust_v2/src/arena.rs
git commit -m "feat(arena): add x2 dose and day-only switch for the traffic penalty"
```

- [ ] **Step 7: Đo (máy benchmark)**

Mọi lượt dùng `trafficval.exe`, `--budget 2.0 --teams 10 --threads 16`, qua `Invoke-HexBench`. Các nhóm chạy xen kẽ trong từng vòng.

**7a — Xác nhận vai** (mỗi nhóm 1 lượt `final_m1` với `--verbose-days`, chạy trực tiếp như các probe trước): đối chứng, ×4, ×4 `DAY_ONLY`.
- Đối chứng phải có `team0` = `PTPPPTP`, ×4 có `PPPPPTP`, ×4 `DAY_ONLY` có lại `PTPPPTP`.
- `rivals` phải giống hệt nhau ở cả ba nhóm. Nếu khác, cờ đã lọt vào đối thủ và kết quả A/B trước bị nhiễu.

**7b — Tách hiệu ứng và chỉnh liều trên `final_m1`** (5 lượt mỗi nhóm):

| Nhóm | Cờ |
|---|---|
| đối chứng | không |
| ×2 | `X2` |
| ×4 | `X4` |
| ×8 | `X2`, `X4` |
| ×4 chỉ trong ngày | `X4`, `DAY_ONLY` |

Cách đọc:
- `×4 DAY_ONLY` ≈ `×4`: phần lợi đến từ định tuyến. Vai cũ vẫn dùng được.
- `×4 DAY_ONLY` ≈ đối chứng: phần lợi đến từ việc đổi vai. Bước sau sẽ nằm ở bộ chia vai, không ở hàm mục tiêu ngày.
- Ở giữa: cả hai cùng góp phần.
- Liều tốt nhất là nhóm có trung vị cao nhất **và** khoảng dao động không rộng hơn đối chứng quá 2 lượt.

**7c — Kiểm hồi quy rộng** (đối chứng và liều tốt nhất ở 7b, mỗi nhóm 3 lượt mỗi bản đồ). 15 bản đồ thi: `r1_m1`–`r1_m6`, `semi_m1`–`semi_m4`, `repechage_m1`–`repechage_m3`, `rehearsal`, `final_m1`. Bỏ `example_config` và `sample_*`.

Ghi cho mỗi bản đồ trung vị số lượt loại của hai nhóm, cùng vector vai.

**Tiêu chí đổi mặc định:**
- Tổng trung vị trên 15 bản đồ tăng.
- Không bản đồ nào giảm quá 1 lượt so với đối chứng.
- `final_m1` vẫn giữ được ít nhất `+2`.

Đạt cả ba thì bước tiếp là sửa mô hình ngưỡng (lưu lượng nền từ `road_state`) và so với hệ số đã chọn. Bản thắng sẽ thành mặc định trong một plan riêng, bản này chưa đổi mặc định.

## Kết quả Step 7a–7b (03/12/2026)

Binary `trafficval.exe` (`4AFD81CA…`, commit `940b9bd`).

**7a — vai:** đạt. `team0`: đối chứng `PTPPPTP`, ×4 `PPPPPTP`, ×4 `DAY_ONLY` `PTPPPTP`. `rivals` giống hệt nhau ở cả ba nhóm (`[0,0,1,1,0,0,0]`), nên cờ không lọt vào đối thủ.

**7b — `final_m1`, 5 lượt mỗi nhóm, chạy xen kẽ:**

| Nhóm | Vai | Lượt | Trung vị |
|---|---|---|---|
| đối chứng | `PTPPPTP` | 146, 150, 149, 148, 148 | **148** |
| ×2 | `PTPPPTP` | 148, 147, 149, 147, 148 | **148** |
| ×4 | `PPPPPTP` | 155, 152, 154, 155, 151 | **154** |
| ×8 | `PPTPPPP` | 149, 150, 153, 149, 151 | **150** |
| ×4 `DAY_ONLY` | `PTPPPTP` | 149, 149, 147, 149, 149 | **149** |

- ×4 `DAY_ONLY` ≈ đối chứng (`+1`, nằm trong nhiễu). ×2, vốn không đổi vai, cũng ≈ đối chứng.
- **Toàn bộ phần lợi đến từ vector vai `PPPPPTP`**, không đến từ việc định tuyến trong ngày. Riêng phạt tắc đường trong lời giải từng ngày gần như không có tác dụng.
- Liều chỉ quan trọng ở chỗ nó làm bộ chia vai chọn vector nào: ×4 chọn `PPPPPTP` (154), ×8 chọn `PPTPPPP` (150).

**Quyết định:** dừng 7c. Hệ số phạt tắc đường không phải đòn bẩy. Đòn bẩy là bộ chia vai: nó chọn `PTPPPTP`, trong khi `PPPPPTP` hơn khoảng 6 lượt loại trên `final_m1`. Bước tiếp là đo trực tiếp thứ hạng thật của các vector vai, rồi so với thứ hạng mà bộ chia vai dự đoán.
