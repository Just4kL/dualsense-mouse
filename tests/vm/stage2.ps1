$ErrorActionPreference = 'Continue'
# App/security suite run inside the Windows 11 VM (elevated, interactive desktop).
$testDir = 'C:\Test'
$logFile = Join-Path $testDir 'result.txt'
$script:serial = $null
$script:fail = 0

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
function Assert([string]$name, [bool]$cond, [string]$detail = '') {
    if ($cond) { Write-Log ("PASS " + $name + " " + $detail) }
    else { Write-Log ("FAIL " + $name + " " + $detail); $script:fail++ }
}

Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class WinMsg {
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern IntPtr SendMessageW(IntPtr hWnd, uint msg, IntPtr wParam, string lParam);
  [DllImport("user32.dll")] public static extern IntPtr SendMessageW(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam);
  [DllImport("user32.dll")] public static extern IntPtr GetDlgItem(IntPtr hDlg, int nIDDlgItem);
  [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam);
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
        if ($p) { return $p }
    }
    return $null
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

Write-Log '=== DSM_APPTEST_BEGIN ==='
$os = Get-CimInstance Win32_OperatingSystem -ErrorAction SilentlyContinue
if ($os) { Write-Log ("os=" + $os.Caption + " build=" + $os.BuildNumber) }
try {
    $tpm = Get-Tpm -ErrorAction Stop
    Write-Log ("tpm_present=" + $tpm.TpmPresent + " ready=" + $tpm.TpmReady)
} catch { Write-Log ("tpm_query_error=" + $_.Exception.Message) }

$installDir = 'C:\DsmApp'
$helperExe = Join-Path $installDir 'dsm-security.exe'
$appExe = Join-Path $installDir 'DualSenseMouse.exe'
$msi = Join-Path $testDir 'DualSenseMouse-0.2.0-alpha.4-x64.msi'

# 1) Silent MSI install of the signed build.
$msiLog = Join-Path $testDir 'msi-install.log'
$p = Start-Process -FilePath "$env:WINDIR\System32\msiexec.exe" -ArgumentList @('/i', ('"' + $msi + '"'), '/qn', '/norestart', '/L*v', ('"' + $msiLog + '"'), 'AUTOSTART=0', 'TRAYSTART=0', ('INSTALLDIR="' + $installDir + '"')) -Wait -PassThru -WindowStyle Hidden
Assert 'msi_install_exit0' ($p.ExitCode -eq 0) ("exit=" + $p.ExitCode)
foreach ($f in @('DualSenseMouse.exe', 'DualSenseMouse.exe.sig', 'dsm-security.exe', 'dsm-security.sig', 'doom.exe', 'doom1.wad')) {
    Assert ("installed_" + $f) (Test-Path -LiteralPath (Join-Path $installDir $f))
}

# 1b) Update helper must reject a raw MSI path (only confined job files are accepted).
$dummyMsi = Join-Path $testDir 'dummy-unsigned.msi'
[IO.File]::WriteAllBytes($dummyMsi, [Text.Encoding]::ASCII.GetBytes('not-an-msi'))
$rawHelper = Start-Process -FilePath $appExe -ArgumentList @('--apply-update', ('"' + $dummyMsi + '"')) -Wait -PassThru -WindowStyle Hidden
Assert 'update_helper_rejects_raw_msi_arg' ($rawHelper.ExitCode -eq 2) ("exit=" + $rawHelper.ExitCode)

# 2) Helper selftest: Argon2id/DPAPI PIN store, tamper detection, CNG device key + challenge signature.
$selfDir = Join-Path $testDir 'selftest-data'
New-Item -ItemType Directory -Force -Path $selfDir | Out-Null
$selfOut = Join-Path $testDir 'selftest.txt'
$p = Start-Process -FilePath $helperExe -ArgumentList @('selftest', '--data-dir', ('"' + $selfDir + '"'), '--out', ('"' + $selfOut + '"')) -Wait -PassThru -WindowStyle Hidden
$selfTxt = if (Test-Path -LiteralPath $selfOut) { (Get-Content -LiteralPath $selfOut -Raw) } else { '' }
$selfTxt -split "`r?`n" | Where-Object { $_ -ne '' } | ForEach-Object { Write-Log ("selftest: " + $_) }
Assert 'helper_selftest_exit0' ($p.ExitCode -eq 0) ("exit=" + $p.ExitCode)
Assert 'helper_selftest_pass' ($selfTxt -match 'RESULT PASS')
Assert 'helper_selftest_pin_tamper' ($selfTxt -match 'PASS pin_tamper_detected')
Assert 'helper_selftest_device_challenge' ($selfTxt -match 'PASS device_challenge_sign_verify')

# 3) Device identity + payment-ready license token verification.
$devOut = Join-Path $testDir 'device-info.json'
$p = Start-Process -FilePath $helperExe -ArgumentList @('device-info', '--out', ('"' + $devOut + '"')) -Wait -PassThru -WindowStyle Hidden
Assert 'device_info_exit0' ($p.ExitCode -eq 0) ("exit=" + $p.ExitCode)
$dev = if (Test-Path -LiteralPath $devOut) { (Get-Content -LiteralPath $devOut -Raw) | ConvertFrom-Json } else { $null }
Assert 'device_info_parsed' ($null -ne $dev)
if ($dev) {
    Write-Log ("device_backend=" + $dev.backend + " thumbprint=" + $dev.thumbprint)
    Assert 'device_backend' ($dev.backend -eq 'tpm' -or $dev.backend -eq 'software') ("backend=" + $dev.backend)
    Assert 'device_thumbprint_64' ([string]$dev.thumbprint -match '^[0-9a-f]{64}$')
    Assert 'device_possession_verified' ($dev.possession_verified -eq $true)
}
$challengeHex = '00112233445566778899aabbccddeeff'
$challengeSig = Join-Path $testDir 'challenge.sig'
$p = Start-Process -FilePath $helperExe -ArgumentList @('sign-challenge', '--challenge-hex', $challengeHex, '--out', ('"' + $challengeSig + '"')) -Wait -PassThru -WindowStyle Hidden
Assert 'sign_challenge_exit0' ($p.ExitCode -eq 0) ("exit=" + $p.ExitCode)
Assert 'sign_challenge_sig_len256' ((Test-Path -LiteralPath $challengeSig) -and ((Get-Item -LiteralPath $challengeSig).Length -eq 256))

. (Join-Path $testDir 'signing-common.ps1')
$licKeyPath = Join-Path $testDir 'license-signing-key.xml'
$licRsa = Import-UpdateSigningKey $licKeyPath
$now = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
$licData = Join-Path $testDir 'license-data'
$licDir = Join-Path $licData 'licenses'
New-Item -ItemType Directory -Force -Path $licDir | Out-Null
$tokenPath = Join-Path $licDir 'license.json'
$sigPath = Join-Path $licDir 'license.sig'
function New-Token([string]$thumb, [long]$issued, $expires, [string]$tag) {
    $o = [ordered]@{
        schema = 1; license_id = ('lic_test_' + $tag); subject = 'vm-buyer'; entitlements = @('swipe-keypad', 'future-feature');
        device_thumbprint = $thumb; issued_at = $issued; expires_at = $expires; nonce = ('nonce-' + $tag)
    }
    return ($o | ConvertTo-Json -Compress -Depth 5)
}
function Install-Token([string]$json) {
    [IO.File]::WriteAllBytes($tokenPath, [Text.Encoding]::UTF8.GetBytes($json))
    $payload = Get-UpdateSignPayload 'DSM-ENTITLEMENT-TOKEN-V1' ([IO.File]::ReadAllBytes($tokenPath))
    $sig = $licRsa.SignData($payload, [Security.Cryptography.HashAlgorithmName]::SHA256, [Security.Cryptography.RSASignaturePadding]::Pss)
    [IO.File]::WriteAllBytes($sigPath, $sig)
}
function Test-InstalledLicense {
    $o = Join-Path $testDir 'license-result.json'
    Remove-Item -LiteralPath $o -ErrorAction SilentlyContinue
    $proc = Start-Process -FilePath $helperExe -ArgumentList @('verify-license', '--data-dir', ('"' + $licData + '"'), '--out', ('"' + $o + '"')) -Wait -PassThru -WindowStyle Hidden
    $raw = if (Test-Path -LiteralPath $o) { (Get-Content -LiteralPath $o -Raw) } else { '{}' }
    $json = $null
    try { $json = $raw | ConvertFrom-Json } catch {}
    return @{ code = $proc.ExitCode; raw = $raw; json = $json }
}

$thumb = if ($dev) { [string]$dev.thumbprint } else { '' }
Install-Token (New-Token $thumb $now ($now + 86400) 'valid')
$r = Test-InstalledLicense
Assert 'license_valid_exit0' ($r.code -eq 0) ("exit=" + $r.code)
Assert 'license_valid_flag' ($r.json -and $r.json.valid -eq $true)
Assert 'license_entitlement_swipe' ($r.json -and ($r.json.license.entitlements -contains 'swipe-keypad'))
Assert 'license_entitlement_future' ($r.json -and ($r.json.license.entitlements -contains 'future-feature'))
Assert 'license_device_backend_echo' ($r.json -and $r.json.device_thumbprint -eq $thumb)

Install-Token (New-Token ('ab' * 32) $now ($now + 86400) 'foreign')
$r = Test-InstalledLicense
Assert 'license_foreign_device_rejected' (($r.code -ne 0) -and $r.json -and ($r.json.valid -eq $false) -and ($r.raw -match 'device'))

Install-Token (New-Token $thumb ($now - 1000) ($now - 10) 'expired')
$r = Test-InstalledLicense
Assert 'license_expired_rejected' (($r.code -ne 0) -and $r.json -and ($r.json.valid -eq $false))

$good = New-Token $thumb $now ($now + 86400) 'tamper-token'
Install-Token $good
$raw = [IO.File]::ReadAllBytes($tokenPath)
$raw[$raw.Length - 2] = if ($raw[$raw.Length - 2] -eq 0x20) { 0x21 } else { 0x20 }
[IO.File]::WriteAllBytes($tokenPath, $raw)
$r = Test-InstalledLicense
Assert 'license_tampered_token_rejected' (($r.code -ne 0) -and $r.json -and ($r.json.valid -eq $false))

Install-Token $good
$sraw = [IO.File]::ReadAllBytes($sigPath)
$sraw[0] = $sraw[0] -bxor 0x01
[IO.File]::WriteAllBytes($sigPath, $sraw)
$r = Test-InstalledLicense
Assert 'license_tampered_signature_rejected' (($r.code -ne 0) -and $r.json -and ($r.json.valid -eq $false))

Install-Token (New-Token ('cd' * 32) $now ($now + 86400) 'replay')
$raw = [IO.File]::ReadAllBytes($tokenPath)
$raw2 = [Text.Encoding]::UTF8.GetBytes(($good + ' '))
# Replay of a validly signed token for another device (signed correctly) must fail.
$r = Test-InstalledLicense
Assert 'license_other_device_rejected_again' (($r.code -ne 0) -and $r.json -and ($r.json.valid -eq $false))
$licRsa.Dispose()

# 4) Signed application: UI/API, PIN prompt before download, helper tamper fail-closed.
$appData = Join-Path $testDir 'appdata'
$urlFile = Join-Path $testDir 'url.txt'
Remove-Item -LiteralPath $urlFile -ErrorAction SilentlyContinue
$env:DUALSENSE_MOUSE_DATA = $appData
$env:DUALSENSE_MOUSE_EXTENSIONS = Join-Path $testDir 'extensions'
$env:DSM_TEST_HOOKS = '1'
$env:DSM_TEST_URL_FILE = $urlFile
$app = Start-Process -FilePath $appExe -ArgumentList '--tray', '--no-shortcuts' -WorkingDirectory $installDir -PassThru
$urlLine = ''
for ($i = 0; $i -lt 100; $i++) {
    Start-Sleep -Milliseconds 200
    if (Test-Path -LiteralPath $urlFile) {
        $urlLine = (Get-Content -LiteralPath $urlFile -Raw).Trim()
        if ($urlLine) { break }
    }
}
Assert 'app_started_http_url' ($urlLine -match '^http://127\.0\.0\.1:(\d+)/#t=([0-9a-f]{64})$') $urlLine
$appPort = 0; $appToken = ''
if ($urlLine -match '^http://127\.0\.0\.1:(\d+)/#t=([0-9a-f]{64})$') { $appPort = [int]$Matches[1]; $appToken = $Matches[2] }
$baseUrl = 'http://127.0.0.1:' + $appPort
$headers = @{ 'X-DSM-Token' = $appToken }
function Invoke-Api([string]$method, [string]$path, $body = $null) {
    $params = @{ Method = $method; Uri = ($baseUrl + $path); Headers = $headers; TimeoutSec = 20 }
    if ($null -ne $body) { $params.ContentType = 'application/json'; $params.Body = ($body | ConvertTo-Json -Compress -Depth 8) }
    return Invoke-RestMethod @params
}
$boot = $null
for ($i = 0; $i -lt 40; $i++) {
    try { $boot = Invoke-Api 'GET' '/api/bootstrap'; if ($boot) { break } } catch { Start-Sleep -Milliseconds 250 }
}
Assert 'app_bootstrap' ($null -ne $boot)
if ($boot) {
    Assert 'app_version_alpha4' ([string]$boot.version -eq '0.2.0-alpha.4') ("version=" + $boot.version)
    $ext = @($boot.extensions | Where-Object { $_.id -eq 'swipe-keypad' })
    Assert 'extension_swipe_discovered' ($ext.Count -eq 1 -and $ext[0].valid -eq $true -and $ext[0].enabled -eq $false -and $ext[0].version -eq '0.1.1')
    Assert 'updates_pin_required' ($boot.updates.security.pin_required -eq $true)
    Assert 'updates_pin_not_configured_initially' ($boot.updates.security.pin_configured -eq $false)
    Assert 'gamepad_feedback_default_auto' ([string]$boot.config.app.gamepad_feedback -eq 'auto') ("value=" + $boot.config.app.gamepad_feedback)
    # New feedback setting round-trips through PUT /api/config.
    try {
        $cfg = $boot.config
        $cfg.app.gamepad_feedback = 'off'
        $cfg.app.auto_update = $false
        [void](Invoke-Api 'PUT' '/api/config' $cfg)
        $boot2 = Invoke-Api 'GET' '/api/bootstrap'
        Assert 'gamepad_feedback_roundtrip_off' ([string]$boot2.config.app.gamepad_feedback -eq 'off') ("value=" + $boot2.config.app.gamepad_feedback)
        $cfg = $boot2.config
        $cfg.app.gamepad_feedback = 'auto'
        [void](Invoke-Api 'PUT' '/api/config' $cfg)
    } catch { Write-Log ("config_roundtrip_error=" + $_.Exception.Message) }
    try {
        $live = Invoke-Api 'GET' '/api/live'
        Assert 'live_payload_has_motion_field' ($live.live.PSObject.Properties.Name -contains 'motion')
    } catch { Assert 'live_payload_has_motion_field' $false ("error=" + $_.Exception.Message) }
}

# 4a) First install attempt: setup PIN in native helper, then fake download -> 404 error (no host network).
[void](Invoke-Api 'POST' '/api/dev/updates' @{ driver_installed = $false })
$q = Invoke-Api 'POST' '/api/updates/install' @{ id = 'swipe-keypad' }
Assert 'pin_setup_install_queued' ($q.ok -eq $true)
$helper = Wait-HelperWindow
Assert 'pin_setup_window_appeared' ($null -ne $helper)
if ($helper) {
    $h = $helper.MainWindowHandle
    $hasConfirm = ([WinMsg]::GetDlgItem($h, 102) -ne [IntPtr]::Zero)
    Assert 'pin_setup_has_confirm_field' $hasConfirm
    [void](Set-Edit $h 101 '4821')
    [void](Set-Edit $h 102 '4821')
    [void](Click-Btn $h 201)
    for ($i = 0; $i -lt 60; $i++) { Start-Sleep -Milliseconds 150; $helper.Refresh(); if ($helper.HasExited) { break } }
    Assert 'pin_setup_dialog_closed' ($helper.HasExited)
}
$u = Wait-UpdateResult 'swipe-keypad'
$pinFile = Join-Path (Join-Path $appData 'security') 'pin.dat'
$pinMarker = Join-Path (Join-Path $appData 'security') 'pin.enrolled'
Assert 'pin_file_created' (Test-Path -LiteralPath $pinFile)
Assert 'pin_marker_created' (Test-Path -LiteralPath $pinMarker)
$sw = if ($u) { $u.updates.modules | Where-Object { $_.id -eq 'swipe-keypad' } } else { $null }
Assert 'pin_gate_then_download_attempted' ($sw -and $sw.status -eq 'error' -and $sw.error) ("status=" + $sw.status)
Assert 'pin_configured_after_setup' ($u -and $u.updates.security.pin_configured -eq $true)
if (Test-Path -LiteralPath $pinFile) {
    $pinBytes = [IO.File]::ReadAllBytes($pinFile)
    $pinAscii = [Text.Encoding]::ASCII.GetString($pinBytes)
    Assert 'pin_file_has_magic' ($pinAscii.StartsWith('DSMPSEC1'))
    Assert 'pin_file_no_plaintext_or_kdf_markers' (-not ($pinAscii -match '4821|argon2id|verifier'))
    Assert 'pin_file_encrypted_size' ($pinBytes.Length -gt 80)
}

# 4b) Second install attempt: existing PIN prompt (one field), wrong PIN stays open, correct PIN proceeds.
[void](Invoke-Api 'POST' '/api/dev/updates' @{ driver_installed = $false })
[void](Invoke-Api 'POST' '/api/updates/install' @{ id = 'swipe-keypad' })
$helper = Wait-HelperWindow
Assert 'pin_verify_window_appeared' ($null -ne $helper)
if ($helper) {
    $h = $helper.MainWindowHandle
    $hasConfirm = ([WinMsg]::GetDlgItem($h, 102) -ne [IntPtr]::Zero)
    Assert 'pin_verify_single_field' (-not $hasConfirm)
    [void](Set-Edit $h 101 '0000')
    [void](Click-Btn $h 201)
    Start-Sleep -Milliseconds 1500
    $helper.Refresh()
    Assert 'pin_wrong_keeps_dialog_open' (-not $helper.HasExited)
    [void](Set-Edit $h 101 '4821')
    [void](Click-Btn $h 201)
    for ($i = 0; $i -lt 60; $i++) { Start-Sleep -Milliseconds 150; $helper.Refresh(); if ($helper.HasExited) { break } }
    Assert 'pin_verify_dialog_closed' ($helper.HasExited)
}
$u = Wait-UpdateResult 'swipe-keypad'
$sw = if ($u) { $u.updates.modules | Where-Object { $_.id -eq 'swipe-keypad' } } else { $null }
Assert 'pin_verify_then_download_attempted' ($sw -and $sw.status -eq 'error' -and $sw.error) ("status=" + $sw.status)

# 4c) Tampered helper signature: updates must fail closed before PIN window / download.
$sigPath2 = Join-Path $installDir 'dsm-security.sig'
$sigBak = Join-Path $installDir 'dsm-security.sig.bak'
Move-Item -LiteralPath $sigPath2 -Destination $sigBak -Force
try {
    [void](Invoke-Api 'POST' '/api/dev/updates' @{ driver_installed = $false })
    [void](Invoke-Api 'POST' '/api/updates/install' @{ id = 'swipe-keypad' })
    Start-Sleep -Seconds 2
    $secCount = @(Get-Process -Name 'dsm-security' -ErrorAction SilentlyContinue | Where-Object { $_.MainWindowHandle -ne [IntPtr]::Zero }).Count
    Assert 'tampered_helper_no_pin_window' ($secCount -eq 0) ("windows=" + $secCount)
    $u = Wait-UpdateResult 'swipe-keypad'
    $sw = if ($u) { $u.updates.modules | Where-Object { $_.id -eq 'swipe-keypad' } } else { $null }
    Assert 'tampered_helper_blocked' ($sw -and $sw.status -eq 'error' -and $sw.error) ("status=" + $sw.status)
} finally {
    Move-Item -LiteralPath $sigBak -Destination $sigPath2 -Force
}

# 4d) Missing helper binary is also fail-closed.
$helperBak = Join-Path $installDir 'dsm-security.exe.bak'
Move-Item -LiteralPath $helperExe -Destination $helperBak -Force
try {
    [void](Invoke-Api 'POST' '/api/dev/updates' @{ driver_installed = $false })
    [void](Invoke-Api 'POST' '/api/updates/install' @{ id = 'swipe-keypad' })
    Start-Sleep -Seconds 2
    $u = Wait-UpdateResult 'swipe-keypad'
    $sw = if ($u) { $u.updates.modules | Where-Object { $_.id -eq 'swipe-keypad' } } else { $null }
    Assert 'missing_helper_blocked' ($sw -and $sw.status -eq 'error' -and $sw.error) ("status=" + $sw.status)
} finally {
    Move-Item -LiteralPath $helperBak -Destination $helperExe -Force
}

# 5) Cleanup app and show log tail.
Stop-Process -Id $app.Id -Force -ErrorAction SilentlyContinue
Get-Process -Name 'dsm-security' -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
$appLog = Join-Path (Join-Path $appData 'logs') 'app.log'
if (Test-Path -LiteralPath $appLog) {
    Write-Log '--- app.log tail ---'
    Get-Content -LiteralPath $appLog -Tail 25 -Encoding UTF8 | ForEach-Object { Write-Log ("applog: " + $_) }
}

if ($script:fail -eq 0) { Write-Log 'FINAL RESULT: PASS' }
else { Write-Log ("FINAL RESULT: FAIL count=" + $script:fail) }
Write-Log '=== DSM_APPTEST_END ==='
if ($script:serial) { try { $script:serial.Close() } catch {} }
& "$env:WINDIR\System32\shutdown.exe" /s /t 10 /f
