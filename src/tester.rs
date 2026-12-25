//! Native always-on-top "input tester" window: a small translucent panel that
//! lists recent input fronts (newest on top; every row fades out and vanishes
//! after 2.5 s). It is click-through, never takes focus and is hidden in
//! Passive / Doom / Handoff.
//!
//! Its position only changes during the explicit 15-second move session armed
//! from the web UI or tray: hold L1+L2+□+× for 120 ms and steer with the left
//! stick; releasing any of the four drops the window and saves its position.

use crate::log;
use crate::overlay;
use crate::state::{InputEvent, Mode, Shared};
use crate::win;
use std::collections::VecDeque;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreateRoundRectRgn,
    CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, FillRect, GetDC, ReleaseDC, SelectObject,
    SetBkMode, SetTextColor, SetWindowRgn, ANTIALIASED_QUALITY, CLIP_DEFAULT_PRECIS,
    DEFAULT_CHARSET, DEFAULT_PITCH, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT,
    DT_SINGLELINE, DT_VCENTER, FF_DONTCARE, FW_SEMIBOLD, HDC, HFONT, HGDIOBJ, OUT_DEFAULT_PRECIS,
    SRCCOPY, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, PeekMessageW,
    RegisterClassExW, SetLayeredWindowAttributes, SetWindowPos, ShowWindow, TranslateMessage,
    MSG, PM_REMOVE, SWP_NOACTIVATE, SWP_NOSIZE, SW_HIDE, SW_SHOWNOACTIVATE, WNDCLASSEXW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
    WS_POPUP, LWA_ALPHA, WM_PAINT, HWND_TOPMOST,
};

pub const TESTER_TTL_MS: u64 = 2500;
pub const TESTER_FADE_MS: u64 = 500;
pub const TESTER_MAX_ROWS: usize = 7;

// Base layout at 96 DPI (scaled by the monitor DPI).
const BASE_W: f32 = 300.0;
const BASE_HEADER_H: f32 = 30.0;
const BASE_ROW_H: f32 = 26.0;
const BASE_PAD: f32 = 10.0;
const BASE_PAD_V: f32 = 8.0;

type Rgb = (u8, u8, u8);
const BG: Rgb = (15, 22, 34);
const CYAN: Rgb = (57, 230, 255);
const GOLD: Rgb = (255, 209, 102);
const TEXT: Rgb = (241, 245, 251);
const MUTED: Rgb = (142, 160, 184);
const BORDER: Rgb = (42, 58, 82);
const SEP: Rgb = (34, 48, 68);

// ---------------------------------------------------------------------------
// Pure row list (newest first, 2.5 s TTL with a 0.5 s fade)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct TesterRow {
    label: &'static str,
    at: Instant,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct TesterRowView {
    label: &'static str,
    alpha: f32,
}

#[derive(Default)]
struct TesterList {
    rows: VecDeque<TesterRow>,
}

impl TesterList {
    fn clear(&mut self) {
        self.rows.clear();
    }

    /// Newest front goes on top; the oldest rows drop off the bottom.
    fn push(&mut self, label: &'static str, at: Instant) {
        self.rows.push_front(TesterRow { label, at });
        while self.rows.len() > TESTER_MAX_ROWS {
            self.rows.pop_back();
        }
    }

    fn prune(&mut self, now: Instant) {
        let ttl = Duration::from_millis(TESTER_TTL_MS);
        self.rows.retain(|r| now.saturating_duration_since(r.at) < ttl);
    }

    fn view(&self, now: Instant) -> Vec<TesterRowView> {
        self.rows
            .iter()
            .filter_map(|r| {
                let age = now.saturating_duration_since(r.at).as_millis() as u64;
                if age >= TESTER_TTL_MS {
                    return None;
                }
                let fade_start = TESTER_TTL_MS - TESTER_FADE_MS;
                let alpha = if age <= fade_start {
                    1.0
                } else {
                    (TESTER_TTL_MS - age) as f32 / TESTER_FADE_MS as f32
                };
                Some(TesterRowView {
                    label: r.label,
                    alpha: alpha.clamp(0.0, 1.0),
                })
            })
            .collect()
    }
}

/// Layout for a DPI scale: `(width, height, header_h, row_h)`.
fn tester_layout(scale: f32) -> (i32, i32, i32, i32) {
    let w = (BASE_W * scale).round().max(160.0) as i32;
    let header_h = (BASE_HEADER_H * scale).round().max(18.0) as i32;
    let row_h = (BASE_ROW_H * scale).round().max(16.0) as i32;
    let pad_v = (BASE_PAD_V * scale).round() as i32;
    let h = header_h + pad_v + TESTER_MAX_ROWS as i32 * row_h + pad_v;
    (w, h, header_h, row_h)
}

/// Top-left position clamped into the work area of the nearest monitor.
fn clamp_to_work_area(x: i32, y: i32, w: i32, h: i32) -> (i32, i32) {
    let (ml, mt, mr, mb) = overlay::work_area_for_point(x + w / 2, y + h / 2, false);
    (
        x.clamp(ml, (mr - w).max(ml)),
        y.clamp(mt, (mb - h).max(mt)),
    )
}

/// Default position: top-left corner of the primary work area with a margin.
fn default_position() -> (i32, i32) {
    let (ml, mt, _, _) = overlay::work_area_for_point(0, 0, true);
    (ml + 24, mt + 24)
}

fn scale_for_dpi(dpi: u32) -> f32 {
    if dpi == 0 {
        1.0
    } else {
        (dpi as f32 / 96.0).clamp(0.75, 4.0)
    }
}

// ---------------------------------------------------------------------------
// GDI painting
// ---------------------------------------------------------------------------

fn rgb(c: Rgb) -> COLORREF {
    (c.0 as u32) | ((c.1 as u32) << 8) | ((c.2 as u32) << 16)
}

/// Linear blend between `fg` and `bg` (used to fade a row without per-pixel
/// alpha: the whole window is uniformly translucent via LWA_ALPHA).
fn mix(fg: Rgb, bg: Rgb, alpha: f32) -> Rgb {
    let t = alpha.clamp(0.0, 1.0);
    let f = |a: u8, b: u8| (b as f32 + (a as f32 - b as f32) * t).round().clamp(0.0, 255.0) as u8;
    (f(fg.0, bg.0), f(fg.1, bg.1), f(fg.2, bg.2))
}

struct Fonts {
    title: HFONT,
    row: HFONT,
    small: HFONT,
    scale: f32,
}

impl Fonts {
    fn new(scale: f32) -> Self {
        let make = |px: f32, weight: i32| -> HFONT {
            let face = crate::win::to_wide("Segoe UI");
            unsafe {
                CreateFontW(
                    -(px * scale).round().max(8.0) as i32,
                    0,
                    0,
                    0,
                    weight,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET as u32,
                    OUT_DEFAULT_PRECIS as u32,
                    CLIP_DEFAULT_PRECIS as u32,
                    ANTIALIASED_QUALITY as u32,
                    (DEFAULT_PITCH | FF_DONTCARE) as u32,
                    face.as_ptr(),
                )
            }
        };
        Self {
            title: make(11.5, FW_SEMIBOLD as i32),
            row: make(14.0, 400),
            small: make(10.0, FW_SEMIBOLD as i32),
            scale,
        }
    }

    fn destroy(&mut self) {
        unsafe {
            for f in [self.title, self.row, self.small] {
                if !f.is_null() {
                    DeleteObject(f as HGDIOBJ);
                }
            }
        }
        self.title = std::ptr::null_mut();
        self.row = std::ptr::null_mut();
        self.small = std::ptr::null_mut();
    }
}

fn fill(hdc: HDC, l: i32, t: i32, r: i32, b: i32, color: Rgb) {
    if r <= l || b <= t {
        return;
    }
    unsafe {
        let brush = CreateSolidBrush(rgb(color));
        if brush.is_null() {
            return;
        }
        let rc = RECT {
            left: l,
            top: t,
            right: r,
            bottom: b,
        };
        FillRect(hdc, &rc, brush);
        DeleteObject(brush as HGDIOBJ);
    }
}

#[allow(clippy::too_many_arguments)]
fn paint(
    hwnd: HWND,
    w: i32,
    h: i32,
    fonts: &Fonts,
    header_h: i32,
    row_h: i32,
    rows: &[TesterRowView],
    dragging: bool,
) {
    if w <= 0 || h <= 0 {
        return;
    }
    unsafe {
        let screen = GetDC(hwnd);
        if screen.is_null() {
            return;
        }
        let mem = CreateCompatibleDC(screen);
        let bmp = CreateCompatibleBitmap(screen, w, h);
        if mem.is_null() || bmp.is_null() {
            if !bmp.is_null() {
                DeleteObject(bmp as HGDIOBJ);
            }
            if !mem.is_null() {
                DeleteDC(mem);
            }
            ReleaseDC(hwnd, screen);
            return;
        }
        let old_bmp = SelectObject(mem, bmp as HGDIOBJ);
        let s = fonts.scale;
        let pad = (BASE_PAD * s).round() as i32;
        let accent = if dragging { GOLD } else { CYAN };

        // Background + 1 px frame + top accent line.
        fill(mem, 0, 0, w, h, BG);
        fill(mem, 0, 0, w, 1, BORDER);
        fill(mem, 0, h - 1, w, h, BORDER);
        fill(mem, 0, 1, 1, h - 1, BORDER);
        fill(mem, w - 1, 1, w, h - 1, BORDER);
        fill(mem, 0, 0, w, (2.0 * s).round().max(2.0) as i32, accent);
        SetBkMode(mem, TRANSPARENT as i32);

        // Header: title + status on the right.
        SelectObject(mem, fonts.title as HGDIOBJ);
        SetTextColor(mem, rgb(TEXT));
        let title = crate::win::to_wide("ТЕСТЕР ВВОДА");
        let mut tr = RECT {
            left: pad + (4.0 * s).round() as i32,
            top: 2,
            right: w - pad,
            bottom: header_h,
        };
        DrawTextW(
            mem,
            title.as_ptr(),
            -1,
            &mut tr,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        SelectObject(mem, fonts.small as HGDIOBJ);
        SetTextColor(mem, rgb(accent));
        let status = crate::win::to_wide(if dragging { "ПЕРЕМЕЩЕНИЕ" } else { "2.5 С" });
        let mut sr = RECT {
            left: pad,
            top: 2,
            right: w - pad - (4.0 * s).round() as i32,
            bottom: header_h,
        };
        DrawTextW(
            mem,
            status.as_ptr(),
            -1,
            &mut sr,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        fill(mem, pad, header_h, w - pad, header_h + 1, SEP);

        // Rows: newest at the top, fading toward the background colour.
        let list_top = header_h + (6.0 * s).round() as i32;
        if rows.is_empty() {
            SelectObject(mem, fonts.row as HGDIOBJ);
            SetTextColor(mem, rgb(mix(MUTED, BG, 0.85)));
            let hint = crate::win::to_wide("Нажмите кнопку на геймпаде…");
            let mut hr = RECT {
                left: pad + (4.0 * s).round() as i32,
                top: list_top,
                right: w - pad,
                bottom: list_top + row_h,
            };
            DrawTextW(
                mem,
                hint.as_ptr(),
                -1,
                &mut hr,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        } else {
            SelectObject(mem, fonts.row as HGDIOBJ);
            let dot_h = (4.0 * s).round().max(2.0) as i32;
            for (i, row) in rows.iter().take(TESTER_MAX_ROWS).enumerate() {
                let y = list_top + i as i32 * row_h;
                let a = row.alpha.clamp(0.0, 1.0);
                let dot_y = y + row_h / 2 - dot_h / 2;
                fill(
                    mem,
                    pad + (4.0 * s).round() as i32,
                    dot_y,
                    pad + (4.0 * s).round() as i32 + dot_h,
                    dot_y + dot_h,
                    mix(CYAN, BG, a),
                );
                SetTextColor(mem, rgb(mix(TEXT, BG, a)));
                let label = crate::win::to_wide(row.label);
                let mut rr = RECT {
                    left: pad + (13.0 * s).round() as i32,
                    top: y,
                    right: w - pad,
                    bottom: y + row_h,
                };
                DrawTextW(
                    mem,
                    label.as_ptr(),
                    -1,
                    &mut rr,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
                );
            }
        }

        if dragging {
            // 2 px gold frame while the window is being moved.
            fill(mem, 0, 0, w, 2, GOLD);
            fill(mem, 0, h - 2, w, h, GOLD);
            fill(mem, 0, 2, 2, h - 2, GOLD);
            fill(mem, w - 2, 2, w, h - 2, GOLD);
        }

        BitBlt(screen, 0, 0, w, h, mem, 0, 0, SRCCOPY);
        SelectObject(mem, old_bmp);
        DeleteObject(bmp as HGDIOBJ);
        DeleteDC(mem);
        ReleaseDC(hwnd, screen);
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_PAINT {
        // Content is painted directly (double-buffered) by the owner thread;
        // just validate the paint region so DefWindowProc does not erase it.
        let mut ps: windows_sys::Win32::Graphics::Gdi::PAINTSTRUCT = std::mem::zeroed();
        let hdc = windows_sys::Win32::Graphics::Gdi::BeginPaint(hwnd, &mut ps);
        if !hdc.is_null() {
            windows_sys::Win32::Graphics::Gdi::EndPaint(hwnd, &ps);
        }
        return 0;
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

// ---------------------------------------------------------------------------
// Window thread
// ---------------------------------------------------------------------------

pub fn run(shared: Arc<Shared>) {
    let class = crate::win::to_wide("DualSenseMouseInputTester");
    let instance = unsafe { GetModuleHandleW(std::ptr::null()) };
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: 0,
        lpfnWndProc: Some(wndproc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: instance,
        hIcon: std::ptr::null_mut(),
        hCursor: std::ptr::null_mut(),
        hbrBackground: std::ptr::null_mut(),
        lpszMenuName: std::ptr::null(),
        lpszClassName: class.as_ptr(),
        hIconSm: std::ptr::null_mut(),
    };
    unsafe {
        RegisterClassExW(&wc);
    }

    // Initial position: saved coordinates or the top-left work-area corner.
    let (mut pos, initial_w, initial_h) = {
        let tcfg = shared.cfg_arc().input_tester.clone();
        let (w, h, _, _) = tester_layout(1.0);
        let p = match (tcfg.x, tcfg.y) {
            (Some(x), Some(y)) => clamp_to_work_area(x, y, w, h),
            _ => default_position(),
        };
        (p, w, h)
    };

    let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST;
    let hwnd = unsafe {
        CreateWindowExW(
            ex,
            class.as_ptr(),
            crate::win::to_wide("DualSense Mouse — тестер ввода").as_ptr(),
            WS_POPUP,
            pos.0,
            pos.1,
            initial_w,
            initial_h,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        )
    };
    if hwnd.is_null() {
        log::error("Тестер ввода: не удалось создать окно");
        return;
    }

    let mut rows = TesterList::default();
    let mut visible = false;
    let mut dragging = false;
    let mut last_drag_frame = Instant::now();
    let mut dpi = 96u32;
    let mut fonts = Fonts::new(1.0);
    let mut layout_w = initial_w;
    let mut layout_h = initial_h;
    let mut header_h = 0;
    let mut row_h = 0;
    let mut last_alpha: u8 = 0;
    let mut last_paint_key = String::new();
    let mut last_cfg_pos: (Option<i32>, Option<i32>) = (None, None);

    while shared.running.load(Ordering::Relaxed) {
        // Pump messages so the window stays responsive to the system.
        unsafe {
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, hwnd, 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        let now = Instant::now();
        let cfg = shared.cfg_arc();
        let tcfg = cfg.input_tester.clone();
        let passive = shared.anti_cheat.lock().map(|a| a.passive).unwrap_or(false);
        let mode = shared.runtime.lock().map(|r| r.mode).unwrap_or(Mode::Normal);
        let show = tcfg.visible && !passive && mode != Mode::Doom && mode != Mode::Handoff;

        // DPI of the monitor the window sits on → scale layout/fonts.
        let cur_dpi = unsafe { GetDpiForWindow(hwnd) };
        if cur_dpi != 0 && cur_dpi != dpi {
            dpi = cur_dpi;
            let scale = scale_for_dpi(dpi);
            let (w, h, hh, rh) = tester_layout(scale);
            layout_w = w;
            layout_h = h;
            header_h = hh;
            row_h = rh;
            fonts.destroy();
            fonts = Fonts::new(scale);
            let rgn = unsafe { CreateRoundRectRgn(0, 0, w + 1, h + 1, (16.0 * scale) as i32, (16.0 * scale) as i32) };
            if !rgn.is_null() {
                let ok = unsafe { SetWindowRgn(hwnd, rgn, 1) };
                if ok == 0 {
                    unsafe { DeleteObject(rgn as HGDIOBJ) };
                }
            }
            last_paint_key.clear();
        } else if header_h == 0 {
            let scale = scale_for_dpi(dpi);
            let (w, h, hh, rh) = tester_layout(scale);
            layout_w = w;
            layout_h = h;
            header_h = hh;
            row_h = rh;
            let rgn = unsafe { CreateRoundRectRgn(0, 0, w + 1, h + 1, (16.0 * scale) as i32, (16.0 * scale) as i32) };
            if !rgn.is_null() {
                let ok = unsafe { SetWindowRgn(hwnd, rgn, 1) };
                if ok == 0 {
                    unsafe { DeleteObject(rgn as HGDIOBJ) };
                }
            }
        }

        // Show / hide transitions.
        if show != visible {
            visible = show;
            unsafe {
                ShowWindow(hwnd, if show { SW_SHOWNOACTIVATE } else { SW_HIDE });
            }
            if show {
                // Re-sync position on show and clear stale paint state.
                let (x, y) = match (tcfg.x, tcfg.y) {
                    (Some(x), Some(y)) => clamp_to_work_area(x, y, layout_w, layout_h),
                    _ => default_position(),
                };
                pos = (x, y);
                last_cfg_pos = (tcfg.x, tcfg.y);
                unsafe {
                    SetWindowPos(hwnd, HWND_TOPMOST, pos.0, pos.1, layout_w, layout_h, SWP_NOACTIVATE);
                }
            } else {
                rows.clear();
                last_paint_key.clear();
                dragging = false;
            }
        }

        // Consume new input fronts (discard them while hidden).
        let fresh: Vec<InputEvent> = shared
            .input_events
            .lock()
            .map(|mut q| q.drain(..).collect())
            .unwrap_or_default();
        if show {
            for e in fresh {
                rows.push(e.label, e.at);
            }
            rows.prune(now);
        }

        // Follow external config changes (reset position etc.) when not dragging.
        let drag = shared.tester_drag_snapshot();
        let move_armed = shared.tester_move_active();
        let want_drag = show && move_armed && drag.active;
        if !dragging && (tcfg.x, tcfg.y) != last_cfg_pos {
            last_cfg_pos = (tcfg.x, tcfg.y);
            let (x, y) = match (tcfg.x, tcfg.y) {
                (Some(x), Some(y)) => clamp_to_work_area(x, y, layout_w, layout_h),
                _ => default_position(),
            };
            if (x, y) != pos {
                pos = (x, y);
                unsafe {
                    SetWindowPos(hwnd, HWND_TOPMOST, pos.0, pos.1, layout_w, layout_h, SWP_NOACTIVATE);
                }
            }
        }

        // Move session drag: integrate published velocity, stay on the virtual desk.
        if want_drag {
            if !dragging {
                dragging = true;
                last_drag_frame = now;
            }
            let dt = now
                .saturating_duration_since(last_drag_frame)
                .as_secs_f32()
                .clamp(0.0, 0.05);
            last_drag_frame = now;
            let (vx, vy, vw, vh) = win::virtual_screen();
            let max_x = (vx + vw - layout_w).max(vx);
            let max_y = (vy + vh - layout_h).max(vy);
            let nx = (pos.0 as f32 + drag.vx * dt).clamp(vx as f32, max_x as f32);
            let ny = (pos.1 as f32 + drag.vy * dt).clamp(vy as f32, max_y as f32);
            let next_pos = (nx.round() as i32, ny.round() as i32);
            if next_pos != pos {
                pos = next_pos;
                unsafe {
                    SetWindowPos(hwnd, HWND_TOPMOST, pos.0, pos.1, 0, 0, SWP_NOACTIVATE | SWP_NOSIZE);
                }
            }
        } else if dragging {
            dragging = false;
            pos = clamp_to_work_area(pos.0, pos.1, layout_w, layout_h);
            unsafe {
                SetWindowPos(hwnd, HWND_TOPMOST, pos.0, pos.1, 0, 0, SWP_NOACTIVATE | SWP_NOSIZE);
            }
            let mut c = (*shared.cfg_arc()).clone();
            if c.input_tester.x != Some(pos.0) || c.input_tester.y != Some(pos.1) {
                c.input_tester.x = Some(pos.0);
                c.input_tester.y = Some(pos.1);
                shared.replace_cfg(c);
                log::info(format!(
                    "Окно тестера: положение сохранено (X={}, Y={})",
                    pos.0, pos.1
                ));
            }
            last_cfg_pos = (Some(pos.0), Some(pos.1));
        }

        let view = if show { rows.view(Instant::now()) } else { Vec::new() };
        let fading = view.iter().any(|r| r.alpha < 1.0);

        if show {
            // Whole-window opacity (percent → 0..255 alpha).
            let alpha = ((tcfg.opacity.clamp(5, 100) as u32 * 255 + 50) / 100).max(1) as u8;
            if alpha != last_alpha {
                last_alpha = alpha;
                unsafe {
                    SetLayeredWindowAttributes(hwnd, 0, alpha, LWA_ALPHA);
                }
            }
            // Repaint only when the visible list / fade / drag state changed.
            let key = format!(
                "{:?}|{}|{}x{}|{}",
                view.iter()
                    .map(|r| (r.label, (r.alpha * 32.0).round() as u8))
                    .collect::<Vec<_>>(),
                dragging,
                layout_w,
                layout_h,
                fonts.scale
            );
            if key != last_paint_key {
                paint(hwnd, layout_w, layout_h, &fonts, header_h, row_h, &view, dragging);
                last_paint_key = key;
            }
        }

        let step = if dragging || fading { 16 } else if show { 50 } else { 90 };
        let until = Instant::now() + Duration::from_millis(step);
        while shared.running.load(Ordering::Relaxed) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(8));
        }
    }

    fonts.destroy();
    unsafe {
        DestroyWindow(hwnd);
    }
    log::info("Окно тестера ввода остановлено");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_keeps_newest_on_top_and_fades_after_ttl() {
        let t0 = Instant::now();
        let mut list = TesterList::default();
        list.push("× Крест", t0);
        list.push("L1", t0 + Duration::from_millis(100));
        let ms = |m: u64| t0 + Duration::from_millis(m);
        // Newest first.
        let v = list.view(ms(500));
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].label, "L1");
        assert_eq!(v[1].label, "× Крест");
        assert_eq!((v[0].alpha, v[1].alpha), (1.0, 1.0));
        // Each row fades during its last 500 ms (age 2000..2500 ms).
        let v = list.view(ms(2100));
        assert!((v[0].alpha - 1.0).abs() < 1e-3, "newer row is still full: {}", v[0].alpha);
        assert!((v[1].alpha - 0.8).abs() < 1e-3, "older row is fading: {}", v[1].alpha);
        let v = list.view(ms(2500)); // first row age 2500 → removed, second age 2400
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].label, "L1");
        assert!((v[0].alpha - 0.2).abs() < 1e-3, "alpha={}", v[0].alpha);
        list.prune(ms(2600)); // second row age 2500 → removed
        assert!(list.view(ms(2600)).is_empty());
    }

    #[test]
    fn list_caps_rows_at_max_and_repeat_presses_add_rows() {
        let t0 = Instant::now();
        let mut list = TesterList::default();
        for i in 0..(TESTER_MAX_ROWS + 3) {
            list.push("□ Квадрат", t0 + Duration::from_millis(i as u64));
        }
        let v = list.view(t0 + Duration::from_millis(100));
        assert_eq!(v.len(), TESTER_MAX_ROWS);
        assert!(v.iter().all(|r| r.label == "□ Квадрат" && r.alpha == 1.0));
        // Newest row is the last pushed (age 10 ms → still full alpha).
        let mut list = TesterList::default();
        list.push("A", t0);
        list.push("B", t0 + Duration::from_millis(50));
        list.push("B", t0 + Duration::from_millis(100));
        let labels: Vec<_> = list.view(t0 + Duration::from_millis(200)).iter().map(|r| r.label).collect();
        assert_eq!(labels, vec!["B", "B", "A"]);
    }

    #[test]
    fn layout_and_position_respect_dpi_and_work_area() {
        let (w, h, hh, rh) = tester_layout(1.0);
        assert!(w >= 300 && h == hh + (BASE_PAD_V as i32) * 2 + TESTER_MAX_ROWS as i32 * rh, "{w}x{h}");
        let (w2, h2, _, _) = tester_layout(1.5);
        assert!(w2 > w && h2 > h, "{w2}x{h2}");
        // Saved positions are clamped into the nearest monitor work area.
        let (x, y) = clamp_to_work_area(100, 100, w, h);
        assert!(x >= 0 && y >= 0, "{x},{y}");
        let (dx, dy) = default_position();
        assert!(dx >= 0 && dy >= 0, "{dx},{dy}");
        let (cx, cy) = clamp_to_work_area(-50_000, -50_000, w, h);
        assert!(cx > -50_000 && cy > -50_000, "must clamp to a real work area: {cx},{cy}");
    }

    #[test]
    fn colour_blend_fades_to_background() {
        assert_eq!(mix(TEXT, BG, 1.0), TEXT);
        assert_eq!(mix(TEXT, BG, 0.0), BG);
        let half = mix(TEXT, BG, 0.5);
        assert!(half.0 > BG.0 && half.0 < TEXT.0);
    }
}
