Set-QaSuite 'vm-smooth-shell'
# RC9.4: Smooth shell compatibility (https://github.com/fursonek/smooth).
# Smooth paints topmost/fullscreen overlays (bar, Start, home panel, alt-tab).
# The watcher must treat smooth.exe as transparent for profile selection and
# never run the fullscreen game heuristic on it; feedback must not pulse the
# rumble motors on every shell-panel transition.
$smoothExe = Join-Path $testDir 'smooth.exe'
if (-not (Test-Path -LiteralPath $smoothExe)) {
    Assert 'smooth_shell_bundled' $false 'smooth.exe not bundled in C:\Test (optional: place in <VM>/tools or set DSM_SMOOTH_EXE)' 'moderate'
    return
}
Assert 'smooth_shell_bundled' $true ("bytes=" + (Get-Item -LiteralPath $smoothExe).Length) 'moderate'

Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class DsmSmoothFg {
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint pid);
}
'@

function Get-RawForegroundExe {
    $h = [DsmSmoothFg]::GetForegroundWindow()
    if ($h -eq [IntPtr]::Zero) { return '' }
    $procId = [uint32]0
    [void][DsmSmoothFg]::GetWindowThreadProcessId($h, [ref]$procId)
    try {
        $p = Get-Process -Id $procId -ErrorAction Stop
        return [string]$p.ProcessName.ToLowerInvariant() + '.exe'
    } catch { return '' }
}

function Get-NotepadWindow {
    $p = Get-Process -Name 'notepad' -ErrorAction SilentlyContinue | Where-Object { $_.MainWindowHandle -ne [IntPtr]::Zero } | Select-Object -First 1
    if ($p) { return $p }
    return $null
}

$smoothStarted = $false
try {
    # 1) Real app in the foreground: Notepad has its own profile ("notepad").
    # Win11 Notepad may be launched through an app alias, so look for the
    # actual window process instead of relying on the launcher PID.
    Start-Process -FilePath 'notepad.exe' | Out-Null
    $padProc = $null
    for ($i = 0; $i -lt 60; $i++) {
        Start-Sleep -Milliseconds 250
        $padProc = Get-NotepadWindow
        if ($padProc) { break }
    }
    Assert 'smooth_pad_notepad_window' ($null -ne $padProc) ("pid=" + $(if ($padProc) { $padProc.Id } else { 0 })) 'moderate'
    if ($padProc) {
        $padWin = $padProc.MainWindowHandle
        [void][DsmSmoothFg]::ShowWindow($padWin, 9)
        [void][DsmSmoothFg]::SetForegroundWindow($padWin)
    }
    $padLive = Wait-ApiUntil { $d = Invoke-Api 'GET' '/api/live'; if ($d.display.foreground -and [string]$d.display.foreground.exe -eq 'notepad.exe') { $d } else { $null } } 8
    Assert 'smooth_baseline_notepad_profile' ($null -ne $padLive -and [string]$padLive.display.active_profile -eq 'notepad' -and [string]$padLive.display.mode -eq 'normal') ("fg=" + $(if ($padLive) { [string]$padLive.display.foreground.exe } else { '' }) + " profile=" + $(if ($padLive) { [string]$padLive.display.active_profile } else { '' }) + " mode=" + $(if ($padLive) { [string]$padLive.display.mode } else { '' })) 'severe'

    # 2) Start Smooth (real shell mode) and wait for its window. Capture
    # stdout/stderr and, if no window appears, log exit code + process state.
    $smOut = Join-Path $testDir 'smooth-stdout.log'
    $smErr = Join-Path $testDir 'smooth-stderr.log'
    $smHome = Join-Path $testDir 'smooth-home'
    Remove-Item -LiteralPath $smOut, $smErr -ErrorAction SilentlyContinue
    # SMOOTH_TEST=1 => hands_off (no global input hooks / welcome / clipboard
    # polling; still renders the bar/home panel) and errors go to stderr
    # instead of a modal MessageBox. SMOOTH_HOME keeps test data in C:\Test.
    $env:SMOOTH_TEST = '1'
    $env:SMOOTH_HOME = $smHome
    $sm = Start-Process -FilePath $smoothExe -WorkingDirectory (Split-Path -Parent $smoothExe) -PassThru -RedirectStandardOutput $smOut -RedirectStandardError $smErr
    $smoothStarted = $true
    $smWin = $null
    $smProcs = @()
    for ($i = 0; $i -lt 80; $i++) {
        Start-Sleep -Milliseconds 250
        $smProcs = @(Get-Process -Name 'smooth' -ErrorAction SilentlyContinue)
        $smWin = $smProcs | Where-Object { $_.MainWindowHandle -ne [IntPtr]::Zero } | Select-Object -First 1
        if ($smWin) { break }
    }
    $sm.Refresh()
    $exitCode = 'running'
    if ($sm.HasExited) { try { $exitCode = [string]$sm.ExitCode } catch { $exitCode = '?' } }
    $diag = ("proc=" + $smProcs.Count + " exited=" + $sm.HasExited + " exit=" + $exitCode)
    if (-not $smWin) {
        $se = ''
        $so = ''
        try { if (Test-Path -LiteralPath $smErr) { $se = [IO.File]::ReadAllText($smErr) } } catch {}
        try { if (Test-Path -LiteralPath $smOut) { $so = [IO.File]::ReadAllText($smOut) } } catch {}
        $homeOk = Test-Path -LiteralPath $smHome
        $homeFiles = ''
        if ($homeOk) { try { $homeFiles = (@(Get-ChildItem -LiteralPath $smHome -Force -ErrorAction SilentlyContinue | ForEach-Object { $_.Name })) -join ',' } catch {} }
        $crashTxt = ''
        try { $cp = Join-Path $smHome 'crash.txt'; if (Test-Path -LiteralPath $cp) { $crashTxt = [IO.File]::ReadAllText($cp) } } catch {}
        $clean = { param($t) ([regex]::Replace([string]$t, '[\r\n|]+', ' ')).Trim() }
        Write-Log ("smooth_diag: proc=" + $smProcs.Count + " exited=" + $sm.HasExited + " exit=" + $exitCode + " home=" + $homeOk + " files=[" + $homeFiles + "] err=[" + (& $clean $se) + "] out=[" + (& $clean $so) + "] crash=[" + (& $clean $crashTxt) + "]")
        $diag += (" home=" + $homeOk + " err=[" + (& $clean $se) + "] crash=[" + (& $clean $crashTxt) + "]")
    }
    Assert 'smooth_shell_window_started' ($null -ne $smWin) $diag 'severe'
    if ($smWin) {
        # Give the shell a moment to paint its bar/overlay, then ask Windows to
        # bring Smooth's window to the foreground while Notepad stays the real app.
        Start-Sleep -Milliseconds 900
        [void][DsmSmoothFg]::ShowWindow($smWin.MainWindowHandle, 9)
        [void][DsmSmoothFg]::SetForegroundWindow($smWin.MainWindowHandle)
        Start-Sleep -Milliseconds 300
        [void][DsmSmoothFg]::SetForegroundWindow($smWin.MainWindowHandle)
        Start-Sleep -Milliseconds 500
        $rawExe = Get-RawForegroundExe
        Write-Log ("smooth_raw_foreground=" + $rawExe)
        # Observe live state for 2.5 s while Smooth is running/foreground.
        $bad = 0
        $seen = @()
        $liveAfter = $null
        for ($i = 0; $i -lt 10; $i++) {
            Start-Sleep -Milliseconds 250
            $d = Invoke-Api 'GET' '/api/live'
            if (-not $d) { continue }
            $liveAfter = $d
            $prof = [string]$d.display.active_profile
            $mode = [string]$d.display.mode
            $fgExe = if ($d.display.foreground) { [string]$d.display.foreground.exe } else { '' }
            $seen += ($prof + '/' + $mode + '/' + $fgExe)
            if ($prof -eq 'games' -or $mode -eq 'handoff' -or $fgExe -eq 'smooth.exe') { $bad++ }
            if ($rawExe -eq 'smooth.exe' -and $i -lt 6) { [void][DsmSmoothFg]::SetForegroundWindow($smWin.MainWindowHandle) }
        }
        $uniq = @($seen | Select-Object -Unique)
        Assert 'smooth_does_not_flip_to_game_handoff' ($bad -eq 0 -and $null -ne $liveAfter) ("rawFg=" + $rawExe + " unique=" + ($uniq -join ',') + " bad=" + $bad) 'severe'
        $stable = ($null -ne $liveAfter -and [string]$liveAfter.display.active_profile -eq 'notepad' -and [string]$liveAfter.display.mode -eq 'normal')
        Assert 'smooth_keeps_real_profile_and_foreground' $stable ("profile=" + $(if ($liveAfter) { [string]$liveAfter.display.active_profile } else { '' }) + " fg=" + $(if ($liveAfter -and $liveAfter.display.foreground) { [string]$liveAfter.display.foreground.exe } else { '' }) + " rawFg=" + $rawExe) 'severe'
        # If Smooth really reached the foreground, the probe exercised the
        # sanitizer path; if Windows kept Notepad in front, the following check
        # still proves Smooth's presence did not flip the profile.
        if ($rawExe -eq 'smooth.exe') {
            Assert 'smooth_foreground_probe_exercised' $true 'raw foreground = smooth.exe' 'moderate'
        } else {
            Assert 'smooth_foreground_probe_best_effort' $true ("raw foreground stayed " + $rawExe + "; shell running without profile flip") 'low'
        }
    }
} catch {
    Assert 'smooth_shell_exception' $false ($_.Exception.Message) 'moderate'
} finally {
    # 3) Quit Smooth cleanly, restore the taskbar and close Notepad.
    if ($smoothStarted) {
        try { & $smoothExe --quit | Out-Null } catch {}
        Start-Sleep -Milliseconds 1200
        Get-Process -Name 'smooth' -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
        try { & $smoothExe --restore | Out-Null } catch {}
        Start-Sleep -Milliseconds 500
    }
    Get-Process -Name 'notepad' -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    $smoothLeft = @(Get-Process -Name 'smooth' -ErrorAction SilentlyContinue).Count
    Assert 'smooth_cleanup_no_processes' ($smoothLeft -eq 0) ("left=" + $smoothLeft) 'moderate'
    # Let the watcher settle back to a real target before later stages.
    Start-Sleep -Milliseconds 700
}
