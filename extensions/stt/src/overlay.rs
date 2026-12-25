//! Small top-center status overlay for voice input.
//!
//! Click-through, never activated and never in Alt-Tab (`WS_EX_NOACTIVATE |
//! WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT | WS_EX_LAYERED | WS_EX_TOPMOST`).
//! Shown only while recording / recognizing / for a short result or error
//! notice; hidden the rest of the time.
//!
//! STT 0.2.4 recording view: a live level meter with a rolling oscillogram
//! (waveform bars around the centre line), a peak-hold line, the current RMS
//! level in dBFS / peak in dBFS and a silence warning. Result notices stay
//! visible longer and wrap to two lines so the user can see whether the
//! recording and the action succeeded.

use std::sync::{Mutex, OnceLock};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect,
    InvalidateRect, SelectObject, SetBkMode, SetTextColor, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY,
    DEFAULT_CHARSET, DEFAULT_PITCH, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT,
    DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK, FF_DONTCARE, FW_NORMAL, FW_SEMIBOLD, HFONT, HGDIOBJ,
    PAINTSTRUCT, TRANSPARENT,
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
const W: i32 = 700;
const H_REC: i32 = 168;
const H_NOTICE: i32 = 132;
const HTTRANSPARENT: LRESULT = -1;
/// Rolling waveform window: one value every ~16 ms → ~2.4 s of history.
const HIST_MAX: usize = 150;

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
    /// Localized meter line shown at the top-right while recording, e.g.
    /// "RMS -18 дБ · пик -6 дБ" or a silence warning.
    meter: String,
    level: f32,
    peak: f32,
    history: Vec<f32>,
    hist_tick: u32,
}

impl Default for ViewState {
    fn default() -> Self {
        Self {
            kind: Kind::Hidden,
            title: String::new(),
            subtitle: String::new(),
            meter: String::new(),
            level: 0.0,
            peak: 0.0,
            history: Vec::new(),
            hist_tick: 0,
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
                H_NOTICE,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                hinst,
                std::ptr::null(),
            );
            if hwnd.is_null() {
                return None;
            }
            SetLayeredWindowAttributes(hwnd, 0, 240, LWA_ALPHA);
            Some(Self { hwnd, visible: false })
        }
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    pub fn show(&mut self, kind: Kind, title: &str, subtitle: &str, level: f32) {
        let changed = if let Ok(mut v) = view().lock() {
            let lvl = level.clamp(0.0, 1.0);
            let entering_rec = kind == Kind::Rec && v.kind != Kind::Rec;
            let c = v.kind != kind
                || v.title != title
                || v.subtitle != subtitle
                || (v.level - lvl).abs() >= 0.02;
            v.kind = kind;
            v.title = title.to_string();
            v.subtitle = subtitle.to_string();
            v.level = lvl;
            if entering_rec {
                v.meter.clear();
                v.peak = 0.0;
                v.history.clear();
                v.hist_tick = 0;
            }
            if kind != Kind::Rec {
                v.peak = 0.0;
                v.history.clear();
            }
            c
        } else {
            return;
        };
        if !changed && self.visible {
            return;
        }
        let h = if kind == Kind::Rec { H_REC } else { H_NOTICE };
        unsafe {
            let x = ((GetSystemMetrics(SM_CXSCREEN) - W) / 2).max(0);
            SetWindowPos(self.hwnd, HWND_TOPMOST, x, 44, W, h, SWP_NOACTIVATE);
            if !self.visible {
                ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                self.visible = true;
            }
            InvalidateRect(self.hwnd, std::ptr::null(), 0);
        }
    }

    /// Update the live microphone view while recording: smoothed level 0..1,
    /// instantaneous RMS dBFS, running peak and a localized meter line.
    /// The history is sampled at ~60 Hz and the window repaints at that rate.
    pub fn set_level(
        &mut self,
        level: f32,
        dbfs: f32,
        peak: f32,
        meter: &str,
        title: &str,
        subtitle: &str,
    ) {
        let changed = if let Ok(mut v) = view().lock() {
            let lvl = level.clamp(0.0, 1.0);
            let pushed = if v.kind == Kind::Rec {
                v.hist_tick = v.hist_tick.wrapping_add(1);
                if v.hist_tick % 2 == 0 {
                    if v.history.len() >= HIST_MAX {
                        v.history.remove(0);
                    }
                    v.history.push(lvl);
                    true
                } else {
                    false
                }
            } else {
                false
            };
            let c = pushed
                || (lvl - v.level).abs() >= 0.02
                || v.title != title
                || v.subtitle != subtitle
                || v.meter != meter
                || (v.peak - peak).abs() >= 0.03;
            v.level = lvl;
            v.peak = peak.max(0.0);
            let _ = dbfs;
            v.meter = meter.to_string();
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
            v.meter.clear();
            v.level = 0.0;
            v.peak = 0.0;
            v.history.clear();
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

fn accent_color(kind: Kind) -> u32 {
    match kind {
        Kind::Rec | Kind::Done => 0x0050E060, // green (BGR)
        Kind::Busy | Kind::Alarm => 0x003CC8F5, // amber
        Kind::Err => 0x004848F0,              // red
        _ => 0x00F0A060,                      // blue accent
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
    let accent = accent_color(v.kind);
    let bar = CreateSolidBrush(accent);
    let bar_rc = RECT { left: 0, top: 0, right: 5, bottom: rc.bottom };
    FillRect(dc, &bar_rc, bar);
    DeleteObject(bar as HGDIOBJ);

    let title_font = make_font(18, FW_SEMIBOLD);
    let sub_font = make_font(12, FW_NORMAL);
    let small_font = make_font(11, FW_NORMAL);
    SetBkMode(dc, TRANSPARENT as i32);
    SetTextColor(dc, 0x00F6F0EA);
    let old_f = SelectObject(dc, title_font as HGDIOBJ);
    let title16: Vec<u16> = v.title.encode_utf16().collect();
    let meter_w = if v.kind == Kind::Rec { 300 } else { 0 };
    let mut trc = RECT { left: 20, top: 9, right: rc.right - 16 - meter_w, bottom: 39 };
    DrawTextW(
        dc,
        title16.as_ptr(),
        title16.len() as i32,
        &mut trc,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    if v.kind == Kind::Rec && !v.meter.is_empty() {
        SelectObject(dc, small_font as HGDIOBJ);
        SetTextColor(dc, 0x00C8D8E8);
        let m16: Vec<u16> = v.meter.encode_utf16().collect();
        let mut mrc = RECT { left: rc.right - 320, top: 12, right: rc.right - 16, bottom: 38 };
        DrawTextW(
            dc,
            m16.as_ptr(),
            m16.len() as i32,
            &mut mrc,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }
    SelectObject(dc, sub_font as HGDIOBJ);
    SetTextColor(dc, 0x00C6B8AC);
    let sub16: Vec<u16> = v.subtitle.encode_utf16().collect();
    let sub_bottom = if v.kind == Kind::Rec { 82 } else { rc.bottom - 10 };
    let mut src = RECT { left: 20, top: 41, right: rc.right - 16, bottom: sub_bottom };
    DrawTextW(
        dc,
        sub16.as_ptr(),
        sub16.len() as i32,
        &mut src,
        DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
    );
    SelectObject(dc, old_f);
    DeleteObject(title_font as HGDIOBJ);
    DeleteObject(sub_font as HGDIOBJ);
    DeleteObject(small_font as HGDIOBJ);
    if v.kind == Kind::Rec {
        paint_meter(dc, &rc, &v);
    }
    EndPaint(hwnd, &ps);
}

/// Oscillogram + scale for the recording state.
unsafe fn paint_meter(dc: windows_sys::Win32::Graphics::Gdi::HDC, rc: &RECT, v: &ViewState) {
    let panel = RECT { left: 20, top: 88, right: rc.right - 20, bottom: rc.bottom - 12 };
    let panel_bg = CreateSolidBrush(0x00261D19);
    FillRect(dc, &panel, panel_bg);
    DeleteObject(panel_bg as HGDIOBJ);
    let mid_y = (panel.top + panel.bottom) / 2;
    let half_h = ((panel.bottom - panel.top) / 2 - 4).max(4);
    // Centre line.
    let centre = CreateSolidBrush(0x003A2E27);
    let c_rc = RECT { left: panel.left + 4, top: mid_y, right: panel.right - 4, bottom: mid_y + 1 };
    FillRect(dc, &c_rc, centre);
    DeleteObject(centre as HGDIOBJ);
    // Quiet threshold guide at level 0.15 (below it the meter treats input as
    // background noise): two subtle lines mirrored around the centre.
    let thr_h = (half_h as f32 * 0.15) as i32;
    let guide = CreateSolidBrush(0x00382C25);
    for y in [mid_y - thr_h, mid_y + thr_h] {
        let g = RECT { left: panel.left + 4, top: y, right: panel.right - 4, bottom: y + 1 };
        FillRect(dc, &g, guide);
    }
    DeleteObject(guide as HGDIOBJ);

    let avail_w = (panel.right - panel.left - 8).max(8) as usize;
    let step = 4usize; // 3 px bar + 1 px gap
    let max_bars = (avail_w / step).min(HIST_MAX).max(1);
    let n = v.history.len().min(max_bars);
    let start_idx = v.history.len().saturating_sub(n);
    let mut peak_hist = 0.0f32;
    for (j, &lvl) in v.history[start_idx..].iter().enumerate() {
        let lvl = lvl.clamp(0.0, 1.0);
        peak_hist = peak_hist.max(lvl);
        let bx = panel.left + 4 + (max_bars - n + j) as i32 * step as i32;
        let h = ((lvl * half_h as f32).round() as i32).max(1);
        let color = if lvl < 0.02 {
            0x00322822
        } else if lvl > 0.95 {
            0x004848F0
        } else if lvl > 0.80 {
            0x003CC8F5
        } else {
            0x0050E060
        };
        let brush = CreateSolidBrush(color);
        let top = RECT { left: bx, top: mid_y - h, right: bx + 3, bottom: mid_y };
        let bottom = RECT { left: bx, top: mid_y + 1, right: bx + 3, bottom: mid_y + 1 + h };
        FillRect(dc, &top, brush);
        FillRect(dc, &bottom, brush);
        DeleteObject(brush as HGDIOBJ);
    }
    // Peak-hold line across the panel (amber if the signal approached clipping).
    let peak_lvl = v.peak.min(1.0);
    if peak_lvl > 0.05 {
        let ph = (peak_lvl * half_h as f32).round() as i32;
        let peak_color = if peak_lvl > 0.95 { 0x004848F0 } else if peak_lvl > 0.80 { 0x003CC8F5 } else { 0x0070C090 };
        let brush = CreateSolidBrush(peak_color);
        let y = mid_y - ph.max(1);
        let p_rc = RECT { left: panel.left + 2, top: y, right: panel.right - 2, bottom: y + 1 };
        FillRect(dc, &p_rc, brush);
        DeleteObject(brush as HGDIOBJ);
    }
    // Small in-panel caption: history exists but has been quiet for ~0.5 s.
    let tail_quiet = v.history.len() >= 24
        && v.history[v.history.len() - 24..].iter().all(|&x| x < 0.02)
        && v.peak < 0.02;
    if tail_quiet {
        // Painted only as a subtle dot strip is enough: the text hint lives in
        // the meter line (localized by the caller).
        let dot = CreateSolidBrush(0x003CC8F5);
        let d = RECT { left: panel.left + 8, top: panel.top + 6, right: panel.left + 14, bottom: panel.top + 12 };
        FillRect(dc, &d, dot);
        DeleteObject(dot as HGDIOBJ);
    }
    let _ = peak_hist;
}
