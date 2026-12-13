# Contest settings: contest.example.json (committed) overridden by contest.local.json (gitignored).
function Get-ContestConfig {
    param([string]$Dir = $PSScriptRoot)
    $cfg = Get-Content -Raw (Join-Path $Dir 'contest.example.json') | ConvertFrom-Json
    $local = Join-Path $Dir 'contest.local.json'
    if (Test-Path $local) {
        $over = Get-Content -Raw $local | ConvertFrom-Json
        foreach ($p in $over.PSObject.Properties) {
            $cfg | Add-Member -NotePropertyName $p.Name -NotePropertyValue $p.Value -Force
        }
    }
    $root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
    $cfg | Add-Member -NotePropertyName root -NotePropertyValue $root -Force
    $cfg
}

# Absolute path of a config path (relative paths are under the repo root).
function Resolve-ContestPath($cfg, [string]$p) {
    if (-not $p) { return "" }
    if ([IO.Path]::IsPathRooted($p)) { return $p }
    Join-Path $cfg.root $p
}