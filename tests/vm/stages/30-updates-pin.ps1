Set-QaSuite 'vm-updates-pin'

# 4a) First install attempt: setup PIN in native helper, then fake download -> error (offline).
[void](Invoke-Api 'POST' '/api/dev/updates' @{ driver_installed = $false })
$q = Invoke-Api 'POST' '/api/updates/install' @{ id = 'swipe-keypad' }
Assert 'pin_setup_install_queued' ($q.ok -eq $true) '' 'moderate'
$helper = Wait-HelperWindow
Assert 'pin_setup_window_appeared' ($null -ne $helper) '' 'severe'
if ($helper) {
    $h = $helper.MainWindowHandle
    # 0.2.8 PIN window fixes: visible in taskbar/Alt+Tab (APPWINDOW, no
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
    $hasConfirm = ([WinMsg]::GetDlgItem($h, 102) -ne [IntPtr]::Zero)
    Assert 'pin_setup_has_confirm_field' $hasConfirm '' 'moderate'
    [void](Set-Edit $h 101 '4821')
    [void](Set-Edit $h 102 '4821')
    # Enter submits the default button (0.2.8 fixed the missing WM_KEYDOWN handling).
    [void][WinMsg]::PostMessageW($h, 0x0100, [IntPtr]0x0D, [IntPtr]0x001C0001)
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
    [void][WinMsg]::PostMessageW($h, 0x0100, [IntPtr]0x0D, [IntPtr]0x001C0001)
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
