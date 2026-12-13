# Machine 1 at the venue, one command (THI.bat): waits for the LAN cable, checks the contest server, steps the
# clock to the contest server, finds machine 2 (engine worker on port 39370), points machine 2's solver worker at this
# PC over SSH (pc2-sync.ps1), then runs auto-contest.ps1 with the right -Peer in this window.
# Needs admin for the clock step: it asks UAC once and reopens itself elevated.
param([string]$Pc2Hint = "")
. (Join-Path $PSScriptRoot "config.ps1")
$cfg = Get-ContestConfig
if (-not $Pc2Hint) { $Pc2Hint = $cfg.pc2_hint }
$self = $MyInvocation.MyCommand.Path
$admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $admin) {
    $elevArgs = @('-NoExit', '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', "`"$self`"")
    if ($Pc2Hint) { $elevArgs += @('-Pc2Hint', "`"$Pc2Hint`"") }
    Start-Process powershell -Verb RunAs -ArgumentList $elevArgs
    exit
}
$root = $cfg.root
Set-Location $root
$host.UI.RawUI.WindowTitle = "PROCON THI"
New-Item -ItemType Directory (Join-Path $root "logs\contest") -Force | Out-Null
Start-Transcript -Path (Join-Path $root "logs\contest\start-contest.log") -Append | Out-Null
function Write-Note([string]$msg) { Write-Host ("[{0}] {1}" -f (Get-Date -Format "HH:mm:ss"), $msg) }

# 1. LAN: wait for a wired IPv4 address (in the subnet of pc2_hint when set, else any private one).
$lanPrefix = if ($Pc2Hint) { ($Pc2Hint -replace '\.\d+$', '') + '.' } else { "" }
$contestHost = ([Uri]$cfg.url).Host
$last = [DateTime]::MinValue
while ($true) {
    $ip = Get-NetIPAddress -AddressFamily IPv4 -ErrorAction SilentlyContinue |
          Where-Object { ($(if ($lanPrefix) { $_.IPAddress.StartsWith($lanPrefix) } else { $_.IPAddress -match '^(10\.|192\.168\.|172\.(1[6-9]|2\d|3[01])\.)' })) -and $_.InterfaceAlias -notmatch 'Wi-?Fi|Wireless' } | Select-Object -First 1
    if ($ip) { break }
    if (((Get-Date) - $last).TotalSeconds -ge 5) { Write-Note "chua co mang LAN: cam day LAN vao may 1..."; $last = Get-Date }
    Start-Sleep -Milliseconds 700
}
$myIp = $ip.IPAddress
Write-Note "LAN OK: may 1 = $myIp ($($ip.InterfaceAlias))"

# 2. Contest server (expects HTTP 401 without a token).
while ($true) {
    $code = & curl.exe -s -o NUL -w "%{http_code}" --max-time 4 "$($cfg.url.TrimEnd('/'))/api/game/config"
    if ("$code" -match '^[1-5]\d\d$') { Write-Note "may chu thi OK (HTTP $code)"; break }
    Write-Note "chua toi duoc may chu thi (HTTP $code), thu lai..."
    Start-Sleep 2
}

# 3. Clock: step to the contest server NTP (offset = server - local).
function Get-Offset {
    $line = w32tm /stripchart /computer:$contestHost /samples:1 /dataonly | Select-Object -Last 1
    if ($line -match ',\s*([+-]\d+\.\d+)s') { return [double]$Matches[1] } else { return $null }
}
Start-Service w32time -ErrorAction SilentlyContinue
$off = Get-Offset
if ($null -ne $off -and [Math]::Abs($off) -gt 0.1 -and [Math]::Abs($off) -lt 60) {
    Set-Date -Date ((Get-Date).AddSeconds($off)) | Out-Null
    Write-Note "da chinh dong ho $off s"
    $off = Get-Offset
}
if ($null -eq $off) { Write-Note "CANH BAO: khong do duoc gio may chu (NTP $contestHost)" } else { Write-Note "dong ho lech $off s" }

# 4. Machine 2: the host whose engine worker port 39370 answers. Hint first, then ARP neighbours, then two /24s.
function Test-Port([string]$h, [int]$ms) {
    $c = New-Object Net.Sockets.TcpClient
    try { return ($c.ConnectAsync($h, 39370).Wait($ms) -and $c.Connected) } catch { return $false } finally { $c.Close() }
}
$pc2 = $null
$cands = @($Pc2Hint | Where-Object { $_ }) + @(arp -a | ForEach-Object { if ($_ -match '^\s*(\d+\.\d+\.\d+\.\d+)\s' -and (-not $lanPrefix -or $Matches[1].StartsWith($lanPrefix))) { $Matches[1] } } | Where-Object { $_ -ne $myIp })
foreach ($h in ($cands | Select-Object -Unique)) { if (Test-Port $h 400) { $pc2 = $h; break } }
if (-not $pc2) {
    Write-Note "dang quet tim may 2..."
    $nets = @(($Pc2Hint -replace '\.\d+$', ''), ($myIp -replace '\.\d+$', '')) | Where-Object { $_ } | Select-Object -Unique
    $probes = foreach ($n in $nets) { foreach ($i in 1..254) {
        $h = "$n.$i"; if ($h -eq $myIp) { continue }
        $c = New-Object Net.Sockets.TcpClient; [pscustomobject]@{ Host = $h; Client = $c; Task = $c.ConnectAsync($h, 39370) } } }
    Start-Sleep -Milliseconds 1500
    $hit = $probes | Where-Object { $_.Task.Status -eq 'RanToCompletion' -and $_.Client.Connected } | Select-Object -First 1
    if ($hit) { $pc2 = $hit.Host }
    $probes | ForEach-Object { try { $_.Client.Close() } catch {} }
}
$peer = ""
if ($pc2) {
    Write-Note "tim thay may 2 = $pc2"
    $peer = "${pc2}:39370/16/15"  # ip:port/threads/worker-offset (pc2-workers.cmd uses the same offset)
    # 5. Point machine 2's HEX worker at this PC and make sure both workers run.
    # Machine 2 needs this repo (git pull) with its own contest.local.json; the two scripts are refreshed from here.
    if ([string]::IsNullOrWhiteSpace($cfg.pc2_repo)) { throw "pc2_repo is empty in contest.local.json (required to sync machine 2)" }
    $sshHost = $cfg.pc2_ssh_host
    $dest = ($cfg.pc2_repo -replace '\\', '/').TrimEnd('/') + "/tools/contest/"
    foreach ($f in "pc2-sync.ps1", "pc2-workers.cmd") {
        $src = Join-Path $PSScriptRoot $f
        & scp.exe -q -o BatchMode=yes -o ConnectTimeout=5 -o "HostName=$pc2" "$src" "${sshHost}:${dest}${f}"
    }
    $remoteScript = $cfg.pc2_repo.TrimEnd('\', '/') + "\tools\contest\pc2-sync.ps1"
    $out = & ssh.exe -o BatchMode=yes -o ConnectTimeout=5 -o "HostName=$pc2" $sshHost "powershell -NoProfile -ExecutionPolicy Bypass -File \`"$remoteScript\`" -Pc1 $myIp"
    $ok = @($out | Where-Object { $_ -match 'PC2 OK' })
    if ($ok) { Write-Note $ok[-1] } else { Write-Note "CANH BAO: khong SSH duoc vao may 2; worker solver cua may 2 co the khong noi ve. Engine may 2 van dung." }
} else {
    Write-Note "KHONG tim thay may 2 (cong 39370): thi bang 1 may (engine va solver tren may 1)"
}

# 6. Contest driver.
Write-Note "mo script thi..."
& (Join-Path $PSScriptRoot "auto-contest.ps1") -Peer $peer
