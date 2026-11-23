[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [ValidateSet('VnReplay', 'VnPractice', 'JpRollout')]
    [string]$Probe,
    [ValidateRange(1, 3)]
    [int]$Pairs = 1,
    [string]$Candidate,
    [string]$Baseline,
    [switch]$SameVnFlags
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
$repo = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).Path
$bench = Join-Path $repo '.bench/ratchet_a0'
if ($SameVnFlags -and (!$Baseline -or $Probe -eq 'JpRollout')) {
    throw 'SameVnFlags requires a VN probe and an explicit baseline executable.'
}

function Resolve-Input([string]$Path) {
    if (![IO.Path]::IsPathRooted($Path)) {
        $Path = Join-Path $repo $Path
    }
    (Get-Item -LiteralPath $Path).FullName
}

if (!$Candidate) {
    $Candidate = if ($Probe -eq 'JpRollout') {
        '.bench/ratchet_a0/hexudon_final_nov23.exe'
    } else {
        '.bench/candidates/cand_nov23_vn_combo/hexudon_cand.exe'
    }
}
$candidateExe = Resolve-Input $Candidate
if ($Probe -eq 'JpRollout') {
    if ($Baseline) { throw 'JpRollout compares the same executable with the rollout flag on and off.' }
    $controlExe = $candidateExe
    $controlFlags = @{ HEXUDON_DISABLE_CROWD_ROLLOUT = '1' }
    $candidateFlags = @{ HEXUDON_DISABLE_CROWD_ROLLOUT = '0' }
} else {
    if (!$Baseline) { $Baseline = '.bench/ratchet_a0/hexudon_a0_replay.exe' }
    $controlExe = Resolve-Input $Baseline
    $controlFlags = @{}
    $candidateFlags = @{ HEXUDON_VN_COMBO = '1'; HEXUDON_CAND_SINGLE_OV_SPLIT = '1' }
    if ($SameVnFlags) { $controlFlags = $candidateFlags.Clone() }
}

$cases = switch ($Probe) {
    'VnReplay' {
        [pscustomobject]@{ id = 'q1-a'; map = 'Q1'; first = 6; last = 8; state = 'a0_q1_diag_r1.json' }
        [pscustomobject]@{ id = 'q1-b'; map = 'Q1'; first = 6; last = 8; state = 'a0_q1_diag_r2.json' }
        [pscustomobject]@{ id = 'q4'; map = 'Q4'; first = 5; last = 6; state = 'a0_q4_diag_r1.json' }
    }
    'VnPractice' {
        [pscustomobject]@{ id = 'vn'; maps = @('Q1', 'Q2', 'Q3', 'Q4', 'Q5'); command = @('bench-vn', '--coverage-retries', '0') }
    }
    'JpRollout' {
        [pscustomobject]@{ id = 'jp'; maps = @('final_m1', 'r1_m5'); command = @('bench-jp', '--teams', '10', '--maps', 'final_m1,r1_m5') }
    }
}
foreach ($case in $cases) {
    if ($case.state) {
        $case.state = Resolve-Input (Join-Path $bench ('diag_23nov/' + $case.state))
        $case | Add-Member -NotePropertyName state_sha256 -NotePropertyValue (Get-FileHash -LiteralPath $case.state).Hash
    }
}

# Leave account and shell settings alone. Clear only solver experiment flags.
$solverFlags = @(
    'HEXUDON_HK_TRACE', 'HEXUDON_PHASE_TRACE', 'HEXUDON_MIDDAY_BEAM', 'HEXUDON_CORRIDOR_HUBS',
    'HEXUDON_JOINT_EOD', 'HEXUDON_ARCHIVE_TAIL', 'HEXUDON_SHADOW_REJECT',
    'HEXUDON_DISABLE_CROWD_ROLLOUT', 'HEXUDON_DISABLE_VN_COMBO',
    'HEXUDON_FIX_COL_SPLIT', 'HEXUDON_FIX_Q4_TIGHT76', 'HEXUDON_FIX_CORNER_SPAN',
    'HEXUDON_FIX_SOLO_ALL', 'HEXUDON_CAND_OUTLIER_PARK', 'HEXUDON_CAND_HK_JAM_GUARD',
    'HEXUDON_CAND_SINGLE_OV_SPLIT', 'HEXUDON_CAND_OV_REFUEL_RESCUE', 'HEXUDON_VN_COMBO'
)
$originalEnv = @{}
foreach ($flag in $solverFlags) {
    $originalEnv[$flag] = [Environment]::GetEnvironmentVariable($flag, 'Process')
}
$profiles = @{
    A = @{ exe = $controlExe; flags = $controlFlags; sha256 = (Get-FileHash -LiteralPath $controlExe).Hash }
    B = @{ exe = $candidateExe; flags = $candidateFlags; sha256 = (Get-FileHash -LiteralPath $candidateExe).Hash }
}

$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$runId = "$stamp-$Probe-$([Guid]::NewGuid().ToString('N').Substring(0, 8))"
$outDir = Join-Path $bench "next-probes/$runId"
New-Item -ItemType Directory -Path $outDir | Out-Null
Write-Host "Artifacts $outDir"
$manifest = [ordered]@{
    probe = $Probe
    pairs = $Pairs
    budget_sec = 2
    threads = 4
    profiles = $profiles
    cases = @($cases)
    map_files = @((Join-Path $repo '.bench/vn/practice_maps.json'))
}
if ($Probe -eq 'JpRollout') {
    $manifest.map_files = @('final_m1', 'r1_m5') | ForEach-Object { Join-Path $repo "official/jp/maps/$_.json" }
}
$manifest.map_files = @($manifest.map_files | ForEach-Object { Get-FileHash -LiteralPath $_ | Select-Object Path, Hash })
$manifest | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath (Join-Path $outDir 'manifest.json') -Encoding utf8

function Invoke-Probe($Case, [string]$Side, [int]$Pair) {
    $profile = $profiles[$Side]
    foreach ($flag in $solverFlags) {
        Remove-Item -LiteralPath "Env:$flag" -ErrorAction SilentlyContinue
    }
    foreach ($flag in $profile.flags.Keys) {
        Set-Item -LiteralPath "Env:$flag" -Value $profile.flags[$flag]
    }
    $tag = "r$Pair-$Side-$($Case.id)"
    $jsonPath = Join-Path $outDir "$tag.json"
    $logPath = Join-Path $outDir "$tag.log"
    $command = if ($Case.state) {
        @('diagnose', '--map', $Case.map, '--teams', '1', '--from-day', $Case.first,
            '--to-day', $Case.last, '--state-in', $Case.state)
    } else { $Case.command + '--verbose-days' }
    $command += @('--budget', '2.0', '--threads', '4', '--out', $jsonPath)
    $exe = $profile.exe
    & $exe @command *> $logPath
    $rc = $LASTEXITCODE
    if ($rc -ne 0) { throw "$tag exit $rc. Log $logPath" }
    if (!(Test-Path -LiteralPath $jsonPath -PathType Leaf)) { throw "$tag did not produce JSON. Log $logPath" }
    $doc = Get-Content -LiteralPath $jsonPath -Raw | ConvertFrom-Json
    if ($doc.budget_sec -ne 2) { throw "$tag used an unexpected budget" }
    $invalid = if ($Case.state) { $doc.bench_row.invalid_days } else { $doc.invalid_days }
    if ($null -eq $invalid -or $invalid -ne 0) { throw "$tag has invalid days or missing validation data" }
    if ($Case.state) {
        $days = @($doc.days)
        if ($doc.map_name -ne $Case.map -or $doc.teams -ne 1 -or
            ($days.day -join ',') -ne (($Case.first..$Case.last) -join ',') -or
            $doc.window.days_solved -ne $days.Count) {
            throw "$tag does not match the requested replay window"
        }
        Write-Host "$tag $($doc.window.daily_sum)/$($doc.window.ceiling) per day [$($days.collected_chains -join ',')]"
        return [pscustomobject]@{ pair = $Pair; side = $Side; case = $Case.id; map = $Case.map;
            daily = $doc.window.daily_sum; ceiling = $doc.window.ceiling; udons = $doc.window.udons;
            days = $days | Select-Object day, collected_chains, udons, missed_chains; json = $jsonPath }
    }
    if ((($doc.rows.map_name | Sort-Object) -join ',') -ne (($Case.maps | Sort-Object) -join ',')) {
        throw "$tag does not contain exactly the requested maps"
    }
    foreach ($row in $doc.rows) {
        if ($null -eq $row.invalid_days -or $row.invalid_days -ne 0 -or
            $null -eq $row.unique_chains -or $null -eq $row.daily_sum -or $null -eq $row.udons) {
            throw "$tag includes an invalid or incomplete map row"
        }
        Write-Host "$tag $($row.map_name) $($row.daily_sum)/$($row.ceiling) $($row.udons)u"
        [pscustomobject]@{ pair = $Pair; side = $Side; case = $Case.id; map = $row.map_name;
            unique = $row.unique_chains; daily = $row.daily_sum; ceiling = $row.ceiling;
            udons = $row.udons; elapsed_sec = $row.elapsed_sec; json = $jsonPath }
    }
}

Push-Location -LiteralPath $repo
try {
    $results = foreach ($pair in 1..$Pairs) {
        $order = if ($pair % 2) { 'A', 'B' } else { 'B', 'A' }
        foreach ($case in $cases) {
            foreach ($side in $order) {
                Invoke-Probe $case $side $pair
            }
        }
    }
    $votes = foreach ($group in $results | Group-Object case, map) {
        $a = @($group.Group | Where-Object side -eq A | Sort-Object unique, daily, udons)
        $b = @($group.Group | Where-Object side -eq B | Sort-Object unique, daily, udons)
        $mid = [int][Math]::Floor(($Pairs - 1) / 2)
        $change = 0
        $criterion = 'tie'
        foreach ($metric in 'unique', 'daily', 'udons') {
            $change = [Math]::Sign([int]$b[$mid].$metric - [int]$a[$mid].$metric)
            if ($change) { $criterion = $metric; break }
        }
        [pscustomobject]@{ case = $a[0].case; map = $a[0].map; a_daily = @($a.daily); b_daily = @($b.daily);
            median_delta = $b[$mid].daily - $a[$mid].daily; comparison = $change; deciding_criterion = $criterion }
    }
    $output = [ordered]@{ results = @($results); comparison_by_map = @($votes) }
    if ($Probe -eq 'VnPractice') {
        $candidateRows = @($results | Where-Object side -eq B)
        $output.full_1600_runs = @($candidateRows | Group-Object pair | Where-Object {
            $_.Count -eq 5 -and @($_.Group | Where-Object daily -eq 320).Count -eq 5
        }).Count
        $output.no_map_regression = @($votes | Where-Object comparison -lt 0).Count -eq 0
        $output.q2_to_q5_retain_ceiling = @($candidateRows | Where-Object { $_.map -ne 'Q1' -and $_.daily -lt 320 }).Count -eq 0
    }
    $output | ConvertTo-Json -Depth 9 | Set-Content -LiteralPath (Join-Path $outDir 'summary.json') -Encoding utf8
    $votes | Format-Table
} finally {
    Pop-Location
    foreach ($flag in $solverFlags) {
        if ($null -eq $originalEnv[$flag]) {
            Remove-Item -LiteralPath "Env:$flag" -ErrorAction SilentlyContinue
        } else {
            Set-Item -LiteralPath "Env:$flag" -Value $originalEnv[$flag]
        }
    }
}
