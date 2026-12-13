# Self-check for Get-ContestConfig: powershell -NoProfile -File tools\contest\test-config.ps1
. (Join-Path $PSScriptRoot 'config.ps1')
$d = Join-Path $env:TEMP ("cfgtest-" + [guid]::NewGuid())
New-Item -ItemType Directory $d | Out-Null
Copy-Item (Join-Path $PSScriptRoot 'contest.example.json') $d
$c = Get-ContestConfig -Dir $d
if ($c.team_id -ne 0 -or $c.margin -ne 3) { throw "defaults not read" }
'{"team_id": 7, "peer": "10.0.0.2:39370/16/15"}' | Out-File (Join-Path $d 'contest.local.json') -Encoding ascii
$c = Get-ContestConfig -Dir $d
if ($c.team_id -ne 7 -or $c.peer -ne '10.0.0.2:39370/16/15' -or $c.margin -ne 3) { throw "local override failed" }
Remove-Item -Recurse -Force $d
'config ok'