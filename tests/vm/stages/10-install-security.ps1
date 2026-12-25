Set-QaSuite 'vm-install-security'
$installDir = 'C:\DsmApp'
$helperExe = Join-Path $installDir 'dsm-security.exe'
$appExe = Join-Path $installDir 'DualSenseMouse.exe'
Assert 'vm_version_file_present' (-not [string]::IsNullOrWhiteSpace($version)) ("version=" + $version) 'severe'
$msi = Join-Path $testDir ("DualSenseMouse-{0}-x64.msi" -f $version)

# 0) RC9.2 upgrade test (only when an older MSI was bundled by build_app_media.py
#    via DSM_OLD_MSI): install old MSI -> user data markers -> upgrade with the
#    current MSI without properties -> verify version/files/autostart/ARP and
#    user data preservation. Step 1 below then reinstalls the current MSI
#    (same-version upgrade) with AUTOSTART=0 TRAYSTART=0 as before.
$oldMsi = Join-Path $testDir 'old.msi'
$hashesFile = Join-Path $testDir 'payload-sha256.json'
if ((Test-Path -LiteralPath $oldMsi) -and (Test-Path -LiteralPath $hashesFile)) {
    $expected = (Get-Content -LiteralPath $hashesFile -Raw | ConvertFrom-Json)
    $dataRoot = Join-Path $env:LOCALAPPDATA 'DualSenseMouse'
    New-Item -ItemType Directory -Force -Path (Join-Path $dataRoot 'saves') | Out-Null
    [IO.File]::WriteAllText((Join-Path $dataRoot 'config.json'), '{"marker":"rc92-user-config"}', (New-Object System.Text.UTF8Encoding($false)))
    [IO.File]::WriteAllText((Join-Path $dataRoot 'saves\doom-save.marker'), 'doom-save-keep-me', (New-Object System.Text.UTF8Encoding($false)))
    $markerHash = (Get-FileHash -LiteralPath (Join-Path $dataRoot 'config.json') -Algorithm SHA256).Hash
    $oldLog = Join-Path $testDir 'msi-old-install.log'
    $pOld = Start-Process -FilePath "$env:WINDIR\System32\msiexec.exe" -ArgumentList @('/i', ('"' + $oldMsi + '"'), '/qn', '/norestart', '/L*v', ('"' + $oldLog + '"'), 'AUTOSTART=1', 'TRAYSTART=0', ('INSTALLDIR="' + $installDir + '"')) -Wait -PassThru -WindowStyle Hidden
    Assert 'upgrade_old_install_exit0' ($pOld.ExitCode -eq 0) ("exit=" + $pOld.ExitCode) 'severe'
    $oldExeHash = if (Test-Path -LiteralPath $appExe) { (Get-FileHash -LiteralPath $appExe -Algorithm SHA256).Hash } else { '' }
    $upgLog = Join-Path $testDir 'msi-upgrade.log'
    $pUpg = Start-Process -FilePath "$env:WINDIR\System32\msiexec.exe" -ArgumentList @('/i', ('"' + $msi + '"'), '/qn', '/norestart', '/L*v', ('"' + $upgLog + '"')) -Wait -PassThru -WindowStyle Hidden
    Assert 'upgrade_exit0' ($pUpg.ExitCode -eq 0) ("exit=" + $pUpg.ExitCode) 'severe'
    $upgText = if (Test-Path -LiteralPath $upgLog) { Get-Content -LiteralPath $upgLog -Raw } else { '' }
    Assert 'upgrade_log_shows_detected_old_version' (($upgText -match 'OLD_VER') -and ($upgText -match '0\.2\.10')) ("logLen=" + $upgText.Length) 'severe'
    Assert 'upgrade_log_shows_new_version' ($upgText -match [regex]::Escape([string]$expected.version)) '' 'severe'
    $regKey = 'HKCU:\Software\DualSenseMouse\Installer'
    $regVer = (Get-ItemProperty -LiteralPath $regKey -ErrorAction SilentlyContinue).Version
    $regPrev = (Get-ItemProperty -LiteralPath $regKey -ErrorAction SilentlyContinue).PreviousVersion
    $regDir = (Get-ItemProperty -LiteralPath $regKey -ErrorAction SilentlyContinue).InstallDir
    Assert 'upgrade_registry_full_version' ($regVer -eq [string]$expected.version) ("version=" + $regVer) 'severe'
    Assert 'upgrade_registry_previous_version' (-not [string]::IsNullOrWhiteSpace([string]$regPrev)) ("prev=" + $regPrev) 'moderate'
    $regDirNorm = if ($null -ne $regDir) { ([string]$regDir).TrimEnd('\') } else { '' }
    Assert 'upgrade_keeps_install_dir' ($regDirNorm -eq $installDir) ("dir=" + $regDir) 'severe'
    $runCmd = (Get-ItemProperty -LiteralPath 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' -Name 'DualSenseMouse' -ErrorAction SilentlyContinue).DualSenseMouse
    Assert 'upgrade_autostart_preserved' (($runCmd -ne $null) -and ([string]$runCmd -like "*$installDir*")) ("run=" + $runCmd) 'moderate'
    $newExeHash = if (Test-Path -LiteralPath $appExe) { (Get-FileHash -LiteralPath $appExe -Algorithm SHA256).Hash } else { '' }
    Assert 'upgrade_replaced_main_exe' (($newExeHash -ne '') -and ($newExeHash -ne $oldExeHash) -and ($newExeHash -eq ([string]$expected.files.'DualSenseMouse.exe').ToUpperInvariant())) ("new=" + $newExeHash.Substring(0, [Math]::Min(12, $newExeHash.Length))) 'severe'
    $hashBad = @()
    foreach ($prop in $expected.files.PSObject.Properties) {
        $fp = Join-Path $installDir $prop.Name
        $fh = if (Test-Path -LiteralPath $fp) { (Get-FileHash -LiteralPath $fp -Algorithm SHA256).Hash } else { '' }
        if ($fh -ne ([string]$prop.Value).ToUpperInvariant()) { $hashBad += $prop.Name }
    }
    Assert 'upgrade_replaced_all_payload_files' ($hashBad.Count -eq 0) ($hashBad -join ',') 'severe'
    $arpRoots = @('HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall', 'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall', 'HKLM:\Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall')
    $arp = @($arpRoots | Where-Object { Test-Path $_ } | ForEach-Object { Get-ChildItem $_ -ErrorAction SilentlyContinue } | ForEach-Object { Get-ItemProperty -LiteralPath $_.PSPath -ErrorAction SilentlyContinue } | Where-Object { $_.DisplayName -eq 'DualSense Mouse' })
    Assert 'upgrade_single_arp_entry' ($arp.Count -eq 1) ("count=" + $arp.Count) 'severe'
    $mkHash = if (Test-Path -LiteralPath (Join-Path $dataRoot 'config.json')) { (Get-FileHash -LiteralPath (Join-Path $dataRoot 'config.json') -Algorithm SHA256).Hash } else { '' }
    $saveText = if (Test-Path -LiteralPath (Join-Path $dataRoot 'saves\doom-save.marker')) { Get-Content -LiteralPath (Join-Path $dataRoot 'saves\doom-save.marker') -Raw } else { '' }
    Assert 'upgrade_preserves_user_data' (($mkHash -eq $markerHash) -and ($saveText.Trim() -eq 'doom-save-keep-me')) '' 'severe'
}

# 1) Silent MSI install of the signed build.
$msiLog = Join-Path $testDir 'msi-install.log'
$p = Start-Process -FilePath "$env:WINDIR\System32\msiexec.exe" -ArgumentList @('/i', ('"' + $msi + '"'), '/qn', '/norestart', '/L*v', ('"' + $msiLog + '"'), 'AUTOSTART=0', 'TRAYSTART=0', ('INSTALLDIR="' + $installDir + '"')) -Wait -PassThru -WindowStyle Hidden
Assert 'msi_install_exit0' ($p.ExitCode -eq 0) ("exit=" + $p.ExitCode) 'severe'
foreach ($f in @('DualSenseMouse.exe', 'DualSenseMouse.exe.sig', 'dsm-security.exe', 'dsm-security.sig', 'doom.exe', 'doom1.wad')) {
    Assert ("installed_" + $f) (Test-Path -LiteralPath (Join-Path $installDir $f)) '' 'severe'
}
# The RC9.2 upgrade test temporarily creates HKCU\...\Run with AUTOSTART=1
# while the logon shell is still processing startup entries, so Windows may
# auto-start the app with the normal data dir and hold the single-instance
# mutex. Step 1 above reinstalled with AUTOSTART=0 (Run removed); stop any
# auto-started instance so stage 20 owns the single instance.
Get-Process -Name 'DualSenseMouse' -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 700

# 1b) Update helper rejects a raw MSI path (only confined job files are accepted).
$dummyMsi = Join-Path $testDir 'dummy-unsigned.msi'
[IO.File]::WriteAllBytes($dummyMsi, [Text.Encoding]::ASCII.GetBytes('not-an-msi'))
$rawHelper = Start-Process -FilePath $appExe -ArgumentList @('--apply-update', ('"' + $dummyMsi + '"')) -Wait -PassThru -WindowStyle Hidden
Assert 'update_helper_rejects_raw_msi_arg' ($rawHelper.ExitCode -eq 2) ("exit=" + $rawHelper.ExitCode) 'severe'

# 2) Helper selftest: Argon2id/DPAPI PIN store, tamper detection, CNG device key + challenge signature.
$selfDir = Join-Path $testDir 'selftest-data'
New-Item -ItemType Directory -Force -Path $selfDir | Out-Null
$selfOut = Join-Path $testDir 'selftest.txt'
$p = Start-Process -FilePath $helperExe -ArgumentList @('selftest', '--data-dir', ('"' + $selfDir + '"'), '--out', ('"' + $selfOut + '"')) -Wait -PassThru -WindowStyle Hidden
$selfTxt = if (Test-Path -LiteralPath $selfOut) { (Get-Content -LiteralPath $selfOut -Raw) } else { '' }
$selfTxt -split "`r?`n" | Where-Object { $_ -ne '' } | ForEach-Object { Write-Log ("selftest: " + $_) }
Assert 'helper_selftest_exit0' ($p.ExitCode -eq 0) ("exit=" + $p.ExitCode) 'severe'
Assert 'helper_selftest_pass' ($selfTxt -match 'RESULT PASS') '' 'severe'
Assert 'helper_selftest_pin_tamper' ($selfTxt -match 'PASS pin_tamper_detected') '' 'severe'
Assert 'helper_selftest_device_challenge' ($selfTxt -match 'PASS device_challenge_sign_verify') '' 'severe'

# 3) Device identity + payment-ready license token verification.
$devOut = Join-Path $testDir 'device-info.json'
$p = Start-Process -FilePath $helperExe -ArgumentList @('device-info', '--out', ('"' + $devOut + '"')) -Wait -PassThru -WindowStyle Hidden
Assert 'device_info_exit0' ($p.ExitCode -eq 0) ("exit=" + $p.ExitCode) 'severe'
$dev = if (Test-Path -LiteralPath $devOut) { (Get-Content -LiteralPath $devOut -Raw) | ConvertFrom-Json } else { $null }
Assert 'device_info_parsed' ($null -ne $dev) '' 'severe'
if ($dev) {
    Write-Log ("device_backend=" + $dev.backend + " thumbprint=" + $dev.thumbprint)
    Assert 'device_backend' ($dev.backend -eq 'tpm' -or $dev.backend -eq 'software') ("backend=" + $dev.backend) 'severe'
    Assert 'device_thumbprint_64' ([string]$dev.thumbprint -match '^[0-9a-f]{64}$') '' 'severe'
    Assert 'device_possession_verified' ($dev.possession_verified -eq $true) '' 'severe'
}
$challengeHex = '00112233445566778899aabbccddeeff'
$challengeSig = Join-Path $testDir 'challenge.sig'
$p = Start-Process -FilePath $helperExe -ArgumentList @('sign-challenge', '--challenge-hex', $challengeHex, '--out', ('"' + $challengeSig + '"')) -Wait -PassThru -WindowStyle Hidden
Assert 'sign_challenge_exit0' ($p.ExitCode -eq 0) ("exit=" + $p.ExitCode) 'severe'
Assert 'sign_challenge_sig_len256' ((Test-Path -LiteralPath $challengeSig) -and ((Get-Item -LiteralPath $challengeSig).Length -eq 256)) '' 'severe'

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
Assert 'license_valid_exit0' ($r.code -eq 0) ("exit=" + $r.code) 'severe'
Assert 'license_valid_flag' ($r.json -and $r.json.valid -eq $true) '' 'severe'
Assert 'license_entitlement_swipe' ($r.json -and ($r.json.license.entitlements -contains 'swipe-keypad')) '' 'moderate'
Assert 'license_entitlement_future' ($r.json -and ($r.json.license.entitlements -contains 'future-feature')) '' 'moderate'
Assert 'license_device_backend_echo' ($r.json -and $r.json.device_thumbprint -eq $thumb) '' 'moderate'

Install-Token (New-Token ('ab' * 32) $now ($now + 86400) 'foreign')
$r = Test-InstalledLicense
Assert 'license_foreign_device_rejected' (($r.code -ne 0) -and $r.json -and ($r.json.valid -eq $false) -and ($r.raw -match 'device')) '' 'severe'

Install-Token (New-Token $thumb ($now - 1000) ($now - 10) 'expired')
$r = Test-InstalledLicense
Assert 'license_expired_rejected' (($r.code -ne 0) -and $r.json -and ($r.json.valid -eq $false)) '' 'severe'

$good = New-Token $thumb $now ($now + 86400) 'tamper-token'
Install-Token $good
$raw = [IO.File]::ReadAllBytes($tokenPath)
$raw[$raw.Length - 2] = if ($raw[$raw.Length - 2] -eq 0x20) { 0x21 } else { 0x20 }
[IO.File]::WriteAllBytes($tokenPath, $raw)
$r = Test-InstalledLicense
Assert 'license_tampered_token_rejected' (($r.code -ne 0) -and $r.json -and ($r.json.valid -eq $false)) '' 'severe'

Install-Token $good
$sraw = [IO.File]::ReadAllBytes($sigPath)
$sraw[0] = $sraw[0] -bxor 0x01
[IO.File]::WriteAllBytes($sigPath, $sraw)
$r = Test-InstalledLicense
Assert 'license_tampered_signature_rejected' (($r.code -ne 0) -and $r.json -and ($r.json.valid -eq $false)) '' 'severe'

Install-Token (New-Token ('cd' * 32) $now ($now + 86400) 'replay')
$r = Test-InstalledLicense
Assert 'license_other_device_rejected_again' (($r.code -ne 0) -and $r.json -and ($r.json.valid -eq $false)) '' 'severe'
$licRsa.Dispose()
# The logon shell can still auto-start the app from the temporary AUTOSTART=1
# Run entry created by the upgrade test above. Stop it again before stage 20
# (stage 20 also re-checks before taking the single-instance mutex).
Get-Process -Name 'DualSenseMouse' -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
