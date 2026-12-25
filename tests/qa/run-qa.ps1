param(
    [string]$RepoRoot = (Split-Path -Parent (Split-Path -Parent $PSScriptRoot)),
    [switch]$Vm,
    [switch]$SkipUnit,
    [switch]$SkipArtifacts,
    [switch]$SkipHostSmoke,
    [int]$KeepReports = 12
)
$ErrorActionPreference = 'Continue'
. (Join-Path $PSScriptRoot 'common.ps1')
$repo = (Resolve-Path $RepoRoot).Path
$stamp = (Get-Date).ToString('yyyyMMdd-HHmmss')
$runDir = Join-Path $PSScriptRoot ("reports\qa-" + $stamp)
New-Item -ItemType Directory -Force -Path $runDir | Out-Null
$started = Get-Date
$suiteOutputs = @()

function Invoke-QaSuiteScript([string]$ScriptName, [string]$SuiteId, [string[]]$ExtraArgs = @()) {
    $scriptPath = Join-Path $PSScriptRoot $ScriptName
    $outFile = Join-Path $runDir ($SuiteId + '.json')
    $logFile = Join-Path $runDir ($SuiteId + '.log')
    Write-Host ("=== QA suite: {0} ===" -f $SuiteId)
    $argsList = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $scriptPath, '-OutFile', $outFile, '-RepoRoot', $repo) + $ExtraArgs
    & powershell.exe @argsList 2>&1 | Tee-Object -FilePath $logFile | ForEach-Object { Write-Host $_ }
    return $outFile
}

if (-not $SkipUnit) { $suiteOutputs += (Invoke-QaSuiteScript 'suite-unit.ps1' 'unit') }
if (-not $SkipArtifacts) { $suiteOutputs += (Invoke-QaSuiteScript 'suite-artifacts.ps1' 'artifacts') }
if (-not $SkipHostSmoke) {
    $suiteOutputs += (Invoke-QaSuiteScript 'suite-web-ui.ps1' 'web-ui')
    $suiteOutputs += (Invoke-QaSuiteScript 'suite-buttons-smoke.ps1' 'buttons-smoke')
    $suiteOutputs += (Invoke-QaSuiteScript 'suite-reporter-smoke.ps1' 'reporter-smoke')
    $suiteOutputs += (Invoke-QaSuiteScript 'suite-stt-smoke.ps1' 'stt-smoke')
}

$vmResults = @()
if ($Vm) {
    Write-Host '=== QA suite: windows-vm (install + security + updates + PIN + reporter smoke) ==='
    # Python is only needed for the VM image/QEMU scripts; pick it up from
    # DSM_PYTHON, the standard per-user install or PATH instead of a hardcoded user.
    $py = $env:DSM_PYTHON
    if (-not $py -or -not (Test-Path -LiteralPath $py)) {
        $py = $null
        foreach ($cand in @(
            (Join-Path $env:LOCALAPPDATA 'Programs\Python\Python312\python.exe'),
            (Join-Path $env:LOCALAPPDATA 'Programs\Python\Python313\python.exe'),
            (Join-Path $env:LOCALAPPDATA 'Programs\Python\Python311\python.exe')
        )) {
            if (Test-Path -LiteralPath $cand) { $py = $cand; break }
        }
        if (-not $py) {
            $cmd = Get-Command python -ErrorAction SilentlyContinue
            if ($cmd) { $py = $cmd.Source }
        }
        if (-not $py) { $py = 'python' }
    }
    $vmBase = if ($env:DSM_VM_DIR) { $env:DSM_VM_DIR } else { Join-Path $env:LOCALAPPDATA 'Temp\opencode\vm' }
    $vmLog = Join-Path $runDir 'vm.log'
    & $py (Join-Path $repo 'tests\vm\build_app_media.py') 2>&1 | Tee-Object -FilePath (Join-Path $runDir 'vm-media.log') | Out-Host
    $vmMediaExit = $LASTEXITCODE
    $vmExit = 1
    if ($vmMediaExit -eq 0) {
        & $py (Join-Path $repo 'tests\vm\run_app_vm.py') 2>&1 | Tee-Object -FilePath $vmLog | Out-Host
        $vmExit = $LASTEXITCODE
    }
    $serial = Join-Path $vmBase 'work\apptest_serial_final.txt'
    if (Test-Path -LiteralPath $serial) {
        Copy-Item -LiteralPath $serial -Destination (Join-Path $repo 'tests\vm\last-run-serial.txt') -Force
        foreach ($line in (Get-Content -LiteralPath $serial -Encoding UTF8)) {
            if ($line -match '^QA_RESULT\|([^|]*)\|([^|]*)\|([^|]*)\|([^|]*)\|?(.*)$') {
                $vmResults += [ordered]@{
                    suite = $Matches[1]; status = $Matches[2].ToLowerInvariant(); severity = $Matches[3].ToLowerInvariant();
                    name = $Matches[4]; detail = (Format-QaDetail $Matches[5]); category = 'vm'
                    severity_score = (Get-QaSeverityScore $Matches[3].ToLowerInvariant())
                    need_patch_immediately = ($Matches[2].ToLowerInvariant() -eq 'fail' -and $Matches[3].ToLowerInvariant() -eq 'critical')
                }
            }
        }
    }
    $vmFailCount = @($vmResults | Where-Object { $_.status -ne 'pass' }).Count
    if ($vmResults.Count -eq 0 -or $vmFailCount -gt 0 -or $vmExit -ne 0) {
        if ($vmFailCount -eq 0) {
            $vmResults += [ordered]@{
                suite = 'windows-vm'; status = 'fail'; severity = 'severe'; severity_score = 4; need_patch_immediately = $false;
                name = 'vm_run_incomplete'; detail = ("run_app_vm exit=" + $vmExit + "; media_exit=" + $vmMediaExit + "; results=" + $vmResults.Count); category = 'vm'
            }
        }
    } else {
        $vmResults += [ordered]@{
            suite = 'windows-vm'; status = 'pass'; severity = 'low'; severity_score = 1; need_patch_immediately = $false;
            name = 'vm_run_completed'; detail = ("run_app_vm exit=0; structured_results=" + $vmResults.Count); category = 'vm'
        }
    }
}

# ---------- aggregate all suite JSON + VM structured lines ----------
$allResults = New-Object System.Collections.ArrayList
$suiteSummaries = New-Object System.Collections.ArrayList
foreach ($f in $suiteOutputs) {
    if (-not (Test-Path -LiteralPath $f)) {
        [void]$allResults.Add([ordered]@{ suite = 'unknown'; status = 'fail'; severity = 'severe'; severity_score = 4; need_patch_immediately = $false; name = ('suite_report_missing_' + [IO.Path]::GetFileNameWithoutExtension($f)); detail = 'suite produced no JSON report'; category = 'qa' })
        continue
    }
    try {
        $rep = Get-Content -LiteralPath $f -Raw -Encoding UTF8 | ConvertFrom-Json
        $pass = 0; $fail = 0; $crit = 0
        foreach ($r in @($rep.results)) {
            $st = [string]$r.status
            if ($st -eq 'pass') { $pass++ } else { $fail++; if ($r.severity -eq 'critical') { $crit++ } }
            [void]$allResults.Add([ordered]@{ suite = [string]$rep.suite; status = $st; severity = [string]$r.severity; severity_score = [int]$r.severity_score; need_patch_immediately = [bool]$r.need_patch_immediately; name = [string]$r.name; detail = [string]$r.detail; category = [string]$r.category })
        }
        [void]$suiteSummaries.Add([ordered]@{ suite = [string]$rep.suite; pass = $pass; fail = $fail; critical_fail = $crit; duration_ms = [int]$rep.duration_ms })
    } catch {
        [void]$allResults.Add([ordered]@{ suite = [IO.Path]::GetFileNameWithoutExtension($f); status = 'fail'; severity = 'severe'; severity_score = 4; need_patch_immediately = $false; name = 'suite_report_unreadable'; detail = $_.Exception.Message; category = 'qa' })
    }
}
if ($vmResults.Count -gt 0) {
    $pass = 0; $fail = 0; $crit = 0
    foreach ($r in $vmResults) {
        if ($r.status -eq 'pass') { $pass++ } else { $fail++; if ($r.severity -eq 'critical') { $crit++ } }
        [void]$allResults.Add($r)
    }
    [void]$suiteSummaries.Add([ordered]@{ suite = 'windows-vm'; pass = $pass; fail = $fail; critical_fail = $crit; duration_ms = 0 })
}

$version = ''
$cargo = Get-Content (Join-Path $repo 'Cargo.toml') -Raw -Encoding UTF8
if ($cargo -match '(?m)^\s*version\s*=\s*"([^"]+)"') { $version = $Matches[1] }
$msiPath = Join-Path $repo ("dist\DualSenseMouse-" + $version + "-x64.msi")
$msiSha = if (Test-Path -LiteralPath $msiPath) { (Get-FileHash -LiteralPath $msiPath -Algorithm SHA256).Hash.ToLowerInvariant() } else { '' }
$total = $allResults.Count
$failed = @($allResults | Where-Object { $_.status -ne 'pass' })
$critical = @($failed | Where-Object { $_.severity -eq 'critical' })
$passCount = $total - $failed.Count
$finished = Get-Date
$overall = if ($failed.Count -eq 0) { 'PASS' } else { 'FAIL' }

$report = [ordered]@{
    run_id = ('qa-' + $stamp)
    generated_utc = $finished.ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
    duration_sec = [int]($finished - $started).TotalSeconds
    version = $version
    msi_sha256 = $msiSha
    overall = $overall
    counts = [ordered]@{ total = $total; pass = $passCount; fail = $failed.Count; critical_fail = $critical.Count; need_patch_immediately = $critical.Count }
    severity_scale = @(
        @{ level = 'low'; score = 1 }, @{ level = 'average'; score = 2 }, @{ level = 'moderate'; score = 3 },
        @{ level = 'severe'; score = 4 }, @{ level = 'critical'; score = 5; note = 'need patch immediately: cursor/input blocked or hung process preventing PC use' }
    )
    suites = @($suiteSummaries)
    failures = @($failed)
    results = @($allResults)
}
$jsonPath = Join-Path $runDir 'qa-report.json'
[IO.File]::WriteAllText($jsonPath, ($report | ConvertTo-Json -Depth 10), (New-Object System.Text.UTF8Encoding($false)))

# ---------- concise Markdown report ----------
$md = New-Object System.Text.StringBuilder
[void]$md.AppendLine("# QA report — $version ($overall)")
[void]$md.AppendLine('')
[void]$md.AppendLine(("- **Run:** ``{0}``" -f $report.run_id))
[void]$md.AppendLine(("- **UTC:** {0}; duration: {1} s" -f $report.generated_utc, $report.duration_sec))
if ($msiSha) { [void]$md.AppendLine(("- **MSI SHA-256:** ``{0}``" -f $msiSha)) }
[void]$md.AppendLine(("- **Results:** {0} passed, {1} failed, {2} critical" -f $passCount, $failed.Count, $critical.Count))
[void]$md.AppendLine('')
[void]$md.AppendLine('## Bug severity scale')
[void]$md.AppendLine('')
[void]$md.AppendLine('`low` (1) · `average` (2) · `moderate` (3) · `severe` (4) · `critical` (5 — **need patch immediately**: cursor/input blocked or a hung process preventing PC use).')
[void]$md.AppendLine('')
[void]$md.AppendLine('## Suites')
[void]$md.AppendLine('')
[void]$md.AppendLine('| Suite | Pass | Fail | Critical |')
[void]$md.AppendLine('| --- | ---: | ---: | ---: |')
foreach ($s in $suiteSummaries) { [void]$md.AppendLine(("| {0} | {1} | {2} | {3} |" -f $s.suite, $s.pass, $s.fail, $s.critical_fail)) }
[void]$md.AppendLine('')
if ($failed.Count -gt 0) {
    [void]$md.AppendLine('## Bugs found')
    [void]$md.AppendLine('')
    [void]$md.AppendLine('| Severity | Suite | Test | Detail | Action |')
    [void]$md.AppendLine('| --- | --- | --- | --- | --- |')
    foreach ($b in ($failed | Sort-Object -Property @{ Expression = { $_.severity_score }; Descending = $true })) {
        $action = if ($b.severity -eq 'critical') { '**need patch immediately**' } else { 'patch in next round' }
        $detail = ([string]$b.detail) -replace '\|', '/'
        [void]$md.AppendLine(("| {0} | {1} | {2} | {3} | {4} |" -f $b.severity, $b.suite, $b.name, $detail, $action))
    }
    [void]$md.AppendLine('')
}
[void]$md.AppendLine('## All checks')
[void]$md.AppendLine('')
[void]$md.AppendLine('| Suite | Status | Severity | Check | Detail |')
[void]$md.AppendLine('| --- | --- | --- | --- | --- |')
foreach ($r in $allResults) {
    $detail = (([string]$r.detail) -replace '\|', '/')
    if ($detail.Length -gt 160) { $detail = $detail.Substring(0, 157) + '...' }
    [void]$md.AppendLine(("| {0} | {1} | {2} | {3} | {4} |" -f $r.suite, $r.status, $r.severity, $r.name, $detail))
}
$mdPath = Join-Path $runDir 'qa-report.md'
[IO.File]::WriteAllText($mdPath, $md.ToString(), (New-Object System.Text.UTF8Encoding($false)))
$latest = Join-Path $PSScriptRoot 'reports\latest.txt'
[IO.File]::WriteAllText($latest, $runDir, (New-Object System.Text.UTF8Encoding($false)))

# Auto-prune old QA report folders: keep the newest $KeepReports runs so the
# reports directory does not grow without bound; the current run is never removed.
try {
    if ($KeepReports -gt 0) {
        $reportsRoot = Join-Path $PSScriptRoot 'reports'
        $stale = @(Get-ChildItem -LiteralPath $reportsRoot -Directory -Filter 'qa-*' |
            Sort-Object Name -Descending | Select-Object -Skip $KeepReports)
        foreach ($d in $stale) {
            if ($d.FullName -ne (Resolve-Path -LiteralPath $runDir).Path) {
                Remove-Item -LiteralPath $d.FullName -Recurse -Force -ErrorAction SilentlyContinue
            }
        }
    }
} catch {}

Write-Host ''
Write-Host ("QA RESULT: {0} — {1} passed, {2} failed, {3} critical (need patch immediately)" -f $overall, $passCount, $failed.Count, $critical.Count)
Write-Host ("JSON:   {0}" -f $jsonPath)
Write-Host ("Markdown: {0}" -f $mdPath)
if ($critical.Count -gt 0) {
    Write-Host 'CRITICAL BUGS (need patch immediately):'
    foreach ($c in $critical) { Write-Host ("  - [{0}] {1}: {2} {3}" -f $c.suite, $c.name, $c.detail, '') }
}
if ($failed.Count -gt 0) { exit 2 } else { exit 0 }
