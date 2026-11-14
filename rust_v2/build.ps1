$ErrorActionPreference = "Stop"

$RustRoot = Split-Path -Parent $MyInvocation.MyCommand.Path
$BinDir = Join-Path $RustRoot "bin"
New-Item -ItemType Directory -Force -Path $BinDir | Out-Null

$Clang = (Get-Command clang++ -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source -First 1)
if (-not $Clang) {
    $Found = Get-ChildItem -Path "$env:LOCALAPPDATA\Microsoft\WinGet\Packages\MartinStorsjo.LLVM-MinGW.UCRT*\llvm-mingw*\bin\clang++.exe", "$env:LOCALAPPDATA\Programs\llvm-mingw*\bin\clang++.exe", "C:\llvm-mingw*\bin\clang++.exe" -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($Found) { $Clang = $Found.FullName }
}
if (-not $Clang) {
    throw "clang++ (LLVM-MinGW UCRT) not found."
}

$ClangDir = Split-Path -Parent $Clang
$CargoBin = Join-Path $env:USERPROFILE ".cargo\bin"
$env:PATH = "$ClangDir;$CargoBin;$env:PATH"

$CargoToml = Join-Path $RustRoot "Cargo.toml"
$RustOut = Join-Path $BinDir "hexudon_v2.dll"

$sw = [System.Diagnostics.Stopwatch]::StartNew()
$prevFlags = $env:RUSTFLAGS
$env:RUSTFLAGS = "-C target-cpu=native -C link-arg=-static"
try {
    & cargo +stable-x86_64-pc-windows-gnu build --release --target x86_64-pc-windows-gnullvm --manifest-path $CargoToml
    if ($LASTEXITCODE -ne 0) { throw "rust_v2 build failed with exit code $LASTEXITCODE" }
} finally {
    $env:RUSTFLAGS = $prevFlags
}
$BuiltDll = Join-Path $RustRoot "target\x86_64-pc-windows-gnullvm\release\hexudon_v2.dll"
Copy-Item $BuiltDll $RustOut -Force
$sw.Stop()
Write-Host ("Built {0} ({1:N0} bytes) in {2:N2}s" -f $RustOut, (Get-Item $RustOut).Length, $sw.Elapsed.TotalSeconds)
