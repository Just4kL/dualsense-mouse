Set-QaSuite 'vm-updates-pin'

# Synthetic release versions for QA: always newer than shipped extensions.
$synthExt = '0.3.99'
$synthStt = '0.2.99'

function Set-PinRequired([bool]$required) {
    $b = Invoke-Api 'GET' '/api/bootstrap'
    $cfg = $b.config
    $cfg.app.update_pin_required = $required
    [void](Invoke-Api 'PUT' '/api/config' $cfg)
    return (Invoke-Api 'GET' '/api/updates')
}
function Count-HelperWindows {
    return @(Get-Process -Name 'dsm-security' -ErrorAction SilentlyContinue | Where-Object { $_.MainWindowHandle -ne [IntPtr]::Zero }).Count
}

# 4.0) 0.2.9 default: PIN confirmation is OFF (user's choice) -> install goes
# straight to download (offline error) and never opens the helper window.
$u0 = Invoke-Api 'GET' '/api/updates'
Assert 'pin_disabled_by_default' ($u0.updates.security.pin_required -eq $false) ("pin_required=" + $u0.updates.security.pin_required) 'severe'
[void](Invoke-Api 'POST' '/api/dev/updates' @{ driver_installed = $false; ext_version = $synthExt; stt_version = $synthStt })
$q0 = Invoke-Api 'POST' '/api/updates/install' @{ id = 'swipe-keypad' }
Assert 'pin_off_install_queued' ($q0.ok -eq $true) '' 'moderate'
Start-Sleep -Milliseconds 1200
Assert 'pin_off_install_no_helper_window' ((Count-HelperWindows) -eq 0) ("windows=" + (Count-HelperWindows)) 'severe'
$u = Wait-UpdateResult 'swipe-keypad'
$sw = if ($u) { $u.updates.modules | Where-Object { $_.id -eq 'swipe-keypad' } } else { $null }
Assert 'pin_off_then_download_attempted' ($sw -and $sw.status -eq 'error' -and $sw.error) ("status=" + $sw.status) 'severe'

# 4.0b) PIN confirmation can be enabled explicitly through the config API.
$uPin = Set-PinRequired $true
Assert 'pin_required_can_be_enabled' ($uPin.updates.security.pin_required -eq $true) ("pin_required=" + $uPin.updates.security.pin_required) 'severe'

# 4a) First PIN install attempt: setup PIN in native helper (Telegram-style:
# 4 digit boxes per row, row 1 = PIN, row 2 = confirmation), then fake download -> error (offline).
[void](Invoke-Api 'POST' '/api/dev/updates' @{ driver_installed = $false; ext_version = $synthExt; stt_version = $synthStt })
$q = Invoke-Api 'POST' '/api/updates/install' @{ id = 'swipe-keypad' }
Assert 'pin_setup_install_queued' ($q.ok -eq $true) '' 'moderate'
$helper = Wait-HelperWindow
Assert 'pin_setup_window_appeared' ($null -ne $helper) '' 'severe'
if ($helper) {
    $h = $helper.MainWindowHandle
    # 0.2.8/0.2.9 PIN window fixes: visible in taskbar/Alt+Tab (APPWINDOW, no
    # TOOLWINDOW), capture-visible by default, DPI-aware, fits the work area.
    $ex = [WinMsg]::GetWindowLong($h, -20)
    Assert 'pin_setup_window_taskbar_visible' ((($ex -band 0x40000) -ne 0) -and (($ex -band 0x80) -eq 0)) ("exstyle=0x" + ('{0:X}' -f $ex)) 'severe'
    $aff = [uint32]0; $affOk = [WinMsg]::GetWindowDisplayAffinity($h, [ref]$aff)
    Assert 'pin_setup_capture_visible_by_default' ($affOk -and $aff -ne 0x11) ("affinity=0x" + ('{0:X}' -f $aff)) 'severe'
    $dpiVal = 0; $dpiHr = [WinMsg]::GetProcessDpiAwareness($helper.Handle, [ref]$dpiVal)
    Assert 'pin_setup_dpi_aware' ($dpiHr -eq 0 -and $dpiVal -eq 2) ("hr=$dpiHr awareness=$dpiVal") 'moderate'
    $wr = New-Object WinMsg+RECT; $wa = New-Object WinMsg+RECT
    $r1 = [WinMsg]::GetWindowRect($h, [ref]$wr); $r2 = [WinMsg]::SystemParametersInfo(0x0030, 0, [ref]$wa, 0)
    $ww = $wr.Right - $wr.Left; $wh = $wr.Bottom - $wr.Top; $waw = $wa.Right - $wa.Left; $wah = $wa.Bottom - $wa.Top
    $boundsOk = $r1 -and $r2 -and $ww -ge 250 -and $wh -ge 200 -and $ww -le [int]($waw * 0.9) -and $wh -le [int]($wah * 0.9) -and ($wr.Left -ge $wa.Left - 1) -and ($wr.Top -ge $wa.Top - 1) -and ($wr.Right -le $wa.Right + 1) -and ($wr.Bottom -le $wa.Bottom + 1)
    Assert 'pin_setup_window_fits_work_area' $boundsOk ("rect=$($wr.Left),$($wr.Top),$($wr.Right),$($wr.Bottom) size=${ww}x${wh} work=$($wa.Left),$($wa.Top),$($wa.Right),$($wa.Bottom)") 'severe'
    $hasBoxes = ([WinMsg]::GetDlgItem($h, 101) -ne [IntPtr]::Zero) -and ([WinMsg]::GetDlgItem($h, 102) -ne [IntPtr]::Zero) -and ([WinMsg]::GetDlgItem($h, 104) -ne [IntPtr]::Zero)
    Assert 'pin_setup_has_four_digit_boxes' $hasBoxes '' 'moderate'
    $hasConfirm = ([WinMsg]::GetDlgItem($h, 111) -ne [IntPtr]::Zero) -and ([WinMsg]::GetDlgItem($h, 114) -ne [IntPtr]::Zero)
    Assert 'pin_setup_has_confirm_field' $hasConfirm '' 'moderate'
    # Setting "4821" on the first box distributes digits across the 4 boxes;
    # filling both rows auto-submits, enrolls and closes after the green flash.
    [void](Set-Edit $h 101 '4821')
    [void](Set-Edit $h 111 '4821')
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
[void](Invoke-Api 'POST' '/api/dev/updates' @{ driver_installed = $false; ext_version = $synthExt; stt_version = $synthStt })
[void](Invoke-Api 'POST' '/api/updates/install' @{ id = 'swipe-keypad' })
$helper = Wait-HelperWindow
Assert 'pin_verify_window_appeared' ($null -ne $helper) '' 'severe'
if ($helper) {
    $h = $helper.MainWindowHandle
    $hasConfirm = ([WinMsg]::GetDlgItem($h, 111) -ne [IntPtr]::Zero)
    Assert 'pin_verify_single_field' (-not $hasConfirm) '' 'moderate'
    [void](Set-Edit $h 101 '0000')
    Start-Sleep -Milliseconds 1500
    $helper.Refresh()
    Assert 'pin_wrong_keeps_dialog_open' (-not $helper.HasExited) '' 'severe'
    [void](Set-Edit $h 101 '4821')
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
    [void](Invoke-Api 'POST' '/api/dev/updates' @{ driver_installed = $false; ext_version = $synthExt; stt_version = $synthStt })
    [void](Invoke-Api 'POST' '/api/updates/install' @{ id = 'swipe-keypad' })
    Start-Sleep -Seconds 2
    $secCount = Count-HelperWindows
    Assert 'tampered_helper_no_pin_window' ($secCount -eq 0) ("windows=" + $secCount) 'severe'
    $u = Wait-UpdateResult 'swipe-keypad'
    $sw = if ($u) { $u.updates.modules | Where-Object { $_.id -eq 'swipe-keypad' } } else { $null }
    Assert 'tampered_helper_blocked' ($sw -and $sw.status -eq 'error' -and $sw.error) ("status=" + $sw.status) 'severe'
} finally {
    Move-Item -LiteralPath $sigBak -Destination $sigPath2 -Force
}

# 4d) Missing helper binary is also fail-closed (while PIN confirmation is enabled).
$helperBak = Join-Path $installDir 'dsm-security.exe.bak'
Move-Item -LiteralPath $helperExe -Destination $helperBak -Force
try {
    [void](Invoke-Api 'POST' '/api/dev/updates' @{ driver_installed = $false; ext_version = $synthExt; stt_version = $synthStt })
    [void](Invoke-Api 'POST' '/api/updates/install' @{ id = 'swipe-keypad' })
    Start-Sleep -Seconds 2
    $u = Wait-UpdateResult 'swipe-keypad'
    $sw = if ($u) { $u.updates.modules | Where-Object { $_.id -eq 'swipe-keypad' } } else { $null }
    Assert 'missing_helper_blocked' ($sw -and $sw.status -eq 'error' -and $sw.error) ("status=" + $sw.status) 'severe'
} finally {
    Move-Item -LiteralPath $helperBak -Destination $helperExe -Force
}

# 4e) PIN disabled again + "Обновить всё": queues available updates (non-app
# first, app last), never opens the helper window, drains via offline errors.
$uOff = Set-PinRequired $false
Assert 'pin_required_can_be_disabled' ($uOff.updates.security.pin_required -eq $false) ("pin_required=" + $uOff.updates.security.pin_required) 'severe'
$injAll = Invoke-Api 'POST' '/api/dev/updates' @{ app_version = '0.2.99'; ext_version = $synthExt; stt_version = $synthStt; driver_installed = $false }
Assert 'install_all_synthetic_injected' ($injAll.ok -eq $true -and $injAll.updates.any_available -eq $true) ("any_available=" + $injAll.updates.any_available) 'moderate'
$all = Invoke-Api 'POST' '/api/updates/install-all' @{}
$qIds = @($all.queued | ForEach-Object { [string]$_ })
$orderOk = ($all.ok -eq $true) -and ($qIds.Count -ge 2) -and ($qIds[$qIds.Count - 1] -eq 'app') -and (-not ($qIds[0..($qIds.Count - 2)] -contains 'app')) -and ($qIds -contains 'swipe-keypad')
Assert 'updates_install_all_queues_app_last' $orderOk ("queued=" + ($qIds -join ',')) 'severe'
Start-Sleep -Milliseconds 1200
Assert 'install_all_pin_off_no_helper_window' ((Count-HelperWindows) -eq 0) ("windows=" + (Count-HelperWindows)) 'severe'
$drained = Wait-ApiUntil { $d = Invoke-Api 'GET' '/api/updates'; if ($null -eq $d.updates.busy -and [int]$d.updates.queued -eq 0) { $d } else { $null } } 25
Assert 'updates_install_all_queue_drained' ($null -ne $drained) ("busy=" + $(if ($drained) { $drained.updates.busy } else { 'timeout' }) + " queued=" + $(if ($drained) { $drained.updates.queued } else { 'n/a' })) 'severe'
if ($drained) {
    $swM = $drained.updates.modules | Where-Object { $_.id -eq 'swipe-keypad' }
    $appM = $drained.updates.modules | Where-Object { $_.id -eq 'app' }
    Assert 'updates_install_all_attempted_all_offline' ($swM -and $swM.status -eq 'error' -and $appM -and $appM.status -eq 'error') ("swipe=" + $swM.status + " app=" + $appM.status) 'moderate'
}
