# Play one official match with the contest build and log it to logs\contest\.
# Usage: powershell -NoProfile -File tools\contest\run-match.ps1 -GameId <game id> [-Peer ip:port/threads/offset] [-NoEngine]
# Settings come from contest.local.json (see contest.example.json); every parameter overrides its setting.
# The engine runs iff engine_exe is set (or -EngineExe given) and -NoEngine is not. -Peer adds a second machine's
# engine worker; the cluster token file is cfg.token_file.
param([Parameter(Mandatory = $true)][string]$GameId, [string]$Mode = "live", [double]$Margin = 0, [string]$Peer = "",
      [string]$Exe = "", [int]$SelectMs = 0, [string]$ClusterBind = "", [switch]$NoEngine, [string]$Url = "",
      [int]$PollMinMs = 0, [string]$EngineExe = "")
. (Join-Path $PSScriptRoot "config.ps1")
$cfg = Get-ContestConfig
$root = $cfg.root
Set-Location $root
if ($Margin -le 0) { $Margin = [double]$cfg.margin }
if (-not $Exe) { $Exe = $cfg.exe }
if ($SelectMs -le 0) { $SelectMs = [int]$cfg.select_ms }
if ($PollMinMs -le 0) { $PollMinMs = [int]$cfg.poll_min_ms }
if (-not $ClusterBind) { $ClusterBind = $cfg.cluster_bind }
if (-not $EngineExe) { $EngineExe = $cfg.engine_exe }
$exePath = Resolve-ContestPath $cfg $Exe
if (-not (Test-Path $exePath)) { throw "missing solver $exePath" }
$engineArgs = ""
if ($EngineExe -and -not $NoEngine) {
    $enginePath = Resolve-ContestPath $cfg $EngineExe
    if (-not (Test-Path $enginePath)) { throw "missing engine $enginePath" }
    $engineArgs = "--engine `"$enginePath`" --engine-select-ms $SelectMs"
    "engine: $enginePath"
}
$cb = if ($ClusterBind) { "--cluster-bind $ClusterBind" } else { "" }
if ($Peer -and $engineArgs) {
    $env:PROCON_AKASHI_ENGINE_PEERS = $Peer
    $env:PROCON37_DISTRIBUTED_TOKEN_FILE = Resolve-ContestPath $cfg $cfg.token_file
    "2-PC: engine coordinator with worker $Peer"
}
$logDir = Join-Path $root "logs\contest"
New-Item -ItemType Directory $logDir -Force | Out-Null
$log = Join-Path $logDir ("match-{0}-{1}.log" -f (Get-Date -Format "MMdd-HHmmss"), $GameId.Substring(0, [Math]::Min(8, $GameId.Length)))
"log: $log"
$urlArg = if ($Url) { "--url $Url" } else { "" }
# cmd merges stderr at the OS level, so PowerShell 5.1 does not wrap the solver's stderr lines as errors.
cmd /c "`"$exePath`" play --server vn --game-id $GameId --mode $Mode --margin $Margin --threads 16 --poll-min-ms $PollMinMs $engineArgs $cb $urlArg --verbose 2>&1" | Tee-Object -FilePath $log