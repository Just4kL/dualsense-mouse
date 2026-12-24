//! Text injection via `SendInput` (Unicode + a few virtual keys).
//!
//! Characters are injected with `KEYEVENTF_UNICODE` so the extension does not
//! depend on the active Windows keyboard layout (RU/EN mixing works even when
//! the OS layout differs from the on-screen layout). No hooks, no DLL
//! injection, no clipboard tricks. UIPI applies: elevated foreground windows
//! reject `SendInput` and the overlay reports an error.

use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, VK_BACK,
    VK_RETURN,
};

pub struct Injector {
    last_error: u32,
    sent_ok: u32,
    sent_fail: u32,
    /// Dry-run mode for unit tests: records calls instead of calling SendInput.
    dry_run: bool,
    /// Test-only: dry-run SendInput calls fail with this Win32 error code.
    dry_fail_code: u32,
    pub record: Vec<String>,
}

impl Injector {
    pub fn new() -> Self {
        Self { last_error: 0, sent_ok: 0, sent_fail: 0, dry_run: false, dry_fail_code: 0, record: Vec::new() }
    }

    /// Injector that never touches the real input queue (unit tests).
    pub fn dry_run() -> Self {
        Self { last_error: 0, sent_ok: 0, sent_fail: 0, dry_run: true, dry_fail_code: 0, record: Vec::new() }
    }

    /// Dry-run injector that simulates an access-denied SendInput failure
    /// (e.g. an elevated foreground window, UIPI error 5).
    #[cfg(test)]
    pub fn dry_run_failing(code: u32) -> Self {
        Self {
            last_error: 0,
            sent_ok: 0,
            sent_fail: 0,
            dry_run: true,
            dry_fail_code: code,
            record: Vec::new(),
        }
    }

    pub fn last_error(&self) -> u32 {
        self.last_error
    }

    pub fn had_failure(&self) -> bool {
        // Any failed SendInput call since the last clear_failure() counts,
        // even if another character in the same action succeeded.
        self.last_error != 0
    }

    pub fn clear_failure(&mut self) {
        self.last_error = 0;
        self.sent_ok = 0;
        self.sent_fail = 0;
    }

    fn send(&mut self, ki: KEYBDINPUT) -> bool {
        if self.dry_run {
            if self.dry_fail_code != 0 {
                self.sent_fail = self.sent_fail.saturating_add(1);
                self.last_error = self.dry_fail_code;
                return false;
            }
            if ki.dwFlags & KEYEVENTF_UNICODE != 0 && ki.dwFlags & KEYEVENTF_KEYUP == 0 {
                if let Some(ch) = char::from_u32(ki.wScan as u32) {
                    self.record.push(ch.to_string());
                }
            } else if ki.dwFlags & KEYEVENTF_KEYUP == 0 && ki.wVk != 0 {
                let name = match ki.wVk {
                    VK_BACK => "<BS>",
                    VK_RETURN => "<ENTER>",
                    other => {
                        self.record.push(format!("<VK {other}>"));
                        return true;
                    }
                };
                self.record.push(name.to_string());
            }
            self.sent_ok = self.sent_ok.saturating_add(1);
            return true;
        }
        let mut input: INPUT = unsafe { std::mem::zeroed() };
        input.r#type = INPUT_KEYBOARD;
        input.Anonymous.ki = ki;
        let n = unsafe { SendInput(1, &input, std::mem::size_of::<INPUT>() as i32) };
        if n == 1 {
            self.sent_ok = self.sent_ok.saturating_add(1);
            true
        } else {
            self.sent_fail = self.sent_fail.saturating_add(1);
            self.last_error = std::io::Error::last_os_error().raw_os_error().unwrap_or(0) as u32;
            false
        }
    }

    fn send_unit(&mut self, unit: u16, up: bool) -> bool {
        let flags = KEYEVENTF_UNICODE | if up { KEYEVENTF_KEYUP } else { 0 };
        self.send(KEYBDINPUT {
            wVk: 0,
            wScan: unit,
            dwFlags: flags,
            time: 0,
            dwExtraInfo: 0,
        })
    }

    /// Type one Unicode character. Surrogate pairs are sent as a pair of
    /// UTF-16 code units.
    pub fn type_char(&mut self, ch: char) -> bool {
        let mut buf = [0u16; 2];
        let units = ch.encode_utf16(&mut buf);
        let mut ok = true;
        for &u in units.iter() {
            ok &= self.send_unit(u, false);
        }
        for &u in units.iter().rev() {
            ok &= self.send_unit(u, true);
        }
        ok
    }

    pub fn type_str(&mut self, s: &str) -> bool {
        let mut ok = true;
        for ch in s.chars() {
            ok &= self.type_char(ch);
        }
        ok
    }

    fn tap_vk(&mut self, vk: u16) -> bool {
        let down = self.send(KEYBDINPUT {
            wVk: vk,
            wScan: 0,
            dwFlags: 0,
            time: 0,
            dwExtraInfo: 0,
        });
        let up = self.send(KEYBDINPUT {
            wVk: vk,
            wScan: 0,
            dwFlags: KEYEVENTF_KEYUP,
            time: 0,
            dwExtraInfo: 0,
        });
        down && up
    }

    pub fn backspace(&mut self) -> bool {
        self.tap_vk(VK_BACK)
    }

    pub fn enter(&mut self) -> bool {
        self.tap_vk(VK_RETURN)
    }

    /// Tap a virtual key (e.g. Delete in the clipboard/edit voice commands).
    pub fn tap_key(&mut self, vk: u16) -> bool {
        self.tap_vk(vk)
    }

    /// Press modifier, tap `vk`, release both in reverse order (Ctrl+C/V/X/Z).
    pub fn chord(&mut self, modifier: u16, vk: u16) -> bool {
        let mod_down = self.send(KEYBDINPUT {
            wVk: modifier,
            wScan: 0,
            dwFlags: 0,
            time: 0,
            dwExtraInfo: 0,
        });
        let key_down = self.send(KEYBDINPUT {
            wVk: vk,
            wScan: 0,
            dwFlags: 0,
            time: 0,
            dwExtraInfo: 0,
        });
        let key_up = self.send(KEYBDINPUT {
            wVk: vk,
            wScan: 0,
            dwFlags: KEYEVENTF_KEYUP,
            time: 0,
            dwExtraInfo: 0,
        });
        let mod_up = self.send(KEYBDINPUT {
            wVk: modifier,
            wScan: 0,
            dwFlags: KEYEVENTF_KEYUP,
            time: 0,
            dwExtraInfo: 0,
        });
        mod_down && key_down && key_up && mod_up
    }
}

/// Virtual keys we poll with `GetAsyncKeyState` to detect *physical* typing.
/// Injected Unicode events do not change these key states; `VK_BACK`/`VK_RETURN`
/// taps are the only VK injections and are masked by a short ignore window.
pub const WATCH_VKS: &[u16] = &[
    0x01, 0x02, 0x04, 0x05, 0x06, // mouse buttons: clicking elsewhere closes the overlay
    0x08, // backspace
    0x09, // tab
    0x0D, // enter
    0x10, 0x11, 0x12, // Shift / Ctrl / Alt
    0x14, // CapsLock
    0x1B, // esc
    0x20, // space
    0x21, 0x22, 0x23, 0x24, // page up/down/end/home
    0x25, 0x26, 0x27, 0x28, // arrows
    0x2C, 0x2D, // PrintScreen / Insert
    0x2E, // delete
    0x30, 0x31, 0x32, 0x33, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, // digits
    0x41, 0x42, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4A, 0x4B, 0x4C, 0x4D, // A-M
    0x4E, 0x4F, 0x50, 0x51, 0x52, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5A, // N-Z
    0x5B, 0x5C, // Left/Right Win
    0x60, 0x61, 0x62, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, // numpad digits
    0x6A, 0x6B, 0x6D, 0x6E, 0x6F, // numpad ops
    0x70, 0x71, 0x72, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7A, 0x7B, // F1-F12
    0x90, 0x91, // NumLock / ScrollLock
    0xA6, 0xA7, 0xA8, 0xA9, 0xAA, 0xAB, 0xAC, // browser back/forward/refresh/stop/search/favorites/home
    0xAD, 0xAE, 0xAF, 0xB0, 0xB1, 0xB2, 0xB3, // volume / media keys
    0xBA, 0xBB, 0xBC, 0xBD, 0xBE, 0xBF, 0xC0, // OEM ; = , - . / `
    0xDB, 0xDC, 0xDD, 0xDE, 0xDF, // OEM [ \ ] ' `
    0xE2, // OEM_102 (extra key between LShift and Z on ISO layouts)
];

/// Poll physical (non-injected) keyboard activity. Keeps a snapshot of the
/// watched keys so only fresh key-down transitions are reported.
pub struct PhysicalKeys {
    down: Vec<bool>,
    ignore_until: Vec<u32>,
}

impl PhysicalKeys {
    pub fn new() -> Self {
        let n = WATCH_VKS.len();
        Self { down: vec![false; n], ignore_until: vec![0; n] }
    }

    /// Take a fresh snapshot without reporting transitions (used when the
    /// overlay opens so keys already held do not close it immediately).
    pub fn latch(&mut self, now_ms: u32) {
        self.latch_from(now_ms, key_down);
    }

    pub fn latch_from(&mut self, now_ms: u32, is_down: impl Fn(u16) -> bool) {
        for (i, &vk) in WATCH_VKS.iter().enumerate() {
            self.down[i] = is_down(vk);
            self.ignore_until[i] = now_ms.wrapping_add(60);
        }
    }

    /// Ignore injected VK taps for `ms` milliseconds.
    pub fn ignore_vk(&mut self, vk: u16, now_ms: u32, ms: u32) {
        if let Some(i) = WATCH_VKS.iter().position(|&v| v == vk) {
            self.ignore_until[i] = now_ms.wrapping_add(ms);
            self.down[i] = key_down(vk);
        }
    }

    /// Returns the virtual key code of a fresh physical key press, if any.
    /// Uses both "currently down" and "pressed since last poll" bits, so a
    /// quick key/mouse tap shorter than the 30 ms poll interval is not missed.
    pub fn poll(&mut self, now_ms: u32) -> Option<u16> {
        self.poll_from(now_ms, key_activity)
    }

    /// Testable core of `poll`: `is_down` reports whether a VK is currently held.
    pub fn poll_from(&mut self, now_ms: u32, is_down: impl Fn(u16) -> bool) -> Option<u16> {
        let mut hit = None;
        for (i, &vk) in WATCH_VKS.iter().enumerate() {
            let down = is_down(vk);
            let was_down = self.down[i];
            self.down[i] = down;
            if down && !was_down {
                let until = self.ignore_until[i];
                // Wrapping comparison handles the 49-day tick rollover.
                let expired = now_ms.wrapping_sub(until) < 0x8000_0000;
                if expired && hit.is_none() {
                    hit = Some(vk);
                }
            }
        }
        hit
    }
}

fn key_down(vk: u16) -> bool {
    (unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(vk as i32) } as u16 & 0x8000) != 0
}

/// Down now OR pressed since the previous GetAsyncKeyState call.
fn key_activity(vk: u16) -> bool {
    (unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(vk as i32) } as u16 & 0x8001) != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chord_and_tap_support_dry_run_and_surface_failures() {
        let mut inj = Injector::dry_run();
        assert!(inj.chord(0x11, 0x43)); // Ctrl+C
        assert!(inj.chord(0x11, 0x56)); // Ctrl+V
        assert!(inj.tap_key(0x2E)); // Delete
        assert!(inj.record.iter().any(|x| x.contains("86")), "V key tap recorded");
        assert!(inj.record.iter().any(|x| x.contains("67")), "C key tap recorded");
        let mut bad = Injector::dry_run_failing(5);
        assert!(!bad.chord(0x11, 0x43));
        assert_eq!(bad.last_error(), 5);
        assert!(bad.had_failure());
        assert!(!bad.tap_key(0x2E));
    }

    #[test]
    fn physical_keys_report_only_fresh_presses_and_respect_ignore_window() {
        let mut k = PhysicalKeys::new();
        // Latch: all up.
        k.latch(100);
        // Advance past the latch ignore window.
        assert_eq!(k.poll_from(400, |_| false), None);
        // 'A' pressed -> reported once.
        assert_eq!(k.poll_from(420, |v| v == 0x41), Some(0x41));
        // Still held -> no repeat.
        assert_eq!(k.poll_from(435, |v| v == 0x41), None);
        // Released -> nothing.
        assert_eq!(k.poll_from(450, |_| false), None);
        // Injected-like VK press inside the ignore window is ignored.
        k.ignore_vk(0x0D, 500, 240);
        assert_eq!(k.poll_from(510, |v| v == 0x0D), None);
        assert_eq!(k.poll_from(530, |v| v == 0x0D), None);
        // After release and window expiry a real press is reported again.
        assert_eq!(k.poll_from(600, |_| false), None);
        assert_eq!(k.poll_from(800, |v| v == 0x0D), Some(0x0D));
        // Keys inside the latch ignore window are ignored, later fresh presses
        // are reported.
        let mut k2 = PhysicalKeys::new();
        k2.latch_from(1000, |_| false);
        assert_eq!(k2.poll_from(1030, |v| v == 0x42), None);
        assert_eq!(k2.poll_from(1050, |_| false), None);
        assert_eq!(k2.poll_from(1100, |v| v == 0x42), Some(0x42));
        // A key that is already held when latching is not a fresh press.
        let mut k3 = PhysicalKeys::new();
        k3.latch_from(2000, |v| v == 0x43);
        assert_eq!(k3.poll_from(2100, |v| v == 0x43), None);
        assert_eq!(k3.poll_from(2110, |_| false), None);
        assert_eq!(k3.poll_from(2120, |v| v == 0x43), Some(0x43));
        // Space and Cyrillic layouts use the same letter VKs (physical keys);
        // modifiers, function keys, media/browser keys and OEM_102 also close.
        for &vk in &[0x20u16, 0x51, 0xBA, 0xDB, 0x0D, 0x08, 0x10, 0x11, 0x12, 0x5B, 0x70, 0x7B, 0xAD, 0xB3, 0xA6, 0xE2] {
            assert!(WATCH_VKS.contains(&vk), "VK {vk:#X} must be watched");
        }
    }
}
