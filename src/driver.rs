//! User-mode client for the optional DSM Virtual HID driver (UMDF 2 + VHF,
//! sources and signed package live in `driver/`). The driver is never required:
//! when it is absent or fails, input automatically continues via SendInput.
//!
//! Protocol (shared with `driver/dsm_vmouse_ioctl.h`):
//! * device interface `GUID_DEVINTERFACE_DSM_VMOUSE`;
//! * `IOCTL_DSM_VMOUSE_PING` (returns ABI version u32; 1 = mouse only,
//!   2 = mouse + legacy HID gamepad, 3 = gamepad emulation modes + FFB);
//! * `IOCTL_DSM_VMOUSE_INPUT` (12-byte `DsmMouseInput`: relative dx/dy,
//!   button bitmask, wheel/hwheel notches in WHEEL_DELTA=120 units);
//! * `IOCTL_DSM_VMOUSE_GAMEPAD` (16-byte `DsmGamepadInput`: 16 buttons, POV
//!   hat, six 16-bit absolute axes; available when ABI >= 2);
//! * `IOCTL_DSM_VMOUSE_RESET` (release every mouse button + center gamepad);
//! * `IOCTL_DSM_VMOUSE_SET_MODE` / `GET_MODE` (ABI 3: gamepad emulation mode —
//!   0 = generic 6-axis/16-button HID gamepad, 1 = Logitech RumblePad 2
//!   compatible gamepad with HID PID force feedback);
//! * `IOCTL_DSM_VMOUSE_GET_FEEDBACK` (ABI 3: 8-byte `DsmFeedback` with the
//!   rumble strengths decoded from legacy games' force-feedback reports).
//!
//! When the driver is not installed, its device cannot be opened or an IOCTL
//! fails, the caller falls back to `SendInput` — the app never requires the
//! driver to work. An older driver (ABI 1) still works for mouse input; the
//! gamepad bridge is simply unavailable until the package is updated.

use std::ffi::c_void;
use windows_sys::core::GUID;
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW,
    SetupDiGetDeviceInterfaceDetailW, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, HDEVINFO,
    SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::IO::DeviceIoControl;

/// `{6b1f9c2e-3d4a-4c8b-9f61-2a7d5e0c8a41}` — keep in sync with
/// `driver/dsm_vmouse_ioctl.h` and `driver/vmouse/dsmvmouse.inf`.
pub const GUID_DEVINTERFACE_DSM_VMOUSE: GUID =
    GUID::from_u128(0x6b1f9c2e_3d4a_4c8b_9f61_2a7d5e0c8a41);

/// Newest ABI version supported by the application (`IOCTL_DSM_VMOUSE_PING`).
pub const DRIVER_ABI_VERSION: u32 = 3;
/// Oldest driver ABI still accepted: ABI 1 is a mouse-only 1.0.x driver.
pub const DRIVER_ABI_MIN_VERSION: u32 = 1;
/// First ABI with the HID Game Pad collection and GAMEPAD IOCTL.
pub const DRIVER_ABI_GAMEPAD_VERSION: u32 = 2;
/// First ABI with gamepad emulation modes and force-feedback readback.
pub const DRIVER_ABI_FEEDBACK_VERSION: u32 = 3;

const FILE_DEVICE_DSM_VMOUSE: u32 = 0x22; // FILE_DEVICE_UNKNOWN

const fn ctl_code(function: u32) -> u32 {
    // METHOD_BUFFERED (0), FILE_ANY_ACCESS (0)
    (FILE_DEVICE_DSM_VMOUSE << 16) | (function << 2)
}

pub const IOCTL_DSM_VMOUSE_PING: u32 = ctl_code(0x800);
pub const IOCTL_DSM_VMOUSE_INPUT: u32 = ctl_code(0x801);
pub const IOCTL_DSM_VMOUSE_RESET: u32 = ctl_code(0x802);
pub const IOCTL_DSM_VMOUSE_GAMEPAD: u32 = ctl_code(0x803);
pub const IOCTL_DSM_VMOUSE_SET_MODE: u32 = ctl_code(0x804);
#[allow(dead_code)]
pub const IOCTL_DSM_VMOUSE_GET_MODE: u32 = ctl_code(0x805);
pub const IOCTL_DSM_VMOUSE_GET_FEEDBACK: u32 = ctl_code(0x806);

/// Gamepad emulation modes for `IOCTL_DSM_VMOUSE_SET_MODE` / `GET_MODE`.
pub const GAMEPAD_MODE_GENERIC: u32 = 0;
pub const GAMEPAD_MODE_RUMBLEPAD2: u32 = 1;

/// `struct dsm_vmouse_feedback` from `driver/dsm_vmouse_ioctl.h` (8 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DsmFeedback {
    /// 0..255 heavy/low-frequency motor (left), from Constant/Ramp effects.
    pub strong: u8,
    /// 0..255 light/high-frequency motor (right), from Periodic effects.
    pub weak: u8,
    /// 1 when at least one effect is running.
    pub active: u8,
    pub flags: u8,
    /// Increments whenever strong/weak/active change.
    pub sequence: u32,
}

const _: () = assert!(std::mem::size_of::<DsmFeedback>() == 8);

pub const BTN_LEFT: u8 = 1 << 0;
pub const BTN_RIGHT: u8 = 1 << 1;
pub const BTN_MIDDLE: u8 = 1 << 2;
#[allow(dead_code)]
pub const BTN_BACK: u8 = 1 << 3;
#[allow(dead_code)]
pub const BTN_FORWARD: u8 = 1 << 4;

/// Hat/POV values of the virtual HID gamepad (`DSM_HAT_*` in the header).
pub const HAT_UP: u8 = 0;
pub const HAT_UP_RIGHT: u8 = 1;
pub const HAT_RIGHT: u8 = 2;
pub const HAT_DOWN_RIGHT: u8 = 3;
pub const HAT_DOWN: u8 = 4;
pub const HAT_DOWN_LEFT: u8 = 5;
pub const HAT_LEFT: u8 = 6;
pub const HAT_UP_LEFT: u8 = 7;
pub const HAT_CENTERED: u8 = 8;

#[allow(dead_code)]
pub const GAMEPAD_AXIS_MIN: u16 = 0;
pub const GAMEPAD_AXIS_MID: u16 = 32768;
#[allow(dead_code)]
pub const GAMEPAD_AXIS_MAX: u16 = 65535;

/// Logical button bits of the virtual gamepad (HID Buttons 1..16 = bits 0..15).
/// Layout chosen for legacy DirectInput games: face buttons first in Xbox-like
/// order (A=Cross, B=Circle, X=Square, Y=Triangle), then shoulders/triggers,
/// menu buttons, stick clicks, PS, touchpad and mute.
pub const PAD_BTN_CROSS: u16 = 1 << 0;
pub const PAD_BTN_CIRCLE: u16 = 1 << 1;
pub const PAD_BTN_SQUARE: u16 = 1 << 2;
pub const PAD_BTN_TRIANGLE: u16 = 1 << 3;
pub const PAD_BTN_L1: u16 = 1 << 4;
pub const PAD_BTN_R1: u16 = 1 << 5;
pub const PAD_BTN_L2: u16 = 1 << 6;
pub const PAD_BTN_R2: u16 = 1 << 7;
pub const PAD_BTN_CREATE: u16 = 1 << 8;
pub const PAD_BTN_OPTIONS: u16 = 1 << 9;
pub const PAD_BTN_L3: u16 = 1 << 10;
pub const PAD_BTN_R3: u16 = 1 << 11;
pub const PAD_BTN_PS: u16 = 1 << 12;
pub const PAD_BTN_TOUCHPAD: u16 = 1 << 13;
pub const PAD_BTN_MUTE: u16 = 1 << 14;

/// `struct dsm_vmouse_input` from `driver/dsm_vmouse_ioctl.h` (12 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DsmMouseInput {
    /// Relative movement in pixels (HID logical units).
    pub dx: i32,
    pub dy: i32,
    /// Bitmask of `BTN_*` (absolute state: buttons not set are released).
    pub buttons: u8,
    /// Vertical wheel delta (WHEEL_DELTA units, -120..=120 per report).
    pub wheel: i8,
    /// Horizontal wheel delta (WHEEL_DELTA units).
    pub hwheel: i8,
    /// Reserved flags (must be 0).
    pub flags: u8,
}

const _: () = assert!(std::mem::size_of::<DsmMouseInput>() == 12);

/// `struct dsm_vmouse_gamepad_input` from `driver/dsm_vmouse_ioctl.h`
/// (16 bytes, HID Report ID 2).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DsmGamepadInput {
    /// Buttons 1..16 (bit 0 = Button 1). See `PAD_BTN_*`.
    pub buttons: u16,
    /// POV hat: `HAT_*` (0..7 clockwise from up, 8 = centered/null).
    pub hat: u8,
    /// Reserved (must be 0).
    pub flags: u8,
    /// Six absolute 16-bit axes, 0..=65535, center `GAMEPAD_AXIS_MID`.
    /// Mapping used by `gamepad_from_state`: X=LX, Y=LY, Z=RX, Rx=RY,
    /// Ry=L2 trigger, Rz=R2 trigger.
    pub x: u16,
    pub y: u16,
    pub z: u16,
    pub rx: u16,
    pub ry: u16,
    pub rz: u16,
}

impl Default for DsmGamepadInput {
    /// Neutral state: no buttons, centered hat, sticks centered, triggers at
    /// rest (0). Matches `gamepad_from_state` for a neutral controller, so a
    /// disabled/unplugged/suspended bridge never reports half-pressed triggers.
    fn default() -> Self {
        Self {
            buttons: 0,
            hat: HAT_CENTERED,
            flags: 0,
            x: GAMEPAD_AXIS_MID,
            y: GAMEPAD_AXIS_MID,
            z: GAMEPAD_AXIS_MID,
            rx: GAMEPAD_AXIS_MID,
            ry: 0,
            rz: 0,
        }
    }
}

const _: () = assert!(std::mem::size_of::<DsmGamepadInput>() == 16);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DriverError {
    NotInstalled,
    Open(u32),
    Ping(u32),
    Send(u32),
    /// The driver answered PING but reports an ABI version outside
    /// `DRIVER_ABI_MIN_VERSION..=DRIVER_ABI_VERSION`.
    Abi { expected: u32, got: u32 },
    /// The installed driver is ABI 1 (mouse only) and cannot accept gamepad
    /// reports; update the driver package to 1.1.x.
    GamepadUnsupported,
}

fn win32_hint(code: u32) -> &'static str {
    match code {
        2 | 3 => " (путь или файл не найден)",
        5 => " (доступ запрещён: ACL/антивирус)",
        31 => " (устройство недоступно)",
        1167 => " (устройство отключено или перезапускается)",
        _ => "",
    }
}

impl DriverError {
    pub fn describe(&self) -> String {
        match self {
            DriverError::NotInstalled => "устройство драйвера не найдено".to_string(),
            DriverError::Open(c) => {
                format!("не удалось открыть устройство драйвера (код {c}){}", win32_hint(*c))
            }
            DriverError::Ping(c) => {
                format!("драйвер не ответил на PING (код {c}){}", win32_hint(*c))
            }
            DriverError::Send(c) => {
                format!("драйвер отклонил ввод (код {c}){}", win32_hint(*c))
            }
            DriverError::Abi { expected, got } => format!(
                "несовместимая версия ABI драйвера: поддерживается {DRIVER_ABI_MIN_VERSION}..={expected}, получено {got}"
            ),
            DriverError::GamepadUnsupported => {
                "установленный драйвер не поддерживает виртуальный геймпад (нужен драйвер 1.1.0+, ABI 2)".to_string()
            }
        }
    }
}

/// Whether a driver ABI version can be used by this application.
pub fn abi_supported(version: u32) -> bool {
    (DRIVER_ABI_MIN_VERSION..=DRIVER_ABI_VERSION).contains(&version)
}

/// An open handle to the virtual mouse driver.
pub struct DriverMouse {
    handle: HANDLE,
    pub version: u32,
}

unsafe impl Send for DriverMouse {}

impl DriverMouse {
    /// Find the driver's device interface, open it and verify the ABI with
    /// `IOCTL_DSM_VMOUSE_PING`. Never panics; returns `NotInstalled` when the
    /// driver is absent (the normal case).
    pub fn open() -> Result<DriverMouse, DriverError> {
        unsafe {
            let set: HDEVINFO = SetupDiGetClassDevsW(
                &GUID_DEVINTERFACE_DSM_VMOUSE,
                std::ptr::null(),
                std::ptr::null_mut(),
                DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
            );
            if set == 0 || set == -1isize {
                return Err(DriverError::NotInstalled);
            }
            let mut handle: Option<HANDLE> = None;
            let mut last_open_err: Option<u32> = None;
            let mut index: u32 = 0;
            loop {
                let mut iface: SP_DEVICE_INTERFACE_DATA = std::mem::zeroed();
                iface.cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32;
                if SetupDiEnumDeviceInterfaces(
                    set,
                    std::ptr::null(),
                    &GUID_DEVINTERFACE_DSM_VMOUSE,
                    index,
                    &mut iface,
                ) == 0
                {
                    break;
                }
                index += 1;
                let mut needed: u32 = 0;
                let _ = SetupDiGetDeviceInterfaceDetailW(
                    set,
                    &iface,
                    std::ptr::null_mut(),
                    0,
                    &mut needed,
                    std::ptr::null_mut(),
                );
                if needed < 8 || needed > 16 * 1024 {
                    continue;
                }
                let mut buf: Vec<u8> = vec![0u8; needed as usize + std::mem::size_of::<usize>()];
                let detail = buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
                (*detail).cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
                if SetupDiGetDeviceInterfaceDetailW(
                    set,
                    &iface,
                    detail,
                    buf.len() as u32,
                    &mut needed,
                    std::ptr::null_mut(),
                ) == 0
                {
                    continue;
                }
                let path_ptr = std::ptr::addr_of!((*detail).DevicePath) as *const u16;
                // Bound the scan by the actual allocation: a driver returning a
                // non-NUL-terminated path must never cause an out-of-bounds read.
                let off = (path_ptr as usize).saturating_sub(buf.as_ptr() as usize);
                let max_units = (buf.len().saturating_sub(off) / 2).min(2048);
                let mut len = 0usize;
                while len < max_units && *path_ptr.add(len) != 0 {
                    len += 1;
                }
                let mut path = std::slice::from_raw_parts(path_ptr, len).to_vec();
                path.push(0);
                let h = CreateFileW(
                    path.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    std::ptr::null_mut(),
                );
                if h == INVALID_HANDLE_VALUE || h.is_null() {
                    last_open_err = Some(GetLastError());
                    continue;
                }
                handle = Some(h);
                break;
            }
            SetupDiDestroyDeviceInfoList(set);
            let Some(h) = handle else {
                return Err(match last_open_err {
                    Some(c) => DriverError::Open(c),
                    None => DriverError::NotInstalled,
                });
            };
            let mut version: u32 = 0;
            let mut ret: u32 = 0;
            let ok = DeviceIoControl(
                h,
                IOCTL_DSM_VMOUSE_PING,
                std::ptr::null(),
                0,
                &mut version as *mut u32 as *mut c_void,
                4,
                &mut ret,
                std::ptr::null_mut(),
            );
            if ok == 0 || ret < 4 {
                let err = GetLastError();
                CloseHandle(h);
                return Err(DriverError::Ping(err));
            }
            if !abi_supported(version) {
                CloseHandle(h);
                return Err(DriverError::Abi {
                    expected: DRIVER_ABI_VERSION,
                    got: version,
                });
            }
            Ok(DriverMouse { handle: h, version })
        }
    }

    /// True when the driver includes the HID Game Pad collection and accepts
    /// `IOCTL_DSM_VMOUSE_GAMEPAD` (ABI 2 = driver 1.1.x).
    pub fn supports_gamepad(&self) -> bool {
        self.version >= DRIVER_ABI_GAMEPAD_VERSION
    }

    /// True when the driver supports emulation modes and force-feedback
    /// readback (ABI 3 = driver 1.2.x).
    pub fn supports_feedback(&self) -> bool {
        self.version >= DRIVER_ABI_FEEDBACK_VERSION
    }

    fn ioctl_u32_in(&self, code: u32, value: u32) -> Result<(), DriverError> {
        let mut ret: u32 = 0;
        let v = value;
        let ok = unsafe {
            DeviceIoControl(
                self.handle,
                code,
                &v as *const u32 as *const c_void,
                std::mem::size_of::<u32>() as u32,
                std::ptr::null_mut(),
                0,
                &mut ret,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            Err(DriverError::Send(unsafe { GetLastError() }))
        } else {
            Ok(())
        }
    }

    #[allow(dead_code)]
    fn ioctl_u32_out(&self, code: u32) -> Result<u32, DriverError> {
        let mut value: u32 = 0;
        let mut ret: u32 = 0;
        let ok = unsafe {
            DeviceIoControl(
                self.handle,
                code,
                std::ptr::null(),
                0,
                &mut value as *mut u32 as *mut c_void,
                std::mem::size_of::<u32>() as u32,
                &mut ret,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 || ret < 4 {
            Err(DriverError::Send(unsafe { GetLastError() }))
        } else {
            Ok(value)
        }
    }

    /// Select the virtual gamepad emulation mode (ABI 3+): generic HID or
    /// Logitech RumblePad 2 with force feedback. The driver recreates its VHF
    /// child device, so the next report re-enumerates the new layout.
    pub fn set_gamepad_mode(&self, mode: u32) -> Result<(), DriverError> {
        if !self.supports_feedback() {
            return Err(DriverError::GamepadUnsupported);
        }
        if mode != GAMEPAD_MODE_GENERIC && mode != GAMEPAD_MODE_RUMBLEPAD2 {
            return Ok(());
        }
        self.ioctl_u32_in(IOCTL_DSM_VMOUSE_SET_MODE, mode)
    }

    /// Read the current gamepad emulation mode (ABI 3+).
    #[allow(dead_code)]
    pub fn gamepad_mode(&self) -> Result<u32, DriverError> {
        if !self.supports_feedback() {
            return Err(DriverError::GamepadUnsupported);
        }
        self.ioctl_u32_out(IOCTL_DSM_VMOUSE_GET_MODE)
    }

    /// Read the rumble strengths requested by legacy games via HID PID force
    /// feedback (ABI 3+). Generic mode reports zeroes.
    pub fn feedback(&self) -> Result<DsmFeedback, DriverError> {
        if !self.supports_feedback() {
            return Err(DriverError::GamepadUnsupported);
        }
        let mut fb = DsmFeedback::default();
        let mut ret: u32 = 0;
        let ok = unsafe {
            DeviceIoControl(
                self.handle,
                IOCTL_DSM_VMOUSE_GET_FEEDBACK,
                std::ptr::null(),
                0,
                &mut fb as *mut DsmFeedback as *mut c_void,
                std::mem::size_of::<DsmFeedback>() as u32,
                &mut ret,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 || ret < std::mem::size_of::<DsmFeedback>() as u32 {
            Err(DriverError::Send(unsafe { GetLastError() }))
        } else {
            Ok(fb)
        }
    }

    /// Send one 12-byte input report to the driver.
    pub fn send(&self, input: &DsmMouseInput) -> Result<(), DriverError> {
        let mut ret: u32 = 0;
        let ok = unsafe {
            DeviceIoControl(
                self.handle,
                IOCTL_DSM_VMOUSE_INPUT,
                input as *const DsmMouseInput as *const c_void,
                std::mem::size_of::<DsmMouseInput>() as u32,
                std::ptr::null_mut(),
                0,
                &mut ret,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            Err(DriverError::Send(unsafe { GetLastError() }))
        } else {
            Ok(())
        }
    }

    /// Send one 16-byte absolute HID Game Pad report (ABI 2+).
    pub fn send_gamepad(&self, input: &DsmGamepadInput) -> Result<(), DriverError> {
        if !self.supports_gamepad() {
            return Err(DriverError::GamepadUnsupported);
        }
        let mut ret: u32 = 0;
        let ok = unsafe {
            DeviceIoControl(
                self.handle,
                IOCTL_DSM_VMOUSE_GAMEPAD,
                input as *const DsmGamepadInput as *const c_void,
                std::mem::size_of::<DsmGamepadInput>() as u32,
                std::ptr::null_mut(),
                0,
                &mut ret,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            Err(DriverError::Send(unsafe { GetLastError() }))
        } else {
            Ok(())
        }
    }

    /// Health check used by the engine guard loop: verify that the driver
    /// still answers `IOCTL_DSM_VMOUSE_PING` with the expected ABI version.
    /// Returns an error immediately if WUDFHost crashed or the device stopped.
    pub fn ping(&self) -> Result<u32, DriverError> {
        let mut version: u32 = 0;
        let mut ret: u32 = 0;
        let ok = unsafe {
            DeviceIoControl(
                self.handle,
                IOCTL_DSM_VMOUSE_PING,
                std::ptr::null(),
                0,
                &mut version as *mut u32 as *mut c_void,
                4,
                &mut ret,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 || ret < 4 {
            return Err(DriverError::Ping(unsafe { GetLastError() }));
        }
        if !abi_supported(version) {
            return Err(DriverError::Abi {
                expected: DRIVER_ABI_VERSION,
                got: version,
            });
        }
        Ok(version)
    }

    /// Release every button held by the virtual mouse.
    pub fn reset(&self) -> Result<(), DriverError> {
        let mut ret: u32 = 0;
        let ok = unsafe {
            DeviceIoControl(
                self.handle,
                IOCTL_DSM_VMOUSE_RESET,
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
                0,
                &mut ret,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            Err(DriverError::Send(unsafe { GetLastError() }))
        } else {
            Ok(())
        }
    }
}

impl Drop for DriverMouse {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.handle);
        }
    }
}

// ---------------------------------------------------------------------------
// Pure encoding helpers (unit-tested without a driver)
// ---------------------------------------------------------------------------

pub fn buttons_mask(lmb: bool, rmb: bool, mmb: bool) -> u8 {
    (if lmb { BTN_LEFT } else { 0 })
        | (if rmb { BTN_RIGHT } else { 0 })
        | (if mmb { BTN_MIDDLE } else { 0 })
}

pub fn move_input(dx: i32, dy: i32) -> DsmMouseInput {
    DsmMouseInput { dx, dy, ..DsmMouseInput::default() }
}

pub fn button_input(mask: u8) -> DsmMouseInput {
    DsmMouseInput { buttons: mask, ..DsmMouseInput::default() }
}

/// Wheel event clamped to one HID report (-120..=120 WHEEL_DELTA units).
pub fn wheel_input(vertical: bool, delta: i32) -> DsmMouseInput {
    let d = delta.clamp(-120, 120) as i8;
    if vertical {
        DsmMouseInput { wheel: d, ..DsmMouseInput::default() }
    } else {
        DsmMouseInput { hwheel: d, ..DsmMouseInput::default() }
    }
}

/// Split a large relative move into HID-sized chunks (each |dx|,|dy| <= 32767).
pub fn split_move(dx: i32, dy: i32) -> Vec<(i32, i32)> {
    let chunks = |v: u32| -> u32 {
        if v == 0 {
            0
        } else {
            (v - 1) / 32767 + 1
        }
    };
    let steps = chunks(dx.unsigned_abs()).max(chunks(dy.unsigned_abs())).max(1) as i64;
    let mut out = Vec::new();
    let mut rem_x = dx as i64;
    let mut rem_y = dy as i64;
    for i in 0..steps {
        let n = steps - i;
        let sx = (rem_x / n) as i32;
        let sy = (rem_y / n) as i32;
        rem_x -= sx as i64;
        rem_y -= sy as i64;
        if sx != 0 || sy != 0 {
            out.push((sx, sy));
        }
    }
    out
}

/// Split a wheel delta into reports of at most 120 units each.
pub fn split_wheel(delta: i32) -> Vec<i32> {
    let mut out = Vec::new();
    let mut rem = delta;
    while rem != 0 {
        let step = rem.clamp(-120, 120);
        out.push(step);
        rem -= step;
    }
    out
}

// ---------------------------------------------------------------------------
// Physical controller -> virtual HID Game Pad mapping (ABI 2)
// ---------------------------------------------------------------------------

/// Map an 8-bit stick axis (0..=255, 128 neutral) to the 16-bit HID range.
/// Exact endpoints: 0 -> 0, 128 -> 32768, 255 -> 65535.
pub fn stick_axis(raw: u8) -> u16 {
    if raw <= 128 {
        raw as u16 * 256
    } else {
        let delta = (raw - 128) as u32;
        32768 + ((delta * 32767 + 63) / 127) as u16
    }
}

/// Map an 8-bit analog trigger (0..=255, resting at 0) to 0..=65535.
pub fn trigger_axis(raw: u8) -> u16 {
    raw as u16 * 257
}

/// D-pad buttons -> HID POV hat (0=N,1=NE,2=E,3=SE,4=S,5=SW,6=W,7=NW,
/// 8=centered; opposite directions held together cancel out).
pub fn dpad_hat(up: bool, right: bool, down: bool, left: bool) -> u8 {
    let dx = right as i8 - left as i8;
    let dy = down as i8 - up as i8;
    match (dx, dy) {
        (0, -1) => HAT_UP,
        (1, -1) => HAT_UP_RIGHT,
        (1, 0) => HAT_RIGHT,
        (1, 1) => HAT_DOWN_RIGHT,
        (0, 1) => HAT_DOWN,
        (-1, 1) => HAT_DOWN_LEFT,
        (-1, 0) => HAT_LEFT,
        (-1, -1) => HAT_UP_LEFT,
        _ => HAT_CENTERED,
    }
}

/// Map a decoded DualSense/DualShock/Xbox state to the standard HID gamepad
/// layout exposed by the DSM driver (Report ID 2).
pub fn gamepad_from_state(st: &crate::dualsense::ControllerState) -> DsmGamepadInput {
    let mut buttons = 0u16;
    if st.cross {
        buttons |= PAD_BTN_CROSS;
    }
    if st.circle {
        buttons |= PAD_BTN_CIRCLE;
    }
    if st.square {
        buttons |= PAD_BTN_SQUARE;
    }
    if st.triangle {
        buttons |= PAD_BTN_TRIANGLE;
    }
    if st.l1 {
        buttons |= PAD_BTN_L1;
    }
    if st.r1 {
        buttons |= PAD_BTN_R1;
    }
    if st.l2_digital || st.l2 >= 128 {
        buttons |= PAD_BTN_L2;
    }
    if st.r2_digital || st.r2 >= 128 {
        buttons |= PAD_BTN_R2;
    }
    if st.create {
        buttons |= PAD_BTN_CREATE;
    }
    if st.options {
        buttons |= PAD_BTN_OPTIONS;
    }
    if st.l3 {
        buttons |= PAD_BTN_L3;
    }
    if st.r3 {
        buttons |= PAD_BTN_R3;
    }
    if st.ps {
        buttons |= PAD_BTN_PS;
    }
    if st.touchpad_click {
        buttons |= PAD_BTN_TOUCHPAD;
    }
    if st.mute {
        buttons |= PAD_BTN_MUTE;
    }
    DsmGamepadInput {
        buttons,
        hat: dpad_hat(st.dpad_up, st.dpad_right, st.dpad_down, st.dpad_left),
        flags: 0,
        x: stick_axis(st.lx),
        y: stick_axis(st.ly),
        z: stick_axis(st.rx),
        rx: stick_axis(st.ry),
        ry: trigger_axis(st.l2),
        rz: trigger_axis(st.r2),
    }
}

// ---------------------------------------------------------------------------
// Backend status shared with the UI / engine
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseBackendKind {
    SendInput,
    Driver,
}

impl MouseBackendKind {
    pub fn as_str(self) -> &'static str {
        match self {
            MouseBackendKind::SendInput => "sendinput",
            MouseBackendKind::Driver => "driver",
        }
    }
}

/// Snapshot of the mouse input backend for logs / web UI.
#[derive(Clone, Debug)]
pub struct InputBackendStatus {
    /// Effective backend: "sendinput" or "driver".
    pub active: String,
    /// User preference (`app.mouse_driver`): "auto" or "off".
    pub pref: String,
    /// Driver availability: "active" | "ready" | "not_installed" | "error" | "disabled".
    pub driver_state: String,
    /// Why the effective backend is what it is:
    /// "active" | "driver_disabled" | "driver_not_installed" | "driver_error" |
    /// "anticheat" | "anticheat_scan" | "guard" | "mode" | "dry_run" | "starting".
    pub reason: String,
    pub driver_version: Option<u32>,
    pub driver_error: Option<String>,
    /// True when the dev hook simulates the driver (no real device involved).
    pub mock: bool,
}

impl Default for InputBackendStatus {
    fn default() -> Self {
        Self {
            active: "sendinput".into(),
            pref: "auto".into(),
            driver_state: "not_installed".into(),
            reason: "starting".into(),
            driver_version: None,
            driver_error: None,
            mock: false,
        }
    }
}

/// Pure backend decision used by `WinSink::update_mouse_backend` and tests.
/// Returns `(use_driver, reason)`.
pub fn choose_backend(
    pref_driver: bool,
    dry_run: bool,
    driver_ready: bool,
    driver_error: Option<&str>,
    guard_blocked: bool,
    mode_allows_driver: bool,
    anticheat_active: bool,
    scan_ok: bool,
) -> (bool, &'static str) {
    if dry_run {
        return (false, "dry_run");
    }
    if !pref_driver {
        return (false, "driver_disabled");
    }
    if guard_blocked {
        return (false, "guard");
    }
    // Anti-cheat always wins over the driver, including the Passive mode the
    // watcher enters for the default policy (reason is then "anticheat").
    if anticheat_active {
        return (false, "anticheat");
    }
    if !scan_ok {
        return (false, "anticheat_scan");
    }
    if !mode_allows_driver {
        return (false, "mode");
    }
    if driver_error.is_some() {
        return (false, "driver_error");
    }
    if !driver_ready {
        return (false, "driver_not_installed");
    }
    (true, "active")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_constants_match_driver_header() {
        // Must match driver/dsm_vmouse_ioctl.h — parse the actual header so
        // the two sides cannot drift silently.
        assert_eq!(IOCTL_DSM_VMOUSE_PING, 0x0022_2000);
        assert_eq!(IOCTL_DSM_VMOUSE_INPUT, 0x0022_2004);
        assert_eq!(IOCTL_DSM_VMOUSE_RESET, 0x0022_2008);
        assert_eq!(IOCTL_DSM_VMOUSE_GAMEPAD, 0x0022_200C);
        assert_eq!(IOCTL_DSM_VMOUSE_SET_MODE, 0x0022_2010);
        assert_eq!(IOCTL_DSM_VMOUSE_GET_MODE, 0x0022_2014);
        assert_eq!(IOCTL_DSM_VMOUSE_GET_FEEDBACK, 0x0022_2018);
        assert_eq!(std::mem::size_of::<DsmMouseInput>(), 12);
        assert_eq!(std::mem::size_of::<DsmGamepadInput>(), 16);
        assert_eq!(std::mem::size_of::<DsmFeedback>(), 8);
        assert_eq!(GUID_DEVINTERFACE_DSM_VMOUSE.data1, 0x6b1f9c2e);
        assert_eq!(GUID_DEVINTERFACE_DSM_VMOUSE.data2, 0x3d4a);
        assert_eq!(GUID_DEVINTERFACE_DSM_VMOUSE.data3, 0x4c8b);
        assert_eq!(GUID_DEVINTERFACE_DSM_VMOUSE.data4, [0x9f, 0x61, 0x2a, 0x7d, 0x5e, 0x0c, 0x8a, 0x41]);
        assert_eq!(DRIVER_ABI_VERSION, 3);
        assert_eq!(DRIVER_ABI_MIN_VERSION, 1);
        assert_eq!(DRIVER_ABI_GAMEPAD_VERSION, 2);
        assert_eq!(DRIVER_ABI_FEEDBACK_VERSION, 3);
        assert_eq!((GAMEPAD_MODE_GENERIC, GAMEPAD_MODE_RUMBLEPAD2), (0, 1));
        assert!(abi_supported(1));
        assert!(abi_supported(2));
        assert!(abi_supported(3));
        assert!(!abi_supported(0));
        assert!(!abi_supported(4));

        let header = include_str!("../driver/dsm_vmouse_ioctl.h");
        let flat = header.replace("\\\r\n", " ").replace("\\\n", " ");
        let norm: String = flat.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(norm.contains("0x6b1f9c2e, 0x3d4a, 0x4c8b, 0x9f, 0x61, 0x2a, 0x7d, 0x5e, 0x0c, 0x8a, 0x41"), "header GUID differs");
        assert!(norm.contains("#define DSM_VMOUSE_ABI_VERSION 3u"));
        assert!(norm.contains("#define DSM_VMOUSE_ABI_MIN_VERSION 1u"));
        assert!(norm.contains("#define DSM_VMOUSE_ABI_GAMEPAD_VERSION 2u"));
        assert!(norm.contains("#define DSM_VMOUSE_ABI_FEEDBACK_VERSION 3u"));
        assert!(norm.contains("#define DSM_VMOUSE_CTL_CODE(function) (((0x22u) << 16) | (((function) & 0x0FFFu) << 2))"));
        assert!(norm.contains("#define IOCTL_DSM_VMOUSE_PING DSM_VMOUSE_CTL_CODE(0x800)"));
        assert!(norm.contains("#define IOCTL_DSM_VMOUSE_INPUT DSM_VMOUSE_CTL_CODE(0x801)"));
        assert!(norm.contains("#define IOCTL_DSM_VMOUSE_RESET DSM_VMOUSE_CTL_CODE(0x802)"));
        assert!(norm.contains("#define IOCTL_DSM_VMOUSE_GAMEPAD DSM_VMOUSE_CTL_CODE(0x803)"));
        assert!(norm.contains("#define IOCTL_DSM_VMOUSE_SET_MODE DSM_VMOUSE_CTL_CODE(0x804)"));
        assert!(norm.contains("#define IOCTL_DSM_VMOUSE_GET_MODE DSM_VMOUSE_CTL_CODE(0x805)"));
        assert!(norm.contains("#define IOCTL_DSM_VMOUSE_GET_FEEDBACK DSM_VMOUSE_CTL_CODE(0x806)"));
        assert!(norm.contains("#define DSM_GAMEPAD_MODE_GENERIC 0u"));
        assert!(norm.contains("#define DSM_GAMEPAD_MODE_RUMBLEPAD2 1u"));
        assert!(norm.contains("#define DSM_HAT_CENTERED 8u"));
        assert!(norm.contains("#define DSM_GAMEPAD_AXIS_MID 32768u"));
        for (name, bit) in [
            ("DSM_BTN_LEFT", "0x01u"),
            ("DSM_BTN_RIGHT", "0x02u"),
            ("DSM_BTN_MIDDLE", "0x04u"),
            ("DSM_BTN_BACK", "0x08u"),
            ("DSM_BTN_FORWARD", "0x10u"),
        ] {
            assert!(norm.contains(&format!("#define {name} {bit}")), "header missing {name}");
        }
        // Packed 12-byte structure with the same field order as DsmMouseInput.
        let packed = norm.contains("#pragma pack(push, 1) typedef struct _DSM_VMOUSE_INPUT { /* Relative movement in HID units (the driver clamps each report to +-32767). */ INT32 dx; INT32 dy; /* Absolute button state: a bit set = button held, clear = released. */ UINT8 buttons; /* Wheel / horizontal wheel in WHEEL_DELTA units (typically +-120 per notch). */ INT8 wheel; INT8 hwheel; /* Reserved, must be 0. */ UINT8 flags; } DSM_VMOUSE_INPUT");
        assert!(packed, "header struct layout changed");
        // Gamepad struct: 2 + 1 + 1 + 6*2 = 16 bytes, same order as DsmGamepadInput.
        let pad_packed = norm.contains("typedef struct _DSM_VMOUSE_GAMEPAD_INPUT { UINT16 buttons; /* DSM_HAT_* (0..8); values above 8 are rejected with STATUS_INVALID_PARAMETER. */ UINT8 hat; /* Reserved, must be 0. */ UINT8 flags; UINT16 x; UINT16 y; UINT16 z; UINT16 rx; UINT16 ry; UINT16 rz; } DSM_VMOUSE_GAMEPAD_INPUT");
        assert!(pad_packed, "header gamepad struct layout changed");
        // Sizes: 4 + 4 + 1 + 1 + 1 + 1 = 12 bytes; 2 + 1 + 1 + 6*2 = 16 bytes.
        assert_eq!(4 + 4 + 1 + 1 + 1 + 1, std::mem::size_of::<DsmMouseInput>());
        assert_eq!(2 + 1 + 1 + 6 * 2, std::mem::size_of::<DsmGamepadInput>());
        // Driver source must use the shared header and report IDs 1 (mouse) + 2 (gamepad).
        let drv = include_str!("../driver/vmouse/dsmvmouse.c");
        assert!(drv.contains("#include \"..\\dsm_vmouse_ioctl.h\""));
        assert!(drv.contains("#define DSM_VMOUSE_REPORT_ID 1u"));
        assert!(drv.contains("#define DSM_VMOUSE_GAMEPAD_REPORT_ID 2u"));
        assert!(drv.contains("VHF_CONFIG_INIT(&vhfConfig, fileHandle"));
        // The fixed driver submits HID reports with the VHF handle guarded by
        // the same wait-lock that ReleaseHardware uses before VhfDelete.
        assert!(drv.contains("VhfReadReportSubmit(ctx->VhfHandle, &packet)"));
        assert!(drv.contains("WdfWaitLockAcquire(ctx->Lock, NULL)"));
        assert!(drv.contains("DsmSubmitInput"));
        assert!(drv.contains("DsmSubmitGamepad"));
        // 16-bit 0..65535 axes must use the 4-byte positive logical max;
        // 0x26 0xFF 0xFF is parsed as -1 and breaks DirectInput axis scaling.
        assert!(drv.contains("0x27, 0xFF, 0xFF, 0x00, 0x00"));
        assert!(!drv.contains("0x26, 0xFF, 0xFF,       /*   Logical Maximum (65535) */"));
        for io in [
            "IOCTL_DSM_VMOUSE_PING",
            "IOCTL_DSM_VMOUSE_INPUT",
            "IOCTL_DSM_VMOUSE_RESET",
            "IOCTL_DSM_VMOUSE_GAMEPAD",
            "IOCTL_DSM_VMOUSE_SET_MODE",
            "IOCTL_DSM_VMOUSE_GET_MODE",
            "IOCTL_DSM_VMOUSE_GET_FEEDBACK",
        ] {
            assert!(drv.contains(io), "driver does not handle {io}");
        }
        // ABI 3: RumblePad 2 emulation with canonical HID PID 1.0 FFB block.
        assert!(drv.contains("dsm_pid_descriptor.h"));
        assert!(drv.contains("DsmBuildRumblepadReport"));
        assert!(drv.contains("DsmEvtVhfWriteReport"));
        assert!(drv.contains("DsmEvtVhfGetFeature"));
        assert!(drv.contains("DsmEvtVhfSetFeature"));
        assert!(drv.contains("DSM_PID_SET_CONSTANT"));
        assert!(drv.contains("DSM_PID_SET_PERIODIC"));
        assert!(drv.contains("DSM_PID_SET_RAMP"));
        assert!(drv.contains("DSM_PID_EFFECT_OPERATION"));
        assert!(drv.contains("DSM_PID_BLOCK_FREE"));
        assert!(drv.contains("DSM_PID_STATE"));
        assert!(drv.contains("DsmSwitchMode"));
        let descr = include_str!("../driver/vmouse/dsm_pid_descriptor.h");
        // Joystick TLC (Usage 0x04 - required by DirectInput's PID mapper) +
        // HIDMaestro PID block (outputs 0x11..0x1E, feature Create New Effect
        // 0x11) + the canonical PID feature reports 0x12 Block Load, 0x13 Pool,
        // 0x14 PID State, all on Usage Page 0x0F.
        // Flatten the C initializer across line breaks so byte sequences can
        // be checked regardless of the 12-bytes-per-line wrapping.
        let descr_flat = descr.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(descr.contains("g_DsmRumblepadDescriptor"));
        assert!(descr_flat.contains("0x05, 0x01, 0x09, 0x04, 0xA1, 0x01, 0x85, 0x02")); // Joystick TLC
        assert!(descr_flat.contains("0x05, 0x0F, 0x09, 0x21, 0xA1, 0x02, 0x85, 0x11")); // Set Effect
        assert!(descr_flat.contains("0x85, 0x14, 0x09, 0x22")); // Set Periodic
        assert!(descr_flat.contains("0x85, 0x16, 0x09, 0x22")); // Set Ramp
        assert!(descr_flat.contains("0x85, 0x1A, 0x09, 0x22")); // Effect Operation
        assert!(descr_flat.contains("0x85, 0x1B, 0x09, 0x22")); // Block Free
        assert!(descr_flat.contains("0x85, 0x1C, 0x09, 0x97")); // Device Control
        assert!(descr_flat.contains("0x85, 0x1D, 0x09, 0x7E")); // Device Gain
        assert!(descr_flat.contains("0x05, 0x0F, 0x09, 0x89, 0xA1, 0x02, 0x85, 0x12")); // Block Load
        assert!(descr_flat.contains("0x05, 0x0F, 0x09, 0x7F, 0xA1, 0x02, 0x85, 0x13")); // Pool
        assert!(descr_flat.contains("0x05, 0x0F, 0x09, 0x92, 0xA1, 0x02, 0x85, 0x14")); // State
        let inf = include_str!("../driver/vmouse/dsmvmouse.inf");
        assert!(inf.contains("ROOT\\DSMVMOUSE"));
        assert!(inf.contains("dsmvmouse.dll"));
        assert!(inf.contains("LowerFilters"));
        assert!(inf.contains("DriverVer   = 12/25/2026,1.2.0.0"));
        // DirectInput8 -> pid.dll only enables FFB when the OEM force-feedback
        // database has the pid.dll CLSID, DIFFDEVICEATTRIBUTES and effect GUIDs.
        assert!(inf.contains("OEMForceFeedback"));
        assert!(inf.contains("{EEC6993A-B3FD-11D2-A916-00C04FB98638}"));
        assert!(inf.contains("13541C20-8E33-11D0-9AD0-00A0C9A06E35"));
        assert!(inf.contains("13541C23-8E33-11D0-9AD0-00A0C9A06E35"));
        assert!(inf.contains("VID_046D&PID_C218"));
        assert!(inf.contains("UmdfKernelModeClientPolicy = RejectKernelModeClients"));
        assert!(inf.contains("HKR,,\"Security\",0x00000000,\"D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;S-1-5-4)\""));
        assert!(inf.contains("UmdfLibraryVersion = 2.15.0"));
        assert!(inf.contains("ServiceBinary      = %12%\\UMDF\\dsmvmouse.dll"));
    }

    #[test]
    fn gamepad_mapping_and_encoding() {
        // Neutral packet: no buttons, centered hat, sticks centered, triggers at rest (0).
        let n = DsmGamepadInput::default();
        assert_eq!(n.buttons, 0);
        assert_eq!(n.hat, HAT_CENTERED);
        assert_eq!(n.flags, 0);
        for axis in [n.x, n.y, n.z, n.rx] {
            assert_eq!(axis, GAMEPAD_AXIS_MID);
        }
        assert_eq!((n.ry, n.rz), (0, 0));
        // The physical neutral state maps to exactly this neutral packet.
        let mut neutral_st = crate::dualsense::ControllerState::default();
        neutral_st.lx = 128;
        neutral_st.ly = 128;
        neutral_st.rx = 128;
        neutral_st.ry = 128;
        assert_eq!(gamepad_from_state(&neutral_st), DsmGamepadInput::default());
        // 16-bit axis endpoints, exact center and monotonic positive half.
        assert_eq!(stick_axis(0), 0);
        assert_eq!(stick_axis(1), 256);
        assert_eq!(stick_axis(128), 32768);
        assert_eq!(stick_axis(255), 65535);
        assert!(stick_axis(200) > stick_axis(128));
        assert_eq!(trigger_axis(0), 0);
        assert_eq!(trigger_axis(1), 257);
        assert_eq!(trigger_axis(255), 65535);
        // Hat: all 8 directions + centered, opposite inputs cancel.
        assert_eq!(dpad_hat(true, false, false, false), HAT_UP);
        assert_eq!(dpad_hat(true, true, false, false), HAT_UP_RIGHT);
        assert_eq!(dpad_hat(false, true, false, false), HAT_RIGHT);
        assert_eq!(dpad_hat(false, true, true, false), HAT_DOWN_RIGHT);
        assert_eq!(dpad_hat(false, false, true, false), HAT_DOWN);
        assert_eq!(dpad_hat(false, false, true, true), HAT_DOWN_LEFT);
        assert_eq!(dpad_hat(false, false, false, true), HAT_LEFT);
        assert_eq!(dpad_hat(true, false, false, true), HAT_UP_LEFT);
        assert_eq!(dpad_hat(false, false, false, false), HAT_CENTERED);
        assert_eq!(dpad_hat(true, false, true, false), HAT_CENTERED);
        assert_eq!(dpad_hat(false, true, false, true), HAT_CENTERED);

        // Full mapping from a neutral DualSense state with selected inputs.
        let mut st = crate::dualsense::ControllerState::default();
        st.lx = 128;
        st.ly = 128;
        st.rx = 128;
        st.ry = 128;
        let neutral = gamepad_from_state(&st);
        assert_eq!((neutral.buttons, neutral.hat), (0, HAT_CENTERED));
        assert_eq!((neutral.x, neutral.y, neutral.z, neutral.rx), (32768, 32768, 32768, 32768));
        assert_eq!((neutral.ry, neutral.rz), (0, 0));

        st.cross = true;
        st.circle = true;
        st.square = true;
        st.triangle = true;
        st.l1 = true;
        st.r1 = true;
        st.l2 = 200;
        st.r2 = 64;
        st.r2_digital = true;
        st.create = true;
        st.options = true;
        st.l3 = true;
        st.r3 = true;
        st.ps = true;
        st.touchpad_click = true;
        st.mute = true;
        st.dpad_up = true;
        st.dpad_right = true;
        st.lx = 0;
        st.ly = 255;
        st.rx = 255;
        st.ry = 0;
        let p = gamepad_from_state(&st);
        let expected_buttons = PAD_BTN_CROSS | PAD_BTN_CIRCLE | PAD_BTN_SQUARE | PAD_BTN_TRIANGLE
            | PAD_BTN_L1 | PAD_BTN_R1 | PAD_BTN_L2 | PAD_BTN_R2 | PAD_BTN_CREATE
            | PAD_BTN_OPTIONS | PAD_BTN_L3 | PAD_BTN_R3 | PAD_BTN_PS | PAD_BTN_TOUCHPAD
            | PAD_BTN_MUTE;
        assert_eq!(p.buttons, expected_buttons);
        assert_eq!(expected_buttons, 0x7FFF);
        assert_eq!(p.hat, HAT_UP_RIGHT);
        assert_eq!((p.x, p.y, p.z, p.rx), (0, 65535, 65535, 0));
        assert_eq!((p.ry, p.rz), (trigger_axis(200), trigger_axis(64)));
        assert_eq!(p.rz, 64 * 257);
        assert_eq!(p.flags, 0);
    }

    #[test]
    fn encoding_helpers() {
        assert_eq!(buttons_mask(false, false, false), 0);
        assert_eq!(buttons_mask(true, false, false), BTN_LEFT);
        assert_eq!(buttons_mask(true, true, true), BTN_LEFT | BTN_RIGHT | BTN_MIDDLE);
        let m = move_input(-120, 340);
        assert_eq!((m.dx, m.dy, m.buttons, m.wheel, m.flags), (-120, 340, 0, 0, 0));
        let w = wheel_input(true, -360);
        assert_eq!((w.wheel, w.hwheel), (-120, 0));
        let hw = wheel_input(false, 55);
        assert_eq!((hw.wheel, hw.hwheel), (0, 55));
        assert_eq!(split_wheel(-360), vec![-120, -120, -120]);
        assert_eq!(split_wheel(130), vec![120, 10]);
        assert_eq!(split_wheel(0), Vec::<i32>::new());
        // Large moves are split and preserve the total.
        let parts = split_move(100_000, -40_000);
        assert!(parts.len() >= 4);
        assert!(parts.iter().all(|(x, y)| x.abs() <= 32767 && y.abs() <= 32767));
        assert_eq!(parts.iter().map(|p| p.0).sum::<i32>(), 100_000);
        assert_eq!(parts.iter().map(|p| p.1).sum::<i32>(), -40_000);
        assert_eq!(split_move(10, 0), vec![(10, 0)]);
        assert_eq!(split_move(32767, 0), vec![(32767, 0)]);
        assert_eq!(split_move(0, 0), Vec::<(i32, i32)>::new());
    }

    #[test]
    fn backend_choice_truth_table() {
        // Happy path: driver preferred, ready, no blockers -> driver.
        assert_eq!(choose_backend(true, false, true, None, false, true, false, true), (true, "active"));
        // Defaults without a driver -> SendInput, clearly explained.
        assert_eq!(choose_backend(true, false, false, None, false, true, false, true), (false, "driver_not_installed"));
        assert_eq!(choose_backend(true, false, true, Some("send failed"), false, true, false, true), (false, "driver_error"));
        // Anti-cheat always wins over the driver (even in Passive mode).
        assert_eq!(choose_backend(true, false, true, None, false, true, true, true), (false, "anticheat"));
        assert_eq!(choose_backend(true, false, true, None, false, false, true, true), (false, "anticheat"));
        // Failed anti-cheat scan keeps the driver off.
        assert_eq!(choose_backend(true, false, true, None, false, true, false, false), (false, "anticheat_scan"));
        // Guard (UAC/UIPI) and modes that do not take mouse input.
        assert_eq!(choose_backend(true, false, true, None, true, true, false, true), (false, "guard"));
        assert_eq!(choose_backend(true, false, true, None, false, false, false, true), (false, "mode"));
        // User disabled the driver / dry-run.
        assert_eq!(choose_backend(false, false, true, None, false, true, false, true), (false, "driver_disabled"));
        assert_eq!(choose_backend(true, true, true, None, false, true, false, true), (false, "dry_run"));
        // A disabled preference is reported before anti-cheat, dry-run first.
        assert_eq!(choose_backend(false, true, true, None, false, true, true, true), (false, "dry_run"));
        assert_eq!(choose_backend(false, false, true, None, false, true, true, true), (false, "driver_disabled"));
    }

    #[test]
    fn open_without_driver_is_not_installed_and_does_not_panic() {
        // No DSM virtual mouse driver is installed in the test environment.
        match DriverMouse::open() {
            Err(DriverError::NotInstalled) => {}
            Err(other) => panic!("unexpected error without driver: {other:?}"),
            Ok(_) => { /* a real driver happens to be installed on this machine */ }
        }
    }
}
