# HEXUDON Chặng A — Bật Tối Ưu Xuyên Ngày Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Làm cho cơ chế nhìn trước ngày mai của HEXUDON thực sự chạy và thực sự quyết được kế hoạch trên phòng nhiều đội, đưa trung vị lượt loại `final_m1` từ `149` lên ít nhất `152`.

**Architecture:** Năm thay đổi độc lập trong `rust_v2/src/solver.rs`, mỗi thay đổi sau một biến môi trường opt-in riêng để A/B tách được nguyên nhân. Tám hàm thuần nhỏ và một enum được trích ra khỏi thân hàm khổng lồ để có chỗ bám cho unit test. Không thêm file, không thêm crate.

**Tech Stack:** Rust 2021, `std` thuần (không crate ngoài), PowerShell 5.1, cargo `stable-x86_64-pc-windows-gnu` với target `x86_64-pc-windows-gnullvm`, LLVM-MinGW UCRT.

**Spec:** [docs/superpowers/specs/2026-12-03-cross-day-rollout-activation-design.md](../specs/2026-12-03-cross-day-rollout-activation-design.md) (commit `56cd333`)

## Quan hệ với plan Giai đoạn 1 + 2

Plan này **chồng một phần** với [plan Giai đoạn 1 + 2](2026-12-02-stage1-2-foundation-and-speed.md). Ranh giới sở hữu:

- Dòng 170 của plan đó đã quy định công thức dự trữ `(budget_ms * 0.08).clamp(15.0, 180.0)`. **Task 1 dưới đây thực thi đúng dòng đó**, cộng thêm một ràng buộc plan đó không nêu: vị từ quyết định cấp ngân sách phải là *cùng một* biểu thức với vị từ ở điểm gọi. Thiếu ràng buộc đó thì thời gian bị giữ lại rồi không ai dùng.
- Task 3 của plan đó còn chứa `DaySolveSummary::rollout_selected` và điều kiện chấp nhận Phase-2 trong `http_client.rs` và `arena.rs`. Phần đó **không** thuộc plan này và vẫn do plan đó sở hữu. Không làm lại ở đây.
- Các task còn lại của plan đó (đồng bộ traffic đa đội, Pareto pop-time, HXCL v2, và toàn bộ Giai đoạn 2 tăng tốc) **không** là tiền đề của plan này. Lý do hoãn phần tăng tốc nằm ở Global Constraints.

## Global Constraints

- Mốc nền là `rust_v2/bin/hexudon.exe` SHA-256 `24372205dfa390e5881e043abf0439816f1ab1d0ee43dc0abf0be8e50ffbf5f1`, commit `3fadd28`, **không** kèm 18 file đang sửa trên working tree. Bộ 18 file đó hồi quy `final_m1` (trung vị lượt loại `149 → 148`, udon `167 → 160`) nên không được dùng làm mốc.
- Giữ các bất biến: `HK_MAX_K = 13`, `SA_HK_MAX_K = 10`, `VND_HK_MAX_K = 11`, `size_of::<EvalCacheSlot>() == 64`. Không làm phình `SolverProblem`.
- Không trừ `spot_stock` xuyên ngày. Kho nạp lại đầy `cfg.spot_stock` đầu mỗi ngày theo luật.
- Mọi phép đo phụ thuộc thời gian chạy qua `hexudon-check timed --wait .bench/agy-research/benchmark.lock`. Một artifact riêng cho mỗi lượt. Thiếu dữ liệu là `PENDING`, không phải pass.
- **`hexudon-check timed` gỡ mọi biến `HEXUDON_*` khỏi tiến trình con** (`rust_v2/src/bin/hexudon-check.rs`, bản commit dòng 282–284). Đặt `$env:HEXUDON_X` rồi gọi `timed` thẳng thì cờ **không** tới solver và phép đo âm thầm đo cấu hình tắt cờ. `Invoke-HexBench` ở Task 0 tự chuyển các cờ đang bật trong shell qua `launch-with-flags.ps1`, là con của `timed` và tự đặt cờ, rồi ghi bộ cờ vào `<Tag>.json.flags.txt`. Không gọi `timed` trực tiếp khi cần cờ.
- Dao động đã đo ở `2 s` trên `final_m1`: trung vị `149`, dải `145–150` qua mười lượt. Một lượt đơn lẻ không nói lên gì.
- Mỗi task một biến môi trường opt-in riêng theo thông lệ `experiment_enabled`, mặc định **tắt**. Chỉ Task 6 mới đổi mặc định, và chỉ khi cổng pass.
- **Không làm hạng mục tăng tốc.** Spec mục 1.1 đo được `28,5` lần tính toán chỉ đổi `149` thành `150`, nên mục tiêu `1,8x` của Giai đoạn 2 đổi được lượng không đo nổi.
- **PowerShell 5.1:** không dùng `2>&1` trên native command — nó bọc stderr thành `NativeCommandError` và làm `$?` thành `$false` dù exit code `0`. Ghi stderr ra file. Không dùng `&&`, `||`, toán tử ba ngôi, hay `??`.
- Không sửa `rust_v2/bin/hexudon.exe` ngoài bước phát hành ở Task 6.

---

## Phạm vi theo file

| File | Trách nhiệm trong plan này |
| --- | --- |
| `rust_v2/src/solver.rs` | Toàn bộ thay đổi. Trích tám hàm thuần và một enum ở cấp module; sửa 5 khiếm khuyết trong `select_crowd_fast_rollout` và lớp bọc `apply_crowd_fast_rollout_stage`; thêm 8 test vào `mod tests` có sẵn (Task 1 một, Task 2 bốn, Task 3 một, Task 4 một, Task 5 một). |

Không tạo file nguồn mới. Kho này đặt test inline trong từng module (`solver.rs` đang có khoảng 150 test như vậy), nên test mới đi vào `mod tests` của `solver.rs` theo đúng thông lệ đó.

Tám hàm được trích không phải để trang trí. Chúng là điều kiện để test được: quỹ thời gian hiện tính inline trong một `let` dài giữa thân hàm hơn 2000 dòng, và vòng chấm ngày mai hiện không có chỗ bám nào để kiểm riêng từng nhánh thoát.

## Thứ tự task và lý do

Thứ tự **không** theo thứ tự mục trong spec. Khiếm khuyết 2.1 đi trước vì Task 4 cần quỹ thời gian để chấm nhiều hơn 2 ứng viên. Nó **không** phải thứ đang tắt rollout: spec mục 1.3 (bản đính chính) đo được rollout đã chạy cả 6 ngày với khoảng `10 ms` mỗi lần. Khiếm khuyết 2.4 đi sau 2.2 và trước 2.3, vì nhánh hết hạn của nó chỉ thành vấn đề khi trần ứng viên được nâng.

Một chỉnh so với spec, phát hiện khi đọc lại mã: nhánh `!next_tr.valid` ở `solver.rs:11408` thực tế hiếm khi chạy, vì `seed_day_fast` sinh kế hoạch rồi `simulate_day_trace` kiểm chính kế hoạch đó, và một kế hoạch chỉ-chờ vẫn hợp lệ. Nên tác động đo được của khiếm khuyết 2.4 nằm ở hai nhánh **hết hạn**; nhánh không hợp lệ là phòng thủ. Task 3 xử lý cả ba nhưng chỉ đặt kỳ vọng điểm cho nhánh hết hạn.

| Task | Khiếm khuyết spec | Biến môi trường | Kỳ vọng điểm |
| --- | --- | --- | --- |
| 0 | — | — | Dựng run, dựng lại mốc nền |
| 1 | 2.1 quỹ thời gian, quan hệ kéo theo | `HEXUDON_ROLLOUT_BUDGET` | Cấp thời gian cho Task 4. Một mình không đổi điểm. |
| 2 | 2.2 nới lọc số loại, cả ở bộ chọn lẫn lớp bọc | `HEXUDON_ROLLOUT_RELAX_CHAINS` | Task đổi hành vi chính |
| 3 | 2.4 thoát sớm không phá kết quả | `HEXUDON_ROLLOUT_KEEP_PARTIAL` | Chỉ unit test. Điểm đo cùng Task 4. |
| 4 | 2.3 trần ứng viên theo ngân sách | `HEXUDON_ROLLOUT_WIDE` | Cộng hưởng với Task 2 và 3 |
| 5 | 2.5 kịch bản giao thông thận trọng | `HEXUDON_ROLLOUT_PESSIMISTIC` | Tuỳ chọn, đo riêng |
| 6 | — | Bật tất cả cờ đã thắng | Cổng đo và phát hành |

---

### Task 0: Dựng run, toolchain, và dựng lại mốc nền

**Files:**
- Create: `.bench/20261203-stageA/env.ps1`
- Create: `.bench/20261203-stageA/manifest.json`

**Interfaces:**
- Consumes: không có.
- Produces: nạp bằng `. .bench/20261203-stageA/env.ps1` thì có biến `$Source`, `$RunRoot`, `$Worktree`, `$BinDir`, `$Lock`, `$Check`, `$Manifest` và ba hàm:
  - `Test-Hex [-Filter <string>] [-LogName <string>]`
  - `Build-HexCandidate -Name <string>` → in `<sha256>  <name>.exe`
  - `Invoke-HexBench -Exe <path> -Map <string> -Tag <string> [-Budget <string>]` → in dòng bảng bench của map đó

- [ ] **Step 1: Tạo worktree sạch từ commit mốc nền**

Chạy từ repo root của checkout gốc. Dùng `3fadd28`, không dùng working tree, theo Global Constraints.

```powershell
$ErrorActionPreference = 'Stop'
function Invoke-Git { & git @args; if ($LASTEXITCODE -ne 0) { throw "git failed ($LASTEXITCODE): $args" } }
$Source = (Invoke-Git rev-parse --show-toplevel).Trim()
$RunRoot = Join-Path $Source '.bench/20261203-stageA'
$Worktree = Join-Path $RunRoot 'src'
$BinDir = Join-Path $RunRoot 'bin'
New-Item -ItemType Directory -Path $RunRoot, $BinDir -Force | Out-Null
Invoke-Git -C $Source worktree add -b 'stageA/20261203' $Worktree 3fadd28
$VnDir = Join-Path $Worktree '.bench/vn'
New-Item -ItemType Directory -Path $VnDir -Force | Out-Null
foreach ($f in @('practice_maps.json', 'mock_contest_maps.json')) {
    Copy-Item -LiteralPath (Join-Path $Source ".bench/vn/$f") -Destination $VnDir
}
# timed strips HEXUDON_* from its child; Invoke-HexBench forwards flags through this launcher.
Copy-Item -LiteralPath (Join-Path $Source '.bench/20261203-real-budget/launch-with-flags.ps1') -Destination $RunRoot
Invoke-Git -C $Worktree status --short
```

Kỳ vọng: `git status --short` không in gì. Worktree sạch ở `3fadd28`.

- [ ] **Step 2: Ghi `env.ps1`**

```powershell
$EnvFile = Join-Path $RunRoot 'env.ps1'
@'
$Source = (& git rev-parse --show-toplevel).Trim()
$RunRoot = Join-Path $Source '.bench/20261203-stageA'
$Worktree = Join-Path $RunRoot 'src'
$BinDir = Join-Path $RunRoot 'bin'
$Lock = Join-Path $Source '.bench/agy-research/benchmark.lock'
$Check = Join-Path $Source 'rust_v2/bin/hexudon-check.exe'
$Clang = Get-ChildItem -Path @(
    "$env:LOCALAPPDATA\Microsoft\WinGet\Packages\MartinStorsjo.LLVM-MinGW.UCRT*\llvm-mingw*\bin\clang++.exe",
    "$env:LOCALAPPDATA\Programs\llvm-mingw*\bin\clang++.exe",
    'C:\llvm-mingw*\bin\clang++.exe'
) -ErrorAction SilentlyContinue | Select-Object -First 1
if (-not $Clang) { throw 'LLVM-MinGW UCRT clang++ not found.' }
$env:PATH = "$($Clang.DirectoryName);$env:USERPROFILE\.cargo\bin;$env:PATH"
$env:CARGO_TARGET_DIR = Join-Path $RunRoot 'target'
$Manifest = Join-Path $Worktree 'rust_v2/Cargo.toml'

function Test-Hex {
    param([string]$Filter = '', [string]$LogName = 'test')
    $a = @('+stable-x86_64-pc-windows-gnu','test','--release','--manifest-path',$Manifest,
           '--target','x86_64-pc-windows-gnullvm')
    if ($Filter) { $a += $Filter }
    $a += @('--','--test-threads=1')
    & cargo @a 1> (Join-Path $RunRoot "$LogName.stdout.log") 2> (Join-Path $RunRoot "$LogName.stderr.log")
    if ($LASTEXITCODE -ne 0) { throw "cargo test failed ($LASTEXITCODE): see $LogName.stderr.log" }
    Get-Content (Join-Path $RunRoot "$LogName.stdout.log") | Select-String -Pattern 'test result:' | ForEach-Object { $_.Line }
}

function Build-HexCandidate {
    param([Parameter(Mandatory=$true)][string]$Name)
    $Prior = $env:RUSTFLAGS
    $env:RUSTFLAGS = '-C target-cpu=native -C link-arg=-static'
    & cargo +stable-x86_64-pc-windows-gnu build --release --bin hexudon --bin hexudon-check `
        --manifest-path $Manifest --target x86_64-pc-windows-gnullvm `
        1> (Join-Path $RunRoot "build-$Name.stdout.log") 2> (Join-Path $RunRoot "build-$Name.stderr.log")
    $code = $LASTEXITCODE
    $env:RUSTFLAGS = $Prior
    if ($code -ne 0) { throw "cargo build failed ($code): see build-$Name.stderr.log" }
    $rel = Join-Path $env:CARGO_TARGET_DIR 'x86_64-pc-windows-gnullvm/release'
    Copy-Item (Join-Path $rel 'hexudon.exe') (Join-Path $BinDir "$Name.exe") -Force
    "{0}  {1}.exe" -f (Get-FileHash -Algorithm SHA256 (Join-Path $BinDir "$Name.exe")).Hash, $Name
}

function Invoke-HexBench {
    param(
        [Parameter(Mandatory=$true)][string]$Exe,
        [Parameter(Mandatory=$true)][string]$Map,
        [Parameter(Mandatory=$true)][string]$Tag,
        [string]$Budget = '2.0'
    )
    $Report = Join-Path $RunRoot "$Tag.json"
    if (Test-Path -LiteralPath $Report) { throw "Report already exists: $Report" }
    # hexudon-check timed strips every HEXUDON_* variable from its child, so a
    # flag set in this shell never reaches the solver. Forward the flags that are
    # on through the launcher, which is the timed child and sets them itself.
    $Flags = @(Get-ChildItem Env: | Where-Object { $_.Name -like 'HEXUDON_*' -and $_.Value -eq '1' } |
        ForEach-Object { $_.Name } | Sort-Object) -join ','
    # Not '-': powershell -File binds a bare '-' as an empty-named parameter and fails.
    if (-not $Flags) { $Flags = 'none' }
    $Flags | Out-File "$Report.flags.txt" -Encoding utf8
    $Launcher = Join-Path $RunRoot 'launch-with-flags.ps1'
    $PsExe = (Get-Process -Id $PID).Path
    & $Check timed --wait $Lock -- $PsExe -NoProfile -ExecutionPolicy Bypass -File $Launcher $Flags $Exe `
        bench-jp --maps $Map --teams 10 --threads 16 --budget $Budget --out $Report `
        1> "$Report.stdout.log" 2> "$Report.stderr.log"
    if ($LASTEXITCODE -ne 0) { throw "bench failed ($LASTEXITCODE): $Tag" }
    if (-not (Test-Path -LiteralPath $Report)) { throw "Missing report: $Tag" }
    (Get-Content "$Report.stdout.log" | Select-String -Pattern "^\s*$Map\s+\|").Line
}
'@ | Out-File -FilePath $EnvFile -Encoding utf8
. $EnvFile
```

- [ ] **Step 3: Chạy test suite mốc nền**

```powershell
Test-Hex -LogName 'test-b0'
```

Kỳ vọng: các dòng `test result: ok.`, `0 failed`. Tổng khoảng `154` test (`148` lib, `5` bin, `1` checker). Ghi **số thực tế** vào manifest ở Step 5; nếu khác tài liệu thì tin số thực tế.

- [ ] **Step 4: Build mốc nền và dựng lại điểm `final_m1`**

```powershell
Build-HexCandidate 'b0'
foreach ($rep in 1..3) { Invoke-HexBench -Exe (Join-Path $BinDir 'b0.exe') -Map 'final_m1' -Tag "b0-final_m1-r$rep" }
foreach ($rep in 1..3) { Invoke-HexBench -Exe (Join-Path $BinDir 'b0.exe') -Map 'semi_m2' -Tag "b0-semi_m2-r$rep" }
```

Kỳ vọng `final_m1`: trung vị cột `daily/ceil` là `149/175`, từng lượt trong dải `145–150` đã đo, cột `inv` đọc `0`. Hash của `b0.exe` build lại khác bản đã nghiệm thu `24372205` vì build không tái lập từng byte; đó không phải lỗi. Dùng chính `b0.exe` này làm mốc A/B, vì ứng viên build cùng toolchain — so cùng loại với cùng loại. Đã đo: `149, 145, 150`, trung vị `149`. Nếu trung vị lệch khỏi `149` quá `1`, **dừng và báo**.

Sau đó chạy đối chứng dương cho đường chuyển cờ. Bắt buộc: nếu cờ không tới solver thì mọi phép đo sau âm thầm đo cấu hình tắt cờ.

```powershell
$env:HEXUDON_PHASE_TRACE = '1'
Invoke-HexBench -Exe (Join-Path $BinDir 'b0.exe') -Map 'final_m1' -Tag 'b0-flag-probe'
Remove-Item Env:\HEXUDON_PHASE_TRACE
(Get-Content (Join-Path $RunRoot 'b0-flag-probe.json.stderr.log') | Select-String -Pattern '^\[crowd-rollout\]').Count
```

Kỳ vọng: `6`, một dòng cho mỗi ngày không phải ngày cuối của `final_m1`. `0` nghĩa là cờ không tới solver — dừng và sửa `Invoke-HexBench` trước khi đo gì khác. Đã đo: `6`.

Kỳ vọng `semi_m2`: cột `daily/ceil` quanh `98/108`, `inv` đọc `0`. Ghi lại làm mốc holdout.

- [ ] **Step 5: Ghi manifest**

```powershell
$m = [ordered]@{
    base_commit  = (& git -C $Worktree rev-parse HEAD).Trim()
    cargo        = (& cargo +stable-x86_64-pc-windows-gnu --version)
    rustc        = (& rustc --version)
    target       = 'x86_64-pc-windows-gnullvm'
    target_cpu   = 'native'
    clang_dir    = $Clang.DirectoryName
    host         = $env:COMPUTERNAME
    bench_config = 'bench-jp --teams 10 --threads 16 --budget 2.0'
    recorded_on  = (Get-Date -Format 'yyyy-MM-dd')
    test_count   = 0
    binaries     = @{}
}
Get-ChildItem $BinDir -Filter *.exe | ForEach-Object { $m.binaries[$_.Name] = (Get-FileHash -Algorithm SHA256 $_.FullName).Hash }
$m | ConvertTo-Json -Depth 4 | Out-File (Join-Path $RunRoot 'manifest.json') -Encoding utf8
Get-Content (Join-Path $RunRoot 'manifest.json')
```

Sửa `test_count` thành số đọc được ở Step 3.

- [ ] **Step 6: Commit**

```powershell
Set-Location -LiteralPath $Worktree
git add -A
git commit -m "chore(stageA): record baseline manifest and bench environment"
```

---

### Task 1: Quỹ thời gian rollout và quan hệ kéo theo (spec 2.1)

Thực thi dòng 170 của plan `2026-12-02`, cộng ràng buộc: **có quỹ thì rollout phải chạy**, nhưng rollout vẫn chạy khi không có quỹ — đúng như hành vi cũ. **Không** làm phần `rollout_selected` và chấp nhận Phase-2 của plan đó.

**Nếu đã làm theo bản cũ của task này** (commit `de77772` trở về trước, dùng *cùng* một vị từ ở hai chỗ): bản cũ tắt rollout trong cấu hình mặc định, vì vị từ đó chứa cờ opt-in. Phần chênh cần làm: thêm `crowd_rollout_runs` (Step 3), viết lại `crowd_rollout_eligible` để gọi nó, đổi `use_crowd_rollout` sang `crowd_rollout_runs` (Step 5), và thay test bằng test ở Step 1.

**Files:**
- Modify: `rust_v2/src/solver.rs` — thêm hai hàm thuần ngay sau `experiment_enabled` (`solver.rs:1426-1428`); sửa biểu thức `lookahead_reserve_ms` tại `solver.rs:9161-9169`; sửa `use_crowd_rollout` tại `solver.rs:9880-9883`.
- Test: `rust_v2/src/solver.rs` — `mod tests`.

**Interfaces:**
- Consumes: `fn experiment_enabled(name: &str) -> bool` tại `solver.rs:1426`.
- Produces:
  ```rust
  pub(crate) fn crowd_rollout_runs(
      use_solo_lookahead: bool, is_last_day: bool, players: i32, disabled: bool,
  ) -> bool

  pub(crate) fn crowd_rollout_eligible(
      use_solo_lookahead: bool, is_last_day: bool, players: i32,
      time_budget_ms: f64, disabled: bool, budget_opt_in: bool,
  ) -> bool

  pub(crate) fn crowd_rollout_reserve_ms(
      use_solo_lookahead: bool, is_last_day: bool, players: i32,
      time_budget_ms: f64, disabled: bool, budget_opt_in: bool,
  ) -> f64
  ```
  Task 4 gọi `crowd_rollout_reserve_ms` để suy ra trần ứng viên.

- [ ] **Step 1: Write the failing test**

Thêm vào `mod tests` của `solver.rs`:

```rust
#[test]
fn crowd_rollout_reserve_implies_rollout_runs() {
    // (use_solo, is_last, players, budget_ms, disabled, opt_in, expect_runs, expect_reserve)
    let cases = [
        (false, false, 10, 2000.0, false, true, true, true),
        // Opt-in off must keep the legacy behaviour: the rollout still runs, unfunded.
        // The first version of this task broke exactly this case.
        (false, false, 10, 2000.0, false, false, true, false),
        (false, false, 10, 299.0, false, true, true, false),  // below the 300 ms floor: runs, unfunded
        (false, false, 10, 2000.0, true, true, false, false), // HEXUDON_DISABLE_CROWD_ROLLOUT wins
        (false, false, 1, 2000.0, false, true, false, false), // solo uses solo lookahead
        (false, true, 10, 2000.0, false, true, false, false), // last day has no tomorrow
        (true, false, 10, 2000.0, false, true, false, false), // solo lookahead already reserved
    ];
    for &(solo, last, players, budget, off, opt_in, want_runs, want_reserve) in &cases {
        let runs = crowd_rollout_runs(solo, last, players, off);
        let reserve = crowd_rollout_reserve_ms(solo, last, players, budget, off, opt_in);
        assert_eq!(runs, want_runs, "runs mismatch: solo={solo} last={last} players={players} off={off}");
        assert_eq!(reserve > 0.0, want_reserve, "reserve mismatch: budget={budget} opt_in={opt_in}");
        // Reserved time must never be withheld from a rollout that does not run.
        assert!(!(reserve > 0.0) || runs, "reserve without a running rollout: budget={budget}");
    }
    // 8% of the budget, clamped to [15, 180].
    assert_eq!(crowd_rollout_reserve_ms(false, false, 10, 2000.0, false, true), 160.0);
    assert_eq!(crowd_rollout_reserve_ms(false, false, 10, 300.0, false, true), 24.0);
    assert_eq!(crowd_rollout_reserve_ms(false, false, 10, 100_000.0, false, true), 180.0);
}
```

- [ ] **Step 2: Run test to verify it fails**

```powershell
. .bench/20261203-stageA/env.ps1
Test-Hex -Filter 'crowd_rollout_reserve_implies_rollout_runs' -LogName 't1-fail'
```

Kỳ vọng: `cargo test failed`, log chứa `cannot find function 'crowd_rollout_runs' in this scope`.

- [ ] **Step 3: Write minimal implementation**

Thêm ngay sau `experiment_enabled` tại `solver.rs:1428`:

```rust
/// Unchanged legacy condition: whether the crowd rollout runs at all. It runs
/// without reserved time, as measured in the spec section 1.3.
#[inline]
pub(crate) fn crowd_rollout_runs(
    use_solo_lookahead: bool,
    is_last_day: bool,
    players: i32,
    disabled: bool,
) -> bool {
    !disabled && !use_solo_lookahead && !is_last_day && players > 1
}

/// Whether the rollout also gets reserved time. Strictly narrower than
/// `crowd_rollout_runs`, so a positive reserve always has a rollout to spend it.
#[inline]
pub(crate) fn crowd_rollout_eligible(
    use_solo_lookahead: bool,
    is_last_day: bool,
    players: i32,
    time_budget_ms: f64,
    disabled: bool,
    budget_opt_in: bool,
) -> bool {
    budget_opt_in
        && time_budget_ms >= 300.0
        && crowd_rollout_runs(use_solo_lookahead, is_last_day, players, disabled)
}

#[inline]
pub(crate) fn crowd_rollout_reserve_ms(
    use_solo_lookahead: bool,
    is_last_day: bool,
    players: i32,
    time_budget_ms: f64,
    disabled: bool,
    budget_opt_in: bool,
) -> f64 {
    if crowd_rollout_eligible(
        use_solo_lookahead,
        is_last_day,
        players,
        time_budget_ms,
        disabled,
        budget_opt_in,
    ) {
        (time_budget_ms * 0.08).clamp(15.0, 180.0)
    } else {
        0.0
    }
}
```

- [ ] **Step 4: Run test to verify it passes**

```powershell
Test-Hex -Filter 'crowd_rollout_reserve_implies_rollout_runs' -LogName 't1-pass'
```

Kỳ vọng: `test result: ok. 1 passed`.

- [ ] **Step 5: Nối vào đường chạy thật**

Tại `solver.rs:9161`, thay biểu thức `lookahead_reserve_ms`. Giữ nguyên nhánh solo:

```rust
    let rollout_disabled = experiment_enabled("HEXUDON_DISABLE_CROWD_ROLLOUT");
    let rollout_budget_opt_in = experiment_enabled("HEXUDON_ROLLOUT_BUDGET");
    let lookahead_reserve_ms = if use_solo_lookahead {
        if prob.next_day_steps <= 70 {
            (time_budget_ms * 0.165).clamp(90.0, 340.0)
        } else {
            (time_budget_ms * 0.115).clamp(60.0, 260.0)
        }
    } else {
        crowd_rollout_reserve_ms(
            use_solo_lookahead,
            prob.is_last_day,
            prob.players,
            time_budget_ms,
            rollout_disabled,
            rollout_budget_opt_in,
        )
    };
```

Tại `solver.rs:9880-9883`, thay biểu thức `use_crowd_rollout` bằng `crowd_rollout_runs`. **Không** dùng `crowd_rollout_eligible` ở đây: vị từ đó chứa cờ opt-in, nên khi cờ tắt nó tắt luôn rollout — mất khoảng một lượt loại và sáu udon trên `final_m1`, theo spec mục 1.3.

```rust
    let use_crowd_rollout = crowd_rollout_runs(
        use_solo_lookahead,
        prob.is_last_day,
        prob.players,
        rollout_disabled,
    );
```

- [ ] **Step 6: Run the full suite**

```powershell
Test-Hex -LogName 't1-full'
```

Kỳ vọng: `0 failed`, số test bằng Task 0 Step 3 cộng `1`.

- [ ] **Step 7: Đo đối chứng cờ tắt rồi cờ bật**

```powershell
Build-HexCandidate 't1'
$env:HEXUDON_PHASE_TRACE = '1'
Invoke-HexBench -Exe (Join-Path $BinDir 't1.exe') -Map 'final_m1' -Tag 't1-off-probe'
Remove-Item Env:\HEXUDON_PHASE_TRACE
(Get-Content (Join-Path $RunRoot 't1-off-probe.json.stderr.log') | Select-String -Pattern '^\[crowd-rollout\]').Count
foreach ($rep in 1..3) { Invoke-HexBench -Exe (Join-Path $BinDir 't1.exe') -Map 'final_m1' -Tag "t1-off-final_m1-r$rep" }
$env:HEXUDON_ROLLOUT_BUDGET = '1'
foreach ($rep in 1..3) { Invoke-HexBench -Exe (Join-Path $BinDir 't1.exe') -Map 'final_m1' -Tag "t1-on-final_m1-r$rep" }
Remove-Item Env:\HEXUDON_ROLLOUT_BUDGET
```

Kỳ vọng cờ tắt: đếm dòng `[crowd-rollout]` ra `6`, và trung vị `149/175`. Đây là bằng chứng rollout vẫn chạy khi chưa có quỹ, tức thay đổi không làm gì khi chưa bật. Đếm ra `0`, hoặc trung vị về `148`, nghĩa là thay đổi đã tắt rollout mặc định: dừng và sửa Step 5.

Kỳ vọng cờ bật: điểm **không đổi**. Task này chỉ cấp thời gian; rollout đã chạy được bằng khoảng `10 ms` sẵn có, và vẫn bị lọc số loại chặn (Task 2) cùng trần `2` ứng viên (Task 4). Ghi số làm đối chứng, **không** coi là trượt.

- [ ] **Step 8: Commit**

```powershell
Set-Location -LiteralPath $Worktree
git add rust_v2/src/solver.rs
git commit -m "fix(solver): fund the crowd rollout reserve only where the rollout runs"
```

---

### Task 2: Nới lọc số loại hôm nay (spec 2.2)

**Files:**
- Modify: `rust_v2/src/solver.rs:11286-11308` trong `select_crowd_fast_rollout`; cổng nhận trong lớp bọc `apply_crowd_fast_rollout_stage` tại `solver.rs:11187-11202`; thêm hai hàm thuần ngay trước `fn select_crowd_fast_rollout` (`solver.rs:11242`).
- Test: `rust_v2/src/solver.rs` — `mod tests`.

**Interfaces:**
- Consumes: không có hàm mới từ Task 1 (chỉ dùng chung đường chạy).
- Produces:
  ```rust
  pub(crate) fn rollout_candidate_admissible(
      best_new_chains: i32, best_daily_chains: i32,
      cand_new_chains: i32, cand_daily_chains: i32, relax: bool,
  ) -> bool
  ```
  Cả hai tham số chuỗi là `i32` vì `BitMask256::popcount_andnot` tại `grid.rs:148` trả `i32`.
  ```rust
  pub(crate) fn rollout_accepts_pick(
      pick_new: i32, pick_daily: i32, best_new: i32, best_daily: i32, relax: bool,
  ) -> bool
  ```

- [ ] **Step 1: Write the failing test**

```rust
#[test]
fn rollout_never_trades_a_match_new_chain() {
    // Criterion 1 is irreversible: a chain never collected in the match is lost
    // for good, so admission keeps it strictly equal in both modes.
    for relax in [false, true] {
        assert!(!rollout_candidate_admissible(3, 20, 2, 25, relax));
        assert!(!rollout_candidate_admissible(3, 20, 4, 20, relax));
        assert!(rollout_candidate_admissible(3, 20, 3, 20, relax));
    }
}

#[test]
fn rollout_admits_one_fewer_daily_chain_only_when_relaxed() {
    assert!(!rollout_candidate_admissible(0, 20, 0, 19, false));
    assert!(rollout_candidate_admissible(0, 20, 0, 19, true));
    // Two fewer is never admissible: the 0.85 discount cannot repay it.
    assert!(!rollout_candidate_admissible(0, 20, 0, 18, true));
    // More daily chains today is always admissible.
    assert!(rollout_candidate_admissible(0, 20, 0, 21, true));
}

#[test]
fn rollout_needs_two_next_day_chains_to_give_up_one_today() {
    // canonical_plan_score (polish.rs:336) and score_config_plan (polish.rs:375)
    // both delegate to score_canonical_inner, so a daily chain is 16_000_000 in
    // each. Giving up one today costs 16_000_000 while the rollout repays only
    // 0.85 of tomorrow. This test pins that the relaxation stays conservative.
    let chain = 16_000_000i64;
    let combined = |today: i64, next: i64| today.saturating_add((next as f64 * 0.85) as i64);
    let keep = combined(20 * chain, 20 * chain);
    let trade_one = combined(19 * chain, 21 * chain);
    let trade_two = combined(19 * chain, 22 * chain);
    assert!(trade_one < keep, "one extra chain tomorrow must not flip today");
    assert!(trade_two > keep, "two extra chains tomorrow must flip today");
}
```

- [ ] **Step 2: Run test to verify it fails**

```powershell
Test-Hex -Filter 'rollout_never_trades_a_match_new_chain' -LogName 't2-fail'
```

Kỳ vọng: log chứa `cannot find function 'rollout_candidate_admissible' in this scope`.

- [ ] **Step 3: Write minimal implementation**

Thêm ngay trước `fn select_crowd_fast_rollout` tại `solver.rs:11242`:

```rust
/// Criterion 1 (`new_match_chains`) is irreversible so it stays strictly equal.
/// Criterion 2 (`daily_chains`) is per-day, so one may be traded for a better
/// tomorrow — see `rollout_needs_two_next_day_chains_to_give_up_one_today`.
#[inline]
pub(crate) fn rollout_candidate_admissible(
    best_new_chains: i32,
    best_daily_chains: i32,
    cand_new_chains: i32,
    cand_daily_chains: i32,
    relax: bool,
) -> bool {
    if cand_new_chains != best_new_chains {
        return false;
    }
    if relax {
        cand_daily_chains >= best_daily_chains - 1
    } else {
        cand_daily_chains == best_daily_chains
    }
}
```

- [ ] **Step 4: Run test to verify it passes**

```powershell
Test-Hex -Filter 'rollout_' -LogName 't2-pass'
```

Kỳ vọng: `test result: ok. 3 passed`.

- [ ] **Step 5: Nối vào `select_crowd_fast_rollout`**

Tại `solver.rs:11286-11305`, thay khối `best_chain_key` và `top_tier` bằng:

```rust
    let relax_chains = experiment_enabled("HEXUDON_ROLLOUT_RELAX_CHAINS");
    let best_new_chains = best_tr.daily_chain_mask.popcount_andnot(&prob.match_chain_mask);
    let best_daily_chains = best_tr.daily_chains;
    let min_allowed_sc = best_sc.saturating_sub(35_000_000);

    let mut top_tier: Vec<(usize, i64)> = cands
        .iter()
        .enumerate()
        .filter_map(|(idx, (sc, _, tr))| {
            if !tr.valid || *sc < min_allowed_sc {
                return None;
            }
            rollout_candidate_admissible(
                best_new_chains,
                best_daily_chains,
                tr.daily_chain_mask.popcount_andnot(&prob.match_chain_mask),
                tr.daily_chains,
                relax_chains,
            )
            .then_some((idx, *sc))
        })
        .collect();
```

Giữ nguyên hai dòng ngay sau đó: `if top_tier.len() < 2 { return None; }` và `top_tier.sort_unstable_by(...)`.

**Sửa luôn cổng nhận ở lớp bọc — thiếu bước này thì cả task là no-op.** `apply_crowd_fast_rollout_stage` tại `solver.rs:11195-11197` chỉ nhận ứng viên rollout đã chọn khi `(cand_new, tr_p.daily_chains) >= (best_new, best_trace.daily_chains)`. Ứng viên kém một lượt loại sẽ được bộ chọn chọn rồi bị vứt ở đây, và mọi phép đo sẽ ra y hệt mốc nền.

Thêm test này vào `mod tests` trước:

```rust
#[test]
fn rollout_wrapper_accepts_what_the_selector_admits() {
    // Legacy behaviour is unchanged: only a tuple no worse than the best passes.
    assert!(rollout_accepts_pick(0, 20, 0, 20, false));
    assert!(rollout_accepts_pick(1, 18, 0, 20, false));
    assert!(!rollout_accepts_pick(0, 19, 0, 20, false));
    // Relaxed: the one-fewer daily chain the selector admitted must not be dropped here.
    assert!(rollout_accepts_pick(0, 19, 0, 20, true));
    assert!(!rollout_accepts_pick(0, 18, 0, 20, true));
    // Criterion 1 is still never traded away.
    assert!(!rollout_accepts_pick(0, 21, 1, 20, true));
}
```

Chạy `Test-Hex -Filter 'rollout_wrapper_accepts' -LogName 't2-gate-fail'`, kỳ vọng `cannot find function 'rollout_accepts_pick'`. Rồi thêm hàm ngay sau `rollout_candidate_admissible`:

```rust
/// Acceptance in `apply_crowd_fast_rollout_stage`. Keeps the legacy `>=` tuple
/// check and additionally accepts exactly what the selector admitted when
/// relaxed. With `relax == false` this is identical to the old condition,
/// because `rollout_candidate_admissible` then demands equality.
#[inline]
pub(crate) fn rollout_accepts_pick(
    pick_new: i32,
    pick_daily: i32,
    best_new: i32,
    best_daily: i32,
    relax: bool,
) -> bool {
    (pick_new, pick_daily) >= (best_new, best_daily)
        || rollout_candidate_admissible(best_new, best_daily, pick_new, pick_daily, relax)
}
```

Rồi tại `solver.rs:11195-11197`, thay điều kiện bằng:

```rust
        let relax_chains = experiment_enabled("HEXUDON_ROLLOUT_RELAX_CHAINS");
        if tr_p.valid
            && rollout_accepts_pick(
                cand_new,
                tr_p.daily_chains,
                best_new,
                best_trace.daily_chains,
                relax_chains,
            )
            && sc_p >= best_score.saturating_sub(35_000_000)
        {
```

**Đính chính khi thực thi:** điểm `sc` trong rollout đến từ `canonical_plan_score` → `score_canonical_inner`, tính `daily_c * 100_000_000` (`polish.rs:313-314`), không phải `16_000_000` của hàm mục tiêu SA (`solver.rs:5600`). Một lượt loại hụt làm `sc_p` thấp hơn khoảng `100_000_000`, vượt biên `35_000_000`, nên cả bộ lọc `min_allowed_sc` trong bộ chọn lẫn điều kiện điểm ở lớp bọc sẽ chặn mọi giao dịch một-lượt. Cả hai chỗ phải cộng thêm đúng `100_000_000` vào biên, **chỉ khi** cờ bật và ứng viên kém đúng một lượt loại; khi cờ tắt biên vẫn là `35_000_000`. Bản cài đặt ở commit `c166f4e` của worktree làm việc này qua `rollout_within_score_margin`. Chạy `Test-Hex -Filter 'rollout_wrapper_accepts' -LogName 't2-gate-pass'`, kỳ vọng `1 passed`.

- [ ] **Step 6: Run the full suite**

```powershell
Test-Hex -LogName 't2-full'
```

Kỳ vọng: `0 failed`. Số test tăng `4` so với Task 1.

- [ ] **Step 7: Đo**

```powershell
Build-HexCandidate 't2'
$env:HEXUDON_ROLLOUT_BUDGET = '1'
$env:HEXUDON_ROLLOUT_RELAX_CHAINS = '1'
foreach ($rep in 1..3) { Invoke-HexBench -Exe (Join-Path $BinDir 't2.exe') -Map 'final_m1' -Tag "t2-final_m1-r$rep" }
foreach ($rep in 1..3) { Invoke-HexBench -Exe (Join-Path $BinDir 't2.exe') -Map 'semi_m2' -Tag "t2-semi_m2-r$rep" }
Remove-Item Env:\HEXUDON_ROLLOUT_BUDGET, Env:\HEXUDON_ROLLOUT_RELAX_CHAINS
```

Kỳ vọng: cột `inv` đọc `0` trên cả sáu lượt. Đây là task đổi hành vi chính, nên là chỗ đầu tiên hợp lý để thấy điểm nhích.

- [ ] **Step 8: Commit**

```powershell
Set-Location -LiteralPath $Worktree
git add rust_v2/src/solver.rs
git commit -m "feat(solver): let the rollout trade one daily chain today for tomorrow"
```

---

### Task 2b: Chẩn đoán độ tin của dự báo ngày mai

Thêm sau khi đo Task 2 (commit `8c2e015`): bật quỹ và nới lọc cho `final_m1` trung vị `148` so với `149`, `semi_m2` `96` so với `99`, và phân rã theo ngày không có ngày nào "mất 1, được 2". Task 3–5 mở rộng một tín hiệu chưa được kiểm, nên **dừng ở đây** cho tới khi đo được tín hiệu đó. Task này chỉ thêm log, không đổi hành vi.

**Files:**
- Modify: `rust_v2/src/solver.rs` — vòng chấm trong `select_crowd_fast_rollout` (khối `best_pick`, khoảng `solver.rs:11358-11426` ở mốc nền; vị trí đã dời sau Task 1–2).

**Interfaces:**
- Consumes: `experiment_enabled` tại `solver.rs:1426`. Không đổi chữ ký hàm nào.
- Produces: hai loại dòng stderr, chỉ khi `HEXUDON_PHASE_TRACE=1`:
  ```
  [rollout-pred] day=<today_1idx> idx=<orig_idx> today_new=<i32> today_daily=<i32> today_score=<i64> next_daily=<i32> next_new=<i32> next_score=<i64> combined=<i64>
  [rollout-pick] day=<today_1idx> idx=<orig_idx or none> best_idx=<best_idx>
  ```

- [ ] **Step 1: Ghi dòng dự báo cho từng ứng viên đã chấm**

Ngay sau dòng `let combined = today_score.saturating_add(...)` trong vòng chấm, thêm:

```rust
        if experiment_enabled("HEXUDON_PHASE_TRACE") {
            eprintln!(
                "[rollout-pred] day={} idx={} today_new={} today_daily={} today_score={} next_daily={} next_new={} next_score={} combined={}",
                current_day_1idx,
                orig_idx,
                tr.daily_chain_mask.popcount_andnot(&prob.match_chain_mask),
                tr.daily_chains,
                today_score,
                next_tr.daily_chains,
                next_tr.daily_chain_mask.popcount_andnot(&next_chains),
                next_score,
                combined,
            );
        }
```

Dùng đúng tên biến đang có trong vòng tại thời điểm đó. Nếu Task 5 chưa làm thì `next_score` là điểm kịch bản cơ sở.

- [ ] **Step 2: Ghi lựa chọn cuối**

Ngay trước dòng trả về `best_pick.map(|(_, idx)| idx)` ở cuối hàm:

```rust
    if experiment_enabled("HEXUDON_PHASE_TRACE") {
        eprintln!(
            "[rollout-pick] day={} idx={} best_idx={}",
            current_day_1idx,
            best_pick.as_ref().map_or("none".to_string(), |(_, i)| i.to_string()),
            best_idx,
        );
    }
```

- [ ] **Step 3: Chạy full suite**

```powershell
Test-Hex -LogName 't2b-full'
```

Kỳ vọng: `0 failed`, cùng số test với Task 2. Không thêm test: hai khối trên chỉ in khi bật trace và không đổi giá trị nào.

- [ ] **Step 4: Commit**

```powershell
Set-Location -LiteralPath $Worktree
git add rust_v2/src/solver.rs
git commit -m "chore(solver): trace rollout next-day predictions behind phase trace"
```

- [ ] **Step 5: Đo (máy benchmark)**

Build `t2b`, chạy ba lượt `final_m1` với `HEXUDON_PHASE_TRACE` và `--verbose-days`, một lần cờ tắt, một lần bật `HEXUDON_ROLLOUT_BUDGET` + `HEXUDON_ROLLOUT_RELAX_CHAINS`. Với mỗi ngày `d` từ 1 tới 6, so `next_daily` của ứng viên được chọn với số lượt loại thực đạt ở ngày `d+1` trong dòng `[final_m1 d=<d+1>/7]`.

Đọc kết quả theo hai con số:

- **Sai số dự báo:** trung bình `|next_daily dự báo − lượt loại thực đạt|` qua các ngày.
- **Độ tách:** trung bình `|next_daily ứng viên A − next_daily ứng viên B|` trên các ngày có hai ứng viên.

Nếu sai số dự báo lớn hơn độ tách, rollout đang xếp hạng bằng nhiễu, và không mở rộng nó (Task 3–5) cho tới khi sửa được tín hiệu. Khi đó so thêm chiều lệch: dự báo luôn thấp hơn thực đạt nghĩa là bản xem trước Blitz quá yếu (hướng Chặng B); dự báo lệch ngẫu nhiên hai chiều nghĩa là giao thông dự báo sai (hướng Task 1 của plan Giai đoạn 1 + 2).

- [x] **Kết quả Step 5 (03/12/2026, binary `t2b.exe` SHA-256 `55AC4B5F…`, artifact `.bench/20261203-stageA/t2b-*`).**

| Đại lượng | Cờ tắt (18 ngày) | Quỹ + nới (18 ngày) |
| --- | ---: | ---: |
| Ngày rollout đổi khỏi bản tốt nhất | 5 | 3 |
| Ngày có giao dịch "mất 1 lượt hôm nay" | 0 | **0** |
| Sai số dự báo trung bình `\|dự báo − thực đạt\|` | 0,89 | 0,89 |
| Sai số có dấu trung bình | −0,33 | −0,11 |
| Độ tách trung bình giữa hai ứng viên | 0,72 | 0,33 |

Tách cờ trên `final_m1`, ba lượt mỗi nhánh: chỉ quỹ `149, 148, 150`; chỉ nới `147, 148, 149`; không cờ `149, 151, 150`. Mọi chênh lệch nằm trong dải nhiễu `145–150` của mốc nền.

**Kết luận và quyết định đóng Chặng A.** Phép nới không kích hoạt lần nào. Hai ứng viên rollout đem so gần như trùng nhau về ngày mai, và sai số dự báo lớn hơn khoảng cách giữa chúng, lệch về cả hai phía. Rollout ở dạng này không đổi được điểm, nên Task 3–6 **không** làm. Commit `1e9e819`, `c166f4e`, `fc4fdaa` giữ trên nhánh `stageA/20261203` với mọi cờ mặc định tắt; không phát hành. Việc tiếp theo là Chặng B: tín hiệu trạng thái cuối ngày đi vào vòng SA chính, nơi các thế cờ cuối ngày được sinh ra, thay vì phá hoà giữa hai thế cờ đã có.

---

### Task 3: Thoát sớm không phá kết quả đã có (spec 2.4)

**Files:**
- Modify: `rust_v2/src/solver.rs:11358-11426` trong `select_crowd_fast_rollout`; thêm enum và hàm thuần ngay sau `rollout_candidate_admissible`.
- Test: `rust_v2/src/solver.rs` — `mod tests`.

**Interfaces:**
- Consumes: không có.
- Produces:
  ```rust
  pub(crate) enum RolloutEval { Scored(i64), Infeasible, OutOfTime }

  pub(crate) fn rollout_apply_eval(
      eval: RolloutEval, keep_partial: bool,
  ) -> Result<Option<i64>, bool>
  ```
  `Ok(Some(s))` đã chấm xong. `Ok(None)` bỏ riêng ứng viên này, đi tiếp. `Err(true)` dừng vòng nhưng giữ kết quả đã có. `Err(false)` huỷ toàn bộ theo hành vi cũ.

- [ ] **Step 1: Write the failing test**

```rust
#[test]
fn rollout_keeps_scored_candidates_when_a_later_one_stops_the_loop() {
    // Legacy behaviour throws away everything already scored.
    assert_eq!(rollout_apply_eval(RolloutEval::Scored(7), false), Ok(Some(7)));
    assert_eq!(rollout_apply_eval(RolloutEval::Infeasible, false), Err(false));
    assert_eq!(rollout_apply_eval(RolloutEval::OutOfTime, false), Err(false));
    // With keep_partial the loop skips or stops but never discards.
    assert_eq!(rollout_apply_eval(RolloutEval::Scored(7), true), Ok(Some(7)));
    assert_eq!(rollout_apply_eval(RolloutEval::Infeasible, true), Ok(None));
    assert_eq!(rollout_apply_eval(RolloutEval::OutOfTime, true), Err(true));
}
```

- [ ] **Step 2: Run test to verify it fails**

```powershell
Test-Hex -Filter 'rollout_keeps_scored_candidates' -LogName 't3-fail'
```

Kỳ vọng: log chứa `cannot find type 'RolloutEval' in this scope`.

- [ ] **Step 3: Write minimal implementation**

Thêm ngay sau `rollout_candidate_admissible`:

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RolloutEval {
    Scored(i64),
    Infeasible,
    OutOfTime,
}

/// `Ok(Some(_))` scored. `Ok(None)` skip this candidate. `Err(true)` stop the
/// loop but keep what is already scored. `Err(false)` is the legacy
/// discard-everything path.
#[inline]
pub(crate) fn rollout_apply_eval(
    eval: RolloutEval,
    keep_partial: bool,
) -> Result<Option<i64>, bool> {
    match eval {
        RolloutEval::Scored(s) => Ok(Some(s)),
        RolloutEval::Infeasible => {
            if keep_partial {
                Ok(None)
            } else {
                Err(false)
            }
        }
        RolloutEval::OutOfTime => {
            if keep_partial {
                Err(true)
            } else {
                Err(false)
            }
        }
    }
}
```

- [ ] **Step 4: Run test to verify it passes**

```powershell
Test-Hex -Filter 'rollout_keeps_scored_candidates' -LogName 't3-pass'
```

Kỳ vọng: `test result: ok. 1 passed`.

- [ ] **Step 5: Nối vào vòng chấm**

Tại `solver.rs:11358`, ngay trước vòng `for &orig_idx in &selected`, thêm:

```rust
    let keep_partial = experiment_enabled("HEXUDON_ROLLOUT_KEEP_PARTIAL");
```

Chỗ thứ nhất, `solver.rs:11360-11362`, thay `return None` bằng:

```rust
        if Instant::now() >= deadline {
            match rollout_apply_eval(RolloutEval::OutOfTime, keep_partial) {
                Err(true) => break,
                _ => return None,
            }
        }
```

Chỗ thứ hai, `solver.rs:11383-11385`, giống hệt chỗ thứ nhất.

Chỗ thứ ba, `solver.rs:11408-11410`, **tách** điều kiện gộp hiện tại thành hai, vì không hợp lệ thì bỏ riêng ứng viên còn hết hạn thì dừng vòng:

```rust
        if !next_tr.valid {
            match rollout_apply_eval(RolloutEval::Infeasible, keep_partial) {
                Ok(None) => continue,
                _ => return None,
            }
        }
        if Instant::now() >= deadline {
            match rollout_apply_eval(RolloutEval::OutOfTime, keep_partial) {
                Err(true) => break,
                _ => return None,
            }
        }
```

- [ ] **Step 6: Run the full suite**

```powershell
Test-Hex -LogName 't3-full'
```

Kỳ vọng: `0 failed`.

- [ ] **Step 7: Đo đối chứng**

```powershell
Build-HexCandidate 't3'
$env:HEXUDON_ROLLOUT_BUDGET = '1'
$env:HEXUDON_ROLLOUT_RELAX_CHAINS = '1'
$env:HEXUDON_ROLLOUT_KEEP_PARTIAL = '1'
foreach ($rep in 1..3) { Invoke-HexBench -Exe (Join-Path $BinDir 't3.exe') -Map 'final_m1' -Tag "t3-final_m1-r$rep" }
Remove-Item Env:\HEXUDON_ROLLOUT_BUDGET, Env:\HEXUDON_ROLLOUT_RELAX_CHAINS, Env:\HEXUDON_ROLLOUT_KEEP_PARTIAL
```

Kỳ vọng: xấp xỉ Task 2, **không tụt**. Trần ứng viên vẫn là `2` nên nhánh hết hạn hiếm chạm. Giá trị của task này hiện nằm ở unit test và ở việc mở đường cho Task 4.

- [ ] **Step 8: Commit**

```powershell
Set-Location -LiteralPath $Worktree
git add rust_v2/src/solver.rs
git commit -m "fix(solver): stop discarding scored rollout candidates on deadline"
```

---

### Task 4: Trần ứng viên theo ngân sách (spec 2.3)

**Files:**
- Modify: `rust_v2/src/solver.rs:11242-11252` (chữ ký `select_crowd_fast_rollout`), `solver.rs:11311-11332` (vòng chọn `selected`), và điểm gọi hàm đó trong `solve_day_matheuristic`; thêm hàm thuần sau `rollout_apply_eval`.
- Test: `rust_v2/src/solver.rs` — `mod tests`.

**Interfaces:**
- Consumes: `crowd_rollout_reserve_ms` từ Task 1.
- Produces:
  ```rust
  pub(crate) fn rollout_candidate_cap(
      reserve_ms: f64, per_candidate_ms: f64, wide: bool,
  ) -> usize
  ```

- [ ] **Step 1: Write the failing test**

```rust
#[test]
fn rollout_candidate_count_honors_budget() {
    // Legacy cap stays at two regardless of budget.
    assert_eq!(rollout_candidate_cap(180.0, 4.0, false), 2);
    assert_eq!(rollout_candidate_cap(15.0, 4.0, false), 2);
    // Wide mode divides the reserve by the measured per-candidate cost.
    assert_eq!(rollout_candidate_cap(160.0, 4.0, true), 8);
    assert_eq!(rollout_candidate_cap(24.0, 4.0, true), 6);
    assert_eq!(rollout_candidate_cap(16.0, 4.0, true), 4);
    assert_eq!(rollout_candidate_cap(8.0, 4.0, true), 2);
    // Never fewer than two, never more than eight, never a divide-by-zero.
    assert_eq!(rollout_candidate_cap(1.0, 4.0, true), 2);
    assert_eq!(rollout_candidate_cap(0.0, 4.0, true), 2);
    assert_eq!(rollout_candidate_cap(180.0, 0.0, true), 8);
    assert_eq!(rollout_candidate_cap(180.0, f64::NAN, true), 8);
}
```

- [ ] **Step 2: Run test to verify it fails**

```powershell
Test-Hex -Filter 'rollout_candidate_count_honors_budget' -LogName 't4-fail'
```

Kỳ vọng: log chứa `cannot find function 'rollout_candidate_cap' in this scope`.

- [ ] **Step 3: Write minimal implementation**

Thêm sau `rollout_apply_eval`:

```rust
/// Each candidate costs one `seed_day_fast`, one `GridInfo::new`, one
/// `simulate_day_trace` and one `score_config_plan`. `per_candidate_ms` is the
/// measured cost of that group, taken in Task 4 Step 5.
#[inline]
pub(crate) fn rollout_candidate_cap(
    reserve_ms: f64,
    per_candidate_ms: f64,
    wide: bool,
) -> usize {
    if !wide {
        return 2;
    }
    if !(per_candidate_ms > 0.0) {
        return 8;
    }
    let k = (reserve_ms / per_candidate_ms).floor();
    if !k.is_finite() {
        return 8;
    }
    (k as i64).clamp(2, 8) as usize
}
```

- [ ] **Step 4: Run test to verify it passes**

```powershell
Test-Hex -Filter 'rollout_candidate_cap' -LogName 't4-pass'
```

Kỳ vọng: `test result: ok. 1 passed`.

- [ ] **Step 5: Đo chi phí một ứng viên trước khi chọn hằng số**

Trần phải chia cho chi phí **đo được**, không phải chi phí đoán. `record_and_log_crowd_rollout_stats` tại `solver.rs:11429` đã ghi `dur_us` mỗi lần gọi `select_crowd_fast_rollout`. Chạy một lượt có trace, đọc `dur_us`, rồi chia cho số ứng viên thực chấm (hiện là `2`):

```powershell
$env:HEXUDON_ROLLOUT_BUDGET = '1'
$env:HEXUDON_ROLLOUT_RELAX_CHAINS = '1'
$env:HEXUDON_ROLLOUT_KEEP_PARTIAL = '1'
$env:HEXUDON_PHASE_TRACE = '1'
Invoke-HexBench -Exe (Join-Path $BinDir 't3.exe') -Map 'final_m1' -Tag 't4-cost-probe'
Remove-Item Env:\HEXUDON_ROLLOUT_BUDGET, Env:\HEXUDON_ROLLOUT_RELAX_CHAINS, Env:\HEXUDON_ROLLOUT_KEEP_PARTIAL, Env:\HEXUDON_PHASE_TRACE
Get-Content (Join-Path $RunRoot 't4-cost-probe.json.stderr.log') | Select-String -Pattern 'crowd_rollout'
```

Dùng giá trị đọc được chia `2` làm `ROLLOUT_PER_CANDIDATE_MS` ở Step 6. Nếu trace không in `dur_us`, dùng `4.0` và ghi rõ trong `manifest.json` rằng con số này chưa đo được — đó là nợ, không phải mặc định đúng.

- [ ] **Step 6: Nối vào vòng chọn**

Thêm hằng số cạnh `rollout_candidate_cap`, với giá trị từ Step 5:

```rust
/// Measured in Task 4 Step 5 on final_m1 (1024 cells, 10 teams, 16 threads).
pub(crate) const ROLLOUT_PER_CANDIDATE_MS: f64 = 4.0;
```

Tham số `reserve_ms: f64` phải luồn qua **hai** lớp hàm, và có **bốn** chỗ phải sửa. Bỏ sót chỗ thứ tư thì build vỡ ở một test đã có:

1. `solver.rs:11242-11252` — chữ ký `select_crowd_fast_rollout`: thêm `reserve_ms: f64` ngay trước `threads: usize`.
2. `solver.rs:11153-11169` — chữ ký lớp bọc `apply_crowd_fast_rollout_stage`: thêm `reserve_ms: f64` ngay trước `threads: usize`. Lớp bọc này hiện **không** nhận quỹ thời gian, nên không thể lấy từ đâu khác.
3. `solver.rs:11171` — thân lớp bọc, truyền `reserve_ms` xuống `select_crowd_fast_rollout` đúng vị trí mới.
4. `solver.rs:11085-11101` — điểm gọi sản phẩm trong `solve_day_matheuristic`: truyền `lookahead_reserve_ms`. Biến này đã có trong cùng phạm vi, khai báo tại `solver.rs:9161`.
5. `solver.rs:12772-12788` — **một test đã có** gọi `apply_crowd_fast_rollout_stage` bằng 15 tham số vị trí. Thêm tham số làm test này không biên dịch. Truyền một giá trị dương đủ lớn, ví dụ `180.0`, để test giữ nguyên hành vi đang khẳng định. Chạy `Test-Hex` ngay sau khi sửa chữ ký, trước khi làm tiếp Step 6, để bắt lỗi biên dịch này sớm.

Tại `solver.rs:11311-11332`, thay trần cứng:

```rust
    let wide = experiment_enabled("HEXUDON_ROLLOUT_WIDE");
    let k_max = rollout_candidate_cap(reserve_ms, ROLLOUT_PER_CANDIDATE_MS, wide);
    let mut selected: Vec<usize> = Vec::with_capacity(k_max);
    let mut seen_states: Vec<([i32; MAX_AGENTS], [i32; MAX_AGENTS])> = Vec::with_capacity(k_max);
    for &(idx, _) in &top_tier {
        let tr = &cands[idx].2;
        let mut ec = [0i32; MAX_AGENTS];
        let mut ef_q = [0i32; MAX_AGENTS];
        for a in 0..na {
            ec[a] = tr.end_cells[a];
            ef_q[a] = tr.end_fuels[a] >> 2;
        }
        if !seen_states.contains(&(ec, ef_q)) {
            seen_states.push((ec, ef_q));
            selected.push(idx);
            if selected.len() >= k_max {
                break;
            }
        }
    }
    debug_assert_eq!(selected.first().copied(), Some(best_idx));
    if selected.len() < 2 {
        return None;
    }
```

Không hoist `GridInfo::new` ra ngoài vòng chấm: `next_traffic` tại `solver.rs:11364-11369` phụ thuộc `tr.stays` nên khác nhau theo từng ứng viên.

- [ ] **Step 7: Run the full suite**

```powershell
Test-Hex -LogName 't4-full'
```

Kỳ vọng: `0 failed`.

- [ ] **Step 8: Đo**

```powershell
Build-HexCandidate 't4'
$env:HEXUDON_ROLLOUT_BUDGET = '1'
$env:HEXUDON_ROLLOUT_RELAX_CHAINS = '1'
$env:HEXUDON_ROLLOUT_KEEP_PARTIAL = '1'
$env:HEXUDON_ROLLOUT_WIDE = '1'
foreach ($rep in 1..3) { Invoke-HexBench -Exe (Join-Path $BinDir 't4.exe') -Map 'final_m1' -Tag "t4-final_m1-r$rep" }
foreach ($rep in 1..3) { Invoke-HexBench -Exe (Join-Path $BinDir 't4.exe') -Map 'semi_m2' -Tag "t4-semi_m2-r$rep" }
Remove-Item Env:\HEXUDON_ROLLOUT_BUDGET, Env:\HEXUDON_ROLLOUT_RELAX_CHAINS, Env:\HEXUDON_ROLLOUT_KEEP_PARTIAL, Env:\HEXUDON_ROLLOUT_WIDE
```

Kỳ vọng: `inv` đọc `0` mọi lượt. Đây là chỗ hợp lý nhất để thấy cộng hưởng của Task 2, 3, 4.

- [ ] **Step 9: Commit**

```powershell
Set-Location -LiteralPath $Worktree
git add rust_v2/src/solver.rs
git commit -m "feat(solver): size the rollout candidate pool from the reserved budget"
```

---

### Task 5: Kịch bản giao thông thận trọng (spec 2.5)

Task tuỳ chọn. Chỉ làm nếu Task 4 chưa đạt ngưỡng cổng đo. Nếu Task 4 đã đạt, bỏ task này và ghi lý do vào `GATE.md`.

**Files:**
- Modify: `rust_v2/src/solver.rs:11364-11419` trong vòng chấm; thêm hàm thuần sau `rollout_candidate_cap`.
- Test: `rust_v2/src/solver.rs` — `mod tests`.

**Interfaces:**
- Consumes: `classify_two_day_crowd_traffic` dùng tại `solver.rs:11364`.
- Produces:
  ```rust
  pub(crate) fn rollout_combine_scenarios(base: i64, pessimistic: Option<i64>) -> i64
  ```

- [ ] **Step 1: Write the failing test**

```rust
#[test]
fn rollout_takes_the_worse_traffic_scenario() {
    // Tomorrow's traffic is exogenous: we do not choose it, so the robust
    // reading is the lower of the two forecasts. Tactical style is the opposite
    // case — a choice — and must never be folded into the same minimum.
    assert_eq!(rollout_combine_scenarios(100, Some(80)), 80);
    assert_eq!(rollout_combine_scenarios(80, Some(100)), 80);
    assert_eq!(rollout_combine_scenarios(100, None), 100);
    assert_eq!(rollout_combine_scenarios(-5, Some(-9)), -9);
}
```

- [ ] **Step 2: Run test to verify it fails**

```powershell
Test-Hex -Filter 'rollout_takes_the_worse_traffic_scenario' -LogName 't5-fail'
```

Kỳ vọng: log chứa `cannot find function 'rollout_combine_scenarios' in this scope`.

- [ ] **Step 3: Write minimal implementation**

```rust
/// Minimum over *traffic* forecasts only. Tactical style is a choice we make,
/// so it is a maximum; the two axes must not share one extremum.
#[inline]
pub(crate) fn rollout_combine_scenarios(base: i64, pessimistic: Option<i64>) -> i64 {
    match pessimistic {
        Some(p) => base.min(p),
        None => base,
    }
}
```

- [ ] **Step 4: Run test to verify it passes**

```powershell
Test-Hex -Filter 'rollout_takes_the_worse_traffic_scenario' -LogName 't5-pass'
```

Kỳ vọng: `test result: ok. 1 passed`.

- [ ] **Step 5: Nối vào vòng chấm**

Trong vòng tại `solver.rs:11364`, sau khi đã có `next_score` cơ sở và trước dòng tính `combined`, thêm kịch bản thứ hai trong đó ô đang đông hoặc tắc **không** được giả định tự thông. Chỉ chạy khi còn thời gian, nên nó không lấn ngân sách của các ứng viên còn lại:

```rust
        let pessimistic = if experiment_enabled("HEXUDON_ROLLOUT_PESSIMISTIC")
            && Instant::now() < deadline
        {
            let mut stressed = day_d_minus_1_total.clone();
            for c in 0..n_cells {
                if cfg.is_road.get(c).copied().unwrap_or(0) == 0 {
                    continue;
                }
                // Hold today's congestion instead of letting it clear overnight.
                let held = f64::from(tr.stays.get(c).copied().unwrap_or(0).max(0));
                if held > stressed[c] {
                    stressed[c] = held;
                }
            }
            let stressed_traffic =
                classify_two_day_crowd_traffic(cfg, &stressed, &tr.stays, &day_d_opp_est);
            let stressed_grid = Box::new(GridInfo::new(
                cfg.width,
                cfg.height,
                &cfg.terrain,
                &stressed_traffic,
            ));
            let stressed_tr = crate::sim::simulate_day_trace(
                &stressed_grid,
                next_ds,
                cfg.fuel_limit,
                cfg.num_spots,
                na,
                &cfg.cell_spot,
                &cfg.spot_chain,
                next_stocks,
                &agent_types[..na],
                &tr.end_cells[..na],
                &tr.end_fuels[..na],
                None,
                &preview.plan,
                true,
            );
            if stressed_tr.valid {
                Some(crate::polish::score_config_plan(
                    cfg,
                    Some(&tr.stays),
                    &next_chains,
                    &agent_types[..na],
                    next_day_1idx,
                    &stressed_tr,
                ))
            } else {
                None
            }
        } else {
            None
        };
        let next_score = rollout_combine_scenarios(next_score, pessimistic);
```

- [ ] **Step 6: Run the full suite**

```powershell
Test-Hex -LogName 't5-full'
```

Kỳ vọng: `0 failed`.

- [ ] **Step 7: Đo riêng, bật thêm đúng một cờ so với Task 4**

```powershell
Build-HexCandidate 't5'
$env:HEXUDON_ROLLOUT_BUDGET = '1'
$env:HEXUDON_ROLLOUT_RELAX_CHAINS = '1'
$env:HEXUDON_ROLLOUT_KEEP_PARTIAL = '1'
$env:HEXUDON_ROLLOUT_WIDE = '1'
$env:HEXUDON_ROLLOUT_PESSIMISTIC = '1'
foreach ($rep in 1..3) { Invoke-HexBench -Exe (Join-Path $BinDir 't5.exe') -Map 'final_m1' -Tag "t5-final_m1-r$rep" }
Remove-Item Env:\HEXUDON_ROLLOUT_BUDGET, Env:\HEXUDON_ROLLOUT_RELAX_CHAINS, Env:\HEXUDON_ROLLOUT_KEEP_PARTIAL, Env:\HEXUDON_ROLLOUT_WIDE, Env:\HEXUDON_ROLLOUT_PESSIMISTIC
```

So trung vị với Task 4 cùng cấu hình. Giữ cờ này **tắt** nếu nó không thắng nghiêm ngặt.

- [ ] **Step 8: Commit**

```powershell
Set-Location -LiteralPath $Worktree
git add rust_v2/src/solver.rs
git commit -m "feat(solver): score the rollout against the worse of two traffic forecasts"
```

---

### Task 6: Cổng đo và quyết định phát hành

**Files:**
- Create: `.bench/20261203-stageA/GATE.md`
- Modify: `rust_v2/src/solver.rs` — đổi mặc định các cờ đã thắng, **chỉ khi** cổng pass.
- Modify: `docs/RESEARCH-BASELINE.md` — chỉ khi phát hành.

**Interfaces:**
- Consumes: mọi binary trong `$BinDir`, mọi `*.json` trong `$RunRoot`.
- Produces: `GATE.md` ghi `PASS`, `FAIL` hoặc `PENDING` kèm hash binary và lý do.

- [ ] **Step 1: Chạy ma trận so cặp xen kẽ**

Dùng ứng viên tốt nhất từ Task 4 hoặc Task 5. Xen kẽ để triệt tiêu trôi nhiệt và trôi tải máy.

```powershell
. .bench/20261203-stageA/env.ps1
$Cand = Join-Path $BinDir 't4.exe'   # đổi sang t5.exe nếu Task 5 thắng
$B0 = Join-Path $BinDir 'b0.exe'
$env:HEXUDON_PHASE_TRACE = '1'
Invoke-HexBench -Exe $B0 -Map 'final_m1' -Tag 'gate-flag-probe'
Remove-Item Env:\HEXUDON_PHASE_TRACE
# Must print 6. Zero means flags are not reaching the solver; stop here.
(Get-Content (Join-Path $RunRoot 'gate-flag-probe.json.stderr.log') | Select-String -Pattern '^\[crowd-rollout\]').Count
foreach ($rep in 1..5) {
    Invoke-HexBench -Exe $B0 -Map 'final_m1' -Tag "gate-b0-final_m1-r$rep"
    $env:HEXUDON_ROLLOUT_BUDGET = '1'
    $env:HEXUDON_ROLLOUT_RELAX_CHAINS = '1'
    $env:HEXUDON_ROLLOUT_KEEP_PARTIAL = '1'
    $env:HEXUDON_ROLLOUT_WIDE = '1'
    Invoke-HexBench -Exe $Cand -Map 'final_m1' -Tag "gate-cand-final_m1-r$rep"
    Invoke-HexBench -Exe $Cand -Map 'semi_m2' -Tag "gate-cand-semi_m2-r$rep"
    Remove-Item Env:\HEXUDON_ROLLOUT_BUDGET, Env:\HEXUDON_ROLLOUT_RELAX_CHAINS, Env:\HEXUDON_ROLLOUT_KEEP_PARTIAL, Env:\HEXUDON_ROLLOUT_WIDE
    Invoke-HexBench -Exe $B0 -Map 'semi_m2' -Tag "gate-b0-semi_m2-r$rep"
}
```

- [ ] **Step 2: Kiểm không đảo chiều theo ngân sách**

Một lượt mỗi bản ở ngân sách thi đấu thật. Mỗi lượt mất khoảng `7` phút.

```powershell
Invoke-HexBench -Exe $B0 -Map 'final_m1' -Tag 'gate-b0-final_m1-b57' -Budget '57.0'
$env:HEXUDON_ROLLOUT_BUDGET = '1'
$env:HEXUDON_ROLLOUT_RELAX_CHAINS = '1'
$env:HEXUDON_ROLLOUT_KEEP_PARTIAL = '1'
$env:HEXUDON_ROLLOUT_WIDE = '1'
Invoke-HexBench -Exe $Cand -Map 'final_m1' -Tag 'gate-cand-final_m1-b57' -Budget '57.0'
Remove-Item Env:\HEXUDON_ROLLOUT_BUDGET, Env:\HEXUDON_ROLLOUT_RELAX_CHAINS, Env:\HEXUDON_ROLLOUT_KEEP_PARTIAL, Env:\HEXUDON_ROLLOUT_WIDE
```

- [ ] **Step 3: Chấm theo bảng ngưỡng**

| Tiêu chí | Ngưỡng |
| --- | --- |
| `final_m1` trung vị lượt loại | `>= 152` pass. `150–151` là `PENDING`, phải điều tra. `<= 149` fail. |
| `final_m1` trung vị udon | Không thấp hơn trung vị B0 quá `3` |
| `semi_m2` trung vị lượt loại | Không thấp hơn trung vị B0 |
| Ngày lỗi | Cột `inv` đọc `0` trên mọi lượt, mọi map |
| Đảo chiều ngân sách | Lượt `57 s` không thấp hơn lượt `2 s` quá `2` |
| Test | Toàn bộ suite pass, `0 failed` |

So bằng **tổng hạng**, không phải trung bình đã làm tròn. Thắng phải nghiêm ngặt; hoà là chưa đạt. Thiếu bất kỳ JSON nào là `PENDING`, không phải pass.

Mốc `152` chọn theo dao động đã đo: mười lượt B0 ở `2 s` cho trung vị `149`, dải `145–150`. Vì có lượt rơi thấp như `145`, cổng dùng trung vị **năm** lượt mỗi nhánh. Đích cuối của Chặng A là `156` của Akashi.

- [ ] **Step 4: Ghi GATE.md**

```powershell
$Gate = Join-Path $RunRoot 'GATE.md'
@"
# Chặng A — Quyết định cổng đo

- Ngày: $(Get-Date -Format 'yyyy-MM-dd')
- Mốc nền: b0.exe $((Get-FileHash -Algorithm SHA256 $B0).Hash)
- Ứng viên: $(Split-Path -Leaf $Cand) $((Get-FileHash -Algorithm SHA256 $Cand).Hash)
- Cờ bật: HEXUDON_ROLLOUT_BUDGET, _RELAX_CHAINS, _KEEP_PARTIAL, _WIDE
- Quyết định: PASS | FAIL | PENDING

| Map | B0 các lượt | Ứng viên các lượt | Trung vị B0 | Trung vị ứng viên |
| --- | --- | --- | ---: | ---: |
| final_m1 | | | | |
| semi_m2 | | | | |
| final_m1 @57s | | | | |

Lý do, điều kiện đo, và các tiêu chí chưa đạt ghi bên dưới.
"@ | Out-File -FilePath $Gate -Encoding utf8
Get-Content $Gate
```

Điền bảng từ các JSON trong `$RunRoot`, rồi ghi quyết định kèm lý do. Xoá các nhánh `PASS | FAIL | PENDING` không chọn.

- [ ] **Step 5: Chỉ khi PASS — đổi mặc định các cờ đã thắng**

Với mỗi cờ đã thắng, đổi sang mặc định bật và thêm cờ tắt theo thông lệ `HEXUDON_DISABLE_*` để còn đường quay lại. Ví dụ cho `relax_chains`:

```rust
    let relax_chains = !experiment_enabled("HEXUDON_DISABLE_ROLLOUT_RELAX_CHAINS");
```

Làm tương tự cho `rollout_budget_opt_in`, `keep_partial`, `wide`, và `pessimistic` nếu Task 5 thắng.

Chạy lại `Test-Hex -LogName 'release-full'`, rồi ba lượt `Invoke-HexBench` **không** biến môi trường nào, xác nhận trung vị khớp các lượt `gate-cand`.

- [ ] **Step 6: Chỉ khi PASS — phát hành**

Sao lưu bản thi đấu theo hash trước khi ghi đè, rồi kiểm hash sau khi copy.

```powershell
$Live = Join-Path $Source 'rust_v2/bin/hexudon.exe'
$before = (Get-FileHash -Algorithm SHA256 $Live).Hash
Copy-Item $Live (Join-Path $RunRoot "hexudon-backup-$before.exe")
Build-HexCandidate 'release'
Copy-Item (Join-Path $BinDir 'release.exe') $Live -Force
"before=$before"
"after =$((Get-FileHash -Algorithm SHA256 $Live).Hash)"
```

Nếu `FAIL` hoặc `PENDING`: **không** đụng `rust_v2/bin/hexudon.exe`. Giữ nguyên bản thi đấu và lưu toàn bộ report để điều tra.

- [ ] **Step 7: Commit**

```powershell
Set-Location -LiteralPath $Worktree
git add rust_v2/src/solver.rs
git commit -m "feat(solver): enable cross-day rollout by default after stage A gate"
Set-Location -LiteralPath $Source
git add docs/RESEARCH-BASELINE.md
git commit -m "docs: record stage A gate decision and new competition baseline"
```

Cập nhật `docs/RESEARCH-BASELINE.md` với hash bản thi đấu mới, điểm `final_m1` mới, và dòng ghi rằng bộ 18 file chưa commit vẫn chưa được tách nguyên nhân.

---

## Ghi chú cho người thực thi

**Nếu Task 1 bật cờ mà điểm không nhích:** đúng như kỳ vọng, không phải trượt. Task 1 chỉ cấp thời gian. Rollout vẫn bị lọc số loại chặn ở Task 2 và trần `2` ứng viên chặn ở Task 4.

**Nếu Task 2 làm điểm tụt:** rollout đang đổi hôm nay lấy một ngày mai mà nó dự báo sai. Kiểm hai thứ trước khi lùi:

1. `next_stocks` tại `solver.rs:11352-11356` phải là `cfg.spot_stock` đầy, vì kho nạp lại đầu mỗi ngày theo Global Constraints.
2. `day_d_minus_1_total` tại `solver.rs:11347-11350` cộng `prob.prev_road_stays` với ước lượng đối thủ. Nếu `prev_road_stays` chỉ chứa lượt đứng đường của riêng đội mình thì dự báo giao thông ngày mai hụt khoảng `10` lần trên phòng 10 đội. Đó là lỗi riêng, thuộc spec Giai đoạn 1 + 2 mục 2.1 và Task 1 của plan đó, **không** thuộc plan này.

Nếu đúng điểm 2, Task 2 đang bị chặn bởi lỗi đó. Ghi `GATE.md` là `PENDING` kèm lý do này, không phải `FAIL`, và chuyển sang sửa lỗi đó trước.

**Nếu toàn bộ Chặng A chỉ đạt `150–151`:** đó là `PENDING`. Chuyển sang Chặng B theo lộ trình spec mục 6, vì khi đó tín hiệu trạng thái cuối ngày mà rollout dùng mới là thứ cần cải thiện tiếp.

**Đừng làm hạng mục tăng tốc:** spec mục 1.1 đo được `28,5` lần tính toán chỉ đổi `149` thành `150`.
