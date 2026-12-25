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
    /// Dry-run mode for unit tests: records calls instead of calling SendInput.
    dry_run: bool,
    /// Test-only: dry-run SendInput calls fail with this Win32 error code.
    dry_fail_code: u32,
    pub record: Vec<String>,
}

impl Injector {
    pub fn new() -> Self {
        Self { last_error: 0, dry_run: false, dry_fail_code: 0, record: Vec::new() }
    }

    /// Injector that never touches the real input queue (unit tests).
    #[cfg(test)]
    pub fn dry_run() -> Self {
        Self { last_error: 0, dry_run: true, dry_fail_code: 0, record: Vec::new() }
    }

    /// Dry-run injector that simulates an access-denied SendInput failure
    /// (e.g. an elevated foreground window, UIPI error 5).
    #[cfg(test)]
    pub fn dry_run_failing(code: u32) -> Self {
        Self {
            last_error: 0,
            dry_run: true,
            dry_fail_code: code,
            record: Vec::new(),
        }
    }

    pub fn last_error(&self) -> u32 {
        self.last_error
    }

    #[cfg(test)]
    pub fn had_failure(&self) -> bool {
        self.last_error != 0
    }

    fn send(&mut self, ki: KEYBDINPUT) -> bool {
        if self.dry_run {
            if self.dry_fail_code != 0 {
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
            return true;
        }
        let mut input: INPUT = unsafe { std::mem::zeroed() };
        input.r#type = INPUT_KEYBOARD;
        input.Anonymous.ki = ki;
        let n = unsafe { SendInput(1, &input, std::mem::size_of::<INPUT>() as i32) };
        if n == 1 {
            true
        } else {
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
    fn type_char(&mut self, ch: char) -> bool {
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
}
