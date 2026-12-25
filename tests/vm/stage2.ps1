$ErrorActionPreference = 'Continue'
# App/security/QA suite run inside the Windows 11 VM (elevated, interactive desktop).
# The script is split into stage files (Test/stages/*.ps1) sharing these helpers
# and writes structured QA_RESULT lines + C:\Test\qa-report.json for the host aggregator.
$testDir = 'C:\Test'
# App version is written next to the stage files by build_app_media.py from
# Cargo.toml, so stages never hardcode an RC suffix.
$version = ''
try { $version = (Get-Content -LiteralPath (Join-Path $testDir 'version.txt') -Raw -Encoding UTF8).Trim() } catch {}
# Extension versions come from the copied manifests (no RC literals in stages).
$sttExtVersion = ''
$swipeExtVersion = ''
$sttExtName = ''
$swipeExtName = ''
try { $sttExtVersion = [string]((Get-Content -LiteralPath (Join-Path $testDir 'extensions\stt\extension.json') -Raw -Encoding UTF8 | ConvertFrom-Json).version) } catch {}
try { $swipeExtVersion = [string]((Get-Content -LiteralPath (Join-Path $testDir 'extensions\swipe-keypad\extension.json') -Raw -Encoding UTF8 | ConvertFrom-Json).version) } catch {}
try { $sttExtName = [string]((Get-Content -LiteralPath (Join-Path $testDir 'extensions\stt\extension.json') -Raw -Encoding UTF8 | ConvertFrom-Json).name) } catch {}
try { $swipeExtName = [string]((Get-Content -LiteralPath (Join-Path $testDir 'extensions\swipe-keypad\extension.json') -Raw -Encoding UTF8 | ConvertFrom-Json).name) } catch {}
$logFile = Join-Path $testDir 'result.txt'
$script:serial = $null
$script:fail = 0
$script:qaSuite = 'vm'
$script:qaResults = New-Object System.Collections.ArrayList

try {
    $script:serial = New-Object System.IO.Ports.SerialPort
    $script:serial.PortName = 'COM1'
    $script:serial.BaudRate = 115200
    $script:serial.Parity = [System.IO.Ports.Parity]::None
    $script:serial.DataBits = 8
    $script:serial.StopBits = [System.IO.Ports.StopBits]::One
    $script:serial.Open()
} catch { $script:serial = $null }

function Write-Log([string]$msg) {
    try { Add-Content -LiteralPath $logFile -Value $msg -Encoding ASCII } catch {}
    if ($script:serial) { try { $script:serial.WriteLine($msg) } catch {} }
}
function Set-QaSuite([string]$name) { $script:qaSuite = $name }
function Format-QaDetail([string]$text) {
    if ($null -eq $text) { return '' }
    $one = ($text -replace '[\r\n\t]+', ' ' -replace '\|', '/').Trim()
    if ($one.Length -gt 300) { $one = $one.Substring(0, 297) + '...' }
    return $one
}
function Assert([string]$name, [bool]$cond, [string]$detail = '', [string]$severity = 'moderate') {
    $sev = $severity.ToLowerInvariant()
    if (@('low','average','moderate','severe','critical') -notcontains $sev) { $sev = 'moderate' }
    $d = Format-QaDetail $detail
    $status = if ($cond) { 'pass' } else { 'fail' }
    if ($cond) { Write-Log ("PASS " + $name + " " + $d) }
    else { Write-Log ("FAIL [" + $sev + "] " + $name + " " + $d); $script:fail++ }
    [void]$script:qaResults.Add([ordered]@{ suite = $script:qaSuite; name = $name; status = $status; severity = $sev; detail = $d })
    $safeName = ($name -replace '[|\r\n]', '_')
    $safeSuite = ($script:qaSuite -replace '[|\r\n]', '_')
    Write-Log ("QA_RESULT|" + $safeSuite + "|" + $status + "|" + $sev + "|" + $safeName + "|" + $d)
}

Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class WinMsg {
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left; public int Top; public int Right; public int Bottom; }
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern IntPtr SendMessageW(IntPtr hWnd, uint msg, IntPtr wParam, string lParam);
  [DllImport("user32.dll")] public static extern IntPtr SendMessageW(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam);
  [DllImport("user32.dll")] public static extern IntPtr GetDlgItem(IntPtr hDlg, int nIDDlgItem);
  [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT lpRect);
  [DllImport("user32.dll")] public static extern bool SystemParametersInfo(uint uiAction, uint uiParam, out RECT pvParam, uint fWinIni);
  [DllImport("user32.dll")] public static extern int GetWindowLong(IntPtr hWnd, int nIndex);
  [DllImport("user32.dll")] public static extern bool GetWindowDisplayAffinity(IntPtr hWnd, out uint pdwAffinity);
  [DllImport("shcore.dll")] public static extern int GetProcessDpiAwareness(IntPtr hProcess, out int value);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hWnd);
}
'@

function Set-Edit([IntPtr]$h, [int]$id, [string]$text) {
    $e = [WinMsg]::GetDlgItem($h, $id)
    if ($e -eq [IntPtr]::Zero) { return $false }
    [void][WinMsg]::SendMessageW($e, 0x000C, [IntPtr]::Zero, $text)
    return $true
}
function Click-Btn([IntPtr]$h, [int]$id) {
    $b = [WinMsg]::GetDlgItem($h, $id)
    if ($b -eq [IntPtr]::Zero) { return $false }
    [void][WinMsg]::PostMessageW($b, 0x00F5, [IntPtr]::Zero, [IntPtr]::Zero)
    return $true
}
function Wait-HelperWindow {
    for ($i = 0; $i -lt 100; $i++) {
        Start-Sleep -Milliseconds 150
        $p = Get-Process -Name 'dsm-security' -ErrorAction SilentlyContinue | Where-Object { $_.MainWindowHandle -ne [IntPtr]::Zero } | Select-Object -First 1
        if ($p) {
            # Wait until the dialog's PIN field exists: the window handle can
            # become non-zero slightly before child controls finish creating.
            if ([WinMsg]::GetDlgItem($p.MainWindowHandle, 101) -ne [IntPtr]::Zero) { return $p }
        }
    }
    return $null
}
function Invoke-Api([string]$method, [string]$path, $body = $null) {
    $params = @{ Method = $method; Uri = ($baseUrl + $path); Headers = $headers; TimeoutSec = 25 }
    if ($null -ne $body) {
        $params.ContentType = 'application/json; charset=utf-8'
        $jsonText = if ($body -is [string]) { $body } else { $body | ConvertTo-Json -Compress -Depth 10 }
        $params.Body = [Text.Encoding]::UTF8.GetBytes($jsonText)
    }
    return Invoke-RestMethod @params
}
function Wait-UpdateResult([string]$id) {
    for ($i = 0; $i -lt 80; $i++) {
        Start-Sleep -Milliseconds 250
        try {
            $r = Invoke-Api 'GET' '/api/updates'
            $m = $r.updates.modules | Where-Object { $_.id -eq $id }
            if ($null -eq $r.updates.busy -and $m -and ($m.status -eq 'error' -or $m.status -eq 'done')) { return $r }
        } catch {}
    }
    try { return (Invoke-Api 'GET' '/api/updates') } catch { return $null }
}
function Wait-ApiUntil([scriptblock]$condition, [int]$timeoutSec = 20) {
    $deadline = (Get-Date).AddSeconds($timeoutSec)
    while ((Get-Date) -lt $deadline) {
        try { $v = & $condition; if ($v) { return $v } } catch {}
        Start-Sleep -Milliseconds 300
    }
    return $null
}

Write-Log '=== DSM_APPTEST_BEGIN ==='
$os = Get-CimInstance Win32_OperatingSystem -ErrorAction SilentlyContinue
if ($os) { Write-Log ("os=" + $os.Caption + " build=" + $os.BuildNumber) }
try {
    $tpm = Get-Tpm -ErrorAction Stop
    Write-Log ("tpm_present=" + $tpm.TpmPresent + " ready=" + $tpm.TpmReady)
} catch { Write-Log ("tpm_query_error=" + $_.Exception.Message) }

$stagesDir = Join-Path $testDir 'stages'
$stageFiles = @()
if (Test-Path -LiteralPath $stagesDir) {
    $stageFiles = Get-ChildItem -LiteralPath $stagesDir -Filter '*.ps1' | Sort-Object Name
}
if ($stageFiles.Count -eq 0) {
    Assert 'vm_stage_files_present' $false 'no Test\stages\*.ps1 in ISO' 'critical'
} else {
    foreach ($sf in $stageFiles) {
        Write-Log ("--- stage: " + $sf.Name + " ---")
        try { . $sf.FullName } catch {
            Assert ("stage_exception_" + $sf.BaseName) $false $_.Exception.Message 'severe'
        }
    }
}

# Structured JSON report inside the VM (also mirrored by QA_RESULT serial lines).
$pass = @($script:qaResults | Where-Object { $_.status -eq 'pass' }).Count
$fail = @($script:qaResults | Where-Object { $_.status -eq 'fail' }).Count
$crit = @($script:qaResults | Where-Object { $_.status -eq 'fail' -and $_.severity -eq 'critical' }).Count
$report = [ordered]@{
    suite = 'windows-vm'
    generated_utc = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
    counts = [ordered]@{ pass = $pass; fail = $fail; critical_fail = $crit; total = $pass + $fail }
    results = @($script:qaResults)
}
try { [IO.File]::WriteAllText((Join-Path $testDir 'qa-report.json'), ($report | ConvertTo-Json -Depth 8), (New-Object System.Text.UTF8Encoding($false))) } catch {}
Write-Log ("QA_SUMMARY suite=windows-vm pass=" + $pass + " fail=" + $fail + " critical=" + $crit)

# Cleanup app/mock processes and show log tail.
try { Stop-Process -Id $app.Id -Force -ErrorAction SilentlyContinue } catch {}
Get-Process -Name 'dsm-security' -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
if ($script:mockJob) { try { Stop-Job -Job $script:mockJob -ErrorAction SilentlyContinue; Remove-Job -Job $script:mockJob -Force -ErrorAction SilentlyContinue } catch {} }
$appLog = Join-Path $appData 'logs\app.log'
if (Test-Path -LiteralPath $appLog) {
    Write-Log '--- app.log tail ---'
    Get-Content -LiteralPath $appLog -Tail 20 -Encoding UTF8 | ForEach-Object { Write-Log ("applog: " + $_) }
}

if ($script:fail -eq 0) { Write-Log 'FINAL RESULT: PASS' }
else { Write-Log ("FINAL RESULT: FAIL count=" + $script:fail) }
Write-Log '=== DSM_APPTEST_END ==='
if ($script:serial) { try { $script:serial.Close() } catch {} }
& "$env:WINDIR\System32\shutdown.exe" /s /t 10 /f
