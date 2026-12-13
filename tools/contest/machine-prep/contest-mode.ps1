# Contest mode for Procon 2026 (PC1 and PC2). Run as Administrator.
# Everything here is reversible: run contest-restore.ps1 or reboot.
param([string]$ProjectDir = (Resolve-Path "$PSScriptRoot\..\..\..").Path)
$exeNames = 'hexudon.exe'
. (Join-Path $PSScriptRoot '..\config.ps1')
$e = (Get-ContestConfig).engine_exe
if ($e) { $exeNames = @('hexudon.exe', ([IO.Path]::GetFileName($e))) }

$apps = 'Zalo','RobloxPlayerBeta','Discord','Telegram','Teams','ms-teams','OneDrive','Spotify',
        'steam','steamwebhelper','EpicGamesLauncher','chrome','msedge','firefox','opera',
        'PhoneExperienceHost','Widgets','YourPhone','Skype','AnyDesk','UltraViewer','TeamViewer',
        'OneDrive.Sync.Service','CrossDeviceService','CrossDeviceResume','Taskmgr'
$services = 'wuauserv','UsoSvc','BITS','DoSvc','WSearch','SysMain','DiagTrack','WerSvc','MapsBroker','SQLTELEMETRY'

Write-Host "== Closing background apps"
foreach ($a in $apps) { Get-Process -Name $a -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue }

Write-Host "== Stopping services (start again on reboot or restore)"
foreach ($s in $services) { try { Stop-Service -Name $s -Force -ErrorAction Stop; "  stopped $s" } catch { "  skip $s" } }

Write-Host "== High performance power plan, no sleep"
powercfg /setactive 8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c
powercfg /change standby-timeout-ac 0
powercfg /change monitor-timeout-ac 0
powercfg /change hibernate-timeout-ac 0

Write-Host "== Defender: skip scanning the project and solver exes"
Add-MpPreference -ExclusionPath $ProjectDir -ErrorAction SilentlyContinue
Add-MpPreference -ExclusionProcess $exeNames -ErrorAction SilentlyContinue

Write-Host "== Pause Windows Update 1 day"
$u = 'HKLM:\SOFTWARE\Microsoft\WindowsUpdate\UX\Settings'
Set-ItemProperty $u PauseUpdatesExpiryTime ((Get-Date).AddDays(1).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')) -ErrorAction SilentlyContinue

Write-Host "== Remaining heavy processes:"
Get-Process | Sort-Object WS -Descending | Select-Object -First 15 Name,@{n='MB';e={[int]($_.WS/1MB)}} | Format-Table -AutoSize
Write-Host "Done. Start the solver with priority High, e.g.:  start /high hexudon.exe ..."
