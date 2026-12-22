Set-QaSuite 'vm-updates-pin'

# 4a) First install attempt: setup PIN in native helper, then fake download -> error (offline).
[void](Invoke-Api 'POST' '/api/dev/updates' @{ driver_installed = $false })
$q = Invoke-Api 'POST' '/api/updates/install' @{ id = 'swipe-keypad' }
Assert 'pin_setup_install_queued' ($q.ok -eq $true) '' 'moderate'
$helper = Wait-HelperWindow
Assert 'pin_setup_window_appeared' ($null -ne $helper) '' 'severe'
if ($helper) {
    $h = $helper.MainWindowHandle
    $hasConfirm = ([WinMsg]::GetDlgItem($h, 102) -ne [IntPtr]::Zero)
    Assert 'pin_setup_has_confirm_field' $hasConfirm '' 'moderate'
    [void](Set-Edit $h 101 '4821')
    [void](Set-Edit $h 102 '4821')
    [void](Click-Btn $h 201)
    for ($i = 0; $i -lt 60; $i++) { Start-Sleep -Milliseconds 150; $helper.Refresh(); if ($helper.HasExited) { break } }
    Assert 'pin_setup_dialog_closed' ($helper.HasExited) '' 'severe'
}
$u = Wait-UpdateResult 'swipe-keypad'
$pinFile = Join-Path (Join-Path $appData 'security') 'pin.dat'
$pinMarker = Join-Path (Join-Path $appData 'security') 'pin.enrolled'
Assert 'pin_file_created' (Test-Path -LiteralPath $pinFile) '' 'severe'
Assert 'pin_marker_created' (Test-Path -LiteralPath $pinMarker) '' 'severe'
$sw = if ($u) { $u.updates.modules | Where-Object { $_.id -eq 'swipe-keypad' } } else { $null }
Assert 'pin_gate_then_download_attempted' ($sw -and $sw.status -eq 'error' -and $sw.error) ("status=" + $sw.status) 'severe'
Assert 'pin_configured_after_setup' ($u -and $u.updates.security.pin_configured -eq $true) '' 'moderate'
if (Test-Path -LiteralPath $pinFile) {
    $pinBytes = [IO.File]::ReadAllBytes($pinFile)
    $pinAscii = [Text.Encoding]::ASCII.GetString($pinBytes)
    Assert 'pin_file_has_magic' ($pinAscii.StartsWith('DSMPSEC1')) '' 'severe'
    Assert 'pin_file_no_plaintext_or_kdf_markers' (-not ($pinAscii -match '4821|argon2id|verifier')) '' 'severe'
    Assert 'pin_file_encrypted_size' ($pinBytes.Length -gt 80) '' 'moderate'
}

# 4b) Second install attempt: existing PIN prompt, wrong PIN stays open, correct PIN proceeds.
[void](Invoke-Api 'POST' '/api/dev/updates' @{ driver_installed = $false })
[void](Invoke-Api 'POST' '/api/updates/install' @{ id = 'swipe-keypad' })
$helper = Wait-HelperWindow
Assert 'pin_verify_window_appeared' ($null -ne $helper) '' 'severe'
if ($helper) {
    $h = $helper.MainWindowHandle
    $hasConfirm = ([WinMsg]::GetDlgItem($h, 102) -ne [IntPtr]::Zero)
    Assert 'pin_verify_single_field' (-not $hasConfirm) '' 'moderate'
    [void](Set-Edit $h 101 '0000')
    [void](Click-Btn $h 201)
    Start-Sleep -Milliseconds 1500
    $helper.Refresh()
    Assert 'pin_wrong_keeps_dialog_open' (-not $helper.HasExited) '' 'severe'
    [void](Set-Edit $h 101 '4821')
    [void](Click-Btn $h 201)
    for ($i = 0; $i -lt 60; $i++) { Start-Sleep -Milliseconds 150; $helper.Refresh(); if ($helper.HasExited) { break } }
    Assert 'pin_verify_dialog_closed' ($helper.HasExited) '' 'severe'
}
$u = Wait-UpdateResult 'swipe-keypad'
$sw = if ($u) { $u.updates.modules | Where-Object { $_.id -eq 'swipe-keypad' } } else { $null }
Assert 'pin_verify_then_download_attempted' ($sw -and $sw.status -eq 'error' -and $sw.error) ("status=" + $sw.status) 'severe'

# 4c) Tampered helper signature: updates must fail closed before PIN window / download.
$sigPath2 = Join-Path $installDir 'dsm-security.sig'
$sigBak = Join-Path $installDir 'dsm-security.sig.bak'
Move-Item -LiteralPath $sigPath2 -Destination $sigBak -Force
try {
    [void](Invoke-Api 'POST' '/api/dev/updates' @{ driver_installed = $false })
    [void](Invoke-Api 'POST' '/api/updates/install' @{ id = 'swipe-keypad' })
    Start-Sleep -Seconds 2
    $secCount = @(Get-Process -Name 'dsm-security' -ErrorAction SilentlyContinue | Where-Object { $_.MainWindowHandle -ne [IntPtr]::Zero }).Count
    Assert 'tampered_helper_no_pin_window' ($secCount -eq 0) ("windows=" + $secCount) 'severe'
    $u = Wait-UpdateResult 'swipe-keypad'
    $sw = if ($u) { $u.updates.modules | Where-Object { $_.id -eq 'swipe-keypad' } } else { $null }
    Assert 'tampered_helper_blocked' ($sw -and $sw.status -eq 'error' -and $sw.error) ("status=" + $sw.status) 'severe'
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
    Assert 'missing_helper_blocked' ($sw -and $sw.status -eq 'error' -and $sw.error) ("status=" + $sw.status) 'severe'
} finally {
    Move-Item -LiteralPath $helperBak -Destination $helperExe -Force
}
