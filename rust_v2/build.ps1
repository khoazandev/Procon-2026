param([switch]$Test)
$ErrorActionPreference = "Stop"

$RustRoot = Split-Path -Parent $MyInvocation.MyCommand.Path
$BinDir = Join-Path $RustRoot "bin"
New-Item -ItemType Directory -Force -Path $BinDir | Out-Null

$Clang = (Get-Command clang++ -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source -First 1)
if (-not $Clang) {
    $Found = Get-ChildItem -Path "$env:LOCALAPPDATA\Microsoft\WinGet\Packages\MartinStorsjo.LLVM-MinGW.UCRT*\llvm-mingw*\bin\clang++.exe", "$env:LOCALAPPDATA\Programs\llvm-mingw*\bin\clang++.exe", "C:\llvm-mingw*\bin\clang++.exe" -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($Found) { $Clang = $Found.FullName }
}
if (-not $Clang) { throw "clang++ (LLVM-MinGW UCRT) not found." }

$ClangDir = Split-Path -Parent $Clang
$CargoBin = Join-Path $env:USERPROFILE ".cargo\bin"
$env:PATH = "$ClangDir;$CargoBin;$env:PATH"
$CargoToml = Join-Path $RustRoot "Cargo.toml"

if ($Test) {
    & cargo +stable-x86_64-pc-windows-gnu test --target x86_64-pc-windows-gnullvm --manifest-path $CargoToml
    if ($LASTEXITCODE -ne 0) { throw "cargo test failed with exit code $LASTEXITCODE" }
}

$sw = [System.Diagnostics.Stopwatch]::StartNew()
$prevFlags = $env:RUSTFLAGS
$env:RUSTFLAGS = "-C target-cpu=native -C link-arg=-static"
try {
    & cargo +stable-x86_64-pc-windows-gnu build --release --target x86_64-pc-windows-gnullvm --manifest-path $CargoToml
    if ($LASTEXITCODE -ne 0) { throw "rust_v2 build failed with exit code $LASTEXITCODE" }
} finally {
    $env:RUSTFLAGS = $prevFlags
}

$RelDir = Join-Path $RustRoot "target\x86_64-pc-windows-gnullvm\release"
$DllOut = Join-Path $BinDir "hexudon_v2.dll"
$ExeOut = Join-Path $BinDir "hexudon.exe"
Copy-Item (Join-Path $RelDir "hexudon_v2.dll") $DllOut -Force
Copy-Item (Join-Path $RelDir "hexudon.exe") $ExeOut -Force
$sw.Stop()
Write-Host ("Built {0} ({1:N0} B) & {2} ({3:N0} B) in {4:N2}s" -f $DllOut, (Get-Item $DllOut).Length, $ExeOut, (Get-Item $ExeOut).Length, $sw.Elapsed.TotalSeconds)
