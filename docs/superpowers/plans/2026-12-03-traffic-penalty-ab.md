# HEXUDON — A/B: nhân phạt tắc đường

> **For agentic workers:** Một task, dừng sau Step 5. Phần đo (Step 6) chạy trên máy benchmark. Steps dùng checkbox (`- [ ]`).

**Câu hỏi:** chỉ tăng trọng số phạt tắc đường trong hai hàm mục tiêu thì `final_m1` có tăng điểm không?

**Bối cảnh:** probe tắc đường (`docs/superpowers/plans/2026-12-03-congestion-probe.md`, kết quả ở commit `7bf2eb5`) đo được rằng tắc đường do đội 0 tự gây ra lấy mất 3–4 lượt loại mỗi trận. Phần lớn rơi vào ngày 2–3. Trong SA, một ô bị đẩy sang `jam` chỉ bị phạt 8k–420k, so với 16M cho một lượt loại. Đây là thử nghiệm rẻ nhất: chỉ nhân trọng số, chưa sửa mô hình ngưỡng (bỏ qua lưu lượng nền của đối thủ). Nếu cách này giúp được, bước sau mới sửa mô hình.

**Phạm vi:** `rust_v2/src/solver.rs` và `rust_v2/src/polish.rs`. Mặc định (không bật cờ) phải giữ nguyên hành vi từng bit. Làm trong worktree `stageA/20261203`, nối tiếp sau `2bd7749`.

## Global Constraints

- Cờ chỉ được coi là bật khi giá trị bằng đúng `"1"`. Launcher đo chỉ đặt được giá trị `"1"`, nên liều lượng được chọn bằng hai cờ.
- Đọc biến môi trường một lần bằng `std::sync::OnceLock`, theo mẫu ở `polish.rs:1706`. Hàm mục tiêu SA chạy trong vòng nóng, nên không được gọi `std::env::var_os` mỗi lần đánh giá.
- Không thêm crate. Không sửa `rust_v2/bin/hexudon.exe`, `env.ps1` hay `launch-with-flags.ps1`.
- PowerShell 5.1: không dùng `2>&1` trên native command, không `&&`, `||`, toán tử ba ngôi hay `??`.
- Dùng đúng tên biến có trong mã thật. Nếu tên trong plan khác mã thì theo mã.

---

### Task 1: Hệ số nhân phạt tắc đường

**Files:**
- Modify: `rust_v2/src/polish.rs`, thêm hàm hệ số, và nhân `traffic_pen` trong hàm chấm điểm canonical (`polish.rs:268-270`).
- Modify: `rust_v2/src/solver.rs`, nhân `traffic_pen` trong hàm mục tiêu SA (`solver.rs:5604-5606`).

**Interfaces:**
- Produces:
  ```rust
  // polish.rs
  /// Multiplier on the traffic penalty. HEXUDON_TRAFFIC_PEN_X4 and
  /// HEXUDON_TRAFFIC_PEN_X16 multiply together (both on = x64). Default 1.
  pub(crate) fn traffic_pen_mult() -> i64
  ```

- [ ] **Step 1: Thêm `traffic_pen_mult`**

Trong `polish.rs`, đặt gần hàm đang dùng `static ENABLED: std::sync::OnceLock<bool>` (`polish.rs:1706`):

```rust
/// Multiplier on the traffic penalty. HEXUDON_TRAFFIC_PEN_X4 and
/// HEXUDON_TRAFFIC_PEN_X16 multiply together (both on = x64). Default 1.
pub(crate) fn traffic_pen_mult() -> i64 {
    static MULT: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
    *MULT.get_or_init(|| {
        let on = |n: &str| std::env::var_os(n).as_deref() == Some(std::ffi::OsStr::new("1"));
        let mut m = 1i64;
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

- [ ] **Step 2: Nhân ở hai chỗ dùng**

`polish.rs`, trong hàm chấm điểm canonical:

```rust
    let traffic_pen = (newly_jammed * jam_unit_pen
        + newly_busy * busy_unit_pen
        + road_stay_sum * road_stay_unit)
        * traffic_pen_mult();
```

`solver.rs`, trong hàm mục tiêu SA:

```rust
    let traffic_pen = (newly_jammed * jam_unit
        + newly_busy * busy_unit
        + (sim.road_stays as i64) * road_stay_unit)
        * crate::polish::traffic_pen_mult();
```

Không đổi gì khác. Hệ số mặc định là `1`, nên kết quả mặc định giữ nguyên.

- [ ] **Step 3: Kiểm biên dịch và full suite**

```powershell
. .bench/20261203-stageA/env.ps1
Test-Hex -LogName 'trafficpen-full'
```

Kỳ vọng: `0 failed`, cùng số test với commit `2bd7749` (148). Không thêm test: hệ số mặc định là 1, và full suite đã khoá hành vi mặc định.

- [ ] **Step 4: Build**

```powershell
Build-HexCandidate 'trafficpen'
```

Không chạy benchmark. Chỉ xác nhận build thành công và in hash.

- [ ] **Step 5: Commit**

```powershell
Set-Location -LiteralPath $Worktree
git add rust_v2/src/polish.rs rust_v2/src/solver.rs
git commit -m "feat(solver): scale the traffic penalty behind experiment flags"
```

- [ ] **Step 6: Đo (máy benchmark)**

Cùng binary `trafficpen.exe`, `--budget 2.0 --teams 10 --threads 16`, qua `Invoke-HexBench`. Ba nhóm chạy xen kẽ (`none`, `X4`, `X16`, rồi lặp lại) để chia đều nhiễu của máy:

| Nhóm | Cờ | `final_m1` | `semi_m2` |
|---|---|---|---|
| đối chứng | không | 5 lượt | 3 lượt |
| ×4 | `HEXUDON_TRAFFIC_PEN_X4` | 5 lượt | 3 lượt |
| ×16 | `HEXUDON_TRAFFIC_PEN_X16` | 5 lượt | 3 lượt |

Nếu ×16 tốt hơn ×4, chạy thêm ×64 (bật cả hai cờ) với 5 lượt `final_m1`.

**Đối chứng:** nhóm đối chứng phải nằm trong dải nhiễu đã biết (`final_m1` có trung vị 149, dao động 145–150).

**Đọc kết quả** (so trung vị với nhóm đối chứng):
- **Tăng ≥ 2 trên `final_m1` và `semi_m2` không giảm:** trọng số là đòn bẩy. Bước tiếp: sửa mô hình ngưỡng để tính cả lưu lượng nền lấy từ `road_state` hiện tại, rồi bỏ hệ số kinh nghiệm.
- **Tăng 0–1:** chỉ nhân trọng số là chưa đủ, vì phạt `newly_jammed` hầu như không kích hoạt khi chưa có lưu lượng nền. Bước tiếp: sửa mô hình ngưỡng trước, rồi đo lại.
- **Giảm:** phạt nặng làm mất lượt loại hôm nay nhiều hơn phần lấy lại được ở ngày sau. Ghi kèm phân rã theo ngày (`--verbose-days`, một lượt cho mỗi nhóm) để xem ngày nào mất.

## Kết quả Step 6 (03/12/2026)

Binary `trafficpen.exe` (`86095234…`, commit `50e4fd3`), ba nhóm chạy xen kẽ. File `.flags.txt` xác nhận cờ đã tới tiến trình solver.

| Nhóm | `final_m1` (5 lượt) | trung vị | `semi_m2` (3 lượt) | trung vị | vector vai `final_m1` |
|---|---|---|---|---|---|
| đối chứng | 148, 148, 149, 148, 149 | **148** | 97, 96, 96 | **96** | `PTPPPTP` |
| ×4 | 152, 151, 152, 154, 152 | **152** | 94, 97, 98 | **97** | `PPPPPTP` |
| ×16 | 148, 152, 146, 152, 154 | **152** | 100, 98, 96 | **98** | `PPTPPPP` |

- Nhóm đối chứng nằm trong dải nhiễu đã biết.
- **×4:** `+4` trung vị trên `final_m1`. Cả 5 lượt (151–154) đều cao hơn lượt tốt nhất của đối chứng (149). `semi_m2` không giảm.
- **×16:** trung vị cũng `+4`, nhưng dao động 146–154. Quá nặng thì không ổn định. Không chạy ×64.
- **Gây nhiễu kết quả:** hệ số làm đổi cả vector vai (bộ chia vai offline cũng chấm điểm qua hàm mục tiêu). ×4 dùng 6 patrol + 1 tanker thay cho 5 + 2. Phần lợi hiện là tổng của định tuyến cộng đổi vai, chưa tách riêng được.

**Quyết định:** trọng số tắc đường là đòn bẩy (đạt ngưỡng `+2`). ×4 là ứng viên.
