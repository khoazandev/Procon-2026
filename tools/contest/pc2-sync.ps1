# Runs on machine 2 (sent by start-contest.ps1 over SSH): point the solver worker at machine 1's current IP
# and make sure both workers (engine + solver) run. Restarts them only when the IP changed or one is missing.
# Needs this repo checked out on machine 2 with its own contest.local.json (exe, engine_exe, token_file).
param([Parameter(Mandatory = $true)][string]$Pc1)
. (Join-Path $PSScriptRoot "config.ps1")
$cfg = Get-ContestConfig
if ([string]::IsNullOrWhiteSpace($cfg.engine_exe)) { throw "engine_exe is empty in contest.local.json (required on machine 2)" }
$exePath = Resolve-ContestPath $cfg $cfg.exe
$enginePath = Resolve-ContestPath $cfg $cfg.engine_exe
$cmd = Join-Path $cfg.root 'tools\contest\pc2-workers.cmd'
$stateDir = Join-Path $cfg.root 'logs\contest'
New-Item -ItemType Directory $stateDir -Force | Out-Null
$stateFile = Join-Path $stateDir 'pc1.txt'
$last = if (Test-Path $stateFile) { (Get-Content $stateFile -Raw).Trim() } else { "" }
$changed = $last -ne $Pc1
$names = @([IO.Path]::GetFileNameWithoutExtension($exePath), [IO.Path]::GetFileNameWithoutExtension($enginePath))
$running = @(Get-Process $names -ErrorAction SilentlyContinue)
if ($changed -or $running.Count -lt 2) {
    $running | Stop-Process -Force -ErrorAction SilentlyContinue
    Start-Sleep 1
    $tokenPath = Resolve-ContestPath $cfg $cfg.token_file
    $tokenArg = if ($tokenPath) { " `"$tokenPath`"" } else { "" }
    $r = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{ CommandLine = "cmd /c `"`"$cmd`" $Pc1 `"$enginePath`" `"$exePath`"$tokenArg`""; CurrentDirectory = $cfg.root }
    Set-Content $stateFile $Pc1
    Start-Sleep 3
}
$up = (Get-Process $names -ErrorAction SilentlyContinue | ForEach-Object { $_.Name }) -join ','
"PC2 OK: connect=$Pc1 ip-changed=$changed workers=$up"
