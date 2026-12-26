#requires -Version 5.1
<#
.SYNOPSIS
  Measures Just4Sense Mouse resource usage (RAM / CPU) on the build host.
.DESCRIPTION
  Starts the release exe with an isolated temporary data directory, measures
  the background service while idle (tray, no UI), then opens the real web UI
  in headless Microsoft Edge and measures the service under the live UI stream
  together with the browser processes of that UI instance.
  Results are printed as a Markdown table and optionally saved as JSON.
  No audio/STT model is loaded and no physical controller is required.
.PARAMETER Exe
  Path to DualSenseMouse.exe (default: dist\DualSenseMouse.exe).
.PARAMETER Seconds
  Sampling duration per phase (default 5).
.PARAMETER OutJson
  Optional path for a machine-readable JSON report.
#>
param(
    [string]$Exe = '',
    [int]$Seconds = 5,
    [string]$OutJson = ''
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
if (-not $Exe) { $Exe = Join-Path $root 'dist\DualSenseMouse.exe' }
if (-not (Test-Path -LiteralPath $Exe)) { throw "Executable not found: $Exe" }
$Exe = (Resolve-Path -LiteralPath $Exe).Path
$edge = 'C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe'
if (-not (Test-Path -LiteralPath $edge)) { $edge = 'C:\Program Files\Microsoft\Edge\Application\msedge.exe' }

$dataDir = Join-Path $env:TEMP ('dsm-perf-' + [Guid]::NewGuid().ToString('N').Substring(0, 8))
$edgeProfile = Join-Path $env:TEMP ('dsm-perf-edge-' + [Guid]::NewGuid().ToString('N').Substring(0, 8))
New-Item -ItemType Directory -Force -Path $dataDir | Out-Null
$urlFile = Join-Path $dataDir 'url.txt'
$psi = New-Object System.Diagnostics.ProcessStartInfo
$psi.FileName = $Exe
$psi.Arguments = '--tray --no-shortcuts --no-browser'
$psi.WorkingDirectory = Split-Path -Parent $Exe
$psi.UseShellExecute = $false
$psi.CreateNoWindow = $true
$psi.EnvironmentVariables['DUALSENSE_MOUSE_DATA'] = $dataDir
$psi.EnvironmentVariables['DUALSENSE_MOUSE_CONFIG'] = (Join-Path $dataDir 'config.json')
$psi.EnvironmentVariables['DSM_TEST_HOOKS'] = '1'
$psi.EnvironmentVariables['DSM_TEST_URL_FILE'] = $urlFile
$proc = [System.Diagnostics.Process]::Start($psi)
$edgeProc = $null

function Get-Mb([double]$bytes) { return [math]::Round($bytes / 1MB, 2) }
function Measure-Service([int]$secs) {
    $p = Get-Process -Id $proc.Id
    $p.Refresh()
    $cpu0 = $p.TotalProcessorTime.TotalSeconds
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    Start-Sleep -Seconds $secs
    $sw.Stop()
    $p.Refresh()
    $cpu1 = $p.TotalProcessorTime.TotalSeconds
    $elapsed = [math]::Max(0.01, $sw.Elapsed.TotalSeconds)
    $cores = [Environment]::ProcessorCount
    $cpuPct = [math]::Round(($cpu1 - $cpu0) / $elapsed * 100.0, 2)
    [pscustomobject]@{
        ws_mb = Get-Mb $p.WorkingSet64
        private_mb = Get-Mb $p.PrivateMemorySize64
        cpu_core_pct = $cpuPct
        cpu_system_pct = [math]::Round($cpuPct / $cores, 2)
        threads = $p.Threads.Count
    }
}
function Measure-Edge([string]$profileDir) {
    $needle = $profileDir.Replace('\', '\\')
    $needle2 = $profileDir
    $rows = @(Get-CimInstance Win32_Process -Filter "Name='msedge.exe'" -ErrorAction SilentlyContinue | Where-Object {
        $_.CommandLine -and ($_.CommandLine -like ('*' + $profileDir + '*'))
    })
    $ws = 0.0; $priv = 0.0
    foreach ($r in $rows) {
        $ws += [double]$r.WorkingSetSize
        try {
            $gp = Get-Process -Id $r.ProcessId -ErrorAction Stop
            $priv += [double]$gp.PrivateMemorySize64
        } catch {}
    }
    [pscustomobject]@{ processes = $rows.Count; ws_mb = Get-Mb $ws; private_mb = Get-Mb $priv }
}

try {
    $url = ''
    for ($i = 0; $i -lt 150; $i++) {
        Start-Sleep -Milliseconds 200
        if ($proc.HasExited) { throw "App exited early (code $($proc.ExitCode))" }
        if (Test-Path -LiteralPath $urlFile) {
            $url = (Get-Content -LiteralPath $urlFile -Raw -ErrorAction SilentlyContinue).Trim()
            if ($url) { break }
        }
    }
    if (-not $url) { throw 'url.txt was not written by the app' }
    Start-Sleep -Seconds 2
    $idle = Measure-Service $Seconds

    $ui = $null; $serviceUi = $null; $edgeStats = $null
    if (Test-Path -LiteralPath $edge) {
        $edgeArgs = @('--headless=new', '--disable-gpu', '--no-first-run', '--no-default-browser-check',
            '--disable-extensions', "--user-data-dir=$edgeProfile", '--window-size=1440,900', $url)
        $edgeProc = Start-Process -FilePath $edge -ArgumentList $edgeArgs -PassThru -WindowStyle Hidden
        Start-Sleep -Seconds 5
        $serviceUi = Measure-Service $Seconds
        $edgeStats = Measure-Edge $edgeProfile
    }
    $stamp = Get-Date -Format 'yyyy-MM-dd HH:mm:ss'
    $exeItem = Get-Item -LiteralPath $Exe
    $result = [ordered]@{
        measured_at = $stamp
        exe = $Exe
        exe_bytes = $exeItem.Length
        sampling_seconds = $Seconds
        cpu_cores = [Environment]::ProcessorCount
        idle = $idle
        ui_open = [ordered]@{ service = $serviceUi; browser = $edgeStats }
    }
    Write-Host ''
    Write-Host ("### Замер {0} — {1} ({2:N0} байт)" -f $stamp, (Split-Path -Leaf $Exe), $exeItem.Length)
    Write-Host ''
    Write-Host '| Режим | Процесс | Working Set, МБ | Private, МБ | CPU, % одного ядра | CPU, % системы | Потоков |'
    Write-Host '| --- | --- | ---: | ---: | ---: | ---: | ---: |'
    Write-Host ("| Простой (трей, без UI) | DualSenseMouse.exe | {0} | {1} | {2} | {3} | {4} |" -f $idle.ws_mb, $idle.private_mb, $idle.cpu_core_pct, $idle.cpu_system_pct, $idle.threads)
    if ($serviceUi) {
        Write-Host ("| Открыт веб-UI (live-поток) | DualSenseMouse.exe | {0} | {1} | {2} | {3} | {4} |" -f $serviceUi.ws_mb, $serviceUi.private_mb, $serviceUi.cpu_core_pct, $serviceUi.cpu_system_pct, $serviceUi.threads)
        Write-Host ("| Открыт веб-UI (headless Edge) | msedge.exe x{0} | {1} | {2} | — | — | — |" -f $edgeStats.processes, $edgeStats.ws_mb, $edgeStats.private_mb)
        Write-Host ("| Итого с UI | сервис + браузер | {0} | {1} | — | — | — |" -f ([math]::Round($serviceUi.ws_mb + $edgeStats.ws_mb, 2)), ([math]::Round($serviceUi.private_mb + $edgeStats.private_mb, 2)))
    }
    if ($OutJson) {
        $json = $result | ConvertTo-Json -Depth 6
        [IO.File]::WriteAllText($OutJson, $json, (New-Object System.Text.UTF8Encoding($false)))
        Write-Host ''
        Write-Host ("JSON: {0}" -f $OutJson)
    }
} finally {
    if ($edgeProc -and -not $edgeProc.HasExited) { try { Stop-Process -Id $edgeProc.Id -Force -ErrorAction SilentlyContinue } catch {} }
    try { & taskkill.exe /F /IM msedge.exe /FI "WINDOWTITLE eq dsm-perf*" 2>$null | Out-Null } catch {}
    if ($proc -and -not $proc.HasExited) { try { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue } catch {} }
    Start-Sleep -Milliseconds 400
    # Stop any leftover Edge processes started with our temporary profile.
    try {
        Get-CimInstance Win32_Process -Filter "Name='msedge.exe'" -ErrorAction SilentlyContinue | Where-Object { $_.CommandLine -and $_.CommandLine -like ('*' + $edgeProfile + '*') } | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
    } catch {}
    Start-Sleep -Milliseconds 300
    foreach ($d in @($dataDir, $edgeProfile)) {
        if ($d -and (Test-Path -LiteralPath $d)) {
            for ($i = 0; $i -lt 5; $i++) { try { Remove-Item -LiteralPath $d -Recurse -Force -ErrorAction Stop; break } catch { Start-Sleep -Milliseconds 250 } }
        }
    }
}
