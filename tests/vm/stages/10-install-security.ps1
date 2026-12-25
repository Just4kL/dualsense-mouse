Set-QaSuite 'vm-install-security'
$installDir = 'C:\DsmApp'
$helperExe = Join-Path $installDir 'dsm-security.exe'
$appExe = Join-Path $installDir 'DualSenseMouse.exe'
Assert 'vm_version_file_present' (-not [string]::IsNullOrWhiteSpace($version)) ("version=" + $version) 'severe'
$msi = Join-Path $testDir ("DualSenseMouse-{0}-x64.msi" -f $version)

# 1) Silent MSI install of the signed build.
$msiLog = Join-Path $testDir 'msi-install.log'
$p = Start-Process -FilePath "$env:WINDIR\System32\msiexec.exe" -ArgumentList @('/i', ('"' + $msi + '"'), '/qn', '/norestart', '/L*v', ('"' + $msiLog + '"'), 'AUTOSTART=0', 'TRAYSTART=0', ('INSTALLDIR="' + $installDir + '"')) -Wait -PassThru -WindowStyle Hidden
Assert 'msi_install_exit0' ($p.ExitCode -eq 0) ("exit=" + $p.ExitCode) 'severe'
foreach ($f in @('DualSenseMouse.exe', 'DualSenseMouse.exe.sig', 'dsm-security.exe', 'dsm-security.sig', 'doom.exe', 'doom1.wad')) {
    Assert ("installed_" + $f) (Test-Path -LiteralPath (Join-Path $installDir $f)) '' 'severe'
}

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
