//! Small top-center status overlay for voice input.
//!
//! Click-through, never activated and never in Alt-Tab (`WS_EX_NOACTIVATE |
//! WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT | WS_EX_LAYERED | WS_EX_TOPMOST`).
//! Shown only while recording / recognizing / for a short result or error
//! notice; hidden the rest of the time.

use std::sync::{Mutex, OnceLock};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect,
    InvalidateRect, SelectObject, SetBkMode, SetTextColor, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY,
    DEFAULT_CHARSET, DEFAULT_PITCH, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE,
    DT_VCENTER, FF_DONTCARE, FW_NORMAL, FW_SEMIBOLD, HFONT, HGDIOBJ, PAINTSTRUCT, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetClientRect, GetSystemMetrics,
    LoadCursorW, PeekMessageW, RegisterClassExW, SetLayeredWindowAttributes, SetWindowPos,
    ShowWindow, TranslateMessage, CS_HREDRAW, CS_VREDRAW, HWND_TOPMOST, IDC_ARROW, LWA_ALPHA,
    MA_NOACTIVATE, MSG, PM_REMOVE, SM_CXSCREEN, SWP_NOACTIVATE, SW_HIDE, SW_SHOWNOACTIVATE,
    WNDCLASSEXW, WM_ERASEBKGND, WM_MOUSEACTIVATE, WM_NCHITTEST, WM_PAINT, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

pub const OVERLAY_CLASS: &str = "DSM_VoiceInputOverlay";
const W: i32 = 640;
const H: i32 = 92;
const HTTRANSPARENT: LRESULT = -1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Hidden,
    Rec,
    Busy,
    Done,
    Err,
    Hint,
    Alarm,
}

#[derive(Clone)]
struct ViewState {
    kind: Kind,
    title: String,
    subtitle: String,
    level: f32,
}

impl Default for ViewState {
    fn default() -> Self {
        Self {
            kind: Kind::Hidden,
            title: String::new(),
            subtitle: String::new(),
            level: 0.0,
        }
    }
}

fn view() -> &'static Mutex<ViewState> {
    static VIEW: OnceLock<Mutex<ViewState>> = OnceLock::new();
    VIEW.get_or_init(|| Mutex::new(ViewState::default()))
}

unsafe fn make_font(px: i32, weight: u32) -> HFONT {
    let face: Vec<u16> = "Segoe UI".encode_utf16().chain(std::iter::once(0)).collect();
    CreateFontW(
        -px,
        0,
        0,
        0,
        weight as i32,
        0,
        0,
        0,
        DEFAULT_CHARSET as u32,
        CLIP_DEFAULT_PRECIS as u32,
        CLIP_DEFAULT_PRECIS as u32,
        CLEARTYPE_QUALITY as u32,
        (DEFAULT_PITCH | FF_DONTCARE) as u32,
        face.as_ptr(),
    )
}

pub struct Overlay {
    hwnd: HWND,
    visible: bool,
}

impl Overlay {
    pub fn new() -> Option<Self> {
        unsafe {
            let class: Vec<u16> = OVERLAY_CLASS.encode_utf16().chain(std::iter::once(0)).collect();
            let hinst = GetModuleHandleW(std::ptr::null());
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(wndproc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                hIcon: std::ptr::null_mut(),
                hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
                hbrBackground: std::ptr::null_mut(),
                lpszMenuName: std::ptr::null(),
                lpszClassName: class.as_ptr(),
                hIconSm: std::ptr::null_mut(),
            };
            RegisterClassExW(&wc);
            // Language-neutral window title (the visible overlay text is
            // localized by the caller); 0.2.3 EN-friendliness.
            let title: Vec<u16> = "Just4Sense Voice".encode_utf16().chain(std::iter::once(0)).collect();
            let x = ((GetSystemMetrics(SM_CXSCREEN) - W) / 2).max(0);
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
                class.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                x,
                44,
                W,
                H,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                hinst,
                std::ptr::null(),
            );
            if hwnd.is_null() {
                return None;
            }
            SetLayeredWindowAttributes(hwnd, 0, 236, LWA_ALPHA);
            Some(Self { hwnd, visible: false })
        }
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    pub fn show(&mut self, kind: Kind, title: &str, subtitle: &str, level: f32) {
        let changed = if let Ok(mut v) = view().lock() {
            let lvl = level.clamp(0.0, 1.0);
            let c = v.kind != kind
                || v.title != title
                || v.subtitle != subtitle
                || (v.level - lvl).abs() >= 0.02;
            v.kind = kind;
            v.title = title.to_string();
            v.subtitle = subtitle.to_string();
            v.level = lvl;
            c
        } else {
            return;
        };
        if !changed && self.visible {
            return;
        }
        unsafe {
            let x = ((GetSystemMetrics(SM_CXSCREEN) - W) / 2).max(0);
            SetWindowPos(self.hwnd, HWND_TOPMOST, x, 44, W, H, SWP_NOACTIVATE);
            if !self.visible {
                ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                self.visible = true;
            }
            InvalidateRect(self.hwnd, std::ptr::null(), 0);
        }
    }

    /// Update only the microphone level while recording (no extra repaints
    /// when the rounded integer percentage did not change).
    pub fn set_level(&mut self, level: f32, title: &str, subtitle: &str) {
        let changed = if let Ok(mut v) = view().lock() {
            let lvl = level.clamp(0.0, 1.0);
            let c = (lvl - v.level).abs() >= 0.02 || v.title != title || v.subtitle != subtitle;
            v.level = lvl;
            v.title = title.to_string();
            v.subtitle = subtitle.to_string();
            c
        } else {
            false
        };
        if changed && self.visible {
            unsafe {
                InvalidateRect(self.hwnd, std::ptr::null(), 0);
            }
        }
    }

    pub fn hide(&mut self) {
        if let Ok(mut v) = view().lock() {
            v.kind = Kind::Hidden;
            v.title.clear();
            v.subtitle.clear();
            v.level = 0.0;
        }
        if self.visible {
            unsafe {
                ShowWindow(self.hwnd, SW_HIDE);
            }
            self.visible = false;
        }
    }

    pub fn pump(&mut self) {
        unsafe {
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        self.hide();
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => 1,
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        WM_NCHITTEST => HTTRANSPARENT,
        WM_PAINT => {
            paint(hwnd);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn paint(hwnd: HWND) {
    let v = match view().lock() {
        Ok(g) => g.clone(),
        Err(_) => return,
    };
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let dc = BeginPaint(hwnd, &mut ps);
    if dc.is_null() {
        return;
    }
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut rc);
    if v.kind == Kind::Hidden || dc.is_null() {
        EndPaint(hwnd, &ps);
        return;
    }
    let bg = CreateSolidBrush(0x001C1412);
    FillRect(dc, &rc, bg);
    DeleteObject(bg as HGDIOBJ);
    let accent: u32 = match v.kind {
        Kind::Rec => 0x0050E060,   // green (BGR)
        Kind::Busy => 0x003CC8F5,  // amber
        Kind::Err => 0x005050F0,   // red
        Kind::Alarm => 0x003CC8F5, // amber for due timers/alarms
        _ => 0x00F0A060,           // blue accent
    };
    let bar = CreateSolidBrush(accent);
    let bar_rc = RECT { left: 0, top: 0, right: 5, bottom: rc.bottom };
    FillRect(dc, &bar_rc, bar);
    DeleteObject(bar as HGDIOBJ);

    let title_font = make_font(17, FW_SEMIBOLD);
    let sub_font = make_font(12, FW_NORMAL);
    SetBkMode(dc, TRANSPARENT as i32);
    SetTextColor(dc, 0x00F6F0EA);
    let old_f = SelectObject(dc, title_font as HGDIOBJ);
    let title16: Vec<u16> = v.title.encode_utf16().collect();
    let mut trc = RECT { left: 20, top: 10, right: rc.right - 16, bottom: 38 };
    DrawTextW(
        dc,
        title16.as_ptr(),
        title16.len() as i32,
        &mut trc,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    SelectObject(dc, sub_font as HGDIOBJ);
    SetTextColor(dc, 0x00B8AA9E);
    let sub16: Vec<u16> = v.subtitle.encode_utf16().collect();
    let mut src = RECT { left: 20, top: 39, right: rc.right - 16, bottom: 63 };
    DrawTextW(
        dc,
        sub16.as_ptr(),
        sub16.len() as i32,
        &mut src,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    SelectObject(dc, old_f);
    DeleteObject(title_font as HGDIOBJ);
    DeleteObject(sub_font as HGDIOBJ);
    if v.kind == Kind::Rec {
        let track = CreateSolidBrush(0x00322822);
        let lvl = CreateSolidBrush(if v.level > 0.85 { 0x003CC8F5 } else { 0x0050E060 });
        let track_rc = RECT { left: 20, top: 72, right: rc.right - 20, bottom: 81 };
        FillRect(dc, &track_rc, track);
        let fill_w = ((rc.right - 40) as f32 * v.level) as i32;
        if fill_w > 2 {
            let fill_rc = RECT { left: 20, top: 72, right: 20 + fill_w, bottom: 81 };
            FillRect(dc, &fill_rc, lvl);
        }
        DeleteObject(track as HGDIOBJ);
        DeleteObject(lvl as HGDIOBJ);
    }
    EndPaint(hwnd, &ps);
}
