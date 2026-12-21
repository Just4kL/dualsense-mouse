//! User-mode input injection (SendInput), system actions (COM Shell dispatch
//! for minimize/restore-all) and application launchers. No DLL injection, no
//! drivers, no hooks.

use crate::engine2::DoomOutput;
use crate::log;
use crate::model::{CursorModeV2, DoomSettings, MouseButtonName};
use crate::win;
use std::ffi::c_void;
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
        }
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
        if self.inject && !self.send_mouse(0, 0, 0, flag) && !down {
            // The button-up was rejected (e.g. an elevated window took focus
            // between guard polls): replay it on resume so it cannot stick.
            self.pending_buttons[idx] = true;
        }
    }

    fn wheel(&mut self, vertical: bool, delta: i32) {
        if delta == 0 {
            return;
        }
        if self.inject {
            let flag = if vertical { MOUSEEVENTF_WHEEL } else { MOUSEEVENTF_HWHEEL };
            self.send_mouse(0, 0, delta as u32, flag);
        }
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
        if self.lmb {
            self.lmb = false;
            if self.inject {
                self.send_mouse(0, 0, 0, MOUSEEVENTF_LEFTUP);
            }
        }
        if self.rmb {
            self.rmb = false;
            if self.inject {
                self.send_mouse(0, 0, 0, MOUSEEVENTF_RIGHTUP);
            }
        }
        if self.mmb {
            self.mmb = false;
            if self.inject {
                self.send_mouse(0, 0, 0, MOUSEEVENTF_MIDDLEUP);
            }
        }
        self.pending_keys.clear();
        self.pending_buttons = [false; 3];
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
        // S_OK / S_FALSE / RPC_E_CHANGED_MODE are all fine on this thread.
        let _ = windows_sys::Win32::System::Com::CoInitializeEx(std::ptr::null(), 0x2);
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
}
