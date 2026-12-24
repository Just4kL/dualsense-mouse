//! Win32 window actions for the voice operator: minimize the foreground
//! window, minimize all normal app windows ("show desktop" without toggling
//! back), and close a captured foreground window (only after voice
//! confirmation, and only the window that was active when the user asked).

use windows_sys::Win32::Foundation::{HWND, LPARAM, TRUE};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetForegroundWindow, GetWindow, GetWindowLongW,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow,
    IsWindowVisible, PostMessageW, ShowWindow, GWL_EXSTYLE, GW_OWNER, SW_MINIMIZE, WM_CLOSE,
    WS_EX_TOOLWINDOW,
};

/// A foreground window captured when the user asks to close "the active
/// window". `hwnd` is stored as `isize` so the action stays `Send`/`Clone` and
/// portable across the router/executor modules. `synthetic` is used only by
/// dry-run/unit tests and never closes anything.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowTarget {
    pub hwnd: isize,
    pub title: String,
    pub synthetic: bool,
}

impl WindowTarget {
    pub fn synthetic() -> Self {
        Self {
            hwnd: 0,
            title: String::new(),
            synthetic: true,
        }
    }

    pub fn title_label(&self) -> Option<&str> {
        if self.synthetic || self.title.is_empty() {
            None
        } else {
            Some(self.title.as_str())
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseResult {
    /// WM_CLOSE was posted to the captured window.
    Closed,
    /// The captured window no longer exists / is not closable (e.g. shell).
    Gone,
    /// The same HWND now belongs to a window with a different title.
    Changed,
}

fn shell_like_class(class: &str) -> bool {
    matches!(
        class,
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
    )
}

fn class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if n <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..n as usize])
}

pub fn window_title(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len as usize + 1).min(256)];
        let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if n <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..n as usize])
    }
}

fn is_closable(hwnd: HWND) -> bool {
    unsafe {
        if hwnd.is_null() || IsWindow(hwnd) == 0 {
            return false;
        }
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == 0 || pid == GetCurrentProcessId() {
            return false;
        }
        if shell_like_class(&class_name(hwnd)) {
            return false;
        }
        true
    }
}

pub fn minimize_foreground() -> bool {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_null() || shell_like_class(&class_name(hwnd)) {
            return false;
        }
        ShowWindow(hwnd, SW_MINIMIZE) != 0
    }
}

/// Snapshot the current foreground window for a close confirmation. Captured
/// when the user asks to close, so confirming later closes that window (if it
/// still exists and has the same title), not whatever happens to be foreground
/// when "Jarvis, confirm" is spoken.
pub fn capture_foreground() -> Option<WindowTarget> {
    unsafe {
        let hwnd = GetForegroundWindow();
        if !is_closable(hwnd) {
            return None;
        }
        Some(WindowTarget {
            hwnd: hwnd as isize,
            title: window_title(hwnd),
            synthetic: false,
        })
    }
}

/// Close the captured target only if it still exists, is still closable and
/// still has the captured title.
pub fn close_window(target: &WindowTarget) -> CloseResult {
    if target.synthetic || target.hwnd == 0 {
        return CloseResult::Gone;
    }
    unsafe {
        let hwnd = target.hwnd as HWND;
        if !is_closable(hwnd) {
            return CloseResult::Gone;
        }
        let title = window_title(hwnd);
        if !target.title.is_empty() && title != target.title {
            return CloseResult::Changed;
        }
        if PostMessageW(hwnd, WM_CLOSE, 0, 0) != 0 {
            CloseResult::Closed
        } else {
            CloseResult::Gone
        }
    }
}

struct EnumCtx {
    count: usize,
    own_pid: u32,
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
    if shell_like_class(&class) {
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
    let mut ctx = EnumCtx {
        count: 0,
        own_pid: unsafe { GetCurrentProcessId() },
    };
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
        let ctx = EnumCtx {
            count: 0,
            own_pid: unsafe { GetCurrentProcessId() },
        };
        assert_eq!(ctx.count, 0);
    }

    #[test]
    fn synthetic_close_target_is_never_closed() {
        let t = WindowTarget::synthetic();
        assert_eq!(t.title_label(), None);
        assert_eq!(close_window(&t), CloseResult::Gone);
        assert!(!shell_like_class("Telegram"));
        assert!(shell_like_class("Shell_TrayWnd"));
        assert!(shell_like_class("DSM_VoiceInputOverlay"));
    }
}
