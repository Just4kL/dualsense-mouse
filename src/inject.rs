//! Windows input injection: a `SendInput`-based [`InputSink`] plus Telegram launch.

use crate::config::CursorMode;
use crate::engine::{InputSink, MouseButton, WheelAxis};
use crate::log;
use crate::shared::Shared;
use crate::win;
use std::sync::Arc;
use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_KEYUP, MOUSEINPUT,
    MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK,
    MOUSEEVENTF_WHEEL,
};

/// Convert a virtual-desktop pixel coordinate into the 0..=65535 absolute
/// mouse coordinate used with `MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK`.
pub fn normalize_abs(value: i64, origin: i64, extent: i64) -> i32 {
    let den = (extent - 1).max(1);
    let rel = (value - origin).clamp(0, den);
    ((rel * 65535 + den / 2) / den).clamp(0, 65535) as i32
}

/// Sink that injects events into Windows via `SendInput`. In dry-run mode
/// (`inject == false`) it only tracks state and logs; nothing is sent.
pub struct Win32Sink {
    inject: bool,
    shared: Arc<Shared>,
    held_keys: Vec<u16>,
    lmb_down: bool,
    rmb_down: bool,
    blocked: bool,
}

impl Win32Sink {
    pub fn new(inject: bool, shared: Arc<Shared>) -> Self {
        Self {
            inject,
            shared,
            held_keys: Vec::new(),
            lmb_down: false,
            rmb_down: false,
            blocked: false,
        }
    }

    fn send_mouse(&mut self, dx: i32, dy: i32, data: u32, flags: u32) -> bool {
        let mut input: INPUT = unsafe { std::mem::zeroed() };
        input.r#type = INPUT_MOUSE;
        input.Anonymous.mi = MOUSEINPUT {
            dx,
            dy,
            mouseData: data,
            dwFlags: flags,
            time: 0,
            dwExtraInfo: 0,
        };
        let sent = unsafe { SendInput(1, &input, std::mem::size_of::<INPUT>() as i32) };
        self.after_send(sent, "мышь")
    }

    fn send_key(&mut self, vk: u16, key_up: bool) -> bool {
        let mut input: INPUT = unsafe { std::mem::zeroed() };
        input.r#type = INPUT_KEYBOARD;
        input.Anonymous.ki = KEYBDINPUT {
            wVk: vk,
            wScan: 0,
            dwFlags: if key_up { KEYEVENTF_KEYUP } else { 0 },
            time: 0,
            dwExtraInfo: 0,
        };
        let sent = unsafe { SendInput(1, &input, std::mem::size_of::<INPUT>() as i32) };
        self.after_send(sent, "клавиатура")
    }

    fn after_send(&mut self, sent: u32, what: &str) -> bool {
        if sent != 0 {
            if self.blocked {
                self.blocked = false;
                if let Ok(mut live) = self.shared.live.lock() {
                    live.inject_blocked = false;
                }
                log::info("SendInput снова доставляет ввод");
            }
            return true;
        }
        let err = unsafe { GetLastError() };
        if !self.blocked {
            self.blocked = true;
            if let Ok(mut live) = self.shared.live.lock() {
                live.inject_blocked = true;
            }
            log::warn(format!(
                "SendInput отклонён Windows ({what}), код ошибки {err}. Обычно это значит, что активное окно запущено от имени администратора (UIPI)."
            ));
        }
        false
    }

    fn send_absolute(&mut self, nx: i32, ny: i32) {
        let mut input: INPUT = unsafe { std::mem::zeroed() };
        input.r#type = INPUT_MOUSE;
        input.Anonymous.mi = MOUSEINPUT {
            dx: nx,
            dy: ny,
            mouseData: 0,
            dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
            time: 0,
            dwExtraInfo: 0,
        };
        let sent = unsafe { SendInput(1, &input, std::mem::size_of::<INPUT>() as i32) };
        self.after_send(sent, "абсолютное перемещение");
    }
}

impl InputSink for Win32Sink {
    fn move_cursor(&mut self, dx: i32, dy: i32, mode: CursorMode) {
        if !self.inject || (dx == 0 && dy == 0) {
            return;
        }
        match mode {
            CursorMode::Absolute => {
                let Some((cx, cy)) = win::cursor_pos() else {
                    return;
                };
                let (vx, vy, vw, vh) = win::virtual_screen();
                let max_x = vx as i64 + vw as i64 - 1;
                let max_y = vy as i64 + vh as i64 - 1;
                let tx = (cx as i64 + dx as i64).clamp(vx as i64, max_x);
                let ty = (cy as i64 + dy as i64).clamp(vy as i64, max_y);
                let nx = normalize_abs(tx, vx as i64, vw as i64);
                let ny = normalize_abs(ty, vy as i64, vh as i64);
                self.send_absolute(nx, ny);
            }
            CursorMode::Relative => {
                self.send_mouse(dx, dy, 0, MOUSEEVENTF_MOVE);
            }
        }
    }

    fn mouse_button(&mut self, button: MouseButton, down: bool) {
        match button {
            MouseButton::Left => {
                self.lmb_down = down;
                if self.inject {
                    let flag = if down {
                        MOUSEEVENTF_LEFTDOWN
                    } else {
                        MOUSEEVENTF_LEFTUP
                    };
                    self.send_mouse(0, 0, 0, flag);
                }
            }
            MouseButton::Right => {
                self.rmb_down = down;
                if self.inject {
                    let flag = if down {
                        MOUSEEVENTF_RIGHTDOWN
                    } else {
                        MOUSEEVENTF_RIGHTUP
                    };
                    self.send_mouse(0, 0, 0, flag);
                }
            }
        }
    }

    fn wheel(&mut self, axis: WheelAxis, delta: i32) {
        if !self.inject || delta == 0 {
            return;
        }
        let flag = match axis {
            WheelAxis::Horizontal => MOUSEEVENTF_HWHEEL,
            WheelAxis::Vertical => MOUSEEVENTF_WHEEL,
        };
        self.send_mouse(0, 0, delta as u32, flag);
    }

    fn key(&mut self, vk: u16, down: bool) {
        if !self.inject {
            if down {
                if !self.held_keys.contains(&vk) {
                    self.held_keys.push(vk);
                }
            } else {
                self.held_keys.retain(|k| *k != vk);
            }
            return;
        }
        if down {
            if self.held_keys.contains(&vk) {
                return; // already down
            }
            if self.send_key(vk, false) {
                self.held_keys.push(vk);
            }
        } else {
            self.held_keys.retain(|k| *k != vk);
            self.send_key(vk, true);
        }
    }

    fn open_telegram(&mut self) {
        if !self.inject {
            log::info("Telegram: запуск пропущен (режим --dry-run)");
            return;
        }
        // ShellExecuteW can take tens of milliseconds while the target app
        // starts, so launch from a helper thread to keep cursor motion smooth.
        std::thread::spawn(|| {
            let outcome = launch_telegram();
            log::info(format!("Telegram: {outcome}"));
        });
    }

    fn release_all(&mut self) {
        let keys: Vec<u16> = self.held_keys.drain(..).collect();
        if self.inject {
            // Lift every tracked key, then sweep the engine's key list as a
            // safety net in case bookkeeping ever missed one.
            for vk in keys.iter().copied().chain(
                crate::engine::INJECTED_KEYS
                    .iter()
                    .copied()
                    .filter(|vk| !keys.contains(vk)),
            ) {
                self.send_key(vk, true);
            }
        }
        if self.lmb_down {
            self.lmb_down = false;
            if self.inject {
                self.send_mouse(0, 0, 0, MOUSEEVENTF_LEFTUP);
            }
        }
        if self.rmb_down {
            self.rmb_down = false;
            if self.inject {
                self.send_mouse(0, 0, 0, MOUSEEVENTF_RIGHTUP);
            }
        }
    }
}

/// Try to open Telegram: protocol first, then known install locations, then web.
pub fn launch_telegram() -> String {
    if win::shell_open("tg://") {
        return "открыто через tg://".to_string();
    }

    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(appdata) = std::env::var("APPDATA") {
        candidates.push(std::path::Path::new(&appdata).join("Telegram Desktop").join("Telegram.exe"));
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        candidates.push(
            std::path::Path::new(&local)
                .join("Programs")
                .join("Telegram Desktop")
                .join("Telegram.exe"),
        );
        candidates.push(std::path::Path::new(&local).join("Telegram Desktop").join("Telegram.exe"));
    }
    for var in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Ok(dir) = std::env::var(var) {
            candidates.push(
                std::path::Path::new(&dir)
                    .join("Telegram Desktop")
                    .join("Telegram.exe"),
            );
        }
    }
    for path in candidates {
        if path.is_file() && win::shell_open(&path.to_string_lossy()) {
            return format!("запущено {}", path.display());
        }
    }

    if win::shell_open("https://web.telegram.org/a/") {
        return "открыта веб-версия web.telegram.org".to_string();
    }
    "не удалось запустить Telegram".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absolute_normalization_matches_windows_mapping() {
        // Origin 0, width 1920: left edge -> 0, right edge -> 65535, middle ≈ half.
        assert_eq!(normalize_abs(0, 0, 1920), 0);
        assert_eq!(normalize_abs(1919, 0, 1920), 65535);
        // Pixel 959 and 960 straddle the exact centre of a 1920 px screen.
        let mid_a = normalize_abs(959, 0, 1920);
        let mid_b = normalize_abs(960, 0, 1920);
        assert!(mid_a <= 32768 && 32768 <= mid_b, "mid_a={mid_a} mid_b={mid_b}");
        assert!(32768 - mid_a <= 32 && mid_b - 32768 <= 32);
        // Clamping outside the virtual desktop.
        assert_eq!(normalize_abs(-50, 0, 1920), 0);
        assert_eq!(normalize_abs(5000, 0, 1920), 65535);
    }

    #[test]
    fn absolute_normalization_handles_negative_origin() {
        // Secondary monitor to the left: virtual desktop starts at -1920, width 3840.
        assert_eq!(normalize_abs(-1920, -1920, 3840), 0);
        assert_eq!(normalize_abs(1919, -1920, 3840), 65535);
        // Pixel 0 is at rel=1920 of 3839 steps: 1920*65535/3839 ≈ 32776.1.
        let mid = normalize_abs(0, -1920, 3840);
        assert!((mid - 32776).abs() <= 1, "mid={mid}");
    }

    #[test]
    fn absolute_normalization_single_pixel_screen() {
        assert_eq!(normalize_abs(0, 0, 1), 0);
    }

    #[test]
    #[ignore = "moves the real mouse cursor by 24 px and back; run manually"]
    fn live_cursor_move_roundtrip() {
        use crate::config::Settings;
        use crate::shared::Shared;
        use std::sync::Arc;
        use windows_sys::Win32::UI::WindowsAndMessaging::SetCursorPos;

        win::enable_dpi_awareness();
        let shared = Arc::new(Shared::new(Settings::default(), true, false, None));
        let mut sink = Win32Sink::new(true, shared);

        // Start in the middle of the virtual desktop so clamping never applies.
        let (vx, vy, vw, vh) = win::virtual_screen();
        unsafe {
            SetCursorPos(vx + vw / 2, vy + vh / 2);
        }
        std::thread::sleep(std::time::Duration::from_millis(30));
        let p0 = win::cursor_pos().expect("cursor position");
        sink.move_cursor(24, -17, CursorMode::Absolute);
        std::thread::sleep(std::time::Duration::from_millis(30));
        let p1 = win::cursor_pos().expect("cursor position");
        assert_eq!(
            (p1.0 - p0.0, p1.1 - p0.1),
            (24, -17),
            "absolute move {p0:?} -> {p1:?}"
        );
        assert!(!sink.blocked, "SendInput must not be blocked on this desktop");

        sink.move_cursor(-24, 17, CursorMode::Absolute);
        std::thread::sleep(std::time::Duration::from_millis(30));
        let p2 = win::cursor_pos().expect("cursor position");
        assert_eq!((p2.0 - p0.0, p2.1 - p0.1), (0, 0), "restore {p2:?} vs {p0:?}");
    }

    #[test]
    #[ignore = "actually opens Telegram on this machine; run manually"]
    fn live_telegram_launch() {
        win::enable_dpi_awareness();
        let outcome = launch_telegram();
        eprintln!("launch outcome: {outcome}");
        assert!(
            !outcome.contains("не удалось"),
            "Telegram launch failed: {outcome}"
        );
    }
}
