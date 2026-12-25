//! Click-through layered GDI overlay window of the virtual keyboard.
//!
//! Window flags: `WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_NOACTIVATE |
//! WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT` (+ `WS_POPUP`), never activated, not
//! in Alt-Tab, mouse clicks pass straight through to the app underneath.
//! Opacity is `100 - transparency_percent`% (35 % transparency → alpha 166 of
//! 255). Painted with plain GDI double-buffering into a rounded region.

use crate::model::{Geometry, K_BACK, K_ENTER, K_SHIFT};
use crate::ui::UiStrings;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
    CreateRoundRectRgn, DeleteDC, DeleteObject, DrawTextW, Ellipse, EndPaint, GetDC,
    GetStockObject, PAINTSTRUCT, Polyline, ReleaseDC, RoundRect, SelectObject,
    SetBkMode, SetDCBrushColor, SetDCPenColor, SetTextColor, SetWindowRgn, CLEARTYPE_QUALITY,
    CLIP_DEFAULT_PRECIS, DC_BRUSH, DC_PEN, DEFAULT_CHARSET, DEFAULT_PITCH, DT_CENTER,
    DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, FF_DONTCARE,
    FW_NORMAL, FW_SEMIBOLD, HBITMAP, HDC, HFONT, HGDIOBJ, OUT_DEFAULT_PRECIS, PS_SOLID, SRCCOPY,
    TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{GetDpiForSystem, SetProcessDpiAwarenessContext};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetSystemMetrics, IsWindowVisible, LoadCursorW, PeekMessageW,
    RegisterClassExW, SetLayeredWindowAttributes, SetWindowPos, ShowWindow,
    SystemParametersInfoW, TranslateMessage, CS_HREDRAW, CS_VREDRAW, HWND_TOPMOST, IDC_ARROW,
    LWA_ALPHA, MA_NOACTIVATE, MSG, PM_REMOVE, SM_CXSCREEN, SM_CYSCREEN, SPI_GETWORKAREA,
    SWP_NOACTIVATE, SW_HIDE, SW_SHOWNOACTIVATE, WNDCLASSEXW, WM_DISPLAYCHANGE, WM_ERASEBKGND,
    WM_MOUSEACTIVATE, WM_NCHITTEST, WM_PAINT, WM_SETTINGCHANGE, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

pub const OVERLAY_CLASS: &str = "DSM_SwipeKeypadOverlay";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    Key(usize),
    Strip(usize),
}

/// Everything the overlay needs to draw one frame.
pub struct View<'a> {
    pub geo: &'a Geometry,
    /// Visible suggestion strip slots (always 4 entries; empty strings = blank).
    pub strip: &'a [String; 4],
    pub page: usize,
    pub pages: usize,
    pub focus: Option<Focus>,
    pub hover: Option<Focus>,
    pub cursor: Option<(i32, i32)>,
    /// Canonical coordinates of the active swipe trail.
    pub trail: &'a [(f32, f32)],
    pub selected_candidate: Option<usize>,
    pub status: &'a str,
    pub error: bool,
    pub shift: bool,
    pub page_kind: &'a str,
    /// Localized captions, hint line and status labels.
    pub ui: &'a UiStrings,
}

struct Metrics {
    scale: f32,
    w: i32,
    h: i32,
    pad: i32,
    strip_h: i32,
    gap: i32,
    kbd_h: i32,
    kbd_y: i32,
    hint_h: i32,
    key_shrink: i32,
    radius: i32,
}

impl Metrics {
    fn new(scale: f32) -> Self {
        let s = scale;
        let pad = (14.0 * s).round() as i32;
        let strip_h = (48.0 * s).round() as i32;
        let gap = (6.0 * s).round() as i32;
        let kbd_h = (236.0 * s).round() as i32;
        let hint_h = (22.0 * s).round() as i32;
        let w = (960.0 * s).round() as i32;
        let h = pad + strip_h + gap + kbd_h + gap + hint_h + pad;
        Self {
            scale: s,
            w,
            h,
            pad,
            strip_h,
            gap,
            kbd_h,
            kbd_y: pad + strip_h + gap,
            hint_h,
            key_shrink: (2.0 * s).round() as i32,
            radius: (10.0 * s).round() as i32,
        }
    }

    fn slot_rect(&self, i: usize) -> (i32, i32, i32, i32) {
        let n = 4i32;
        let total = self.w - 2 * self.pad - (n - 1) * self.gap;
        let sw = total / n;
        let x = self.pad + i as i32 * (sw + self.gap);
        (x, self.pad, x + sw, self.pad + self.strip_h)
    }

    fn key_rect(&self, geo: &Geometry, idx: usize) -> (i32, i32, i32, i32) {
        let k = &geo.keys[idx];
        let kbd_x = self.pad;
        let kbd_w = self.w - 2 * self.pad;
        let x0 = kbd_x + (k.x0 / crate::model::NORM_W * kbd_w as f32).round() as i32 + self.key_shrink;
        let x1 = kbd_x + (k.x1 / crate::model::NORM_W * kbd_w as f32).round() as i32 - self.key_shrink;
        let y0 = self.kbd_y + (k.y0 / geo.height * self.kbd_h as f32).round() as i32 + self.key_shrink;
        let y1 = self.kbd_y + (k.y1 / geo.height * self.kbd_h as f32).round() as i32 - self.key_shrink;
        (x0, y0, x1.max(x0 + 4), y1.max(y0 + 4))
    }

    fn hint_y(&self) -> i32 {
        self.kbd_y + self.kbd_h + self.gap
    }
}

const C_BG: u32 = 0x001A1311; // #11131A
const C_BG_BORDER: u32 = 0x0044302A;
const C_KEY: u32 = 0x00382B27;
const C_KEY_BORDER: u32 = 0x0050463B;
const C_SPECIAL: u32 = 0x004F3A34;
const C_SPECIAL_BORDER: u32 = 0x006A564B;
const C_TEXT: u32 = 0x00FFF5F2;
const C_SPECIAL_TEXT: u32 = 0x00F5DDD7;
const C_FOCUS: u32 = 0x00FF9B5B; // accent fill (BGR!)
const C_FOCUS_BORDER: u32 = 0x00FFD4B9;
const C_FOCUS_TEXT: u32 = 0x0020100B;
const C_HOVER: u32 = 0x007A4C2F;
const C_HOVER_BORDER: u32 = 0x00FFB88F;
const C_SLOT: u32 = 0x0030221E;
const C_SLOT_BORDER: u32 = 0x00483530;
const C_SLOT_SEL: u32 = 0x00633724;
const C_SLOT_SEL_BORDER: u32 = 0x00FF9B5B;
const C_HINT: u32 = 0x00AD958C;
const C_STATUS: u32 = 0x00FF9B5B;
const C_ERR: u32 = 0x007A7AFF;
const C_TRAIL: u32 = 0x00FF9B5B;
const C_CURSOR: u32 = 0x00FFE0CC;

struct Fonts {
    key: HFONT,
    special: HFONT,
    symbol: HFONT,
    chip: HFONT,
    hint: HFONT,
    hint_small: HFONT,
}

unsafe fn make_font(px: i32, weight: u32) -> HFONT {
    make_font_face(px, weight, "Segoe UI")
}

unsafe fn make_font_face(px: i32, weight: u32, face_name: &str) -> HFONT {
    let face: Vec<u16> = face_name.encode_utf16().chain(std::iter::once(0)).collect();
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
        OUT_DEFAULT_PRECIS as u32,
        CLIP_DEFAULT_PRECIS as u32,
        CLEARTYPE_QUALITY as u32,
        (DEFAULT_PITCH | FF_DONTCARE) as u32,
        face.as_ptr(),
    )
}

pub struct Overlay {
    hwnd: HWND,
    metrics: Metrics,
    fonts: Fonts,
    alpha: u8,
    visible: bool,
    registered: bool,
    /// Persistent backbuffer (recreated lazily, never per frame).
    mem_dc: HDC,
    mem_bmp: HBITMAP,
    mem_old: HGDIOBJ,
}

unsafe impl Send for Overlay {}

const HTTRANSPARENT: LRESULT = -1;
/// WM_PAINT validates the window without repainting (WM_PAINT does nothing
/// because we present from our own backbuffer), and display/settings changes
/// can invalidate the layered surface. The message loop consumes this flag and
/// schedules one real backbuffer repaint on the next tick, so an OS-invalidated
/// idle overlay never stays blank until the next key press.
static REPAINT_PENDING: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            if !hdc.is_null() {
                EndPaint(hwnd, &ps);
                REPAINT_PENDING.store(true, Ordering::Release);
            }
            0
        }
        WM_NCHITTEST => HTTRANSPARENT,
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        WM_DISPLAYCHANGE | WM_SETTINGCHANGE => {
            // Reposition only a visible overlay and never show it here: a
            // system broadcast must not pop a hidden topmost window.
            if IsWindowVisible(hwnd) != 0 {
                reposition(hwnd, true);
                REPAINT_PENDING.store(true, Ordering::Release);
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn class_wide() -> Vec<u16> {
    OVERLAY_CLASS.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Place the overlay bottom-centre above the work area (above the taskbar).
/// Moves the window without changing its visibility; `show()` is responsible
/// for making it visible with SW_SHOWNOACTIVATE.
fn reposition(hwnd: HWND, topmost: bool) {
    unsafe {
        let mut wa: RECT = std::mem::zeroed();
        if SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut wa as *mut _ as *mut c_void, 0) == 0 {
            wa.left = 0;
            wa.top = 0;
            wa.right = GetSystemMetrics(SM_CXSCREEN);
            wa.bottom = GetSystemMetrics(SM_CYSCREEN);
        }
        let mut rc: RECT = std::mem::zeroed();
        windows_sys::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut rc);
        let w = rc.right - rc.left;
        let h = rc.bottom - rc.top;
        let x = wa.left + ((wa.right - wa.left) - w) / 2;
        let margin = ((wa.bottom - wa.top) as f32 * 0.035).round() as i32;
        let y = wa.bottom - h - margin.max(12);
        let after = if topmost { HWND_TOPMOST } else { std::ptr::null_mut() };
        SetWindowPos(hwnd, after, x, y, w, h, SWP_NOACTIVATE);
    }
}

impl Overlay {
    pub fn new(transparency_percent: u8) -> Result<Overlay, String> {
        unsafe {
            // Per-monitor DPI awareness so the overlay is crisp on scaled
            // displays; failure is harmless (virtualised metrics).
            SetProcessDpiAwarenessContext(-4isize as _);
            let dpi = GetDpiForSystem();
            let scale = if dpi >= 96 { (dpi as f32 / 96.0).clamp(1.0, 2.5) } else { 1.0 };
            let metrics = Metrics::new(scale);
            let alpha = ((255.0 * (100.0 - transparency_percent.min(90) as f32) / 100.0).round() as i32)
                .clamp(16, 255) as u8;
            let hinst = GetModuleHandleW(std::ptr::null());
            let cname = class_wide();
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                hIcon: std::ptr::null_mut(),
                hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
                hbrBackground: std::ptr::null_mut(),
                lpszMenuName: std::ptr::null(),
                lpszClassName: cname.as_ptr(),
                hIconSm: std::ptr::null_mut(),
            };
            let atom = RegisterClassExW(&wc);
            let registered = atom != 0;
            let title: Vec<u16> = "Swipe-KeyPad".encode_utf16().chain(std::iter::once(0)).collect();
            let ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT;
            let hwnd = CreateWindowExW(
                ex,
                cname.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                0,
                0,
                metrics.w,
                metrics.h,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                hinst,
                std::ptr::null(),
            );
            if hwnd.is_null() {
                return Err("CreateWindowExW failed for DSM_SwipeKeypadOverlay".into());
            }
            SetLayeredWindowAttributes(hwnd, 0, alpha, LWA_ALPHA);
            // Rounded corners via window region (radius in pixels).
            let rgn = CreateRoundRectRgn(0, 0, metrics.w + 1, metrics.h + 1, 28, 28);
            if !rgn.is_null() {
                SetWindowRgn(hwnd, rgn, 1);
            }
            let s = scale;
            let fonts = Fonts {
                key: make_font((20.0 * s).round() as i32, FW_SEMIBOLD),
                special: make_font((13.0 * s).round() as i32, FW_SEMIBOLD),
                symbol: make_font_face((18.0 * s).round() as i32, FW_NORMAL, "Segoe UI Symbol"),
                chip: make_font((15.0 * s).round() as i32, FW_NORMAL),
                hint: make_font((12.0 * s).round() as i32, FW_NORMAL),
                hint_small: make_font((11.0 * s).round() as i32, FW_SEMIBOLD),
            };
            Ok(Overlay {
                hwnd,
                metrics,
                fonts,
                alpha,
                visible: false,
                registered,
                mem_dc: std::ptr::null_mut(),
                mem_bmp: std::ptr::null_mut(),
                mem_old: std::ptr::null_mut(),
            })
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn alpha(&self) -> u8 {
        self.alpha
    }

    pub fn width(&self) -> i32 {
        self.metrics.w
    }

    pub fn height(&self) -> i32 {
        self.metrics.h
    }

    pub fn pad(&self) -> i32 {
        self.metrics.pad
    }

    pub fn kbd_width(&self) -> i32 {
        self.metrics.w - 2 * self.metrics.pad
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    pub fn registered(&self) -> bool {
        self.registered
    }

    pub fn show(&mut self) {
        unsafe {
            reposition(self.hwnd, false);
            ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | windows_sys::Win32::UI::WindowsAndMessaging::SWP_NOMOVE
                    | windows_sys::Win32::UI::WindowsAndMessaging::SWP_NOSIZE,
            );
        }
        self.visible = true;
    }

    pub fn hide(&mut self) {
        unsafe {
            ShowWindow(self.hwnd, SW_HIDE);
        }
        self.visible = false;
    }

    /// Drain the window message queue (non-blocking).
    pub fn pump_messages(&self) {
        unsafe {
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    /// True once after WM_PAINT / display broadcast requested a fresh present.
    pub fn take_repaint_request(&self) -> bool {
        REPAINT_PENDING.swap(false, Ordering::AcqRel)
    }

    pub fn key_rect(&self, geo: &Geometry, key: usize) -> (i32, i32, i32, i32) {
        self.metrics.key_rect(geo, key)
    }

    pub fn strip_rect(&self, slot: usize) -> (i32, i32, i32, i32) {
        self.metrics.slot_rect(slot)
    }

    /// Focus target under a client-space point (keys first, then strip).
    pub fn hit_test(&self, geo: &Geometry, x: i32, y: i32) -> Option<Focus> {
        for idx in 0..geo.keys.len() {
            let (x0, y0, x1, y1) = self.metrics.key_rect(geo, idx);
            if x >= x0 && x <= x1 && y >= y0 && y <= y1 {
                return Some(Focus::Key(idx));
            }
        }
        for slot in 0..4 {
            let (x0, y0, x1, y1) = self.metrics.slot_rect(slot);
            if x >= x0 && x <= x1 && y >= y0 && y <= y1 {
                return Some(Focus::Strip(slot));
            }
        }
        None
    }

    /// Pixel rectangle of a focus target (for cursor start / tests).
    pub fn focus_rect(&self, geo: &Geometry, focus: Focus) -> (i32, i32, i32, i32) {
        match focus {
            Focus::Key(k) => self.metrics.key_rect(geo, k),
            Focus::Strip(s) => self.metrics.slot_rect(s),
        }
    }

    fn canonical_to_px(&self, p: (f32, f32), geo: &Geometry) -> POINT {
        let kbd_w = self.metrics.w - 2 * self.metrics.pad;
        let x = self.metrics.pad + (p.0 / crate::model::NORM_W * kbd_w as f32).round() as i32;
        let y = self.metrics.kbd_y + (p.1 / geo.height * self.metrics.kbd_h as f32).round() as i32;
        POINT { x, y }
    }

    /// Paint the current frame synchronously, reusing a persistent backbuffer.
    pub fn paint(&mut self, view: &View) {
        if !self.visible {
            return;
        }
        unsafe {
            self.paint_unsafe(view);
        }
    }

    unsafe fn paint_unsafe(&mut self, view: &View) {
        let m = &self.metrics;
        let s = m.scale;
        let hdc = GetDC(self.hwnd);
        if hdc.is_null() {
            return;
        }
        if self.mem_dc.is_null() || self.mem_bmp.is_null() {
            let dc = CreateCompatibleDC(hdc);
            let bmp = CreateCompatibleBitmap(hdc, m.w, m.h);
            if dc.is_null() || bmp.is_null() {
                if !dc.is_null() {
                    DeleteDC(dc);
                }
                if !bmp.is_null() {
                    DeleteObject(bmp);
                }
                ReleaseDC(self.hwnd, hdc);
                return;
            }
            let old = SelectObject(dc, bmp);
            self.mem_dc = dc;
            self.mem_bmp = bmp;
            self.mem_old = old;
        }
        let mem = self.mem_dc;
        // DC_BRUSH/DC_PEN let us change fill/border colours without creating
        // and deleting two GDI objects for every key on every frame.
        let stock_brush = GetStockObject(DC_BRUSH);
        let stock_pen = GetStockObject(DC_PEN);
        let old_brush = SelectObject(mem, stock_brush);
        let old_pen = SelectObject(mem, stock_pen);
        // Background
        fill_round_rect(mem, 0, 0, m.w, m.h, 26, C_BG, C_BG_BORDER, s);
        // ---- suggestion strip ----
        let mut strip_rects: [(i32, i32, i32, i32); 4] = [(0, 0, 0, 0); 4];
        for slot in 0..4 {
            let r = m.slot_rect(slot);
            strip_rects[slot] = r;
            let text = &view.strip[slot];
            let selected = view.selected_candidate == Some(slot);
            let focused = view.focus == Some(Focus::Strip(slot)) || view.hover == Some(Focus::Strip(slot));
            let (fill, border) = if selected || focused {
                (C_SLOT_SEL, C_SLOT_SEL_BORDER)
            } else {
                (C_SLOT, C_SLOT_BORDER)
            };
            fill_round_rect(mem, r.0, r.1, r.2, r.3, 12, fill, border, s);
            if !text.is_empty() {
                let (font, color) = if view.page_kind == "candidates" && selected {
                    (self.fonts.chip, C_TEXT)
                } else {
                    (self.fonts.chip, C_TEXT)
                };
                let _ = selected;
                draw_text_in(mem, text, r, font, color, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX);
            }
        }
        // ---- keys ----
        for (idx, key) in view.geo.keys.iter().enumerate() {
            let r = m.key_rect(view.geo, idx);
            let is_char = key.is_char();
            let focused = view.focus == Some(Focus::Key(idx));
            let hover = view.hover == Some(Focus::Key(idx));
            let (fill, border) = if focused {
                (C_FOCUS, C_FOCUS_BORDER)
            } else if hover {
                (C_HOVER, C_HOVER_BORDER)
            } else if is_char {
                (C_KEY, C_KEY_BORDER)
            } else {
                (C_SPECIAL, C_SPECIAL_BORDER)
            };
            fill_round_rect(mem, r.0, r.1, r.2, r.3, 10, fill, border, s);
            let mut cap = view.ui.key_caption(&key.label).into_owned();
            let font = if key.label == K_SHIFT || key.label == K_BACK {
                // ⇧ / ⌫ come from Segoe UI Symbol (Segoe UI lacks clean glyphs).
                self.fonts.symbol
            } else if is_char {
                self.fonts.key
            } else {
                self.fonts.special
            };
            let mut color = if focused {
                C_FOCUS_TEXT
            } else if is_char {
                C_TEXT
            } else {
                C_SPECIAL_TEXT
            };
            // Active one-shot Shift: show uppercase letters on letter keys.
            if is_char && view.shift {
                if let Some(ch) = cap.chars().next() {
                    if ch.is_alphabetic() {
                        cap = ch.to_uppercase().collect();
                    }
                }
            }
            if view.shift && key.label == K_SHIFT {
                color = if focused { C_FOCUS_TEXT } else { C_FOCUS };
                fill_round_rect(mem, r.0, r.1, r.2, r.3, 10, C_SLOT_SEL, C_SLOT_SEL_BORDER, s);
            }
            let _ = (K_BACK, K_ENTER);
            draw_text_in(mem, &cap, r, font, color, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX);
        }
        // ---- swipe trail ----
        if view.trail.len() >= 2 {
            let pts: Vec<POINT> = view.trail.iter().map(|&p| self.canonical_to_px(p, view.geo)).collect();
            let pen = CreatePen(PS_SOLID, (3.0 * s).round().max(1.0) as i32, C_TRAIL);
            let trail_old_pen = SelectObject(mem, pen);
            Polyline(mem, pts.as_ptr(), pts.len() as i32);
            let last = pts[pts.len() - 1];
            SetDCBrushColor(mem, C_TRAIL);
            SetDCPenColor(mem, C_TRAIL);
            Ellipse(mem, last.x - 5, last.y - 5, last.x + 5, last.y + 5);
            SelectObject(mem, trail_old_pen);
            DeleteObject(pen);
        }
        // ---- virtual cursor ----
        if let Some((cx, cy)) = view.cursor {
            let r = (11.0 * s).round() as i32;
            SetDCBrushColor(mem, C_CURSOR);
            SetDCPenColor(mem, C_FOCUS_BORDER);
            Ellipse(mem, cx - r, cy - r, cx + r, cy + r);
            let ir = (4.0 * s).round() as i32;
            SetDCBrushColor(mem, C_FOCUS);
            SetDCPenColor(mem, C_FOCUS);
            Ellipse(mem, cx - ir, cy - ir, cx + ir, cy + ir);
        }
        // ---- hint line ----
        let hy = m.hint_y();
        let hint = view.ui.hint();
        let mut hr = RECT { left: m.pad, top: hy, right: m.w - (215.0 * s) as i32, bottom: hy + m.hint_h };
        draw_text_rect(mem, hint, &mut hr, self.fonts.hint, C_HINT, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX);
        let page_txt = if view.pages > 1 {
            format!("{}/{}  {}", view.page + 1, view.pages, view.status)
        } else {
            view.status.to_string()
        };
        let mut sr = RECT { left: m.w - (215.0 * s) as i32, top: hy, right: m.w - m.pad, bottom: hy + m.hint_h };
        draw_text_rect(
            mem,
            &page_txt,
            &mut sr,
            self.fonts.hint_small,
            if view.error { C_ERR } else { C_STATUS },
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        let _ = strip_rects;
        // Present
        BitBlt(hdc, 0, 0, m.w, m.h, mem, 0, 0, SRCCOPY);
        SelectObject(mem, old_pen);
        SelectObject(mem, old_brush);
        ReleaseDC(self.hwnd, hdc);
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        unsafe {
            ShowWindow(self.hwnd, SW_HIDE);
            windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow(self.hwnd);
            if !self.mem_dc.is_null() {
                if !self.mem_old.is_null() {
                    SelectObject(self.mem_dc, self.mem_old);
                }
                DeleteDC(self.mem_dc);
            }
            if !self.mem_bmp.is_null() {
                DeleteObject(self.mem_bmp);
            }
            DeleteObject(self.fonts.key);
            DeleteObject(self.fonts.special);
            DeleteObject(self.fonts.symbol);
            DeleteObject(self.fonts.chip);
            DeleteObject(self.fonts.hint);
            DeleteObject(self.fonts.hint_small);
        }
    }
}

unsafe fn fill_round_rect(hdc: HDC, l: i32, t: i32, r: i32, b: i32, radius: i32, fill: u32, border: u32, _scale: f32) {
    // Caller selects the stock DC_BRUSH and DC_PEN once per paint.
    SetDCBrushColor(hdc, fill);
    SetDCPenColor(hdc, border);
    RoundRect(hdc, l, t, r, b, radius, radius);
}

unsafe fn draw_text_in(hdc: HDC, text: &str, rect: (i32, i32, i32, i32), font: HFONT, color: u32, format: u32) {
    let mut rc = RECT { left: rect.0, top: rect.1, right: rect.2, bottom: rect.3 };
    draw_text_rect(hdc, text, &mut rc, font, color, format);
}

unsafe fn draw_text_rect(hdc: HDC, text: &str, rc: &mut RECT, font: HFONT, color: u32, format: u32) {
    if text.is_empty() {
        return;
    }
    let wide: Vec<u16> = text.encode_utf16().collect();
    let old_font: HGDIOBJ = SelectObject(hdc, font);
    SetBkMode(hdc, TRANSPARENT as i32);
    SetTextColor(hdc, color);
    DrawTextW(hdc, wide.as_ptr(), wide.len() as i32, rc, format);
    SelectObject(hdc, old_font);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Model;

    #[test]
    fn metrics_and_hit_testing() {
        let model: Model = serde_json::from_str(include_str!("../data/model.json")).unwrap();
        let ru = Geometry::build("ru", &model.keyboard.ru, &model.keyboard);
        let m = Metrics::new(1.0);
        assert_eq!(m.w, 960);
        assert_eq!(m.h, 14 + 48 + 6 + 236 + 6 + 22 + 14);
        // Every key rect is inside the keyboard area and non-overlapping.
        let mut rects: Vec<(i32, i32, i32, i32)> = Vec::new();
        for i in 0..ru.keys.len() {
            let r = m.key_rect(&ru, i);
            assert!(r.0 >= 0 && r.1 >= m.kbd_y && r.2 <= m.w && r.3 <= m.kbd_y + m.kbd_h, "key {i} {r:?}");
            for (j, o) in rects.iter().enumerate() {
                let overlap = r.0 < o.2 && r.2 > o.0 && r.1 < o.3 && r.3 > o.1;
                assert!(!overlap, "keys {i} and {j} overlap: {r:?} vs {o:?}");
            }
            rects.push(r);
        }
        // Strip slots are above the keyboard and cover the full width.
        let a = m.slot_rect(0);
        let b = m.slot_rect(3);
        assert_eq!(a.0, m.pad);
        assert!((b.2 - (m.w - m.pad)).abs() <= 2, "strip must fill the width: {}", b.2);
        assert!(a.3 <= m.kbd_y);
        // Transparency: 35 % → alpha 166.
        let alpha = ((255.0 * (100.0 - model.transparency_percent as f32) / 100.0).round() as i32) as u8;
        assert_eq!(alpha, 166);
    }
}
