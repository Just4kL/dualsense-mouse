//! User-mode client for the optional DSM Virtual Mouse driver (UMDF 2 + VHF,
//! sources and signed package live in `driver/`). The driver is never required:
//! when it is absent or fails, input automatically continues via SendInput.
//!
//! Protocol (shared with `driver/dsm_vmouse_ioctl.h`):
//! * device interface `GUID_DEVINTERFACE_DSM_VMOUSE`;
//! * `IOCTL_DSM_VMOUSE_PING` (returns ABI version u32);
//! * `IOCTL_DSM_VMOUSE_INPUT` (12-byte `DsmMouseInput`: relative dx/dy,
//!   button bitmask, wheel/hwheel notches in WHEEL_DELTA=120 units);
//! * `IOCTL_DSM_VMOUSE_RESET` (release every button).
//!
//! When the driver is not installed, its device cannot be opened or an IOCTL
//! fails, the caller falls back to `SendInput` — the app never requires the
//! driver to work.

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

/// ABI version returned by `IOCTL_DSM_VMOUSE_PING`.
pub const DRIVER_ABI_VERSION: u32 = 1;

const FILE_DEVICE_DSM_VMOUSE: u32 = 0x22; // FILE_DEVICE_UNKNOWN

const fn ctl_code(function: u32) -> u32 {
    // METHOD_BUFFERED (0), FILE_ANY_ACCESS (0)
    (FILE_DEVICE_DSM_VMOUSE << 16) | (function << 2)
}

pub const IOCTL_DSM_VMOUSE_PING: u32 = ctl_code(0x800);
pub const IOCTL_DSM_VMOUSE_INPUT: u32 = ctl_code(0x801);
pub const IOCTL_DSM_VMOUSE_RESET: u32 = ctl_code(0x802);

pub const BTN_LEFT: u8 = 1 << 0;
pub const BTN_RIGHT: u8 = 1 << 1;
pub const BTN_MIDDLE: u8 = 1 << 2;
#[allow(dead_code)]
pub const BTN_BACK: u8 = 1 << 3;
#[allow(dead_code)]
pub const BTN_FORWARD: u8 = 1 << 4;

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DriverError {
    NotInstalled,
    Open(u32),
    Ping(u32),
    Send(u32),
    /// The driver answered PING but reports a different ABI version.
    Abi { expected: u32, got: u32 },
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
                "несовместимая версия ABI драйвера: ожидается {expected}, получено {got}"
            ),
        }
    }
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
            if version != DRIVER_ABI_VERSION {
                CloseHandle(h);
                return Err(DriverError::Abi {
                    expected: DRIVER_ABI_VERSION,
                    got: version,
                });
            }
            Ok(DriverMouse { handle: h, version })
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
        if version != DRIVER_ABI_VERSION {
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
        assert_eq!(std::mem::size_of::<DsmMouseInput>(), 12);
        assert_eq!(GUID_DEVINTERFACE_DSM_VMOUSE.data1, 0x6b1f9c2e);
        assert_eq!(GUID_DEVINTERFACE_DSM_VMOUSE.data2, 0x3d4a);
        assert_eq!(GUID_DEVINTERFACE_DSM_VMOUSE.data3, 0x4c8b);
        assert_eq!(GUID_DEVINTERFACE_DSM_VMOUSE.data4, [0x9f, 0x61, 0x2a, 0x7d, 0x5e, 0x0c, 0x8a, 0x41]);
        assert_eq!(DRIVER_ABI_VERSION, 1);

        let header = include_str!("../driver/dsm_vmouse_ioctl.h");
        let flat = header.replace("\\\r\n", " ").replace("\\\n", " ");
        let norm: String = flat.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(norm.contains("0x6b1f9c2e, 0x3d4a, 0x4c8b, 0x9f, 0x61, 0x2a, 0x7d, 0x5e, 0x0c, 0x8a, 0x41"), "header GUID differs");
        assert!(norm.contains("#define DSM_VMOUSE_ABI_VERSION 1u"));
        assert!(norm.contains("#define DSM_VMOUSE_CTL_CODE(function) (((0x22u) << 16) | (((function) & 0x0FFFu) << 2))"));
        assert!(norm.contains("#define IOCTL_DSM_VMOUSE_PING DSM_VMOUSE_CTL_CODE(0x800)"));
        assert!(norm.contains("#define IOCTL_DSM_VMOUSE_INPUT DSM_VMOUSE_CTL_CODE(0x801)"));
        assert!(norm.contains("#define IOCTL_DSM_VMOUSE_RESET DSM_VMOUSE_CTL_CODE(0x802)"));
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
        // Sizes: 4 + 4 + 1 + 1 + 1 + 1 = 12 bytes.
        assert_eq!(4 + 4 + 1 + 1 + 1 + 1, std::mem::size_of::<DsmMouseInput>());
        // Driver source must use the shared header and the report ID 1.
        let drv = include_str!("../driver/vmouse/dsmvmouse.c");
        assert!(drv.contains("#include \"..\\dsm_vmouse_ioctl.h\""));
        assert!(drv.contains("#define DSM_VMOUSE_REPORT_ID 1u"));
        assert!(drv.contains("VHF_CONFIG_INIT(&vhfConfig, fileHandle"));
        // The fixed driver submits HID reports with the VHF handle guarded by
        // the same wait-lock that ReleaseHardware uses before VhfDelete.
        assert!(drv.contains("VhfReadReportSubmit(ctx->VhfHandle, &packet)"));
        assert!(drv.contains("WdfWaitLockAcquire(ctx->Lock, NULL)"));
        for io in ["IOCTL_DSM_VMOUSE_PING", "IOCTL_DSM_VMOUSE_INPUT", "IOCTL_DSM_VMOUSE_RESET"] {
            assert!(drv.contains(io), "driver does not handle {io}");
        }
        let inf = include_str!("../driver/vmouse/dsmvmouse.inf");
        assert!(inf.contains("ROOT\\DSMVMOUSE"));
        assert!(inf.contains("dsmvmouse.dll"));
        assert!(inf.contains("LowerFilters"));
        assert!(inf.contains("UmdfKernelModeClientPolicy = RejectKernelModeClients"));
        assert!(inf.contains("HKR,,\"Security\",0x00000000,\"D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;S-1-5-4)\""));
        assert!(inf.contains("UmdfLibraryVersion = 2.15.0"));
        assert!(inf.contains("ServiceBinary      = %12%\\UMDF\\dsmvmouse.dll"));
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
