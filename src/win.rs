//! Thin wrappers around a handful of Win32 calls used across the app.

use std::ffi::{c_void, OsStr};
use std::os::windows::ffi::OsStrExt;
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, HWND, POINT, SYSTEMTIME,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ,
};
use windows_sys::Win32::System::StationsAndDesktops::{
    CloseDesktop, GetUserObjectInformationW, GetThreadDesktop, OpenInputDesktop, DESKTOP_READOBJECTS,
    HDESK, UOI_NAME,
};
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::System::Threading::{
    CreateMutexW, GetCurrentThreadId, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    FindWindowW, GetCursorPos, GetForegroundWindow, GetSystemMetrics, GetWindowThreadProcessId,
    PostMessageW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    SW_SHOWNORMAL,
};

/// Tray window class; also used to find the running instance on a second launch.
pub const TRAY_WINDOW_CLASS: &str = "DualSenseMouseTray";
/// Custom tray message: open the web UI in the existing instance.
pub const WM_TRAY_OPEN_UI: u32 = 0x8002;

pub fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

/// Per-monitor v2 DPI awareness so cursor coordinates are physical pixels on
/// every monitor, including mixed-DPI multi-monitor setups.
pub fn enable_dpi_awareness() {
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

/// Virtual desktop bounds in physical pixels: `(x, y, width, height)`.
/// Covers all monitors; primary monitor alone may have negative or zero origin.
pub fn virtual_screen() -> (i32, i32, i32, i32) {
    unsafe {
        let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let w = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1);
        let h = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1);
        (x, y, w, h)
    }
}

/// Current cursor position in virtual-desktop pixel coordinates.
pub fn cursor_pos() -> Option<(i32, i32)> {
    let mut p = POINT { x: 0, y: 0 };
    let ok = unsafe { GetCursorPos(&mut p) };
    if ok != 0 {
        Some((p.x, p.y))
    } else {
        None
    }
}

/// Local wall-clock time as `HH:MM:SS`.
pub fn now_hms() -> String {
    let mut st: SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe {
        GetLocalTime(&mut st);
    }
    format!("{:02}:{:02}:{:02}", st.wHour, st.wMinute, st.wSecond)
}

/// Launch a URL / protocol / executable through the Windows shell.
/// Returns `true` when the shell reports success (HINSTANCE > 32).
pub fn shell_open(target: &str) -> bool {
    let verb = to_wide("open");
    let file = to_wide(target);
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    (result as isize) > 32
}

/// Input-desktop classification: the desktop currently receiving physical
/// input. UAC prompts and the lock screen switch it to the isolated Winlogon
/// desktop, where a normal user-mode process cannot deliver SendInput.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputDesktop {
    Active,
    Secure,
    Unknown(u32),
}

fn desktop_name(handle: HDESK) -> Option<String> {
    if handle.is_null() {
        return None;
    }
    let mut buf = [0u16; 128];
    let mut needed: u32 = 0;
    let ok = unsafe {
        GetUserObjectInformationW(
            handle,
            UOI_NAME,
            buf.as_mut_ptr() as *mut c_void,
            (buf.len() * std::mem::size_of::<u16>()) as u32,
            &mut needed,
        )
    };
    if ok == 0 {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..len]))
}

/// Pure classification of the active input desktop against our own desktop
/// name (usually "Default"). `input = None` carries the OpenInputDesktop error.
pub fn classify_desktop(input: Option<&str>, err: u32, own: Option<&str>) -> InputDesktop {
    let same = |a: &str, b: &str| a.eq_ignore_ascii_case(b);
    match input {
        Some(name) => match own {
            Some(o) => {
                if same(name, o) {
                    InputDesktop::Active
                } else {
                    InputDesktop::Secure
                }
            }
            None => {
                if same(name, "Default") {
                    InputDesktop::Active
                } else {
                    InputDesktop::Secure
                }
            }
        },
        None => {
            // Non-elevated processes get ERROR_ACCESS_DENIED when Winlogon owns
            // the input desktop (UAC consent, lock screen, secure UAC prompt).
            if own.map(|o| same(o, "Winlogon")).unwrap_or(false) {
                InputDesktop::Active
            } else if err == 5 {
                InputDesktop::Secure
            } else {
                InputDesktop::Unknown(err)
            }
        }
    }
}

/// Cheap (two user32 calls) status of the current input desktop.
pub fn input_desktop_status() -> InputDesktop {
    unsafe {
        let own_handle = GetThreadDesktop(GetCurrentThreadId());
        let own = desktop_name(own_handle); // never close the thread desktop handle
        let h = OpenInputDesktop(0, 0, DESKTOP_READOBJECTS);
        if h.is_null() {
            return classify_desktop(None, GetLastError(), own.as_deref());
        }
        let name = desktop_name(h);
        let err = if name.is_none() { GetLastError() } else { 0 };
        CloseDesktop(h);
        classify_desktop(name.as_deref(), err, own.as_deref())
    }
}

/// Whether the process token is elevated (UAC High integrity). `None` when the
/// token cannot be queried (protected process, access denied).
pub fn process_is_elevated(pid: u32) -> Option<bool> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let mut token: HANDLE = std::ptr::null_mut();
        let opened = OpenProcessToken(h, TOKEN_QUERY, &mut token);
        CloseHandle(h);
        if opened == 0 || token.is_null() {
            return None;
        }
        let mut elev: TOKEN_ELEVATION = std::mem::zeroed();
        let mut len: u32 = 0;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            &mut elev as *mut TOKEN_ELEVATION as *mut c_void,
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        );
        CloseHandle(token);
        if ok == 0 {
            return None;
        }
        Some(elev.TokenIsElevated != 0)
    }
}

/// PID that owns the foreground window, if any.
pub fn foreground_pid() -> Option<u32> {
    unsafe {
        let hwnd: HWND = GetForegroundWindow();
        if hwnd.is_null() {
            return None;
        }
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == 0 {
            None
        } else {
            Some(pid)
        }
    }
}

/// True when `hwnd` (raw HWND as isize, 0 = unknown) is the foreground window.
#[allow(dead_code)]
pub fn is_foreground_window(hwnd: isize) -> bool {
    if hwnd == 0 {
        return false;
    }
    unsafe { GetForegroundWindow() == hwnd as HWND }
}

/// Pure UIPI decision: a non-elevated process cannot inject into an elevated
/// foreground window. An elevated service can reach same-level windows, and a
/// protected/unknown target is left to the SendInput error fallback.
pub fn elevated_blocks(self_elevated: bool, foreground_elevated: Option<bool>) -> bool {
    !self_elevated && foreground_elevated == Some(true)
}

/// Keeps the single-instance mutex alive for the lifetime of the process.
pub struct InstanceGuard {
    _handle: HANDLE,
}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        if !self._handle.is_null() {
            unsafe {
                CloseHandle(self._handle);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Autostart (per-user HKCU\...\Run). The MSI installer writes the initial
// value; the web UI can toggle it later. `--tray` starts hidden in the tray.
// ---------------------------------------------------------------------------

pub const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
pub const RUN_VALUE: &str = "DualSenseMouse";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AutostartInfo {
    pub enabled: bool,
    pub tray: bool,
    pub command: String,
}

/// Command line stored in the Run key for the given executable path.
pub fn autostart_command(exe: &str, tray: bool) -> String {
    if tray {
        format!("\"{exe}\" --tray")
    } else {
        format!("\"{exe}\"")
    }
}

/// Parse a Run value into `(exe path, tray flag)`.
pub fn parse_autostart_command(cmd: &str) -> (String, bool) {
    let trimmed = cmd.trim();
    let (path, rest) = if let Some(stripped) = trimmed.strip_prefix('"') {
        match stripped.find('"') {
            Some(i) => (stripped[..i].to_string(), &stripped[i + 1..]),
            None => (stripped.to_string(), ""),
        }
    } else if let Some(i) = trimmed.find(" --") {
        (trimmed[..i].to_string(), &trimmed[i..])
    } else {
        (trimmed.to_string(), "")
    };
    let tray = rest
        .split_whitespace()
        .any(|a| a.eq_ignore_ascii_case("--tray") || a.eq_ignore_ascii_case("--minimized"));
    (path, tray)
}

/// Current value of the per-user Run entry (never modifies the registry).
pub fn autostart_query() -> AutostartInfo {
    let subkey = to_wide(RUN_KEY);
    let value = to_wide(RUN_VALUE);
    unsafe {
        let mut key: HKEY = std::ptr::null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_QUERY_VALUE, &mut key) != 0
            || key.is_null()
        {
            return AutostartInfo::default();
        }
        let mut ty: u32 = 0;
        let mut len: u32 = 0;
        let mut info = AutostartInfo::default();
        let rc = RegQueryValueExW(
            key,
            value.as_ptr(),
            std::ptr::null(),
            &mut ty,
            std::ptr::null_mut(),
            &mut len,
        );
        if rc == 0 && ty == REG_SZ && len >= 2 && len <= 32_768 {
            let mut buf = vec![0u8; len as usize];
            let rc2 = RegQueryValueExW(
                key,
                value.as_ptr(),
                std::ptr::null(),
                &mut ty,
                buf.as_mut_ptr(),
                &mut len,
            );
            if rc2 == 0 {
                let units: Vec<u16> = buf[..len as usize]
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .collect();
                let end = units.iter().position(|&c| c == 0).unwrap_or(units.len());
                let cmd = String::from_utf16_lossy(&units[..end]);
                let (_, tray) = parse_autostart_command(&cmd);
                info = AutostartInfo {
                    enabled: !cmd.trim().is_empty(),
                    tray,
                    command: cmd,
                };
            }
        }
        RegCloseKey(key);
        info
    }
}

/// Enable/disable autostart for the current executable path.
/// Read a REG_SZ value from `HKCU\<subkey>` (None when missing or unreadable).
/// Read-only; used for Steam's install path (`Software\Valve\Steam\SteamPath`).
pub fn reg_query_hkcu_sz(subkey: &str, value: &str) -> Option<String> {
    let subkey_w = to_wide(subkey);
    let value_w = to_wide(value);
    unsafe {
        let mut key: HKEY = std::ptr::null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey_w.as_ptr(), 0, KEY_QUERY_VALUE, &mut key) != 0
            || key.is_null()
        {
            return None;
        }
        let mut ty: u32 = 0;
        let mut len: u32 = 0;
        let mut out = None;
        let rc = RegQueryValueExW(
            key,
            value_w.as_ptr(),
            std::ptr::null(),
            &mut ty,
            std::ptr::null_mut(),
            &mut len,
        );
        if rc == 0 && ty == REG_SZ && len >= 2 && len <= 32_768 {
            let mut buf = vec![0u8; len as usize];
            let rc2 = RegQueryValueExW(
                key,
                value_w.as_ptr(),
                std::ptr::null(),
                &mut ty,
                buf.as_mut_ptr(),
                &mut len,
            );
            if rc2 == 0 {
                let units: Vec<u16> = buf[..len as usize]
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .collect();
                let end = units.iter().position(|&c| c == 0).unwrap_or(units.len());
                out = Some(String::from_utf16_lossy(&units[..end]));
            }
        }
        RegCloseKey(key);
        out.filter(|s| !s.trim().is_empty())
    }
}

pub fn autostart_set(enabled: bool, tray: bool) -> Result<AutostartInfo, String> {
    let exe = std::env::current_exe()
        .map_err(|e| format!("Не удалось определить путь программы: {e}"))?;
    let exe_str = exe.to_string_lossy().to_string();
    let subkey = to_wide(RUN_KEY);
    let value = to_wide(RUN_VALUE);
    unsafe {
        let mut key: HKEY = std::ptr::null_mut();
        let rc = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            std::ptr::null(),
            0,
            KEY_SET_VALUE,
            std::ptr::null(),
            &mut key,
            std::ptr::null_mut(),
        );
        if rc != 0 || key.is_null() {
            return Err(format!("Не удалось открыть раздел автозагрузки (код {rc})"));
        }
        let rc = if enabled {
            let cmd = to_wide(&autostart_command(&exe_str, tray));
            RegSetValueExW(
                key,
                value.as_ptr(),
                0,
                REG_SZ,
                cmd.as_ptr() as *const u8,
                (cmd.len() * 2) as u32,
            )
        } else {
            let rc = RegDeleteValueW(key, value.as_ptr());
            if rc == 2 {
                0 // ERROR_FILE_NOT_FOUND: already absent
            } else {
                rc
            }
        };
        RegCloseKey(key);
        if rc != 0 {
            return Err(format!("Не удалось изменить автозагрузку (код {rc})"));
        }
    }
    Ok(autostart_query())
}

/// Create the single-instance mutex. If another instance already runs, bring
/// its window to the foreground and return `None`.
pub fn acquire_single_instance() -> Option<InstanceGuard> {
    let name = to_wide("Local\\DualSenseMouse.SingleInstance");
    let handle = unsafe { CreateMutexW(std::ptr::null(), 1, name.as_ptr()) };
    if handle.is_null() {
        // Could not create the mutex at all: don't block startup.
        return Some(InstanceGuard { _handle: handle });
    }
    let already_exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    if already_exists {
        // Another instance owns the mutex: close our duplicate handle, then
        // ask the running tray instance to open the web UI instead.
        unsafe {
            CloseHandle(handle);
        }
        // The app has no main window; retry briefly while the first instance
        // is still starting up.
        let class = to_wide(TRAY_WINDOW_CLASS);
        for _ in 0..20 {
            let hwnd = unsafe { FindWindowW(class.as_ptr(), std::ptr::null()) };
            if !hwnd.is_null() {
                unsafe {
                    PostMessageW(hwnd, WM_TRAY_OPEN_UI, 0, 0);
                }
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        None
    } else {
        Some(InstanceGuard { _handle: handle })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn virtual_screen_is_sane() {
        let (x, y, w, h) = virtual_screen();
        assert!(w >= 640 && h >= 480, "screen {x},{y} {w}x{h}");
    }

    #[test]
    fn clock_string_is_well_formed() {
        let t = now_hms();
        assert_eq!(t.len(), 8, "{t}");
        let parts: Vec<&str> = t.split(':').collect();
        assert_eq!(parts.len(), 3);
        assert!(parts.iter().all(|p| p.len() == 2 && p.chars().all(|c| c.is_ascii_digit())));
    }

    #[test]
    fn desktop_classification_handles_secure_desktop_and_errors() {
        use InputDesktop::*;
        assert_eq!(classify_desktop(Some("Default"), 0, Some("Default")), Active);
        assert_eq!(classify_desktop(Some("default"), 0, Some("Default")), Active);
        assert_eq!(classify_desktop(Some("Winlogon"), 0, Some("Default")), Secure);
        assert_eq!(classify_desktop(Some("Default"), 0, Some("Winlogon")), Secure);
        assert_eq!(classify_desktop(None, 5, Some("Default")), Secure);
        assert_eq!(classify_desktop(None, 5, Some("Winlogon")), Active);
        assert_eq!(classify_desktop(None, 87, Some("Default")), Unknown(87));
        assert_eq!(classify_desktop(Some("Default"), 0, None), Active);
        assert_eq!(classify_desktop(Some("Screensaver"), 0, None), Secure);
    }

    #[test]
    fn autostart_command_roundtrip_and_tray_flag() {
        assert_eq!(
            autostart_command("C:\\Apps\\DualSenseMouse.exe", true),
            "\"C:\\Apps\\DualSenseMouse.exe\" --tray"
        );
        assert_eq!(
            autostart_command("C:\\Apps\\DualSenseMouse.exe", false),
            "\"C:\\Apps\\DualSenseMouse.exe\""
        );
        let (p, tray) = parse_autostart_command("\"C:\\Program Files\\DualSenseMouse\\DualSenseMouse.exe\" --tray");
        assert_eq!(p, "C:\\Program Files\\DualSenseMouse\\DualSenseMouse.exe");
        assert!(tray);
        let (p, tray) = parse_autostart_command("\"C:\\Apps\\DualSenseMouse.exe\"");
        assert_eq!(p, "C:\\Apps\\DualSenseMouse.exe");
        assert!(!tray);
        let (p, tray) = parse_autostart_command("C:\\Apps\\DualSenseMouse.exe --no-browser --tray");
        assert_eq!(p, "C:\\Apps\\DualSenseMouse.exe");
        assert!(tray);
    }

    #[test]
    fn elevated_foreground_blocks_only_non_elevated_service() {
        assert!(elevated_blocks(false, Some(true)));
        assert!(!elevated_blocks(false, Some(false)));
        assert!(!elevated_blocks(false, None));
        assert!(!elevated_blocks(true, Some(true)));
    }
}
