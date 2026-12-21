//! Native always-on-top battery column: a full-height vertical bar rendered
//! into a BGRA buffer (per-pixel alpha, no GDI+ / Direct2D / browser engine).
//! Thickness 10–100 px, fills from the bottom like a glass of water, always
//! shows the battery percentage inside (1–100 %). Click-through; drag mode is
//! enabled from the tray/web UI (horizontal move, the column always spans the
//! full work-area height of the monitor it sits on).

use crate::log;
use crate::model::{parse_hex_color, OverlaySettings, ThemeMode};
use crate::state::{Mode, Shared};
use crate::win;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, GetMonitorInfoW,
    MonitorFromPoint, ReleaseDC, SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO,
    BITMAPINFOHEADER, BLENDFUNCTION, DIB_RGB_COLORS, HGDIOBJ, MONITORINFO,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos, GetWindowRect,
    PeekMessageW, RegisterClassExW, SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage,
    UpdateLayeredWindow, MSG, PM_REMOVE, SWP_NOACTIVATE, SW_HIDE, SW_SHOWNOACTIVATE, ULW_ALPHA,
    WNDCLASSEXW, WS_POPUP,
};

pub const MIN_OVERLAY_WIDTH: u16 = 10;
pub const MAX_OVERLAY_WIDTH: u16 = 100;
pub const DEFAULT_OVERLAY_WIDTH: u16 = 36;
const EX_LAYERED: u32 = 0x0008_0000;
const EX_TRANSPARENT: u32 = 0x0000_0020;
const EX_TOOLWINDOW: u32 = 0x0000_0080;
const EX_NOACTIVATE: u32 = 0x0800_0000;
const EX_TOPMOST: u32 = 0x0000_0008;
const BASE_EX: u32 = EX_LAYERED | EX_TRANSPARENT | EX_TOOLWINDOW | EX_NOACTIVATE | EX_TOPMOST;
const DRAG_EX: u32 = EX_LAYERED | EX_TOOLWINDOW | EX_TOPMOST;
const GWL_EXSTYLE: i32 = -20;
const HWND_TOPMOST: HWND = -1isize as HWND;
const MONITOR_DEFAULTTOPRIMARY: u32 = 1;
const MONITOR_DEFAULTTONEAREST: u32 = 2;

pub fn overlay_width(width: u16) -> i32 {
    width.clamp(MIN_OVERLAY_WIDTH, MAX_OVERLAY_WIDTH) as i32
}

/// Working area `(left, top, right, bottom)` of the monitor nearest to the
/// point (or the primary monitor when `primary` is true).
pub(crate) fn work_area_for_point(x: i32, y: i32, primary: bool) -> (i32, i32, i32, i32) {
    let flag = if primary { MONITOR_DEFAULTTOPRIMARY } else { MONITOR_DEFAULTTONEAREST };
    let mon = unsafe { MonitorFromPoint(POINT { x, y }, flag) };
    let mut mi: MONITORINFO = unsafe { std::mem::zeroed() };
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    if !mon.is_null() && unsafe { GetMonitorInfoW(mon, &mut mi) } != 0 {
        (mi.rcWork.left, mi.rcWork.top, mi.rcWork.right, mi.rcWork.bottom)
    } else {
        let (vx, vy, vw, vh) = win::virtual_screen();
        (vx, vy, vx + vw, vy + vh)
    }
}

/// Geometry of the full-height column: `(x, y, w, h)`.
/// Without coordinates the bar is docked to the right edge of the primary
/// monitor's work area. With a custom X it stays inside the nearest monitor;
/// Y is always the top of that monitor's work area, height is the full work
/// area (top to bottom, above the taskbar).
pub fn overlay_geometry(width: u16, x: Option<i32>, y: Option<i32>) -> (i32, i32, i32, i32) {
    let w = overlay_width(width);
    let (ml, mt, mr, mb) = match (x, y) {
        (Some(cx), Some(cy)) => work_area_for_point(cx, cy, false),
        (Some(cx), None) => work_area_for_point(cx, 0, false),
        (None, _) => work_area_for_point(0, 0, true),
    };
    let h = (mb - mt).max(1);
    let gx = match x {
        Some(cx) => cx.clamp(ml, (mr - w).max(ml)),
        None => (mr - w).max(ml),
    };
    (gx, mt, w, h)
}

// ---------------------------------------------------------------------------
// Pixel rendering (pure; unit-tested)
// ---------------------------------------------------------------------------

struct Canvas {
    w: i32,
    h: i32,
    px: Vec<u32>,
}

impl Canvas {
    fn new(w: i32, h: i32) -> Self {
        Self { w, h, px: vec![0; (w * h) as usize] }
    }

    /// Source-over blend of a premultiplied channel set.
    fn blend(&mut self, x: i32, y: i32, r: f32, g: f32, b: f32, a: f32) {
        if x < 0 || y < 0 || x >= self.w || y >= self.h || a <= 0.0 {
            return;
        }
        let a = a.clamp(0.0, 1.0);
        let idx = (y * self.w + x) as usize;
        let dst = self.px[idx];
        let db = (dst & 0xFF) as f32;
        let dg = ((dst >> 8) & 0xFF) as f32;
        let dr = ((dst >> 16) & 0xFF) as f32;
        let da = ((dst >> 24) & 0xFF) as f32;
        let inv = 1.0 - a;
        let nb = (b * 255.0 * a + db * inv).clamp(0.0, 255.0);
        let ng = (g * 255.0 * a + dg * inv).clamp(0.0, 255.0);
        let nr = (r * 255.0 * a + dr * inv).clamp(0.0, 255.0);
        let na = (255.0 * a + da * inv).clamp(0.0, 255.0);
        self.px[idx] = (nb as u32) | ((ng as u32) << 8) | ((nr as u32) << 16) | ((na as u32) << 24);
    }

    #[allow(clippy::too_many_arguments)]
    fn round_rect(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, radius: f32, rgb: (f32, f32, f32), alpha: f32) {
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let r = radius.max(0.0).min((x1 - x0) / 2.0).min((y1 - y0) / 2.0);
        let ix0 = x0.floor() as i32;
        let iy0 = y0.floor() as i32;
        let ix1 = x1.ceil() as i32;
        let iy1 = y1.ceil() as i32;
        for py in iy0..iy1 {
            for px in ix0..ix1 {
                let cx = px as f32 + 0.5;
                let cy = py as f32 + 0.5;
                let dx = (x0 + r - cx).max(0.0).max(cx - (x1 - r));
                let dy = (y0 + r - cy).max(0.0).max(cy - (y1 - r));
                let dist = dx.hypot(dy);
                let coverage = if r <= 0.01 {
                    let cx_ok = x0 <= cx && cx <= x1;
                    let cy_ok = y0 <= cy && cy <= y1;
                    if cx_ok && cy_ok { 1.0 } else { 0.0 }
                } else {
                    (r - dist + 0.5).clamp(0.0, 1.0)
                };
                if coverage > 0.0 {
                    // For pixels inside the bounding box but outside the straight edges,
                    // the SDF above already yields coverage 0 when dist > r.
                    if (cx < x0 - 0.5) || (cx > x1 + 0.5) || (cy < y0 - 0.5) || (cy > y1 + 0.5) {
                        continue;
                    }
                    self.blend(px, py, rgb.0, rgb.1, rgb.2, alpha * coverage);
                }
            }
        }
    }
}

fn glyph(ch: char) -> [u8; 5] {
    // 3x5 pixel font (bit 2 = left column).
    match ch {
        '0' => [0b111, 0b101, 0b101, 0b101, 0b111],
        '1' => [0b010, 0b110, 0b010, 0b010, 0b111],
        '2' => [0b111, 0b001, 0b111, 0b100, 0b111],
        '3' => [0b111, 0b001, 0b111, 0b001, 0b111],
        '4' => [0b101, 0b101, 0b111, 0b001, 0b001],
        '5' => [0b111, 0b100, 0b111, 0b001, 0b111],
        '6' => [0b111, 0b100, 0b111, 0b101, 0b111],
        '7' => [0b111, 0b001, 0b010, 0b010, 0b010],
        '8' => [0b111, 0b101, 0b111, 0b101, 0b111],
        '9' => [0b111, 0b101, 0b111, 0b001, 0b111],
        '%' => [0b101, 0b001, 0b010, 0b100, 0b101],
        '-' => [0b000, 0b000, 0b111, 0b000, 0b000],
        '!' => [0b010, 0b010, 0b010, 0b000, 0b010],
        _ => [0u8; 5],
    }
}

fn text_width(text: &str, scale: i32) -> i32 {
    let n = text.chars().count() as i32;
    if n == 0 {
        return 0;
    }
    (n * 3 + (n - 1)) * scale
}

fn draw_text(c: &mut Canvas, text: &str, cx: i32, cy: i32, scale: i32, rgb: (f32, f32, f32), alpha: f32) {
    let tw = text_width(text, scale);
    let mut x = cx - tw / 2;
    let y0 = cy - (5 * scale) / 2;
    for ch in text.chars() {
        let g = glyph(ch);
        for (row, bits) in g.iter().enumerate() {
            for col in 0..3 {
                if bits & (1 << (2 - col)) != 0 {
                    for sy in 0..scale {
                        for sx in 0..scale {
                            c.blend(x + col * scale + sx, y0 + row as i32 * scale + sy, rgb.0, rgb.1, rgb.2, alpha);
                        }
                    }
                }
            }
        }
        x += 4 * scale;
    }
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Draw text rotated 90° counter-clockwise (reads bottom-to-top), centered at
/// (cx, cy). Used for the percentage inside a narrow vertical column.
fn draw_text_vertical(c: &mut Canvas, text: &str, cx: i32, cy: i32, scale: i32, rgb: (f32, f32, f32), alpha: f32) {
    let tw = text_width(text, scale);
    let th = 5 * scale;
    let bx0 = cx - th / 2;
    let by0 = cy - tw / 2;
    let mut gx = 0i32;
    for ch in text.chars() {
        let g = glyph(ch);
        for (row, bits) in g.iter().enumerate() {
            for col in 0..3 {
                if bits & (1 << (2 - col)) != 0 {
                    for sy in 0..scale {
                        for sx in 0..scale {
                            let ox = gx + col * scale + sx;
                            let oy = row as i32 * scale + sy;
                            let px = bx0 + oy;
                            let py = by0 + (tw - 1 - ox);
                            c.blend(px, py, rgb.0, rgb.1, rgb.2, alpha);
                        }
                    }
                }
            }
        }
        gx += 4 * scale;
    }
}

/// Render the full-height battery column (premultiplied BGRA).
/// The coloured fill grows from the bottom: 50 % = bottom half filled,
/// 100 % = whole column filled. The percentage (clamped 1–100) is always drawn
/// inside: horizontally for thick bars, rotated bottom-to-top for narrow ones.
pub fn render_overlay(
    cfg: &OverlaySettings,
    height: i32,
    percent: Option<u8>,
    charging: bool,
    critical: bool,
    breathing: f32,
) -> Vec<u32> {
    let w = overlay_width(cfg.width);
    let h = height.max(40);
    let mut c = Canvas::new(w, h);
    let dark = match cfg.theme {
        ThemeMode::Light => false,
        ThemeMode::Dark => true,
        ThemeMode::Auto => true,
    };
    let window_alpha = (cfg.opacity.clamp(5, 100) as f32 / 100.0) * if critical { breathing.clamp(0.35, 1.0) } else { 1.0 };
    let draw_alpha = 1.0f32;
    let (bg, fg, track, border) = if dark {
        ((0.055f32, 0.071, 0.106), (0.933f32, 0.949, 0.980), (0.020f32, 0.031, 0.055), (1.0f32, 1.0, 1.0))
    } else {
        ((1.0f32, 1.0, 1.0), (0.063f32, 0.094, 0.157), (1.0f32, 1.0, 1.0), (0.063f32, 0.094, 0.157))
    };
    let border_alpha = if dark { 0.18 } else { 0.20 };
    let track_alpha = if dark { 0.62 } else { 0.96 };
    let track_inset = if dark { (0.075f32, 0.094, 0.135) } else { (0.886f32, 0.914, 0.956) };

    let (r, g, b) = parse_hex_color(&cfg.color).unwrap_or((0x60, 0xA5, 0xFA));
    let sat = cfg.color_percent.clamp(1, 100) as f32 / 100.0;
    let base_color = (r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0);
    let luma = base_color.0 * 0.299 + base_color.1 * 0.587 + base_color.2 * 0.114;
    let chosen = (lerp(luma, base_color.0, sat), lerp(luma, base_color.1, sat), lerp(luma, base_color.2, sat));
    let fill_color = if percent.is_some() && critical && !charging {
        (0.973, 0.443, 0.443)
    } else if percent.is_some() && (charging || percent.unwrap_or(100) <= 20) {
        (0.984, 0.749, 0.141)
    } else {
        chosen
    };

    let wf = w as f32;
    let hf = h as f32;
    let radius = (wf * 0.22).clamp(4.0, 12.0).min(wf * 0.45);
    // Outer shell + subtle border ring.
    c.round_rect(0.0, 0.0, wf, hf, radius, bg, draw_alpha);
    c.round_rect(0.0, 0.0, wf, hf, radius, border, draw_alpha * border_alpha);
    let edge = 1.25f32;
    c.round_rect(edge, edge, wf - edge, hf - edge, (radius - edge).max(1.0), bg, draw_alpha);

    // Dark/light "empty glass" track inside the frame.
    let ix0 = 2.5f32;
    let iy0 = 2.5f32;
    let ix1 = wf - 2.5;
    let iy1 = hf - 2.5;
    let ir = ((ix1 - ix0) * 0.36).clamp(2.0, 10.0).min((ix1 - ix0) / 2.0).min((iy1 - iy0) / 2.0);
    c.round_rect(ix0, iy0, ix1, iy1, ir, track_inset, draw_alpha);
    c.round_rect(ix0, iy0, ix1, iy1, ir, track, draw_alpha * track_alpha * if dark { 0.55 } else { 0.0 });

    // Water-like fill from the bottom. 50 % leaves the top half visibly empty.
    let pct = percent.map(|p| p.clamp(1, 100));
    let frac = pct.map(|p| p as f32 / 100.0).unwrap_or(0.0);
    let inner_h = iy1 - iy0;
    let fill_h = inner_h * frac;
    if fill_h >= 1.0 {
        let fy0 = iy1 - fill_h;
        let rfill = ir.min(fill_h / 2.0);
        c.round_rect(ix0, fy0, ix1, iy1, rfill, fill_color, draw_alpha);
        // Bright meniscus at the waterline makes the level obvious.
        if fill_h > 5.0 && fill_h < inner_h - 2.0 {
            let lh = 2.0f32;
            c.round_rect(ix0 + 1.5, fy0 - 0.5, ix1 - 1.5, fy0 + lh, 1.0, (1.0, 1.0, 1.0), draw_alpha * 0.72);
        }
    }

    // Percentage label: always inside, legible over both the filled and empty
    // parts thanks to a small contrasting plate behind the pixel glyphs.
    let label = match pct {
        Some(p) => format!("{p}%"),
        None => "-".to_string(),
    };
    let (scale, rotated) = if w >= 72 {
        (4, false)
    } else if w >= 64 {
        (3, false)
    } else if w >= 28 {
        (3, true)
    } else if w >= 16 {
        (2, true)
    } else {
        (1, true)
    };
    let (tw, th) = if rotated {
        (5 * scale, text_width(&label, scale))
    } else {
        (text_width(&label, scale), 5 * scale)
    };
    let cx = w / 2;
    let cy = h / 2;
    let pad_x = if rotated {
        ((w - tw - 2) / 2).clamp(1, 4)
    } else {
        ((w - tw - 2) / 2).clamp(1, 5)
    };
    let bw = (tw + 2 * pad_x) as f32;
    let bh = (th + 8) as f32;
    let plate_bg = if dark { (0.020f32, 0.031, 0.055) } else { (1.0f32, 1.0, 1.0) };
    let plate_alpha = if dark { 0.64 } else { 0.84 };
    c.round_rect(cx as f32 - bw / 2.0, cy as f32 - bh / 2.0, cx as f32 + bw / 2.0, cy as f32 + bh / 2.0, bw.min(bh) / 2.0, plate_bg, draw_alpha * plate_alpha);
    if rotated {
        draw_text_vertical(&mut c, &label, cx, cy, scale, fg, draw_alpha);
    } else {
        draw_text(&mut c, &label, cx, cy, scale, fg, draw_alpha);
    }

    // Whole-window opacity (and low-battery breathing) as a single final factor.
    if window_alpha < 0.999 {
        for p in c.px.iter_mut() {
            let a = ((*p >> 24) & 0xFF) as f32;
            let b = ((*p & 0xFF) as f32 * window_alpha) as u32;
            let g = (((*p >> 8) & 0xFF) as f32 * window_alpha) as u32;
            let r = (((*p >> 16) & 0xFF) as f32 * window_alpha) as u32;
            let na = (a * window_alpha) as u32;
            *p = b | (g << 8) | (r << 16) | (na << 24);
        }
    }
    c.px
}

// ---------------------------------------------------------------------------
// Native layered window + message pump
// ---------------------------------------------------------------------------

struct OverlayCtx {
    shared: Arc<Shared>,
    off_x: i32,
    dragging: bool,
}

static CTX: AtomicPtr<OverlayCtx> = AtomicPtr::new(std::ptr::null_mut());

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let ptr = CTX.load(Ordering::Relaxed);
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let ctx = &mut *ptr;
    match msg {
        0x0201 => {
            // WM_LBUTTONDOWN (only reachable in drag mode, when transparent style is off)
            if ctx.shared.overlay_drag_active() {
                let mut r: RECT = std::mem::zeroed();
                let mut pt = POINT { x: 0, y: 0 };
                GetWindowRect(hwnd, &mut r);
                GetCursorPos(&mut pt);
                ctx.off_x = pt.x - r.left;
                ctx.dragging = true;
                SetCapture(hwnd);
                return 0;
            }
        }
        0x0200 => {
            // WM_MOUSEMOVE
            if ctx.dragging {
                let mut pt = POINT { x: 0, y: 0 };
                GetCursorPos(&mut pt);
                let mut wr: RECT = std::mem::zeroed();
                GetWindowRect(hwnd, &mut wr);
                let cur_w = wr.right - wr.left;
                let w = if cur_w > 0 { cur_w } else { overlay_width(DEFAULT_OVERLAY_WIDTH) };
                // The column spans the full work area of the monitor under the
                // cursor; dragging moves it horizontally between monitors.
                let (ml, mt, mr, mb) = work_area_for_point(pt.x, pt.y, false);
                let h = (mb - mt).max(1);
                let x = (pt.x - ctx.off_x).clamp(ml, (mr - w).max(ml));
                SetWindowPos(hwnd, HWND_TOPMOST, x, mt, w, h, SWP_NOACTIVATE);
                return 0;
            }
        }
        0x0202 => {
            // WM_LBUTTONUP: commit position, return to click-through.
            if ctx.dragging {
                ctx.dragging = false;
                ReleaseCapture();
                let mut r: RECT = std::mem::zeroed();
                GetWindowRect(hwnd, &mut r);
                let mut cfg = (*ctx.shared.cfg_arc()).clone();
                cfg.overlay.x = Some(r.left);
                cfg.overlay.y = None;
                ctx.shared.replace_cfg(cfg);
                if let Ok(mut g) = ctx.shared.overlay_drag_until.lock() {
                    *g = None;
                }
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, BASE_EX as isize);
                log::info(format!("Оверлей: положение сохранено (X={})", r.left));
                return 0;
            }
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn update_layered(hwnd: HWND, x: i32, y: i32, w: i32, h: i32, pixels: &[u32]) {
    unsafe {
        let screen_dc = GetDC(std::ptr::null_mut());
        let mem_dc = CreateCompatibleDC(screen_dc);
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        };
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let bmp = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
        if !bmp.is_null() && !bits.is_null() {
            let n = (w * h) as usize;
            if pixels.len() >= n {
                std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits as *mut u32, n);
            }
            let old: HGDIOBJ = SelectObject(mem_dc, bmp);
            let dst = POINT { x, y };
            let size = windows_sys::Win32::Foundation::SIZE { cx: w, cy: h };
            let src = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            UpdateLayeredWindow(
                hwnd,
                screen_dc,
                &dst,
                &size,
                mem_dc,
                &src,
                0,
                &blend,
                ULW_ALPHA,
            );
            SelectObject(mem_dc, old);
            DeleteObject(bmp);
        }
        DeleteDC(mem_dc);
        ReleaseDC(std::ptr::null_mut(), screen_dc);
    }
}

pub fn run(shared: Arc<Shared>) {
    let class = wide("DualSenseMouseOverlay");
    let hinstance = unsafe { GetModuleHandleW(std::ptr::null()) };
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: 0,
        lpfnWndProc: Some(wndproc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinstance,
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
    let ctx = Box::new(OverlayCtx {
        shared: shared.clone(),
        off_x: 0,
        dragging: false,
    });
    CTX.store(Box::into_raw(ctx), Ordering::Relaxed);

    let hwnd = unsafe {
        CreateWindowExW(
            BASE_EX,
            class.as_ptr(),
            wide("DualSense Mouse Overlay").as_ptr(),
            WS_POPUP,
            0,
            0,
            DEFAULT_OVERLAY_WIDTH as i32,
            400,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinstance,
            std::ptr::null(),
        )
    };
    if hwnd.is_null() {
        log::error("Оверлей: не удалось создать окно");
        return;
    }

    let mut was_visible = false;
    let mut last_key = String::new();
    let mut last_drag = false;
    let mut last_render = Instant::now() - Duration::from_secs(1);
    let started = Instant::now();

    while shared.running.load(Ordering::Relaxed) {
        // Pump messages (mouse drag events for the overlay).
        unsafe {
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, hwnd, 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        let drag = shared.overlay_drag_active();
        if drag != last_drag {
            last_drag = drag;
            unsafe {
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, if drag { DRAG_EX } else { BASE_EX } as isize);
            }
            last_key.clear();
        }

        let cfg_arc = shared.cfg_arc();
        let ocfg = cfg_arc.overlay.clone();
        let ac_passive = shared.anti_cheat.lock().map(|a| a.passive).unwrap_or(false);
        let mode = shared.runtime.lock().map(|r| r.mode).unwrap_or(Mode::Normal);
        let live = shared.live.lock().ok().map(|l| (l.connected, l.battery, l.full_mode)).unwrap_or((false, None, false));
        let (connected, battery, _full) = live;
        let show = ocfg.visible
            && !ac_passive
            && mode != Mode::Doom
            && !(ocfg.hide_in_games && mode == Mode::Handoff);
        // Note: dry_run does NOT hide the overlay; only passive hides it.

        let (x, y, w, h) = overlay_geometry(ocfg.width, ocfg.x, ocfg.y);
        let percent = battery.map(|b| b.percent);
        let charging = battery
            .map(|b| b.state == crate::dualsense::BatteryState::Charging)
            .unwrap_or(false);
        let critical = percent.map(|p| p <= 10 && !charging).unwrap_or(false);

        if show != was_visible {
            was_visible = show;
            unsafe {
                ShowWindow(hwnd, if show { SW_SHOWNOACTIVATE } else { SW_HIDE });
            }
            if !show {
                last_key.clear();
            }
        }
        if show {
            let breathing = if critical {
                let t = started.elapsed().as_secs_f32();
                0.60 + 0.40 * (0.5 + 0.5 * (t * std::f32::consts::PI).sin()) // period 2 s
            } else {
                1.0
            };
            let key = format!(
                "{}|{}|{}|{}|{:?}|{}|{:?}|{:?}|{:?}|{}|{}|{}|{}|{}|{}|{}|{}",
                ocfg.width,
                ocfg.opacity,
                ocfg.color_percent,
                ocfg.color,
                ui_theme_key(ocfg.theme),
                ocfg.breathing,
                ocfg.x,
                ocfg.y,
                percent,
                charging,
                critical,
                connected,
                drag,
                x,
                y,
                w,
                h,
            );
            let need = key != last_key || (critical && last_render.elapsed() >= Duration::from_millis(90));
            if need {
                let pixels = render_overlay(&ocfg, h, percent, charging, critical, if ocfg.breathing { breathing } else { 1.0 });
                update_layered(hwnd, x, y, w, h, &pixels);
                last_key = key;
                last_render = Instant::now();
            }
        }
        // Sleep in slices so shutdown is fast; shorter while dragging.
        let step = if drag { 16 } else { 80 };
        let until = Instant::now() + Duration::from_millis(step);
        while shared.running.load(Ordering::Relaxed) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    unsafe {
        DestroyWindow(hwnd);
    }
    log::info("Оверлей остановлен");
}

fn ui_theme_key(t: ThemeMode) -> &'static str {
    match t {
        ThemeMode::Auto => "auto",
        ThemeMode::Dark => "dark",
        ThemeMode::Light => "light",
    }
}

#[allow(dead_code)]
fn _unused(_: HGDIOBJ, _: &[u8]) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geometry_is_full_height_column() {
        assert_eq!(overlay_width(3), MIN_OVERLAY_WIDTH as i32);
        assert_eq!(overlay_width(36), 36);
        assert_eq!(overlay_width(100), 100);
        assert_eq!(overlay_width(500), 100);
        let (x, y, w, h) = overlay_geometry(36, None, None);
        assert_eq!(w, 36);
        assert!(x >= 0 && y >= 0 && h >= 480, "{x},{y},{w},{h}");
        let (cx, cy, cw, ch) = overlay_geometry(50, Some(100), Some(200));
        assert_eq!(cw, 50);
        assert_eq!(cx, 100);
        assert!(cy.abs() < 100_000 && ch >= 480, "cy={cy} ch={ch}");
    }

    #[test]
    fn pixels_have_expected_size_and_alpha() {
        for width in [MIN_OVERLAY_WIDTH, 27, 28, 36, 63, 64, 72, 100] {
            let mut cfg = OverlaySettings::default();
            cfg.width = width;
            cfg.opacity = 100;
            let px = render_overlay(&cfg, 240, Some(87), false, false, 1.0);
            assert_eq!(px.len(), (width as i32 * 240) as usize);
            let max_a = px.iter().map(|p| (p >> 24) & 0xFF).max().unwrap_or(0);
            assert!(max_a >= 200, "width={width} max_a={max_a}");
            // Center must be inside the column; corners stay transparent.
            let center = px[(120 * width as i32 + (width as i32 / 2)) as usize];
            assert!(((center >> 24) & 0xFF) > 100, "width={width} center={center:#x}");
            let corner = px[0];
            assert_eq!((corner >> 24) & 0xFF, 0, "width={width} corner={corner:#x}");
        }
    }

    #[test]
    fn opacity_and_saturation_change_pixels() {
        let mut opaque = OverlaySettings::default();
        opaque.width = 80;
        opaque.opacity = 100;
        opaque.color_percent = 100;
        opaque.color = "#FF0000".into();
        let a = render_overlay(&opaque, 240, Some(50), false, false, 1.0);
        opaque.opacity = 5;
        let b = render_overlay(&opaque, 240, Some(50), false, false, 1.0);
        let max_a = |px: &[u32]| px.iter().map(|p| (p >> 24) & 0xFF).max().unwrap_or(0);
        assert!(max_a(&a) > 240);
        assert!(max_a(&b) <= 16, "5% opacity max alpha={}", max_a(&b));

        let mut grey = OverlaySettings::default();
        grey.width = 80;
        grey.color = "#FF0000".into();
        grey.color_percent = 1;
        grey.opacity = 100;
        let g = render_overlay(&grey, 240, Some(50), false, false, 1.0);
        // Bottom quarter is inside the 50% fill: with 1% saturation the red
        // channel must be close to green/blue (grey).
        let idx = (200 * 80 + 10) as usize;
        let p = g[idx];
        let r = (p >> 16) & 0xFF;
        let gr = (p >> 8) & 0xFF;
        assert!(r.abs_diff(gr) < 10, "r={r} g={gr} p={p:#x}");
    }

    #[test]
    fn half_and_full_battery_look_different() {
        let mut cfg = OverlaySettings::default();
        cfg.width = 36;
        cfg.opacity = 100;
        cfg.color = "#00FF00".into();
        cfg.color_percent = 100;
        let half = render_overlay(&cfg, 240, Some(50), false, false, 1.0);
        let full = render_overlay(&cfg, 240, Some(100), false, false, 1.0);
        let w = 36i32;
        let green = |p: u32| (p >> 8) & 0xFF;
        let red = |p: u32| (p >> 16) & 0xFF;
        let top_half = half[(60 * w + 6) as usize];
        let bottom_half = half[(190 * w + 6) as usize];
        let top_full = full[(60 * w + 6) as usize];
        let bottom_full = full[(190 * w + 6) as usize];
        // 50%: bottom is green (filled), top is an empty track.
        assert!(green(bottom_half) > red(bottom_half) + 60, "bottom={bottom_half:#x}");
        assert!(green(top_half) < green(bottom_half) - 50, "top={top_half:#x} bottom={bottom_half:#x}");
        // 100%: both top and bottom are filled.
        assert!(green(top_full) > red(top_full) + 60, "top_full={top_full:#x}");
        assert!(green(bottom_full) > red(bottom_full) + 60, "bottom_full={bottom_full:#x}");
    }

    #[test]
    fn render_never_panics_on_limits() {
        for (percent, charging, critical) in [(None, false, false), (Some(0), false, true), (Some(100), true, false)] {
            for opacity in [5u8, 50, 100] {
                for cpercent in [1u8, 50, 100] {
                    for width in [MIN_OVERLAY_WIDTH, 30, 64, 100] {
                        let cfg = OverlaySettings { width, opacity, color_percent: cpercent, ..OverlaySettings::default() };
                        let px = render_overlay(&cfg, 240, percent, charging, critical, 0.4);
                        assert_eq!(px.len(), (width as i32 * 240) as usize);
                    }
                }
            }
        }
    }
}
