param(
    [Parameter(Mandatory = $true)][ValidateSet('web-ui', 'unit', 'artifacts', 'buttons-smoke', 'reporter-smoke', 'stt-smoke')][string]$Suite,
    [Parameter(Mandatory = $true)][string]$OutJson,
    [Parameter(Mandatory = $true)][string]$JunitOut,
    [string]$RepoRoot = '',
    [string]$Exe = ''
)
# Adapter between the existing PowerShell QA suites (which always exit 0 and
# write a JSON report) and quietloop's junit adapter (which needs JUnit XML
# and a non-zero exit code on failure). See quietloop.yml at the repo root.
$ErrorActionPreference = 'Continue'
if (-not $RepoRoot) { $RepoRoot = Split-Path -Parent (Split-Path -Parent $PSScriptRoot) }
$repo = (Resolve-Path $RepoRoot).Path
# Give this suite invocation its own single-instance mutex so parallel
# quietloop jobs and a live tray instance never collide on the default one.
$env:DSM_INSTANCE_MUTEX_NAME = 'Local\DualSenseMouse.SingleInstance.Ql-' + [Guid]::NewGuid().ToString('N').Substring(0, 12)
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    if ($env:CARGO_HOME) {
        $cargoBin = Join-Path $env:CARGO_HOME 'bin'
        if (Test-Path -LiteralPath $cargoBin) { $env:PATH = $cargoBin + ';' + $env:PATH }
    }
}
if (-not $Exe -and $env:DSM_QA_EXE) { $Exe = [string]$env:DSM_QA_EXE }
if ($Exe -and -not [IO.Path]::IsPathRooted($Exe)) { $Exe = Join-Path $repo $Exe }
if ($Exe -and -not (Test-Path -LiteralPath $Exe)) {
    Write-Output ("FAIL qa_exe_missing: " + $Exe)
    exit 1
}

$scriptName = switch ($Suite) {
    'web-ui' { 'suite-web-ui.ps1' }
    'unit' { 'suite-unit.ps1' }
    'artifacts' { 'suite-artifacts.ps1' }
    'buttons-smoke' { 'suite-buttons-smoke.ps1' }
    'reporter-smoke' { 'suite-reporter-smoke.ps1' }
    'stt-smoke' { 'suite-stt-smoke.ps1' }
}
$scriptPath = Join-Path $PSScriptRoot $scriptName
foreach ($p in @($OutJson, $JunitOut)) {
    $dir = Split-Path -Parent $p
    if ($dir -and -not (Test-Path -LiteralPath $dir)) { New-Item -ItemType Directory -Force -Path $dir | Out-Null }
}
Remove-Item -LiteralPath $OutJson -Force -ErrorAction SilentlyContinue
Remove-Item -LiteralPath $JunitOut -Force -ErrorAction SilentlyContinue
$logPath = [IO.Path]::ChangeExtension($OutJson, '.log')

$argList = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $scriptPath, '-OutFile', $OutJson, '-RepoRoot', $repo)
if ($Exe -and $Suite -notin @('unit', 'artifacts')) { $argList += @('-Exe', $Exe) }

$sw = [Diagnostics.Stopwatch]::StartNew()
& powershell.exe @argList *> $logPath
$code = $LASTEXITCODE
$sw.Stop()

$results = @()
$suiteName = $Suite
if (Test-Path -LiteralPath $OutJson) {
    try {
        $rep = Get-Content -LiteralPath $OutJson -Raw -Encoding UTF8 | ConvertFrom-Json
        $results = @($rep.results)
        if ($rep.suite) { $suiteName = [string]$rep.suite }
    } catch {
        $results = @()
    }
}
if ($results.Count -eq 0) {
    $tail = ''
    if (Test-Path -LiteralPath $logPath) {
        try { $tail = ((Get-Content -LiteralPath $logPath -Tail 12 -ErrorAction SilentlyContinue) -join ' | ') } catch { $tail = '' }
    }
    $results = @([pscustomobject]@{
        name = 'suite_completed_with_results'
        status = 'fail'
        severity = 'severe'
        detail = ("exit=$code; no JSON results at $OutJson; log: $tail")
    })
}

$pass = @($results | Where-Object { [string]$_.status -eq 'pass' }).Count
$fail = @($results | Where-Object { [string]$_.status -ne 'pass' }).Count
$esc = { param($s) [System.Security.SecurityElement]::Escape([string]$s) }

$sb = New-Object System.Text.StringBuilder
[void]$sb.AppendLine('<?xml version="1.0" encoding="UTF-8"?>')
[void]$sb.AppendLine(('<testsuite name="{0}" tests="{1}" failures="{2}" skipped="0" time="{3}">' -f (& $esc $suiteName), $results.Count, $fail, [Math]::Round($sw.Elapsed.TotalSeconds, 2)))
foreach ($r in $results) {
    $name = [string]$r.name
    $detail = [string]$r.detail
    $status = [string]$r.status
    $sev = [string]$r.severity
    if ($status -eq 'pass') {
        [void]$sb.AppendLine(('  <testcase classname="{0}" name="{1}" time="0"/>' -f (& $esc $suiteName), (& $esc $name)))
    } else {
        $msg = (& $esc ("[" + $sev + "] " + $detail))
        [void]$sb.AppendLine(('  <testcase classname="{0}" name="{1}" time="0"><failure message="{2}">{2}</failure></testcase>' -f (& $esc $suiteName), (& $esc $name), $msg))
    }
}
[void]$sb.AppendLine('</testsuite>')
[IO.File]::WriteAllText($JunitOut, $sb.ToString(), (New-Object System.Text.UTF8Encoding($false)))

foreach ($r in $results) {
    if ([string]$r.status -ne 'pass') { Write-Output ("FAIL " + [string]$r.name + ": " + [string]$r.detail) }
}
Write-Output ("{0}: {1}/{2} passed in {3}s" -f $suiteName, $pass, $results.Count, [int]$sw.Elapsed.TotalSeconds)
if ($fail -gt 0 -or $code -ne 0) { exit 1 } else { exit 0 }
