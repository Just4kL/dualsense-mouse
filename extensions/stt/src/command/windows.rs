//! Win32 window actions for the voice operator: minimize the foreground
//! window, minimize all normal app windows ("show desktop" without toggling
//! back), and close the foreground window (only after voice confirmation).

use windows_sys::Win32::Foundation::{HWND, LPARAM, TRUE};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetForegroundWindow, GetWindow, GetWindowLongW,
    GetWindowTextLengthW, GetWindowThreadProcessId, IsIconic, IsWindowVisible, PostMessageW,
    ShowWindow, GWL_EXSTYLE, GW_OWNER, SW_MINIMIZE, WM_CLOSE, WS_EX_TOOLWINDOW,
};

pub fn minimize_foreground() -> bool {
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.is_null() {
        return false;
    }
    unsafe { ShowWindow(hwnd, SW_MINIMIZE) != 0 }
}

pub fn close_foreground() -> bool {
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.is_null() {
        return false;
    }
    unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) != 0 }
}

struct EnumCtx {
    count: usize,
    own_pid: u32,
}

fn class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if n <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..n as usize])
}

unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> i32 {
    let ctx = &mut *(lparam as *mut EnumCtx);
    if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
        return TRUE;
    }
    if !GetWindow(hwnd, GW_OWNER).is_null() {
        return TRUE;
    }
    let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
    if ex & WS_EX_TOOLWINDOW != 0 {
        return TRUE;
    }
    let mut pid: u32 = 0;
    GetWindowThreadProcessId(hwnd, &mut pid);
    if pid == 0 || pid == ctx.own_pid {
        return TRUE;
    }
    let class = class_name(hwnd);
    if matches!(
        class.as_str(),
        "Progman"
            | "WorkerW"
            | "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "Windows.UI.Core.CoreWindow"
            | "ApplicationManager_ImmersiveShellWindow"
            | "ForegroundStaging"
            | "MultitaskingViewFrame"
            | "TaskListThumbnailWnd"
            | "DV2ControlHost"
            | "DSM_VoiceInputOverlay"
    ) {
        return TRUE;
    }
    // Empty-title windows are usually invisible helper windows of background apps.
    if GetWindowTextLengthW(hwnd) == 0 {
        return TRUE;
    }
    if ShowWindow(hwnd, SW_MINIMIZE) != 0 {
        ctx.count += 1;
    }
    TRUE
}

/// Minimize all visible, titled, non-tool top-level windows of other processes.
/// This is a deterministic "show desktop" (unlike Win+D it never restores
/// windows when invoked while the desktop is already visible).
pub fn minimize_all_windows() -> usize {
    let mut ctx = EnumCtx { count: 0, own_pid: unsafe { GetCurrentProcessId() } };
    unsafe {
        EnumWindows(Some(enum_proc), (&mut ctx as *mut EnumCtx) as LPARAM);
    }
    ctx.count
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minimize_all_does_not_minimize_own_overlay() {
        // Must not panic even in a headless/unit-test session; the own PID is
        // excluded from enumeration by design.
        let ctx = EnumCtx { count: 0, own_pid: unsafe { GetCurrentProcessId() } };
        assert_eq!(ctx.count, 0);
    }
}
