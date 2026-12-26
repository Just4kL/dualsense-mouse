//! User-mode input injection (SendInput), optional DSM virtual mouse driver
//! backend, system actions (COM Shell dispatch for minimize/restore-all) and
//! application launchers. No DLL injection, no hooks. The optional driver is
//! only used when installed and allowed; otherwise everything goes through
//! SendInput exactly as before.

use crate::driver::{
    button_input, buttons_mask, choose_backend, gamepad_from_state, move_input, split_move,
    split_wheel, wheel_input, DsmGamepadInput, DsmMouseInput, DriverMouse, InputBackendStatus,
    MouseBackendKind, DRIVER_ABI_VERSION, GAMEPAD_MODE_GENERIC, GAMEPAD_MODE_RUMBLEPAD2,
};
use crate::dualsense::ControllerState;
use crate::engine2::DoomOutput;
use crate::log;
use crate::model::{CursorModeV2, DoomSettings, MouseButtonName};
use crate::state::Mode;
use crate::win;
use std::ffi::c_void;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::System::Com::CoCreateInstance;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_KEYUP, MOUSEINPUT,
    MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN,
    MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL,
};

pub const VK_LCONTROL: u16 = 0xA2;
pub const VK_LSHIFT: u16 = 0xA0;
pub const VK_LMENU: u16 = 0xA4;
pub const VK_LWIN: u16 = 0x5B;
pub const VK_RETURN: u16 = 0x0D;
pub const VK_ESCAPE: u16 = 0x1B;
pub const VK_TAB: u16 = 0x09;
pub const VK_F4: u16 = 0x73;
pub const VK_DOWN: u16 = 0x28;
pub const VK_UP: u16 = 0x26;
pub const VK_LEFT: u16 = 0x25;
pub const VK_RIGHT: u16 = 0x27;

pub fn mod_vk(name: &str) -> Option<u16> {
    match name.to_ascii_lowercase().as_str() {
        "ctrl" => Some(VK_LCONTROL),
        "shift" => Some(VK_LSHIFT),
        "alt" => Some(VK_LMENU),
        "win" => Some(VK_LWIN),
        _ => None,
    }
}

pub fn normalize_abs(value: i64, origin: i64, extent: i64) -> i32 {
    let den = (extent - 1).max(1);
    let rel = (value - origin).clamp(0, den);
    ((rel * 65535 + den / 2) / den).clamp(0, 65535) as i32
}

pub struct WinSink {
    inject: bool,
    shared: Arc<crate::state::Shared>,
    held_keys: Vec<u16>,
    /// Reference counts for keys currently held down by our queue (overlapping
    /// combos sharing a modifier keep it down until the last combo releases).
    key_refs: Vec<(u16, u32)>,
    lmb: bool,
    rmb: bool,
    mmb: bool,
    blocked: bool,
    logged_dry: bool,
    /// Keys/buttons that were held when a Windows input block began (UAC
    /// secure desktop or an elevated foreground window). Their releases are
    /// replayed on resume.
    pending_keys: Vec<u16>,
    pending_buttons: [bool; 3],
    // ---- optional own virtual-mouse driver backend ----
    mouse_backend: MouseBackendKind,
    driver: Option<DriverMouse>,
    driver_mock: bool,
    /// "unknown" | "ready" | "not_installed" | "error" | "disabled"
    driver_state: &'static str,
    driver_error: Option<String>,
    driver_version: Option<u32>,
    driver_next_probe: Instant,
    /// Next proactive PING of the live driver handle (~1 Hz). A crashed
    /// WUDFHost/removed device is detected even without mouse activity.
    driver_next_ping: Instant,
    published_status: Option<PublishedBackend>,
    /// Last HID gamepad report accepted by the driver. `None` means no report
    /// was sent yet (or the driver became unavailable); `Some(DsmGamepadInput::default())`
    /// means the physical state is neutral / was centered.
    gamepad_last: Option<crate::driver::DsmGamepadInput>,
    /// Desired ABI 3 gamepad emulation mode (generic / RumblePad 2).
    gamepad_mode_desired: u32,
    /// Mode successfully applied to the open driver (None = not applied yet).
    gamepad_mode_applied: Option<u32>,
    /// Retry throttle for failed SET_MODE calls (old/busy driver).
    gamepad_mode_next_try: Instant,
    /// Throttle repeated GET_FEEDBACK error logs.
    ffb_error_logged: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PublishedBackend {
    active: &'static str,
    pref: &'static str,
    driver_state: &'static str,
    reason: &'static str,
    driver_error: Option<String>,
    mock: bool,
}

impl WinSink {
    pub fn new(inject: bool, shared: Arc<crate::state::Shared>) -> Self {
        Self {
            inject,
            shared,
            held_keys: Vec::new(),
            key_refs: Vec::new(),
            lmb: false,
            rmb: false,
            mmb: false,
            blocked: false,
            logged_dry: false,
            pending_keys: Vec::new(),
            pending_buttons: [false; 3],
            mouse_backend: MouseBackendKind::SendInput,
            driver: None,
            driver_mock: false,
            driver_state: "unknown",
            driver_error: None,
            driver_version: None,
            driver_next_probe: Instant::now(),
            driver_next_ping: Instant::now(),
            published_status: None,
            gamepad_last: None,
            gamepad_mode_desired: GAMEPAD_MODE_RUMBLEPAD2,
            gamepad_mode_applied: None,
            gamepad_mode_next_try: Instant::now(),
            ffb_error_logged: false,
        }
    }

    fn use_driver(&self) -> bool {
        self.mouse_backend == MouseBackendKind::Driver && (self.driver.is_some() || self.driver_mock)
    }

    /// Deliver one report through the driver (or the QA mock). Returns false
    /// when the driver failed; the backend then immediately falls back to
    /// SendInput and the caller replays the event through SendInput.
    fn driver_send_ok(&mut self, input: DsmMouseInput) -> bool {
        if self.driver_mock {
            self.shared
                .driver_mock_sends
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            return true;
        }
        if let Some(d) = &self.driver {
            match d.send(&input) {
                Ok(()) => return true,
                Err(e) => {
                    let msg = e.describe();
                    log::warn(format!(
                        "Драйвер виртуальной мыши недоступен ({msg}); переключаюсь на SendInput"
                    ));
                    self.note_driver_failure(msg);
                    return false;
                }
            }
        }
        self.note_driver_failure("драйвер виртуальной мыши не открыт".to_string());
        false
    }

    /// The driver failed mid-flight: drop the handle, re-sync button state on
    /// SendInput (release everything, then re-press what is still held) and
    /// publish the fallback status.
    fn note_driver_failure(&mut self, msg: String) {
        self.driver = None;
        self.driver_mock = false;
        self.gamepad_last = None;
        self.gamepad_mode_applied = None;
        self.gamepad_mode_next_try = Instant::now();
        self.shared
            .ffb_rumble
            .store(0, std::sync::atomic::Ordering::Relaxed);
        self.driver_state = "error";
        self.driver_error = Some(msg);
        self.driver_version = None;
        self.driver_next_probe = Instant::now() + Duration::from_secs(3);
        self.mouse_backend = MouseBackendKind::SendInput;
        if self.inject {
            // Re-sync the three buttons on SendInput: a button released via
            // the driver must not stay logically pressed, and a button still
            // held must keep working through SendInput.
            for flag in [MOUSEEVENTF_LEFTUP, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_MIDDLEUP] {
                self.send_mouse(0, 0, 0, flag);
            }
            if self.lmb {
                self.send_mouse(0, 0, 0, MOUSEEVENTF_LEFTDOWN);
            }
            if self.rmb {
                self.send_mouse(0, 0, 0, MOUSEEVENTF_RIGHTDOWN);
            }
            if self.mmb {
                self.send_mouse(0, 0, 0, MOUSEEVENTF_MIDDLEDOWN);
            }
        }
        self.publish_backend_status(
            MouseBackendKind::SendInput,
            Some("driver_error"),
        );
    }

    /// True when gamepad reports can be accepted right now: a simulated
    /// driver in QA, or a real driver with ABI >= 2 (driver 1.1.x+). A mouse-
    /// only ABI 1 driver keeps working for the mouse but has no gamepad TLC.
    fn gamepad_available(&self) -> bool {
        if self.driver_mock {
            return self.driver_state == "ready";
        }
        self.driver
            .as_ref()
            .map(|d| d.supports_gamepad())
            .unwrap_or(false)
    }

    /// Submit one gamepad report through the driver (or QA mock) and publish
    /// diagnostics. A mid-flight failure drops the driver like a mouse failure
    /// (the mouse backend falls back to SendInput; the gamepad waits for the
    /// driver to recover and then re-sends the current physical state).
    fn send_gamepad_report(&mut self, payload: DsmGamepadInput) -> bool {
        if !self.driver_mock {
            let Some(d) = &self.driver else { return false };
            if let Err(e) = d.send_gamepad(&payload) {
                let msg = e.describe();
                log::warn(format!(
                    "Драйвер виртуального геймпада недоступен ({msg}); переключаюсь на SendInput"
                ));
                self.note_driver_failure(msg);
                return false;
            }
        }
        self.gamepad_last = Some(payload);
        self.shared
            .driver_gamepad_sends
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if let Ok(mut last) = self.shared.driver_gamepad_last.lock() {
            *last = Some(payload);
        }
        true
    }

    /// Center the virtual gamepad once (no buttons, hat/axes centered). Used
    /// on suspend/release/mode changes/driver drop so a held stick or button
    /// can never stay stuck in a legacy game.
    fn gamepad_neutral(&mut self) {
        self.shared
            .ffb_rumble
            .store(0, std::sync::atomic::Ordering::Relaxed);
        let neutral = DsmGamepadInput::default();
        if self.gamepad_last.is_none() || self.gamepad_last == Some(neutral) {
            return;
        }
        if self.gamepad_available() {
            let _ = self.send_gamepad_report(neutral);
        } else {
            self.gamepad_last = None;
        }
    }

    /// Set the desired virtual gamepad emulation layout (ABI 3+). The mode is
    /// applied lazily (after the driver opens or on the next virtual_gamepad
    /// call) so it works regardless of the order of settings/plugin init.
    pub fn set_gamepad_emulation(&mut self, rumblepad2: bool) {
        let want = if rumblepad2 {
            GAMEPAD_MODE_RUMBLEPAD2
        } else {
            GAMEPAD_MODE_GENERIC
        };
        if want != self.gamepad_mode_desired {
            self.gamepad_mode_desired = want;
            self.gamepad_mode_next_try = Instant::now();
        }
    }

    /// Push gamepad_mode_desired to the open driver when it differs from the
    /// applied mode. Old ABI 2 drivers silently keep the generic layout.
    fn apply_gamepad_mode(&mut self) {
        if self.driver_mock {
            self.gamepad_mode_applied = Some(self.gamepad_mode_desired);
            return;
        }
        let Some(d) = &self.driver else { return };
        if !d.supports_feedback() {
            return;
        }
        if self.gamepad_mode_applied == Some(self.gamepad_mode_desired) {
            return;
        }
        let now = Instant::now();
        if now < self.gamepad_mode_next_try {
            return;
        }
        match d.set_gamepad_mode(self.gamepad_mode_desired) {
            Ok(()) => {
                self.gamepad_mode_applied = Some(self.gamepad_mode_desired);
                self.gamepad_mode_next_try = now;
                // The VHF child device was recreated: resend the current
                // physical state on the next tick.
                self.gamepad_last = None;
                log::info(format!(
                    "Режим виртуального геймпада: {}",
                    if self.gamepad_mode_desired == GAMEPAD_MODE_RUMBLEPAD2 {
                        "Logitech RumblePad 2 (FFB)"
                    } else {
                        "универсальный HID (6 осей, 16 кнопок)"
                    }
                ));
            }
            Err(e) => {
                log::warn(format!(
                    "Не удалось переключить режим виртуального геймпада: {}",
                    e.describe()
                ));
                self.gamepad_mode_applied = None;
                self.gamepad_mode_next_try = now + Duration::from_secs(3);
            }
        }
    }

    /// Poll the driver's HID PID force-feedback state (ABI 3+) and publish the
    /// motor strengths to `Shared.ffb_rumble` for the HID feedback runtime.
    /// `allow == false` (paused/capture/guard/etc.) forces zeroes. Returns
    /// `(strong, weak)` in 0..255.
    pub fn poll_gamepad_feedback(&mut self, allow: bool) -> (u8, u8) {
        let mut out = (0u8, 0u8);
        if allow && self.inject && self.gamepad_available() && !self.driver_mock {
            if let Some(d) = &self.driver {
                if d.supports_feedback() {
                    match d.feedback() {
                        Ok(fb) => {
                            self.ffb_error_logged = false;
                            out = (fb.strong, fb.weak);
                        }
                        Err(e) => {
                            if !self.ffb_error_logged {
                                self.ffb_error_logged = true;
                                log::warn(format!(
                                    "Не удалось прочитать force feedback драйвера: {}",
                                    e.describe()
                                ));
                            }
                        }
                    }
                }
            }
        }
        let packed = (out.0 as u32) | ((out.1 as u32) << 8);
        if self.shared.ffb_rumble.load(Ordering::Relaxed) != packed {
            self.shared.ffb_rumble.store(packed, Ordering::Relaxed);
        }
        out
    }

    /// Engine hook (called every tick, before mode branches): forward the
    /// physical controller to the virtual HID Game Pad when the legacy-gamepad
    /// option is enabled and input is in an allowed mode. Any other call sends
    /// one neutral report (centers axes, releases buttons).
    pub fn virtual_gamepad(&mut self, state: Option<&ControllerState>, enabled: bool) {
        if !self.inject {
            return;
        }
        // Keep the emulation layout in sync with the config (no-op once
        // applied; drives the VHF recreation on the first tick after a change).
        self.apply_gamepad_mode();
        let wanted = if enabled {
            state.map(gamepad_from_state)
        } else {
            None
        };
        match wanted {
            Some(payload) => {
                if self.gamepad_last == Some(payload) {
                    return;
                }
                if !self.gamepad_available() {
                    self.gamepad_last = None;
                    return;
                }
                let _ = self.send_gamepad_report(payload);
            }
            None => self.gamepad_neutral(),
        }
    }

    fn publish_backend_status(&mut self, kind: MouseBackendKind, reason: Option<&'static str>) {
        let pref = if self.shared.cfg_arc().app.mouse_driver { "auto" } else { "off" };
        let driver_state = if kind == MouseBackendKind::Driver {
            "active"
        } else {
            self.driver_state
        };
        let prev = self.published_status.clone();
        let reason_owned: &'static str = reason.unwrap_or("starting");
        let status = InputBackendStatus {
            active: kind.as_str().to_string(),
            pref: pref.to_string(),
            driver_state: driver_state.to_string(),
            reason: reason_owned.to_string(),
            driver_version: self.driver_version,
            driver_error: self.driver_error.clone(),
            mock: self.driver_mock && (kind == MouseBackendKind::Driver || self.driver_state == "error"),
        };
        let key = PublishedBackend {
            active: kind.as_str(),
            pref,
            driver_state,
            reason: reason_owned,
            driver_error: self.driver_error.clone(),
            mock: status.mock,
        };
        if prev.as_ref() != Some(&key) {
            self.published_status = Some(key);
            if let Ok(mut slot) = self.shared.input_backend.lock() {
                *slot = status;
            }
        }
    }

    /// Release mouse buttons held through the current backend, then switch
    /// the backend. Called only from the engine thread (single owner of the
    /// sink), so there are no races with input emission.
    fn switch_mouse_backend(&mut self, new_kind: MouseBackendKind) {
        if new_kind == self.mouse_backend {
            return;
        }
        let any_held = self.lmb || self.rmb || self.mmb;
        if any_held {
            match self.mouse_backend {
                MouseBackendKind::Driver => {
                    if self.driver_mock {
                        self.shared
                            .driver_mock_sends
                            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    } else if let Some(d) = &self.driver {
                        let _ = d.reset();
                    }
                }
                MouseBackendKind::SendInput => {
                    if self.inject {
                        if self.lmb {
                            self.send_mouse(0, 0, 0, MOUSEEVENTF_LEFTUP);
                        }
                        if self.rmb {
                            self.send_mouse(0, 0, 0, MOUSEEVENTF_RIGHTUP);
                        }
                        if self.mmb {
                            self.send_mouse(0, 0, 0, MOUSEEVENTF_MIDDLEUP);
                        }
                    }
                }
            }
        }
        let old = self.mouse_backend;
        self.mouse_backend = new_kind;
        self.lmb = false;
        self.rmb = false;
        self.mmb = false;
        self.pending_buttons = [false; 3];
        log::info(format!(
            "Бэкенд мыши: {} → {}",
            old.as_str(),
            new_kind.as_str()
        ));
    }

    /// Engine guard-loop hook (~10 Hz): pick the effective mouse backend from
    /// the user preference, driver availability, guard, mode and anti-cheat
    /// state; switch on the fly when it changes and publish the status.
    /// `pref_mouse_driver` = app.mouse_driver (use driver for mouse input),
    /// `pref_legacy_gamepad` = app.legacy_gamepad (mirror the physical pad to
    /// the virtual HID gamepad). The driver handle is kept open whenever
    /// EITHER feature is enabled, so the legacy gamepad works even with the
    /// mouse driver turned off (and vice versa).
    pub fn update_mouse_backend(
        &mut self,
        pref_mouse_driver: bool,
        pref_legacy_gamepad: bool,
        mode: Mode,
        guard_blocked: bool,
        anticheat_active: bool,
        scan_ok: bool,
    ) {
        let now = Instant::now();
        let dev = self.shared.dev_driver.lock().ok().and_then(|g| g.clone());
        let updating = self.shared.driver_update.load(Ordering::Relaxed);
        let want_driver = pref_mouse_driver || pref_legacy_gamepad;
        if updating {
            // The updater is replacing the driver package: center the virtual
            // gamepad, release our device handle (so pnputil can rebind and
            // health checks open a fresh handle) and fall back to SendInput
            // until the flag clears.
            self.gamepad_neutral();
            if self.driver.is_some() {
                self.driver = None;
                log::info("Обновление драйвера: handle отпущен, временно используется SendInput");
            }
            self.driver_state = "unknown";
            self.driver_error = None;
            self.driver_version = None;
            self.gamepad_mode_applied = None;
            self.driver_next_probe = now;
        } else if !want_driver {
            self.gamepad_neutral();
            self.driver = None;
            self.driver_mock = false;
            self.driver_state = "disabled";
            self.driver_error = None;
            self.driver_version = None;
            self.gamepad_mode_applied = None;
        } else if let Some(d) = dev {
            // QA simulation replaces the real device completely.
            self.gamepad_neutral();
            self.driver = None;
            self.driver_mock = false;
            self.gamepad_mode_applied = None;
            match d.present {
                Some(true) if d.fail_send => {
                    self.driver_state = "error";
                    self.driver_error = Some("Симуляция ошибки драйвера (dev hook)".into());
                    self.driver_version = None;
                }
                Some(true) => {
                    self.driver_mock = true;
                    self.driver_state = "ready";
                    self.driver_error = None;
                    self.driver_version = Some(DRIVER_ABI_VERSION);
                    self.gamepad_mode_applied = Some(self.gamepad_mode_desired);
                }
                _ => {
                    self.driver_state = "not_installed";
                    self.driver_error = None;
                    self.driver_version = None;
                }
            }
        } else if self.driver_mock {
            // Left the QA simulation: center the mock gamepad, reset and
            // probe the real device next tick.
            self.gamepad_neutral();
            self.driver_mock = false;
            self.driver_state = "unknown";
            self.driver_error = None;
            self.driver_version = None;
            self.gamepad_mode_applied = None;
            self.driver_next_probe = now;
        } else if self.driver.is_none() && now >= self.driver_next_probe {
            match DriverMouse::open() {
                Ok(d) => {
                    log::info(format!(
                        "Драйвер виртуальной мыши найден (ABI {})",
                        d.version
                    ));
                    self.driver_version = Some(d.version);
                    self.driver = Some(d);
                    self.driver_state = "ready";
                    self.driver_error = None;
                    self.driver_next_ping = now + Duration::from_secs(1);
                    self.gamepad_mode_applied = None;
                    self.gamepad_mode_next_try = now;
                    self.apply_gamepad_mode();
                }
                Err(e) => {
                    use crate::driver::DriverError;
                    let new_state = match e {
                        DriverError::NotInstalled => "not_installed",
                        _ => "error",
                    };
                    if self.driver_state != new_state {
                        match &e {
                            DriverError::NotInstalled => {
                                log::info("Драйвер виртуальной мыши не установлен — используется SendInput")
                            }
                            _ => log::warn(format!(
                                "Драйвер виртуальной мыши недоступен ({}); используется SendInput",
                                e.describe()
                            )),
                        }
                    }
                    self.driver_state = new_state;
                    self.driver_error = if e == DriverError::NotInstalled {
                        None
                    } else {
                        Some(e.describe())
                    };
                    self.driver_version = None;
                    self.gamepad_mode_applied = None;
                    self.driver_next_probe = now
                        + if new_state == "not_installed" {
                            Duration::from_secs(3)
                        } else {
                            Duration::from_secs(5)
                        };
                }
            }
        }
        // Proactive health check: WUDFHost may crash or the device may be
        // removed while no mouse events are arriving. A periodic PING detects
        // that within ~1 s, drops the stale handle and switches to SendInput
        // before the next click/move could be lost.
        if self.driver.is_some() && now >= self.driver_next_ping {
            let ping_err = match self.driver.as_ref() {
                Some(d) => d.ping().err(),
                None => None,
            };
            match ping_err {
                Some(e) => {
                    let msg = e.describe();
                    log::warn(format!(
                        "Драйвер виртуальной мыши не ответил на PING ({msg}); переключаюсь на SendInput"
                    ));
                    self.note_driver_failure(msg);
                }
                None => {
                    self.driver_next_ping = now + Duration::from_secs(1);
                }
            }
        }
        self.shared
            .driver_handle_open
            .store(self.driver.is_some(), Ordering::Relaxed);
        let driver_ready = self.driver.is_some() || (self.driver_mock && self.driver_state == "ready");
        let err = self.driver_error.clone();
        let mode_allows = matches!(mode, Mode::Normal | Mode::Mismatch);
        let (use_driver, reason) = choose_backend(
            pref_mouse_driver,
            !self.inject,
            driver_ready,
            err.as_deref(),
            guard_blocked,
            mode_allows,
            anticheat_active,
            scan_ok,
        );
        let kind = if use_driver {
            MouseBackendKind::Driver
        } else {
            MouseBackendKind::SendInput
        };
        self.switch_mouse_backend(kind);
        // driver_state shown in the status: "active" while the driver backend
        // really emits input, otherwise the availability state.
        self.publish_backend_status(kind, Some(reason));
    }

    fn note_ok(&mut self) {
        if self.blocked {
            self.blocked = false;
            self.shared
                .inject_blocked
                .store(false, std::sync::atomic::Ordering::Relaxed);
            self.shared
                .inject_error
                .store(0, std::sync::atomic::Ordering::Relaxed);
            log::warn("SendInput снова доставляет ввод");
        }
    }

    fn note_fail(&mut self, err: u32, what: &str) {
        self.shared
            .inject_error
            .store(err, std::sync::atomic::Ordering::Relaxed);
        if !self.blocked {
            self.blocked = true;
            self.shared
                .inject_blocked
                .store(true, std::sync::atomic::Ordering::Relaxed);
            self.shared.note_inject_notice("send_error");
            log::warn(format!(
                "SendInput отклонён ({what}), код {err}. Вероятно, активное окно запущено от администратора (UIPI)."
            ));
        }
    }

    fn after_send(&mut self, sent: u32, what: &str) -> bool {
        if sent != 0 {
            self.note_ok();
            return true;
        }
        let err = unsafe { GetLastError() };
        self.note_fail(err, what);
        false
    }

    fn send_mouse(&mut self, dx: i32, dy: i32, data: u32, flags: u32) -> bool {
        self.shared
            .sendinput_mouse_calls
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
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

    fn send_key_raw(&mut self, vk: u16, key_up: bool) -> bool {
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

    fn move_cursor(&mut self, dx: i32, dy: i32, mode: CursorModeV2) {
        if !self.inject || (dx == 0 && dy == 0) {
            return;
        }
        if self.use_driver() {
            // The virtual HID mouse is relative-only: Absolute mode is sent as
            // a relative delta to the clamped target position.
            let (mx, my) = match mode {
                CursorModeV2::Relative => (dx, dy),
                CursorModeV2::Absolute => {
                    let Some((cx, cy)) = win::cursor_pos() else { return };
                    let (vx, vy, vw, vh) = win::virtual_screen();
                    let tx = (cx as i64 + dx as i64).clamp(vx as i64, vx as i64 + vw as i64 - 1);
                    let ty = (cy as i64 + dy as i64).clamp(vy as i64, vy as i64 + vh as i64 - 1);
                    ((tx - cx as i64) as i32, (ty - cy as i64) as i32)
                }
            };
            if mx == 0 && my == 0 {
                return;
            }
            let chunks = split_move(mx, my);
            for (i, (sx, sy)) in chunks.iter().copied().enumerate() {
                if !self.driver_send_ok(move_input(sx, sy)) {
                    // Driver failed mid-move: replay only the chunks that were
                    // not delivered, so the cursor neither jumps nor loses the
                    // rest of the movement.
                    let (rx, ry) = chunks[i..].iter().fold((0i32, 0i32), |(ax, ay), (x, y)| {
                        (ax.saturating_add(*x), ay.saturating_add(*y))
                    });
                    self.move_cursor_sendinput(rx, ry, mode);
                    return;
                }
            }
            return;
        }
        self.move_cursor_sendinput(dx, dy, mode);
    }

    fn move_cursor_sendinput(&mut self, dx: i32, dy: i32, mode: CursorModeV2) {
        match mode {
            CursorModeV2::Absolute => {
                let Some((cx, cy)) = win::cursor_pos() else { return };
                let (vx, vy, vw, vh) = win::virtual_screen();
                let tx = (cx as i64 + dx as i64).clamp(vx as i64, vx as i64 + vw as i64 - 1);
                let ty = (cy as i64 + dy as i64).clamp(vy as i64, vy as i64 + vh as i64 - 1);
                let nx = normalize_abs(tx, vx as i64, vw as i64);
                let ny = normalize_abs(ty, vy as i64, vh as i64);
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
                self.shared
                    .sendinput_mouse_calls
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                self.after_send(sent, "абсолютное перемещение");
            }
            CursorModeV2::Relative => {
                self.send_mouse(dx, dy, 0, MOUSEEVENTF_MOVE);
            }
        }
    }

    fn mouse_button(&mut self, button: MouseButtonName, down: bool) {
        let idx = match button {
            MouseButtonName::Left => 0,
            MouseButtonName::Right => 1,
            MouseButtonName::Middle => 2,
        };
        let flag = match (button, down) {
            (MouseButtonName::Left, true) => MOUSEEVENTF_LEFTDOWN,
            (MouseButtonName::Left, false) => MOUSEEVENTF_LEFTUP,
            (MouseButtonName::Right, true) => MOUSEEVENTF_RIGHTDOWN,
            (MouseButtonName::Right, false) => MOUSEEVENTF_RIGHTUP,
            (MouseButtonName::Middle, true) => MOUSEEVENTF_MIDDLEDOWN,
            (MouseButtonName::Middle, false) => MOUSEEVENTF_MIDDLEUP,
        };
        match idx {
            0 => self.lmb = down,
            1 => self.rmb = down,
            _ => self.mmb = down,
        }
        if !self.inject {
            return;
        }
        if self.use_driver() {
            let mask = buttons_mask(self.lmb, self.rmb, self.mmb);
            if !self.driver_send_ok(button_input(mask)) {
                // note_driver_failure() already re-synced the held buttons on
                // SendInput (releases everything, then re-presses held ones).
            }
            return;
        }
        if !self.send_mouse(0, 0, 0, flag) && !down {
            // The button-up was rejected (e.g. an elevated window took focus
            // between guard polls): replay it on resume so it cannot stick.
            self.pending_buttons[idx] = true;
        }
    }

    fn wheel(&mut self, vertical: bool, delta: i32) {
        if delta == 0 || !self.inject {
            return;
        }
        if self.use_driver() {
            let steps = split_wheel(delta);
            for (i, step) in steps.iter().copied().enumerate() {
                if !self.driver_send_ok(wheel_input(vertical, step)) {
                    // Replay only the wheel steps that were not delivered.
                    let rest: i32 = steps[i..]
                        .iter()
                        .fold(0i32, |acc, s| acc.saturating_add(*s));
                    if rest != 0 {
                        let flag = if vertical { MOUSEEVENTF_WHEEL } else { MOUSEEVENTF_HWHEEL };
                        self.send_mouse(0, 0, rest as u32, flag);
                    }
                    return;
                }
            }
            return;
        }
        let flag = if vertical { MOUSEEVENTF_WHEEL } else { MOUSEEVENTF_HWHEEL };
        self.send_mouse(0, 0, delta as u32, flag);
    }

    /// One atomic SendInput batch: modifier down → wheel → modifier up.
    /// The modifier lives only inside this batch, so it can never be left
    /// held by scrolling, aborts or profile switches.
    fn wheel_mod(&mut self, vk: u16, delta: i32) {
        if delta == 0 || !self.inject {
            return;
        }
        let mut inputs: [INPUT; 3] = unsafe { std::mem::zeroed() };
        inputs[0].r#type = INPUT_KEYBOARD;
        inputs[0].Anonymous.ki = KEYBDINPUT {
            wVk: vk,
            wScan: 0,
            dwFlags: 0,
            time: 0,
            dwExtraInfo: 0,
        };
        inputs[1].r#type = INPUT_MOUSE;
        inputs[1].Anonymous.mi = MOUSEINPUT {
            dx: 0,
            dy: 0,
            mouseData: delta as u32,
            dwFlags: MOUSEEVENTF_WHEEL,
            time: 0,
            dwExtraInfo: 0,
        };
        inputs[2].r#type = INPUT_KEYBOARD;
        inputs[2].Anonymous.ki = KEYBDINPUT {
            wVk: vk,
            wScan: 0,
            dwFlags: KEYEVENTF_KEYUP,
            time: 0,
            dwExtraInfo: 0,
        };
        let sent = unsafe {
            SendInput(3, inputs.as_ptr(), std::mem::size_of::<INPUT>() as i32)
        };
        if sent == 3 {
            self.note_ok();
            return;
        }
        let err = unsafe { GetLastError() };
        // A partial batch could have pressed the modifier without injecting the
        // wheel: release it explicitly before reporting the failure.
        if sent >= 1 && !self.send_key_raw(vk, true) && !self.pending_keys.contains(&vk) {
            self.pending_keys.push(vk);
        }
        self.note_fail(err, "колесо с модификатором");
    }

    fn key_raw(&mut self, vk: u16, down: bool) {
        if !self.inject {
            return;
        }
        if down {
            // Reference-counted: overlapping combos that share a modifier
            // (e.g. Ctrl+C then Ctrl+V 36 ms apart) keep the modifier down
            // until the last combo releases it.
            if let Some(cnt) = self.key_refs.iter_mut().find(|(k, _)| *k == vk) {
                cnt.1 += 1;
                return;
            }
            if self.send_key_raw(vk, false) {
                self.key_refs.push((vk, 1));
                self.held_keys.push(vk);
            }
        } else if let Some(pos) = self.key_refs.iter().position(|(k, _)| *k == vk) {
            if self.key_refs[pos].1 > 1 {
                self.key_refs[pos].1 -= 1;
                return;
            }
            self.key_refs.remove(pos);
            if let Some(i) = self.held_keys.iter().position(|k| *k == vk) {
                self.held_keys.remove(i);
            }
            if !self.send_key_raw(vk, true) && !self.pending_keys.contains(&vk) {
                // A rejected key-up must be replayed on resume.
                self.pending_keys.push(vk);
            }
        } else if self.system_mode_key(vk) {
            // System combos use raw taps tracked by the sink as well.
            let _ = self.send_key_raw(vk, true);
        }
    }

    fn system_mode_key(&self, vk: u16) -> bool {
        matches!(vk, VK_LCONTROL | VK_LSHIFT | VK_LMENU | VK_LWIN | 0xAF | 0xAE | 0xAD | 0xB0 | 0xB1 | 0xB3)
    }

    /// Ordered key sequence: modifiers down, key down, key up, modifiers up.
    fn combo_tap(&mut self, vk: u16, mods: &[String]) {
        if !self.inject {
            return;
        }
        let mut mvs: Vec<u16> = Vec::new();
        for m in mods {
            if let Some(mv) = mod_vk(m) {
                if !mvs.contains(&mv) {
                    mvs.push(mv);
                }
            }
        }
        for mv in &mvs {
            self.key_raw(*mv, true);
        }
        self.key_raw(vk, true);
        self.key_raw(vk, false);
        for mv in mvs.iter().rev() {
            self.key_raw(*mv, false);
        }
    }

    fn tap_vk(&mut self, vk: u16) {
        self.combo_tap(vk, &[]);
    }

    fn system(&mut self, name: &str) {
        if !self.inject {
            self.log_dry(name);
            return;
        }
        match name {
            "minimize_all" => {
                if !com_shell_method("MinimizeAll") {
                    self.combo_tap(0x44, &["win".into()]);
                }
            }
            "restore_all" => {
                if !com_shell_method("UndoMinimizeALL") && !com_shell_method("ToggleDesktop") {
                    self.combo_tap(0x44, &["win".into()]);
                }
            }
            "toggle_desktop" => {
                if !com_shell_method("ToggleDesktop") {
                    self.combo_tap(0x44, &["win".into()]);
                }
            }
            "close_window" => self.combo_tap(VK_F4, &["alt".into()]),
            "minimize_window" => self.combo_tap(VK_DOWN, &["win".into()]),
            "task_view" => self.combo_tap(VK_TAB, &["win".into()]),
            "screenshot" => self.combo_tap(0x53, &["win".into(), "shift".into()]),
            "alt_enter" => self.combo_tap(VK_RETURN, &["alt".into()]),
            "desktop_prev" => self.combo_tap(VK_LEFT, &["win".into(), "ctrl".into()]),
            "desktop_next" => self.combo_tap(VK_RIGHT, &["win".into(), "ctrl".into()]),
            "volume_up" => self.tap_vk(0xAF),
            "volume_down" => self.tap_vk(0xAE),
            "volume_mute" => self.tap_vk(0xAD),
            "media_prev" => self.tap_vk(0xB0),
            "media_next" => self.tap_vk(0xB1),
            "media_play_pause" => self.tap_vk(0xB3),
            other => log::warn(format!("Неизвестное системное действие: {other}")),
        }
    }

    fn launch(&mut self, target: &str) {
        let target = target.trim();
        if target.is_empty() {
            return;
        }
        if !self.inject {
            self.log_dry("launch");
            return;
        }
        let target = target.to_string();
        std::thread::Builder::new()
            .name("dsm-launch".into())
            .stack_size(128 * 1024)
            .spawn(move || {
                let outcome = launch_target(&target);
                log::info(format!("Запуск: {outcome}"));
            })
            .ok();
    }

    fn log_dry(&mut self, what: &str) {
        if !self.logged_dry {
            self.logged_dry = true;
            log::info(format!("Dry-run: действие «{what}» не отправлено"));
        }
    }

    /// Enter a Windows input block (secure desktop / elevated foreground):
    /// remember what is still held and drop the state without sending
    /// anything — SendInput is blocked anyway and would only fail/spam.
    pub fn suspend(&mut self) {
        // Center the virtual HID gamepad (if it was active): a held stick or
        // button must not stay stuck while the guard blocks input. Also stop
        // any legacy-game force-feedback rumble.
        self.shared
            .ffb_rumble
            .store(0, std::sync::atomic::Ordering::Relaxed);
        self.gamepad_neutral();
        // The direct gamepad → DOOM channel is independent of SendInput; mark
        // it inactive so doom.exe releases every synthetic DOOM key.
        if let Some(link) = self.shared.doom_link.lock().ok().and_then(|g| g.clone()) {
            link.deactivate_pad();
        }
        for vk in self.held_keys.drain(..) {
            if !self.pending_keys.contains(&vk) {
                self.pending_keys.push(vk);
            }
        }
        self.key_refs.clear();
        if self.lmb {
            self.lmb = false;
            self.pending_buttons[0] = true;
        }
        if self.rmb {
            self.rmb = false;
            self.pending_buttons[1] = true;
        }
        if self.mmb {
            self.mmb = false;
            self.pending_buttons[2] = true;
        }
    }

    /// Leave the block: release everything that was held when the block began
    /// (those releases could not be delivered) plus a safety key-up sweep.
    pub fn resume(&mut self) {
        if !self.inject {
            self.pending_keys.clear();
            self.pending_buttons = [false; 3];
            return;
        }
        let keys: Vec<u16> = self.pending_keys.drain(..).collect();
        for vk in keys {
            self.send_key_raw(vk, true);
        }
        // Always sweep all three mouse buttons: a release rejected right
        // before the guard paused (pending_buttons) or any button still held
        // by the OS must not stay logically pressed.
        for flag in [MOUSEEVENTF_LEFTUP, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_MIDDLEUP] {
            self.send_mouse(0, 0, 0, flag);
        }
        self.pending_buttons = [false; 3];
        for vk in [
            VK_LCONTROL, VK_LSHIFT, VK_LMENU, VK_LWIN, VK_RETURN, VK_ESCAPE, VK_TAB, VK_F4,
            VK_DOWN, VK_UP, VK_LEFT, VK_RIGHT, 0x20, 0x21, 0x22, 0x2E, 0x71, 0x74, 0x43, 0x56,
            0x44, 0x53,
        ] {
            self.send_key_raw(vk, true);
        }
        self.key_refs.clear();
        self.held_keys.clear();
        self.lmb = false;
        self.rmb = false;
        self.mmb = false;
        self.blocked = false;
        self.shared
            .inject_blocked
            .store(false, std::sync::atomic::Ordering::Relaxed);
        self.shared
            .inject_error
            .store(0, std::sync::atomic::Ordering::Relaxed);
    }

    fn release_all(&mut self) {
        let keys: Vec<u16> = self.held_keys.drain(..).collect();
        self.key_refs.clear();
        if self.inject {
            for vk in keys {
                self.send_key_raw(vk, true);
            }
            // Safety sweep for keys the engine may use.
            for vk in [
                VK_LCONTROL, VK_LSHIFT, VK_LMENU, VK_LWIN, VK_RETURN, VK_ESCAPE, VK_TAB, VK_F4,
                VK_DOWN, VK_UP, VK_LEFT, VK_RIGHT, 0x20, 0x21, 0x22, 0x2E, 0x71, 0x74, 0x43, 0x56,
                0x44, 0x53,
            ] {
                self.send_key_raw(vk, true);
            }
        }
        let was = (self.lmb, self.rmb, self.mmb);
        if was.0 || was.1 || was.2 {
            match self.mouse_backend {
                MouseBackendKind::Driver => {
                    if self.driver_mock {
                        self.shared
                            .driver_mock_sends
                            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    } else if let Some(d) = &self.driver {
                        if let Err(e) = d.reset() {
                            let msg = e.describe();
                            // note_driver_failure() re-syncs on SendInput; clear
                            // the flags first so it does not re-press them.
                            self.lmb = false;
                            self.rmb = false;
                            self.mmb = false;
                            log::warn(format!(
                                "Драйвер виртуальной мыши не сбросил кнопки ({msg}); переключаюсь на SendInput"
                            ));
                            self.note_driver_failure(msg);
                        }
                    }
                }
                MouseBackendKind::SendInput => {
                    if self.inject {
                        if was.0 {
                            self.send_mouse(0, 0, 0, MOUSEEVENTF_LEFTUP);
                        }
                        if was.1 {
                            self.send_mouse(0, 0, 0, MOUSEEVENTF_RIGHTUP);
                        }
                        if was.2 {
                            self.send_mouse(0, 0, 0, MOUSEEVENTF_MIDDLEUP);
                        }
                    }
                    self.lmb = false;
                    self.rmb = false;
                    self.mmb = false;
                }
            }
        }
        self.lmb = false;
        self.rmb = false;
        self.mmb = false;
        self.pending_keys.clear();
        self.pending_buttons = [false; 3];
        self.gamepad_neutral();
    }
}

impl crate::engine2::Sink for WinSink {
    fn move_cursor(&mut self, dx: i32, dy: i32, mode: CursorModeV2) {
        WinSink::move_cursor(self, dx, dy, mode);
    }
    fn mouse_button(&mut self, button: MouseButtonName, down: bool) {
        WinSink::mouse_button(self, button, down);
    }
    fn wheel(&mut self, vertical: bool, delta: i32) {
        WinSink::wheel(self, vertical, delta);
    }
    fn wheel_mod(&mut self, vk: u16, delta: i32) {
        WinSink::wheel_mod(self, vk, delta);
    }
    fn note_input(&mut self, label: &'static str) {
        self.shared.push_input_event(label);
    }
    fn tester_drag(&mut self, active: bool, vx: f32, vy: f32) {
        self.shared.set_tester_drag(active, vx, vy);
    }
    fn key(&mut self, vk: u16, down: bool) {
        self.key_raw(vk, down);
    }
    fn launch(&mut self, target: &str) {
        WinSink::launch(self, target);
    }
    fn system(&mut self, name: &str) {
        WinSink::system(self, name);
    }
    fn doom(&mut self) {
        // Once the secret sequence has been entered, DOOM stops being a
        // secret: persist the discovery so the System screen shows its card.
        discover_doom(&self.shared);
        let delay_ms = crate::engine2::DOOM_LAUNCH_DELAY_MS;
        if let Ok(mut d) = self.shared.doom.lock() {
            if !d.is_alive() {
                d.phase = "ready".into();
                d.ready_until = Some(Instant::now() + Duration::from_millis(delay_ms));
                d.last_error = None;
            }
        }
        crate::audio::play_doom();
    }
    fn launch_doom(&mut self) {
        if !self.inject {
            log::info("Dry-run: запуск DOOM пропущен");
            return;
        }
        discover_doom(&self.shared);
        if let Ok(mut d) = self.shared.doom.lock() {
            if d.is_alive() {
                log::warn("DOOM уже запущен — повторный запуск пропущен");
                return;
            }
            let resume = !d.saves.is_empty();
            d.launch_requested = true;
            d.continue_requested = resume;
            log::info(if resume {
                "DOOM: запускаем и продолжаем с последнего сохранения"
            } else {
                "DOOM: запускаем новую игру"
            });
        }
    }
    /// Close the running DOOM window gracefully (hold PS in Mode::Doom).
    fn close_doom(&mut self) {
        log::info("DOOM: закрытие с геймпада (удержание PS)");
        crate::doom::request_close(&self.shared);
    }
    fn doom_state(&mut self, out: &DoomOutput, settings: &DoomSettings) {
        if let Some(link) = self.shared.doom_link.lock().ok().and_then(|g| g.clone()) {
            link.publish(out, settings);
        }
    }
    fn release_all(&mut self) {
        WinSink::release_all(self);
    }
    fn virtual_gamepad(&mut self, state: Option<&ControllerState>, enabled: bool) {
        WinSink::virtual_gamepad(self, state, enabled);
    }
}

/// First successful DOOM activation reveals the DOOM card in System.
fn discover_doom(shared: &crate::state::Shared) {
    let cfg = shared.cfg_arc();
    if !cfg.doom.discovered {
        let mut next = (*cfg).clone();
        next.doom.discovered = true;
        shared.replace_cfg(next);
    }
}

// ---------------------------------------------------------------------------
// COM IShellDispatch::MinimizeAll / UndoMinimizeALL / ToggleDesktop
// ---------------------------------------------------------------------------

#[repr(C)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

const CLSID_SHELL: Guid = Guid {
    data1: 0x13709620,
    data2: 0xC279,
    data3: 0x11CE,
    data4: [0xA4, 0x9E, 0x44, 0x45, 0x53, 0x54, 0x00, 0x00],
};
const IID_IDISPATCH: Guid = Guid {
    data1: 0x00020400,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};

#[repr(C)]
struct DispParams {
    rgvarg: *mut u8,
    rgdispidnamedargs: *mut i32,
    c_args: u32,
    c_named_args: u32,
}

type FnQueryInterface = unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32;
type FnAddRefRelease = unsafe extern "system" fn(*mut c_void) -> u32;
type FnGetTypeInfoCount = unsafe extern "system" fn(*mut c_void, *mut u32) -> i32;
type FnGetTypeInfo = unsafe extern "system" fn(*mut c_void, u32, u32, *mut *mut c_void) -> i32;
type FnGetIDsOfNames = unsafe extern "system" fn(
    *mut c_void,
    *const Guid,
    *const *const u16,
    u32,
    u32,
    *mut i32,
) -> i32;
type FnInvoke = unsafe extern "system" fn(
    *mut c_void,
    i32,
    *const Guid,
    u32,
    u16,
    *mut DispParams,
    *mut c_void,
    *mut c_void,
    *mut u32,
) -> i32;

#[repr(C)]
struct IDispatchVtbl {
    query_interface: FnQueryInterface,
    add_ref: FnAddRefRelease,
    release: FnAddRefRelease,
    get_type_info_count: FnGetTypeInfoCount,
    get_type_info: FnGetTypeInfo,
    get_ids_of_names: FnGetIDsOfNames,
    invoke: FnInvoke,
}

#[repr(C)]
struct IDispatch {
    vtbl: *const IDispatchVtbl,
}

/// Call a no-argument method on the Shell.Application COM object.
pub fn com_shell_method(method: &str) -> bool {
    unsafe {
        // S_OK / S_FALSE initialize COM for this thread; RPC_E_CHANGED_MODE
        // means COM is already initialized in another mode and must NOT be
        // uninitialized here. Every successful init below is paired with
        // CoUninitialize before returning (the engine thread is long-lived).
        let init = windows_sys::Win32::System::Com::CoInitializeEx(std::ptr::null(), 0x2);
        let com_owned = init >= 0;
        let mut disp: *mut c_void = std::ptr::null_mut();
        let hr = CoCreateInstance(
            &CLSID_SHELL as *const Guid as *const _,
            std::ptr::null_mut(),
            4, // CLSCTX_LOCAL_SERVER
            &IID_IDISPATCH as *const Guid as *const _,
            &mut disp,
        );
        if hr < 0 || disp.is_null() {
            log::warn(format!("COM Shell.Application недоступен (hr=0x{hr:08X})"));
            if com_owned {
                windows_sys::Win32::System::Com::CoUninitialize();
            }
            return false;
        }
        let obj = &*(disp as *const IDispatch);
        let vtbl = &*obj.vtbl;
        let wide: Vec<u16> = method.encode_utf16().chain(std::iter::once(0)).collect();
        let names = [wide.as_ptr()];
        let mut dispid: i32 = 0;
        let hr = (vtbl.get_ids_of_names)(
            disp,
            &IID_IDISPATCH as *const Guid,
            names.as_ptr(),
            1,
            0,
            &mut dispid,
        );
        let ok = if hr >= 0 {
            let mut params = DispParams {
                rgvarg: std::ptr::null_mut(),
                rgdispidnamedargs: std::ptr::null_mut(),
                c_args: 0,
                c_named_args: 0,
            };
            let hr = (vtbl.invoke)(
                disp,
                dispid,
                &IID_IDISPATCH as *const Guid,
                0,
                1, // DISPATCH_METHOD
                &mut params,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            if hr < 0 {
                log::warn(format!("COM {method} завершился с hr=0x{hr:08X}"));
            }
            hr >= 0
        } else {
            log::warn(format!("COM: метод {method} не найден (hr=0x{hr:08X})"));
            false
        };
        (vtbl.release)(disp);
        if com_owned {
            windows_sys::Win32::System::Com::CoUninitialize();
        }
        ok
    }
}

// ---------------------------------------------------------------------------
// Launchers
// ---------------------------------------------------------------------------

fn launch_target(target: &str) -> String {
    let lower = target.to_ascii_lowercase();
    if lower == "telegram" {
        return launch_telegram();
    }
    if lower == "steam" {
        if win::shell_open("steam://open/main") {
            return "Steam открыт".into();
        }
        for var in ["ProgramFiles(x86)", "ProgramFiles"] {
            if let Ok(dir) = std::env::var(var) {
                let p = std::path::Path::new(&dir).join("Steam").join("steam.exe");
                if p.is_file() && win::shell_open(&p.to_string_lossy()) {
                    return "Steam запущен".into();
                }
            }
        }
        return "не удалось запустить Steam".into();
    }
    if lower.starts_with("https://") || lower.starts_with("http://") {
        return if win::shell_open(target) {
            "ссылка открыта".into()
        } else {
            "не удалось открыть ссылку".into()
        };
    }
    let p = std::path::Path::new(target);
    if p.is_absolute() && p.is_file() && win::shell_open(target) {
        "приложение запущено".into()
    } else {
        "цель запуска не найдена или недопустима".into()
    }
}

pub fn launch_telegram() -> String {
    if win::shell_open("tg://") {
        return "Telegram открыт через tg://".into();
    }
    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(appdata) = std::env::var("APPDATA") {
        candidates.push(std::path::Path::new(&appdata).join("Telegram Desktop").join("Telegram.exe"));
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        candidates.push(std::path::Path::new(&local).join("Programs").join("Telegram Desktop").join("Telegram.exe"));
        candidates.push(std::path::Path::new(&local).join("Telegram Desktop").join("Telegram.exe"));
    }
    for var in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Ok(dir) = std::env::var(var) {
            candidates.push(std::path::Path::new(&dir).join("Telegram Desktop").join("Telegram.exe"));
        }
    }
    for path in candidates {
        if path.is_file() && win::shell_open(&path.to_string_lossy()) {
            return "Telegram запущен из установленной копии".into();
        }
    }
    if win::shell_open("https://web.telegram.org/a/") {
        return "открыта веб-версия Telegram".into();
    }
    "не удалось запустить Telegram".into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalization_edges() {
        assert_eq!(normalize_abs(0, 0, 1920), 0);
        assert_eq!(normalize_abs(1919, 0, 1920), 65535);
        assert_eq!(normalize_abs(-1920, -1920, 3840), 0);
        let m = normalize_abs(0, -1920, 3840);
        assert!((m - 32776).abs() <= 2, "m={m}");
        assert_eq!(normalize_abs(5000, 0, 1920), 65535);
    }

    #[test]
    fn modifier_mapping() {
        assert_eq!(mod_vk("ctrl"), Some(VK_LCONTROL));
        assert_eq!(mod_vk("Win"), Some(VK_LWIN));
        assert_eq!(mod_vk("bogus"), None);
    }

    #[test]
    fn suspend_and_resume_track_pending_releases() {
        let shared = Arc::new(crate::state::Shared::new(
            crate::model::ConfigV2::default(),
            std::path::PathBuf::from("unused_test_config.json"),
            true, // dry-run: resume never calls SendInput
            None,
        ));
        let mut sink = WinSink::new(false, shared);
        sink.held_keys = vec![VK_LCONTROL, 0x54];
        sink.lmb = true;
        sink.rmb = false;
        sink.mmb = true;
        sink.suspend();
        assert!(sink.held_keys.is_empty() && !sink.lmb && !sink.mmb && !sink.rmb);
        assert_eq!(sink.pending_keys, vec![VK_LCONTROL, 0x54]);
        assert_eq!(sink.pending_buttons, [true, false, true]);
        // A second suspend keeps the first pending set.
        sink.suspend();
        assert_eq!(sink.pending_keys, vec![VK_LCONTROL, 0x54]);
        sink.resume();
        assert!(sink.pending_keys.is_empty());
        assert_eq!(sink.pending_buttons, [false; 3]);
        assert!(!sink.blocked);
    }

    #[test]
    fn driver_failure_falls_back_to_sendinput_and_publishes_error() {
        let shared = Arc::new(crate::state::Shared::new(
            crate::model::ConfigV2::default(),
            std::path::PathBuf::from("unused_test_config.json"),
            true,
            None,
        ));
        let mut sink = WinSink::new(false, shared.clone());
        sink.mouse_backend = MouseBackendKind::Driver;
        sink.driver_mock = true;
        sink.driver_state = "ready";
        sink.lmb = true;
        sink.note_driver_failure("WUDFHost crashed".into());
        assert_eq!(sink.mouse_backend, MouseBackendKind::SendInput);
        assert_eq!(sink.driver_state, "error");
        assert!(!sink.driver_mock);
        assert!(sink.driver.is_none());
        let st = shared.input_backend.lock().unwrap().clone();
        assert_eq!(st.active, "sendinput");
        assert_eq!(st.reason, "driver_error");
        assert_eq!(st.driver_state, "error");
        assert_eq!(st.driver_error.as_deref(), Some("WUDFHost crashed"));
    }

    #[test]
    fn dev_driver_crash_switches_active_driver_to_sendinput() {
        let shared = Arc::new(crate::state::Shared::new(
            crate::model::ConfigV2::default(),
            std::path::PathBuf::from("unused_test_config.json"),
            false,
            None,
        ));
        let mut sink = WinSink::new(true, shared.clone());
        *shared.dev_driver.lock().unwrap() = Some(crate::state::DevDriverOverride {
            present: Some(true),
            fail_send: false,
        });
        sink.update_mouse_backend(true, false, Mode::Normal, false, false, true);
        let up = shared.input_backend.lock().unwrap().clone();
        assert_eq!(up.active, "driver");
        assert_eq!(up.reason, "active");
        assert!(sink.driver_mock);

        // Simulate the driver crashing mid-session: the next guard-loop poll
        // must drop it and continue through SendInput.
        *shared.dev_driver.lock().unwrap() = Some(crate::state::DevDriverOverride {
            present: Some(true),
            fail_send: true,
        });
        sink.update_mouse_backend(true, false, Mode::Normal, false, false, true);
        let down = shared.input_backend.lock().unwrap().clone();
        assert_eq!(down.active, "sendinput");
        assert_eq!(down.reason, "driver_error");
        assert_eq!(down.driver_state, "error");
        assert!(!sink.driver_mock);
        assert_eq!(sink.mouse_backend, MouseBackendKind::SendInput);
    }

    #[test]
    fn virtual_gamepad_bridge_sends_on_change_and_centers_on_disable() {
        use std::sync::atomic::Ordering;
        let shared = Arc::new(crate::state::Shared::new(
            crate::model::ConfigV2::default(),
            std::path::PathBuf::from("unused_test_config.json"),
            false,
            None,
        ));
        let mut sink = WinSink::new(true, shared.clone());
        *shared.dev_driver.lock().unwrap() = Some(crate::state::DevDriverOverride {
            present: Some(true),
            fail_send: false,
        });
        sink.update_mouse_backend(true, false, Mode::Normal, false, false, true);
        assert!(sink.driver_mock && sink.gamepad_available());

        let mut st = ControllerState::default();
        st.lx = 128;
        st.ly = 128;
        st.rx = 128;
        st.ry = 128;
        // Neutral physical state: first call sends one report, second is deduped.
        sink.virtual_gamepad(Some(&st), true);
        assert_eq!(shared.driver_gamepad_sends.load(Ordering::Relaxed), 1);
        assert_eq!(
            *shared.driver_gamepad_last.lock().unwrap(),
            Some(DsmGamepadInput::default())
        );
        sink.virtual_gamepad(Some(&st), true);
        assert_eq!(shared.driver_gamepad_sends.load(Ordering::Relaxed), 1);

        // Button press sends a changed report (with the Cross bit set).
        st.cross = true;
        let expected = gamepad_from_state(&st);
        assert_eq!(expected.buttons, crate::driver::PAD_BTN_CROSS);
        sink.virtual_gamepad(Some(&st), true);
        assert_eq!(shared.driver_gamepad_sends.load(Ordering::Relaxed), 2);
        assert_eq!(
            *shared.driver_gamepad_last.lock().unwrap(),
            Some(expected)
        );

        // Disabling or losing state sends one neutral report and then stops.
        sink.virtual_gamepad(None, false);
        assert_eq!(shared.driver_gamepad_sends.load(Ordering::Relaxed), 3);
        assert_eq!(
            *shared.driver_gamepad_last.lock().unwrap(),
            Some(DsmGamepadInput::default())
        );
        sink.virtual_gamepad(None, false);
        sink.virtual_gamepad(Some(&st), false);
        assert_eq!(shared.driver_gamepad_sends.load(Ordering::Relaxed), 3);

        // Without a driver (or with a mouse-only ABI 1 driver) the bridge is a
        // no-op and never increments the counter.
        sink.virtual_gamepad(None, false);
        *shared.dev_driver.lock().unwrap() = Some(crate::state::DevDriverOverride {
            present: None,
            fail_send: false,
        });
        sink.update_mouse_backend(true, false, Mode::Normal, false, false, true);
        sink.virtual_gamepad(Some(&st), true);
        assert_eq!(shared.driver_gamepad_sends.load(Ordering::Relaxed), 3);
    }

    #[test]
    fn legacy_gamepad_keeps_driver_open_when_mouse_driver_is_off() {
        use std::sync::atomic::Ordering;
        let shared = Arc::new(crate::state::Shared::new(
            crate::model::ConfigV2::default(),
            std::path::PathBuf::from("unused_test_config.json"),
            false,
            None,
        ));
        let mut sink = WinSink::new(true, shared.clone());
        *shared.dev_driver.lock().unwrap() = Some(crate::state::DevDriverOverride {
            present: Some(true),
            fail_send: false,
        });
        sink.set_gamepad_emulation(true);
        // Mouse driver OFF, legacy gamepad ON: the driver stays open (ready)
        // and the virtual gamepad works; the mouse keeps using SendInput.
        sink.update_mouse_backend(false, true, Mode::Normal, false, false, true);
        assert!(sink.driver_mock);
        assert_eq!(sink.driver_state, "ready");
        assert_eq!(sink.mouse_backend, MouseBackendKind::SendInput);
        assert_eq!(sink.gamepad_mode_applied, Some(GAMEPAD_MODE_RUMBLEPAD2));
        let backend = shared.input_backend.lock().unwrap().clone();
        assert_eq!(backend.active, "sendinput");
        assert_eq!(backend.driver_state, "ready");
        // Both features OFF: the driver handle is released.
        sink.update_mouse_backend(false, false, Mode::Normal, false, false, true);
        assert!(!sink.driver_mock);
        assert_eq!(sink.driver_state, "disabled");
        // Switching the desired emulation layout is applied on the next open.
        sink.set_gamepad_emulation(false);
        sink.update_mouse_backend(true, true, Mode::Normal, false, false, true);
        assert!(sink.driver_mock);
        assert_eq!(sink.gamepad_mode_applied, Some(GAMEPAD_MODE_GENERIC));
        assert_eq!(sink.mouse_backend, MouseBackendKind::Driver);
        // Feedback poll with allow=false clears shared rumble even when stale.
        shared.ffb_rumble.store(0x1234, Ordering::Relaxed);
        assert_eq!(sink.poll_gamepad_feedback(false), (0, 0));
        assert_eq!(shared.ffb_rumble.load(Ordering::Relaxed), 0);
    }
}
