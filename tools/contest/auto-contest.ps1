# VN contest driver: type a match id, the script finds its game, waits for the agent-selection window,
# plays it with the contest command (run-match.ps1: HEXUDON plus the configured engine on 2 PCs), then asks for the next id.
# Usage (machine 1, from the repo root, LAN only, no Wi-Fi needed; settings in tools\contest\contest.local.json):
#   powershell -NoProfile -ExecutionPolicy Bypass -File tools\contest\auto-contest.ps1
#   ... -Match 7,9      play these match ids (or game ids) in order, then exit (no prompt)
#   ... -Peer ""        engine on machine 1 only (machine 2 not used)
# If the solver dies mid-match the script relaunches it while the match is still running (HEX rejoins on the
# current day with the server's roles). A run that outlives the match by 90 s is killed (it would wait forever).
param([string]$Match = "", [string]$Peer = "", [string]$ClusterBind = "",
      [int]$TeamId = 0, [string]$Url = "", [int]$SelectMs = 0, [string]$Exe = "", [switch]$NoEngine)
$ErrorActionPreference = "Continue"
. (Join-Path $PSScriptRoot "config.ps1")
$cfg = Get-ContestConfig
$root = $cfg.root
Set-Location $root
if (-not $PSBoundParameters.ContainsKey("Peer")) { $Peer = $cfg.peer }
if (-not $ClusterBind) { $ClusterBind = $cfg.cluster_bind }
if ($TeamId -le 0) { $TeamId = [int]$cfg.team_id }
if ($SelectMs -le 0) { $SelectMs = [int]$cfg.select_ms }
if (-not $Exe) { $Exe = $cfg.exe }
$acct = @{}
foreach ($line in Get-Content (Join-Path $root ".secrets\vn_account.txt")) {
    if ($line -match '^\s*([A-Za-z_]+)\s*=\s*(.*?)\s*$') { $acct[$Matches[1]] = $Matches[2] }
}
$base = if ($Url) { $Url } elseif ($acct["url"]) { $acct["url"] } else { $cfg.url }
$base = $base.TrimEnd('/')
$tmpBody = Join-Path $env:TEMP "auto-contest-body.json"
$tmpOut = Join-Path $env:TEMP "auto-contest-out.json"
$script:token = ""
$script:lastLoginNote = 0

function Write-Note([string]$msg) { Write-Host ("[{0}] {1}" -f (Get-Date -Format "HH:mm:ss"), $msg) }
function Get-Now { [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds() / 1000.0 }

# One HTTP call through curl.exe (it reads %APPDATA%\_curlrc, e.g. insecure + resolve for the contest host).
# Returns @{ Code = <int>; Json = <object or $null> }. Code 0 = no answer.
function Invoke-Api([string]$method, [string]$path, $body, [string]$auth) {
    $cargs = @("-s", "--max-time", "6", "-o", $tmpOut, "-w", "%{http_code}", "-X", $method,
               "-H", "Content-Type: application/json")
    if ($auth) { $cargs += @("-H", "Authorization: $auth") }
    if ($null -ne $body) {
        [IO.File]::WriteAllText($tmpBody, ($body | ConvertTo-Json -Compress), (New-Object Text.UTF8Encoding $false))
        $cargs += @("--data-binary", "@$tmpBody")
    }
    if (Test-Path $tmpOut) { Remove-Item $tmpOut -Force }
    $code = & curl.exe @cargs ($base + $path)
    $n = 0; [void][int]::TryParse("$code", [ref]$n)
    $json = $null
    if ((Test-Path $tmpOut) -and $n -ge 200 -and $n -lt 300) {
        $text = [IO.File]::ReadAllText($tmpOut, [Text.Encoding]::UTF8)
        try { $json = $text | ConvertFrom-Json } catch { $json = $null }
    }
    return @{ Code = $n; Json = $json }
}

function Connect-Server {
    $r = Invoke-Api "POST" "/manager/api/team/signin" @{ account = $acct["username"]; password = $acct["password"] } ""
    if ($r.Code -eq 200 -and $r.Json -and ($r.Json.token -or $r.Json.access_token)) {
        $script:token = if ($r.Json.token) { $r.Json.token } else { $r.Json.access_token }
        return $true
    }
    if ((Get-Now) - $script:lastLoginNote -ge 15) {
        Write-Note "dang nhap that bai (HTTP $($r.Code)); kiem tra day LAN va .secrets\vn_account.txt"
        $script:lastLoginNote = Get-Now
    }
    return $false
}

function Get-Data($json) {
    if ($null -eq $json) { return @() }
    if ($json.PSObject.Properties.Name -contains "data") { return @($json.data | Where-Object { $_ }) }
    return @($json | Where-Object { $_ })
}

# Manager API call with the raw token; signs in again once on 401.
function Invoke-Manager([string]$path) {
    if (-not $script:token) { [void](Connect-Server) }
    $r = Invoke-Api "GET" $path $null $script:token
    if ($r.Code -eq 401 -and (Connect-Server)) { $r = Invoke-Api "GET" $path $null $script:token }
    return $r
}

function Show-Matches {
    $r = Invoke-Manager "/manager/api/match"
    if ($r.Code -ne 200) { Write-Note "khong lay duoc danh sach tran (HTTP $($r.Code))"; return }
    Write-Host "  ID   TRAN co doi $TeamId                          ACTIVE PRACTICE"
    foreach ($m in (Get-Data $r.Json)) {
        $teams = @($m.teams | Where-Object { $_ })
        $ours = ($teams.Count -eq 0) -or (@($teams | Where-Object { $_.id -eq $TeamId }).Count -gt 0)
        if (-not $ours) { continue }
        Write-Host ("  {0,-4} {1,-40} {2,-6} {3}" -f $m.id, $m.name, $m.is_active, $m.is_practice)
        foreach ($g in @(Get-GameIds "$($m.id)")) { Write-Host "         game id: $g" }
    }
}

function Get-GameIds([string]$matchId) {
    $r = Invoke-Manager ("/manager/api/question?match%5Beq_id%5D=" + $matchId)
    if ($r.Code -ne 200) { return @() }
    $ids = @()
    foreach ($q in (Get-Data $r.Json)) {
        $qd = $q.question_data
        if ($qd -is [string] -and $qd) { try { $qd = $qd | ConvertFrom-Json } catch { $qd = $null } }
        $gid = if ($qd -and $qd.game_id) { "$($qd.game_id)" } else { "$($q.id)" }
        if ($gid) { $ids += $gid }
    }
    return $ids
}

function Get-Config([string]$gid) {
    if (-not $script:token) { [void](Connect-Server) }
    $path = "/api/game/config?game_id=" + $gid
    $r = Invoke-Api "GET" $path $null ("Bearer " + $script:token)
    if ($r.Code -eq 401 -and (Connect-Server)) { $r = Invoke-Api "GET" $path $null ("Bearer " + $script:token) }
    return $r
}

# TCP connect to the engine worker ("ip:port/threads/offset"), 1 s timeout. The worker drops the empty
# connection and keeps listening for the real coordinator.
function Test-Peer([string]$spec) {
    $hp = $spec.Split('/')[0]; $i = $hp.LastIndexOf(':')
    $c = New-Object Net.Sockets.TcpClient
    try { return ($c.ConnectAsync($hp.Substring(0, $i), [int]$hp.Substring($i + 1)).Wait(1000) -and $c.Connected) }
    catch { return $false }
    finally { $c.Close() }
}

function Get-Summary([string]$log) {
    if (-not $log -or -not (Test-Path $log)) { return "" }
    $hit = Select-String -Path $log -Pattern "VN match finished" -SimpleMatch | Select-Object -Last 1
    if ($hit) { return $hit.Line.Trim() } else { return "" }
}

# Plays one game id: waits until its config opens, plays, relaunches while the match still runs.
function Invoke-Game([string]$gid) {
    $launches = 0; $lastWait = 0
    while ($true) {
        $r = Get-Config $gid
        if ($r.Code -ne 200 -or $null -eq $r.Json) {
            if ((Get-Now) - $lastWait -ge 15) { Write-Note "game $gid chua mo (HTTP $($r.Code)), dang cho..."; $lastWait = Get-Now }
            Start-Sleep -Milliseconds 1000
            continue
        }
        # Some servers answer 200 with board_withheld and no map before agent selection opens.
        if ($r.Json.board_withheld -or $null -eq $r.Json.daySeconds) {
            if ((Get-Now) - $lastWait -ge 15) { Write-Note "game ${gid}: de con an (chua mo chon xe), dang cho..."; $lastWait = Get-Now }
            Start-Sleep -Milliseconds 400
            continue
        }
        $startsAt = [double]$r.Json.startsAt
        $total = 0.0; foreach ($s in @($r.Json.daySeconds)) { $total += [double]$s }
        $endAt = $startsAt + $total
        $now = Get-Now
        if ($startsAt -gt 0 -and $now -ge $endAt - 2) {
            if ($launches -eq 0) { Write-Note "game $gid da ket thuc ($([int]($now - $endAt)) s truoc); bo qua" }
            return
        }
        if ($launches -ge 5) { Write-Note "game ${gid}: da chay lai 5 lan, dung. Chay tay run-match.ps1 -GameId $gid"; return }
        $launches++
        $note = if ($startsAt -gt $now) { "chon xe con $([int]($startsAt - $now)) s" } else { "vao muon, tran da chay $([int]($now - $startsAt)) s" }
        Write-Note "VAO TRAN game $gid ($note, lan $launches)"
        # A configured but dead peer leaves the engine without roles and without a day-1 plan (tested 2026-12-09:
        # the guard fell back to HEX). Probe it first and run the engine on machine 1 alone if it does not answer.
        $usePeer = $Peer
        if ($usePeer -and -not $NoEngine -and -not (Test-Peer $usePeer)) {
            Write-Note "may 2 ($($usePeer.Split('/')[0])) khong tra loi: tran nay chay engine tren may 1"
            $usePeer = ""
        }
        $runMatch = Join-Path $PSScriptRoot "run-match.ps1"
        $rmArgs = @("-NoProfile", "-ExecutionPolicy", "Bypass", "-File", "`"$runMatch`"",
                    "-GameId", "`"$gid`"", "-SelectMs", "$SelectMs", "-Exe", "`"$Exe`"")
        if ($ClusterBind) { $rmArgs += @("-ClusterBind", "`"$ClusterBind`"") }
        if ($usePeer -and -not $NoEngine) { $rmArgs += @("-Peer", "`"$usePeer`"") }
        if ($NoEngine) { $rmArgs += "-NoEngine" }
        if ($base) { $rmArgs += @("-Url", "`"$base`"") }
        $t0 = (Get-Date).AddSeconds(-1)
        $p = Start-Process -FilePath "powershell.exe" -ArgumentList $rmArgs -NoNewWindow -PassThru
        $killAt = if ($startsAt -gt 0) { $endAt + 90 } else { [double]::MaxValue }
        while (-not $p.HasExited) {
            if ((Get-Now) -gt $killAt) {
                Write-Note "tran da het ma chuong trinh chua thoat: dung no"
                & taskkill.exe /PID $p.Id /T /F | Out-Null
                break
            }
            Start-Sleep -Milliseconds 500
        }
        $log = Get-ChildItem (Join-Path $root "logs\contest\match-*.log") -ErrorAction SilentlyContinue |
               Where-Object { $_.LastWriteTime -ge $t0 } | Sort-Object LastWriteTime | Select-Object -Last 1
        $sum = if ($log) { Get-Summary $log.FullName } else { "" }
        if ($sum) { Write-Note "XONG game ${gid}: $sum"; Write-Note "log: $($log.FullName)"; return }
        Write-Note "chuong trinh dung truoc khi het tran; kiem tra lai..."
        Start-Sleep -Milliseconds 500
    }
}

function Invoke-Match([string]$matchId) {
    $ids = @(Get-GameIds $matchId)
    $waitStart = Get-Now
    while ($ids.Count -eq 0) {
        if ((Get-Now) - $waitStart -ge 15) { Write-Note "match $matchId chua co de, dang cho..."; $waitStart = Get-Now }
        Start-Sleep -Seconds 2
        $ids = @(Get-GameIds $matchId)
    }
    Write-Note "match ${matchId}: $($ids.Count) game: $($ids -join ', ')"
    foreach ($gid in $ids) { Invoke-Game $gid }
    Write-Note "HET match $matchId"
}

# A game id (uuid, e.g. 07b88613-1250-...) is played directly; anything else is a match id.
function Invoke-Target([string]$t) {
    $t = $t.Trim().Trim('"', "'")
    if (-not $t) { return }
    if ($t -match '^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-') { Write-Note "game id $t"; Invoke-Game $t; Write-Note "HET game $t" }
    else { Invoke-Match $t }
}

Write-Note "may chu $base, doi $TeamId, peer '$Peer'"
if (-not (Connect-Server)) { Write-Note "se thu dang nhap lai khi chon tran" }
if ($Match) {
    foreach ($m in ($Match -split '[,\s]+' | Where-Object { $_ })) { Invoke-Target $m }
    Write-Note "AUTO DONE"
    exit 0
}
while ($true) {
    Show-Matches
    $in = Read-Host "Nhap game id (vd 07b88613-1250-...) hoac match id (vd 5); nhieu cai cach nhau dau phay; Enter = xem lai; q = thoat"
    if ($in -match '^\s*q\s*$') { break }
    foreach ($m in ($in -split '[,\s]+' | Where-Object { $_ })) { Invoke-Target $m }
}
