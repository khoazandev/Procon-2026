# Undo contest-mode.ps1. Run as Administrator.
param([string]$ProjectDir = (Resolve-Path "$PSScriptRoot\..\..\..").Path)
$exeNames = 'hexudon.exe'
. (Join-Path $PSScriptRoot '..\config.ps1')
$e = (Get-ContestConfig).engine_exe
if ($e) { $exeNames = @('hexudon.exe', ([IO.Path]::GetFileName($e))) }
foreach ($s in 'wuauserv','UsoSvc','BITS','DoSvc','WSearch','SysMain','DiagTrack','WerSvc','MapsBroker','SQLTELEMETRY') { Start-Service $s -ErrorAction SilentlyContinue }
powercfg /setactive 381b4222-f694-41f0-9685-ff5bb260df2e
powercfg /change standby-timeout-ac 30
powercfg /change monitor-timeout-ac 10
Remove-MpPreference -ExclusionPath $ProjectDir -ErrorAction SilentlyContinue
Remove-MpPreference -ExclusionProcess $exeNames -ErrorAction SilentlyContinue
Remove-ItemProperty 'HKLM:\SOFTWARE\Microsoft\WindowsUpdate\UX\Settings' PauseUpdatesExpiryTime -ErrorAction SilentlyContinue
Write-Host "Restored."
