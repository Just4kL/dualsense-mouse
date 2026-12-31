//! Optional extensions (add-ons) loader + host bridge.
//!
//! The core application does not contain any keyboard/swipe logic. It only:
//! * discovers extension folders (`extension.json` + entry `.exe`),
//! * validates manifests and keeps the user's enable/disable map in
//!   `<data_dir>/extensions.json`,
//! * runs enabled extension executables as separate child processes,
//! * publishes the raw DualSense state at 500 Hz through a small seqlock
//!   shared-memory block and honour a single `capture_input` flag that mutes
//!   the built-in profile/system layers while the extension owns input,
//! * tolerates missing/corrupt extensions and crashes: the core never panics
//!   because of an extension and never requires one to work.
//!
//! The full contract is documented in `docs/EXTENSIONS.md`. Swipe-KeyPad is an
//! optional premium extension bundled in `extensions/swipe-keypad` (prebuilt
//! in `dist/extensions/swipe-keypad`); it stays disabled until the user
//! enables it and the core works fully without it.

use crate::dualsense::ControllerState;
use crate::log;
use crate::state::Shared;
use crate::v2config;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Security::Cryptography::{
    BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG,
};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, UnmapViewOfFile, FILE_MAP_ALL_ACCESS,
    MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READWRITE,
};
use windows_sys::Win32::System::SystemInformation::GetTickCount;

pub const EXT_API: u32 = 2;
pub const EXT_MAGIC: u32 = 0x5853_4D44; // "DSMX" little-endian
pub const EXT_SHM_PREFIX: &str = "Local\\DualSenseMouse.Ext.";

pub const IN_CONNECTED: u32 = 1 << 0;
pub const IN_FULL: u32 = 1 << 1;
pub const IN_GUARD_BLOCKED: u32 = 1 << 2;
pub const IN_CAPTURE_GRANTED: u32 = 1 << 3;
pub const IN_INPUT_ALLOWED: u32 = 1 << 4;
/// The appended motion tail (gyro/accel/sensor_timestamp) is valid for this
/// frame. Set only for full reports while input is allowed; cleared for
/// neutral/paused/simple-BT frames so stale motion never leaks.
pub const IN_MOTION_VALID: u32 = 1 << 5;

pub const EXT_CAP_INPUT_RAW: &str = "input.raw";
pub const EXT_CAP_INPUT_CAPTURE: &str = "input.capture";
/// Read-only observation of the allowed controller input stream (buttons /
/// sticks / touch / motion) without taking input capture away from the core
/// or from the active capture extension. Used by the STT extension for the
/// gamepad Mute trigger.
pub const EXT_CAP_INPUT_OBSERVE: &str = "input.observe";
const KNOWN_CAPS: &[&str] = &[
    EXT_CAP_INPUT_RAW,
    EXT_CAP_INPUT_CAPTURE,
    EXT_CAP_INPUT_OBSERVE,
    "overlay",
    "uia.probe",
    "text.inject",
    "swipe",
];

const MAX_MANIFEST_BYTES: u64 = 64 * 1024;
const MAX_EXTENSION_FOLDERS: usize = 64;
const HOST_TICK: Duration = Duration::from_millis(16);
const RESCAN_EVERY: Duration = Duration::from_millis(350);
/// How often premium-extension license grants are re-verified in the
/// supervisor. Token installation bumps the license epoch and is picked up on
/// the next tick; expiry/revocation is noticed within this window. Checking on
/// every 16 ms tick would mean CNG + RSA + file reads ~60 times per second.
const LICENSE_RECHECK_EVERY: Duration = Duration::from_millis(1500);
const HEARTBEAT_STALE_MS: u32 = 1000;
const SPAWN_RETRY: Duration = Duration::from_secs(3);
/// Stop automatic respawn after this many consecutive fast crashes; the user
/// must toggle/restart the extension explicitly (clears the counter).
const MAX_CONSECUTIVE_CRASHES: u32 = 6;

// Button bitmasks in the extension input block.
pub const BTN_SQUARE: u32 = 1 << 0;
pub const BTN_CROSS: u32 = 1 << 1;
pub const BTN_CIRCLE: u32 = 1 << 2;
pub const BTN_TRIANGLE: u32 = 1 << 3;
pub const BTN_DPAD_UP: u32 = 1 << 4;
pub const BTN_DPAD_RIGHT: u32 = 1 << 5;
pub const BTN_DPAD_DOWN: u32 = 1 << 6;
pub const BTN_DPAD_LEFT: u32 = 1 << 7;
pub const BTN_L1: u32 = 1 << 8;
pub const BTN_R1: u32 = 1 << 9;
pub const BTN_L2_DIGITAL: u32 = 1 << 10;
pub const BTN_R2_DIGITAL: u32 = 1 << 11;
pub const BTN_CREATE: u32 = 1 << 12;
pub const BTN_OPTIONS: u32 = 1 << 13;
pub const BTN_L3: u32 = 1 << 14;
pub const BTN_R3: u32 = 1 << 15;
pub const BTN_PS: u32 = 1 << 16;
pub const BTN_TOUCH_CLICK: u32 = 1 << 17;
pub const BTN_MUTE: u32 = 1 << 18;

/// Shared-memory layout between the host (Rust) and an extension process.
/// Both sides must keep this `#[repr(C)]` layout identical (112 bytes, API 2).
/// Bytes 0..96 are byte-identical to API 1; the motion tail is appended after
/// the control block so existing offsets never move.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ExtShared {
    // ---- host → extension input block (seqlock `in_seq`) ----
    in_seq: i32,
    in_magic: u32,
    in_api: u32,
    in_flags: u32,
    tick_ms: u32,
    frame_no: u32,
    buttons: u32,
    lx: u8,
    ly: u8,
    rx: u8,
    ry: u8,
    l2: u8,
    r2: u8,
    l2_digital: u8,
    r2_digital: u8,
    touch0_active: u8,
    touch0_id: u8,
    touch1_active: u8,
    touch1_id: u8,
    touch_x: [u16; 2],
    touch_y: [u16; 2],
    pad0: u32,
    // ---- extension → host control block (seqlock `ctl_seq`) ----
    ctl_seq: i32,
    ctl_magic: u32,
    ctl_api: u32,
    capture_input: u32,
    overlay_visible: u32,
    heartbeat_ms: u32,
    status_code: u32,
    ctl_reserved: [u32; 4],
    // ---- API 2: motion tail (written inside the `in_seq` seqlock) ----
    gyro: [i16; 3],
    accel: [i16; 3],
    sensor_timestamp: u32,
}

const _: () = assert!(std::mem::size_of::<ExtShared>() == 112);
const _: () = assert!(std::mem::offset_of!(ExtShared, in_api) == 8);
const _: () = assert!(std::mem::offset_of!(ExtShared, pad0) == 48);
const _: () = assert!(std::mem::offset_of!(ExtShared, ctl_seq) == 52);
const _: () = assert!(std::mem::offset_of!(ExtShared, ctl_api) == 60);
const _: () = assert!(std::mem::offset_of!(ExtShared, ctl_reserved) == 80);
const _: () = assert!(std::mem::offset_of!(ExtShared, gyro) == 96);
const _: () = assert!(std::mem::offset_of!(ExtShared, accel) == 102);
const _: () = assert!(std::mem::offset_of!(ExtShared, sensor_timestamp) == 108);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExtControl {
    pub capture_input: u32,
    pub overlay_visible: u32,
    pub heartbeat_ms: u32,
    pub status_code: u32,
}

/// Host-side handle of one extension shared-memory block.
pub struct ExtLink {
    handle: HANDLE,
    ptr: *mut ExtShared,
    writer: Mutex<u32>,
    name: String,
}

unsafe impl Send for ExtLink {}
unsafe impl Sync for ExtLink {}

fn shm_nonce() -> u32 {
    let mut b = [0u8; 4];
    let status = unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            b.as_mut_ptr(),
            b.len() as u32,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    if status == 0 {
        u32::from_le_bytes(b)
    } else {
        // Never reuse the deterministic legacy name if the CSPRNG is missing.
        unsafe { GetTickCount() }.rotate_left(13) ^ (std::process::id().wrapping_mul(0x9E37_79B9))
    }
}

impl ExtLink {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn create(id: &str) -> Result<Arc<Self>, String> {
        // Per-spawn random suffix prevents another same-user process from
        // pre-creating ("squatting") a predictable shared-memory name.
        let name_str = format!("{EXT_SHM_PREFIX}{id}.{:08x}.v2", shm_nonce());
        let name: Vec<u16> = name_str.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            let handle = CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                std::ptr::null(),
                PAGE_READWRITE,
                0,
                std::mem::size_of::<ExtShared>() as u32,
                name.as_ptr(),
            );
            if handle.is_null() {
                return Err(format!("CreateFileMappingW: код {}", GetLastError()));
            }
            if GetLastError() == 183 {
                // ERROR_ALREADY_EXISTS — should be practically impossible with
                // a random nonce; refuse to reuse somebody else's mapping.
                CloseHandle(handle);
                return Err("канал расширения уже существует".into());
            }
            let view = MapViewOfFile(
                handle,
                FILE_MAP_ALL_ACCESS,
                0,
                0,
                std::mem::size_of::<ExtShared>(),
            );
            let ptr = view.Value as *mut ExtShared;
            if ptr.is_null() {
                CloseHandle(handle);
                return Err(format!("MapViewOfFile: код {}", GetLastError()));
            }
            let mut zero: ExtShared = std::mem::zeroed();
            zero.in_magic = EXT_MAGIC;
            zero.in_api = EXT_API;
            zero.ctl_magic = EXT_MAGIC;
            zero.ctl_api = EXT_API;
            std::ptr::write_volatile(ptr, zero);
            Ok(Arc::new(Self {
                handle,
                ptr,
                writer: Mutex::new(0),
                name: name_str,
            }))
        }
    }

    /// Publish one raw input frame to the extension (called from the 500 Hz
    /// engine loop). `flags` is a combination of `IN_*`.
    pub fn publish_input(&self, st: Option<&ControllerState>, flags: u32) {
        let Ok(mut frame) = self.writer.lock() else { return };
        *frame = frame.wrapping_add(1);
        let p = self.ptr;
        let mut buttons = 0u32;
        let mut lx = 128u8;
        let mut ly = 128u8;
        let mut rx = 128u8;
        let mut ry = 128u8;
        let mut l2 = 0u8;
        let mut r2 = 0u8;
        let mut l2d = 0u8;
        let mut r2d = 0u8;
        let mut touch = [(0u8, 0u8, 0u16, 0u16); 2];
        let mut gyro = [0i16; 3];
        let mut accel = [0i16; 3];
        let mut sensor_timestamp = 0u32;
        let mut motion_valid = false;
        if let Some(s) = st {
            let bits = [
                (BTN_SQUARE, s.square),
                (BTN_CROSS, s.cross),
                (BTN_CIRCLE, s.circle),
                (BTN_TRIANGLE, s.triangle),
                (BTN_DPAD_UP, s.dpad_up),
                (BTN_DPAD_RIGHT, s.dpad_right),
                (BTN_DPAD_DOWN, s.dpad_down),
                (BTN_DPAD_LEFT, s.dpad_left),
                (BTN_L1, s.l1),
                (BTN_R1, s.r1),
                (BTN_L2_DIGITAL, s.l2_digital),
                (BTN_R2_DIGITAL, s.r2_digital),
                (BTN_CREATE, s.create),
                (BTN_OPTIONS, s.options),
                (BTN_L3, s.l3),
                (BTN_R3, s.r3),
                (BTN_PS, s.ps),
                (BTN_TOUCH_CLICK, s.touchpad_click),
                (BTN_MUTE, s.mute),
            ];
            for (bit, on) in bits {
                if on {
                    buttons |= bit;
                }
            }
            lx = s.lx;
            ly = s.ly;
            rx = s.rx;
            ry = s.ry;
            l2 = s.l2;
            r2 = s.r2;
            l2d = s.l2_digital as u8;
            r2d = s.r2_digital as u8;
            for (i, t) in s.touch.iter().enumerate() {
                touch[i] = (t.active as u8, t.id, t.x, t.y);
            }
            if s.full {
                gyro = s.gyro;
                accel = s.accel;
                sensor_timestamp = s.sensor_timestamp;
                motion_valid = true;
            }
        }
        let flags = if motion_valid {
            flags | IN_MOTION_VALID
        } else {
            flags & !IN_MOTION_VALID
        };
        unsafe {
            let seq = &*(std::ptr::addr_of!((*p).in_seq) as *const AtomicI32);
            let s = seq.fetch_add(1, Ordering::SeqCst);
            std::ptr::write_volatile(std::ptr::addr_of_mut!((*p).in_flags), flags);
            std::ptr::write_volatile(std::ptr::addr_of_mut!((*p).tick_ms), GetTickCount());
            std::ptr::write_volatile(std::ptr::addr_of_mut!((*p).frame_no), *frame);
            std::ptr::write_volatile(std::ptr::addr_of_mut!((*p).buttons), buttons);
            std::ptr::write_volatile(std::ptr::addr_of_mut!((*p).lx), lx);
            std::ptr::write_volatile(std::ptr::addr_of_mut!((*p).ly), ly);
            std::ptr::write_volatile(std::ptr::addr_of_mut!((*p).rx), rx);
            std::ptr::write_volatile(std::ptr::addr_of_mut!((*p).ry), ry);
            std::ptr::write_volatile(std::ptr::addr_of_mut!((*p).l2), l2);
            std::ptr::write_volatile(std::ptr::addr_of_mut!((*p).r2), r2);
            std::ptr::write_volatile(std::ptr::addr_of_mut!((*p).l2_digital), l2d);
            std::ptr::write_volatile(std::ptr::addr_of_mut!((*p).r2_digital), r2d);
            std::ptr::write_volatile(std::ptr::addr_of_mut!((*p).touch0_active), touch[0].0);
            std::ptr::write_volatile(std::ptr::addr_of_mut!((*p).touch0_id), touch[0].1);
            std::ptr::write_volatile(std::ptr::addr_of_mut!((*p).touch1_active), touch[1].0);
            std::ptr::write_volatile(std::ptr::addr_of_mut!((*p).touch1_id), touch[1].1);
            std::ptr::write_volatile(
                std::ptr::addr_of_mut!((*p).touch_x),
                [touch[0].2, touch[1].2],
            );
            std::ptr::write_volatile(
                std::ptr::addr_of_mut!((*p).touch_y),
                [touch[0].3, touch[1].3],
            );
            std::ptr::write_volatile(std::ptr::addr_of_mut!((*p).gyro), gyro);
            std::ptr::write_volatile(std::ptr::addr_of_mut!((*p).accel), accel);
            std::ptr::write_volatile(
                std::ptr::addr_of_mut!((*p).sensor_timestamp),
                sensor_timestamp,
            );
            seq.store(s.wrapping_add(2), Ordering::SeqCst);
        }
    }

    /// Read the extension's control block (capture flag / heartbeat). Returns
    /// `None` while the extension is mid-write or the magic is invalid.
    pub fn read_control(&self) -> Option<ExtControl> {
        let p = self.ptr;
        unsafe {
            let seq = &*(std::ptr::addr_of!((*p).ctl_seq) as *const AtomicI32);
            for _ in 0..8 {
                let s1 = seq.load(Ordering::SeqCst);
                if s1 & 1 != 0 {
                    continue;
                }
                let magic = std::ptr::read_volatile(std::ptr::addr_of!((*p).ctl_magic));
                let api = std::ptr::read_volatile(std::ptr::addr_of!((*p).ctl_api));
                let c = ExtControl {
                    capture_input: std::ptr::read_volatile(std::ptr::addr_of!((*p).capture_input)),
                    overlay_visible: std::ptr::read_volatile(std::ptr::addr_of!((*p).overlay_visible)),
                    heartbeat_ms: std::ptr::read_volatile(std::ptr::addr_of!((*p).heartbeat_ms)),
                    status_code: std::ptr::read_volatile(std::ptr::addr_of!((*p).status_code)),
                };
                let s2 = seq.load(Ordering::SeqCst);
                if s1 == s2 && magic == EXT_MAGIC && api == EXT_API {
                    return Some(c);
                }
            }
        }
        None
    }

    #[cfg(test)]
    fn test_write_input_readback(&self) -> (u32, u32, u32, u8, u8, [[u16; 2]; 2]) {
        let p = self.ptr;
        unsafe {
            let flags = std::ptr::read_volatile(std::ptr::addr_of!((*p).in_flags));
            let buttons = std::ptr::read_volatile(std::ptr::addr_of!((*p).buttons));
            let x = std::ptr::read_volatile(std::ptr::addr_of!((*p).touch_x));
            let y = std::ptr::read_volatile(std::ptr::addr_of!((*p).touch_y));
            let lx = std::ptr::read_volatile(std::ptr::addr_of!((*p).lx));
            (flags, buttons, std::ptr::read_volatile(std::ptr::addr_of!((*p).frame_no)), lx, 0, [x, y])
        }
    }

    #[cfg(test)]
    fn test_read_motion(&self) -> ([i16; 3], [i16; 3], u32, u32) {
        let p = self.ptr;
        unsafe {
            (
                std::ptr::read_volatile(std::ptr::addr_of!((*p).gyro)),
                std::ptr::read_volatile(std::ptr::addr_of!((*p).accel)),
                std::ptr::read_volatile(std::ptr::addr_of!((*p).sensor_timestamp)),
                std::ptr::read_volatile(std::ptr::addr_of!((*p).in_api)),
            )
        }
    }
}

impl Drop for ExtLink {
    fn drop(&mut self) {
        unsafe {
            UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                Value: self.ptr as *mut std::ffi::c_void,
            });
            CloseHandle(self.handle);
        }
    }
}

// ---------------------------------------------------------------------------
// Manifest + discovery
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Deserialize)]
struct RawManifest {
    #[serde(default)]
    schema: u32,
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    version: String,
    #[serde(default)]
    api: u32,
    #[serde(default)]
    min_app: String,
    #[serde(default)]
    entry: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    premium: bool,
    #[serde(default)]
    capabilities: Vec<String>,
    /// Declared package payload (flat file names inside the extension folder).
    /// When present, every listed file must exist and be non-empty — this is
    /// the host-side preflight for models/dictionaries/SOURCES.
    #[serde(default)]
    package: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct ExtensionPackage {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub premium: bool,
    pub capabilities: Vec<String>,
    pub folder: PathBuf,
    pub entry: Option<PathBuf>,
    pub valid: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ExtensionInfo {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub premium: bool,
    pub installed: bool,
    pub valid: bool,
    pub enabled: bool,
    pub running: bool,
    pub status: String,
    pub error: Option<String>,
    pub capabilities: Vec<String>,
    /// Paid extension: a valid host-verified license token is required.
    pub license_required: bool,
    /// Token verified by the host for this exact extension id and version.
    pub licensed: bool,
    /// Why the installed token is not accepted (only when `licensed == false`).
    pub license_error: Option<String>,
}

/// Extension ids that are paid unconditionally, regardless of the
/// `premium` flag in their user-editable `extension.json`. The host must not
/// trust the manifest to decide whether a license is required: otherwise a
/// copy of Swipe-KeyPad with `"premium": false` (or a higher version) would
/// bypass the token gate.
pub const PAID_EXTENSION_IDS: &[&str] = &["swipe-keypad"];

pub fn is_paid_extension(id: &str) -> bool {
    PAID_EXTENSION_IDS.iter().any(|paid| *paid == id)
}

/// Host-side answer to "does this package need a license token?".
/// `pkg.premium` alone is not trusted for known paid ids; `validate_package`
/// also forces `premium = true` for them.
pub fn requires_license(pkg: &ExtensionPackage) -> bool {
    pkg.premium || is_paid_extension(&pkg.id)
}

/// Host-side license check for an extension package. Free extensions need no
/// token. Paid ones (by manifest flag or host-side paid-id list) are checked
/// against the signed rotating license token (signature ring + rotation
/// window + device binding + id + explicit version-range grant); the
/// extension process itself never validates tokens.
pub fn license_state_for(pkg: &ExtensionPackage) -> (bool, Option<String>) {
    if !requires_license(pkg) {
        return (true, None);
    }
    match crate::license::extension_license_status(&crate::v2config::data_dir(), &pkg.id, &pkg.version) {
        Ok(_grant) => (true, None),
        Err(e) => (false, Some(e)),
    }
}

/// Cached supervisor license verdict for the exact package version. A cached
/// `true` for an older version must never unlock a freshly updated package:
/// the version is part of the cache key.
fn cached_license_state(
    pkg: &ExtensionPackage,
    license_state: &HashMap<String, (String, bool, Option<String>)>,
) -> Option<(bool, Option<String>)> {
    license_state
        .get(&pkg.id)
        .filter(|(version, _, _)| version == &pkg.version)
        .map(|(_, licensed, error)| (*licensed, error.clone()))
}

pub fn valid_extension_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.len() < 2 || bytes.len() > 32 {
        return false;
    }
    if !(bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit()) {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

/// Numeric core `(major, minor, patch)` via the shared version parser.
fn parse_version(s: &str) -> Option<(u32, u32, u32)> {
    crate::version::Version::parse(s).map(|v| (v.major as u32, v.minor as u32, v.patch as u32))
}

fn version_at_least(current: &str, min: &str) -> bool {
    crate::version::core_at_least(current, min)
}

fn is_reserved_device_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit())
}

/// Validate one extension folder. Pure filesystem checks; never panics.
pub fn validate_package(folder: &Path) -> ExtensionPackage {
    let folder_name = folder
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string();
    let id = folder_name.clone();
    let invalid = |reason: String| -> ExtensionPackage {
        ExtensionPackage {
            id: id.clone(),
            name: id.clone(),
            version: String::new(),
            description: String::new(),
            premium: is_paid_extension(&id),
            capabilities: Vec::new(),
            folder: folder.to_path_buf(),
            entry: None,
            valid: false,
            error: Some(reason),
        }
    };
    if !valid_extension_id(&folder_name) {
        return invalid("имя папки расширения должно быть a-z0-9- (2–32 символа)".into());
    }
    let manifest_path = folder.join("extension.json");
    let meta = match fs::metadata(&manifest_path) {
        Ok(m) if m.is_file() => m,
        Ok(_) => return invalid("extension.json не является файлом".into()),
        Err(e) => return invalid(format!("нет extension.json ({e})")),
    };
    if meta.len() > MAX_MANIFEST_BYTES {
        return invalid("extension.json больше 64 КБ".into());
    }
    let text = match fs::read_to_string(&manifest_path) {
        Ok(t) => t,
        Err(e) => return invalid(format!("extension.json не читается ({e})")),
    };
    let raw: RawManifest = match serde_json::from_str(&text) {
        Ok(m) => m,
        Err(e) => return invalid(format!("битый extension.json ({e})")),
    };
    if raw.schema != 1 {
        return invalid(format!("неподдерживаемая версия схемы манифеста: {}", raw.schema));
    }
    if raw.id != folder_name {
        return invalid(format!(
            "id «{}» в манифесте не совпадает с именем папки «{folder_name}»",
            raw.id
        ));
    }
    if raw.api != EXT_API {
        return invalid(format!("неподдерживаемый API расширения: {} (нужен {EXT_API})", raw.api));
    }
    if parse_version(&raw.version).is_none() {
        return invalid("поле version должно быть вида 0.1.0".into());
    }
    if !raw.min_app.trim().is_empty()
        && !version_at_least(env!("CARGO_PKG_VERSION"), &raw.min_app)
    {
        return invalid(format!(
            "требуется DualSense Mouse ≥ {} (сейчас {})",
            raw.min_app,
            env!("CARGO_PKG_VERSION")
        ));
    }
    let entry = raw.entry.trim();
    if entry.is_empty()
        || entry.len() > 64
        || entry.contains('/')
        || entry.contains('\\')
        || entry.contains(':')
        || entry.contains("..")
        || !entry.to_ascii_lowercase().ends_with(".exe")
        || is_reserved_device_name(entry)
    {
        return invalid("entry должен быть именем .exe внутри папки расширения".into());
    }
    let entry_path = folder.join(entry);
    let entry_meta = match fs::metadata(&entry_path) {
        Ok(m) if m.is_file() => m,
        Ok(_) => return invalid("entry не является файлом".into()),
        Err(_) => return invalid(format!("не найден исполняемый файл расширения: {entry}")),
    };
    if entry_meta.len() == 0 {
        return invalid("entry пустой".into());
    }
    let (Ok(root_canon), Ok(entry_canon)) = (fs::canonicalize(folder), fs::canonicalize(&entry_path))
    else {
        return invalid("не удалось проверить путь entry".into());
    };
    if !entry_canon.starts_with(&root_canon) || entry_canon == root_canon {
        return invalid("entry указывает за пределы папки расширения".into());
    }
    // Package preflight: models, dictionaries, license notices and other
    // declared payload files must be present, non-empty and inside the folder.
    for raw_name in &raw.package {
        let n = raw_name.trim();
        if n.is_empty()
            || n.len() > 96
            || n.contains('/')
            || n.contains('\\')
            || n.contains(':')
            || n.contains("..")
            || is_reserved_device_name(n)
        {
            return invalid(format!("package: недопустимое имя файла «{raw_name}»"));
        }
        let p = folder.join(n);
        let meta = match fs::metadata(&p) {
            Ok(m) if m.is_file() => m,
            Ok(_) => return invalid(format!("package: {n} не является файлом")),
            Err(_) => return invalid(format!("package: отсутствует обязательный файл {n}")),
        };
        if meta.len() == 0 {
            return invalid(format!("package: файл {n} пуст"));
        }
        match fs::canonicalize(&p) {
            Ok(c) if c.starts_with(&root_canon) && c != root_canon => {}
            _ => return invalid(format!("package: файл {n} указывает за пределы папки расширения")),
        }
    }
    let mut capabilities: Vec<String> = Vec::new();
    for c in &raw.capabilities {
        if KNOWN_CAPS.contains(&c.as_str()) && !capabilities.contains(c) {
            capabilities.push(c.clone());
        }
    }
    let name = {
        let n = raw.name.trim();
        if n.is_empty() { folder_name.clone() } else { n.chars().take(48).collect() }
    };
    let description: String = raw.description.trim().chars().take(240).collect();
    let version = raw.version.trim().to_string();
    ExtensionPackage {
        id: id.clone(),
        name,
        version,
        description,
        // Known paid ids stay paid even if the user edits extension.json.
        premium: raw.premium || is_paid_extension(&id),
        capabilities,
        folder: folder.to_path_buf(),
        entry: Some(entry_canon),
        valid: true,
        error: None,
    }
}

/// Extension roots in priority order: env override (`;` separated), user data
/// dir, folder next to the exe, working directory (debug builds only).
pub fn extension_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    // Environment override is a developer/QA seam only; a release build must
    // not execute arbitrary extensions from an env-supplied folder.
    let dev_root_allowed = cfg!(debug_assertions)
        || std::env::var("DSM_TEST_HOOKS").map(|v| v == "1").unwrap_or(false);
    if dev_root_allowed {
        if let Ok(v) = std::env::var("DUALSENSE_MOUSE_EXTENSIONS") {
            for part in v.split(';') {
                let p = part.trim();
                if !p.is_empty() {
                    roots.push(PathBuf::from(p));
                }
            }
        }
    }
    // Bundled extensions shipped with the app win ties; a newer copy installed
    // by the verified updater in the user-data folder still takes precedence.
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            roots.push(dir.join("extensions"));
        }
    }
    roots.push(v2config::data_dir().join("extensions"));
    if cfg!(debug_assertions) {
        if let Ok(cwd) = std::env::current_dir() {
            roots.push(cwd.join("extensions"));
        }
    }
    roots
}

/// Discover extensions under explicit roots (used by `discover_packages` and
/// by unit tests, so tests never touch process-wide environment variables).
pub fn discover_in_roots(roots: &[PathBuf]) -> Vec<ExtensionPackage> {
    let mut out: Vec<ExtensionPackage> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    let mut dirs_scanned = 0usize;
    for root in roots {
        let Ok(rd) = fs::read_dir(root) else { continue };
        let mut folders: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        folders.sort();
        for folder in folders {
            if dirs_scanned >= MAX_EXTENSION_FOLDERS {
                break;
            }
            let Some(name) = folder.file_name().and_then(|s| s.to_str()) else { continue };
            if name.starts_with('.') {
                continue;
            }
            dirs_scanned += 1;
            let key = name.to_string();
            let existing = index.get(&key).copied();
            let pkg = validate_package(&folder);
            if let Some(i) = existing {
                // A broken copy never hides a valid one. Between two valid
                // copies only a strictly newer version may replace the current
                // winner; equal/older user-folder copies cannot shadow bundled.
                let current = &out[i];
                let replace = if !current.valid {
                    pkg.valid
                } else if pkg.valid {
                    match (parse_version(&pkg.version), parse_version(&current.version)) {
                        (Some(new_v), Some(old_v)) => new_v > old_v,
                        _ => false,
                    }
                } else {
                    false
                };
                if replace {
                    out[i] = pkg;
                }
            } else {
                index.insert(key, out.len());
                out.push(pkg);
            }
        }
    }
    out
}

/// Discover extension folders without ever failing: missing roots are normal,
/// malformed extensions are reported as invalid entries and skipped.
pub fn discover_packages() -> Vec<ExtensionPackage> {
    discover_in_roots(&extension_roots())
}

/// JSON-friendly list for `/api/extensions`, bootstrap and live display.
pub fn list_json(shared: &Shared) -> serde_json::Value {
    let list = shared.extensions.lock().map(|g| g.clone()).unwrap_or_default();
    serde_json::to_value(list).unwrap_or_else(|_| serde_json::json!([]))
}

// ---------------------------------------------------------------------------
// Enabled-state persistence (<data_dir>/extensions.json)
// ---------------------------------------------------------------------------

#[derive(Default, Serialize, Deserialize)]
struct EnabledFile {
    #[serde(default)]
    enabled: BTreeMap<String, bool>,
}

pub fn enabled_path() -> PathBuf {
    v2config::data_dir().join("extensions.json")
}

fn load_enabled_at(path: &Path) -> BTreeMap<String, bool> {
    let Ok(text) = fs::read_to_string(path) else { return BTreeMap::new() };
    match serde_json::from_str::<EnabledFile>(&text) {
        Ok(f) => f
            .enabled
            .into_iter()
            .filter(|(id, _)| valid_extension_id(id))
            .collect(),
        Err(e) => {
            log::warn(format!(
                "Расширения: не удалось прочитать {} ({e}); считается, что все выключены",
                path.display()
            ));
            BTreeMap::new()
        }
    }
}

pub fn load_enabled() -> BTreeMap<String, bool> {
    load_enabled_at(&enabled_path())
}

fn save_enabled_at(path: &Path, map: &BTreeMap<String, bool>) -> Result<(), String> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|e| format!("не удалось создать папку: {e}"))?;
    let file = EnabledFile {
        enabled: map.iter().filter(|(id, _)| valid_extension_id(id)).map(|(k, v)| (k.clone(), *v)).collect(),
    };
    let json = serde_json::to_string_pretty(&file).map_err(|e| e.to_string())?;
    let tmp = parent.join(format!(".extensions.tmp{}", std::process::id()));
    {
        let mut f = fs::File::create(&tmp).map_err(|e| format!("не удалось записать extensions.json: {e}"))?;
        f.write_all(json.as_bytes()).map_err(|e| e.to_string())?;
        f.write_all(b"\n").map_err(|e| e.to_string())?;
        f.sync_all().map_err(|e| e.to_string())?;
    }
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("не удалось заменить extensions.json: {e}")
    })
}

pub fn save_enabled(map: &BTreeMap<String, bool>) -> Result<(), String> {
    save_enabled_at(&enabled_path(), map)
}

/// Enable or disable an installed extension at runtime.
pub fn set_enabled(shared: &Shared, id: &str, enabled: bool) -> Result<Vec<ExtensionInfo>, String> {
    if !valid_extension_id(id) {
        return Err("Некорректный идентификатор расширения".into());
    }
    let pkg = discover_packages().into_iter().find(|p| p.id == id && p.valid);
    let Some(pkg) = pkg else {
        return Err("Расширение не найдено: папка отсутствует или манифест некорректен".into());
    };
    if enabled {
        let (licensed, license_error) = license_state_for(&pkg);
        if !licensed {
            return Err(format!(
                "Расширение «{}» платное: нужен действующий лицензионный токен, подтверждённый основной программой ({})",
                pkg.name,
                license_error.unwrap_or_else(|| "лицензия не найдена".into())
            ));
        }
    }
    let mut map = shared.ext_enabled.lock().map_err(|_| "Состояние расширений недоступно".to_string())?;
    if enabled {
        map.insert(id.to_string(), true);
    } else {
        map.remove(id);
    }
    save_enabled(&map)?;
    log::info(format!(
        "Расширение {id}: {}",
        if enabled { "включено пользователем" } else { "выключено пользователем" }
    ));
    drop(map);
    // Let the host notice quickly and report the fresh status.
    std::thread::sleep(Duration::from_millis(140));
    Ok(shared.extensions.lock().map(|g| g.clone()).unwrap_or_default())
}

/// Restart an enabled extension so it re-reads its config (used after the UI
/// saves STT voice-operator settings). A disabled extension is left disabled.
pub fn restart(shared: &Shared, id: &str) -> Result<Vec<ExtensionInfo>, String> {
    if !valid_extension_id(id) {
        return Err("Некорректный идентификатор расширения".into());
    }
    let installed = discover_packages().iter().any(|p| p.id == id && p.valid);
    if !installed {
        return Err("Расширение не найдено: папка отсутствует или манифест некорректен".into());
    }
    let enabled_now = shared
        .ext_enabled
        .lock()
        .map(|m| m.get(id).copied().unwrap_or(false))
        .unwrap_or(false);
    if !enabled_now {
        return Ok(shared.extensions.lock().map(|g| g.clone()).unwrap_or_default());
    }
    // Temporarily disable: the monitor loop kills the child within its tick.
    {
        let mut map = shared.ext_enabled.lock().map_err(|_| "Состояние расширений недоступно".to_string())?;
        map.remove(id);
        save_enabled(&map)?;
    }
    let stop_deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let running = shared
            .extensions
            .lock()
            .map(|g| g.iter().any(|e| e.id == id && e.running))
            .unwrap_or(false);
        if !running || Instant::now() >= stop_deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    // Re-enable and wait briefly for the fresh process to report running.
    {
        let mut map = shared.ext_enabled.lock().map_err(|_| "Состояние расширений недоступно".to_string())?;
        map.insert(id.to_string(), true);
        save_enabled(&map)?;
    }
    let start_deadline = Instant::now() + Duration::from_secs(4);
    loop {
        let running = shared
            .extensions
            .lock()
            .map(|g| g.iter().any(|e| e.id == id && e.running))
            .unwrap_or(false);
        if running || Instant::now() >= start_deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    log::info(format!("Расширение {id}: перезапущено для применения настроек"));
    Ok(shared.extensions.lock().map(|g| g.clone()).unwrap_or_default())
}

// ---------------------------------------------------------------------------
// Host thread: spawn/monitor extension processes, bridge capture flag
// ---------------------------------------------------------------------------

struct ChildRun {
    child: Child,
    #[allow(dead_code)]
    link: Arc<ExtLink>,
    #[allow(dead_code)]
    entry: PathBuf,
    #[allow(dead_code)]
    started: Instant,
}

fn spawn_extension(pkg: &ExtensionPackage, shm_name: &str) -> Result<Child, String> {
    let entry = pkg.entry.as_ref().ok_or_else(|| "нет entry".to_string())?;
    let data_dir = v2config::data_dir();
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_default();
    let mut cmd = Command::new(entry);
    cmd.current_dir(&pkg.folder)
        .arg("--shm")
        .arg(shm_name)
        .arg("--api")
        .arg(EXT_API.to_string())
        .arg("--parent-pid")
        .arg(std::process::id().to_string())
        .arg("--data-dir")
        .arg(&data_dir)
        .arg("--app-dir")
        .arg(&exe_dir)
        .arg("--app-version")
        .arg(env!("CARGO_PKG_VERSION"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.spawn().map_err(|e| format!("не удалось запустить {}: {e}", entry.display()))
}

/// Enabled, valid, already-running observer extensions (`input.observe`) that
/// are not the active capture holder. Pure selection used by the host loop.
fn observer_extension_ids(
    packages: &[ExtensionPackage],
    enabled: &BTreeMap<String, bool>,
    active_id: Option<&str>,
) -> Vec<String> {
    packages
        .iter()
        .filter(|p| {
            p.valid
                && enabled.get(&p.id).copied().unwrap_or(false)
                && active_id != Some(p.id.as_str())
                && p.capabilities.iter().any(|c| c == EXT_CAP_INPUT_OBSERVE)
        })
        .map(|p| p.id.clone())
        .collect()
}

/// Background thread: discovers extensions, starts enabled ones, monitors
/// heartbeats/crashes and maintains the `capture_input` gate.
pub fn run(shared: Arc<Shared>) {
    let mut children: HashMap<String, ChildRun> = HashMap::new();
    let mut packages: Vec<ExtensionPackage> = Vec::new();
    let mut last_scan = Instant::now() - RESCAN_EVERY;
    // Value = (next retry instant, human-readable status). The retry delay
    // grows exponentially and stops after MAX_CONSECUTIVE_CRASHES until the
    // user explicitly toggles/restarts the extension.
    let mut spawn_failures: HashMap<String, (Instant, String)> = HashMap::new();
    let mut consecutive_failures: HashMap<String, u32> = HashMap::new();
    let mut logged_invalid: HashSet<String> = HashSet::new();
    let mut logged_missing: HashSet<String> = HashSet::new();
    let mut logged_errors: HashSet<String> = HashSet::new();
    let mut last_infos: Vec<ExtensionInfo> = Vec::new();
    let mut last_capture = false;
    let mut last_active_id: Option<String> = None;
    // id -> (package version, licensed, error). Version-tagged so a stale
    // verdict can never be reused after an extension folder/package changes.
    let mut license_state: HashMap<String, (String, bool, Option<String>)> = HashMap::new();
    let mut last_license_check = Instant::now() - LICENSE_RECHECK_EVERY;
    let mut last_license_epoch = 0u64;
    let mut last_license_pkg_sig = String::new();
    let mut prev_enabled: BTreeMap<String, bool> = BTreeMap::new();
    // Keep the last control snapshot across a single preempted seqlock read so
    // capture does not flicker off/on for one 16 ms host tick.
    let mut last_ctl: Option<(ExtControl, Instant)> = None;

    loop {
        let running = shared.running.load(Ordering::Relaxed);
        if !running {
            break;
        }
        crate::reporter::beat_ext();
        if last_scan.elapsed() >= RESCAN_EVERY {
            last_scan = Instant::now();
            packages = discover_packages();
            for p in &packages {
                if !p.valid && logged_invalid.insert(p.id.clone()) {
                    log::warn(format!(
                        "Расширение {} пропущено: {}",
                        p.id,
                        p.error.as_deref().unwrap_or("некорректный манифест")
                    ));
                }
            }
        }
        // Host-only license state for premium packages (signature ring + rotation
        // window + device binding + extension id/version). Re-checked when a token
        // is installed (epoch bump), when a premium package is added/updated
        // (version signature changes) or at most every LICENSE_RECHECK_EVERY, so a
        // newly installed/revoked/expired token or updated extension takes effect
        // immediately while idle ticks stay cheap.
        let license_epoch = crate::license::extension_license_epoch();
        let license_pkg_sig: String = packages
            .iter()
            .filter(|p| requires_license(p))
            .map(|p| format!("{}@{};", p.id, p.version))
            .collect();
        if license_epoch != last_license_epoch
            || license_pkg_sig != last_license_pkg_sig
            || last_license_check.elapsed() >= LICENSE_RECHECK_EVERY
        {
            last_license_epoch = license_epoch;
            last_license_pkg_sig = license_pkg_sig;
            last_license_check = Instant::now();
            license_state.clear();
            for p in &packages {
                if requires_license(p) {
                    let st = license_state_for(p);
                    if st.0 {
                        logged_errors.remove(&format!("license:{}", p.id));
                    }
                    license_state.insert(p.id.clone(), (p.version.clone(), st.0, st.1));
                }
            }
        }
        let enabled_map = shared.ext_enabled.lock().map(|g| g.clone()).unwrap_or_default();
        // An explicit off->on toggle clears the crash/backoff state immediately;
        // a crashed process that stays enabled still keeps its retry delay.
        for (id, on) in &enabled_map {
            if *on && !prev_enabled.get(id).copied().unwrap_or(false) {
                spawn_failures.remove(id);
                consecutive_failures.remove(id);
            }
        }
        prev_enabled = enabled_map.clone();
        let now = Instant::now();
        let pkg_by_id: HashMap<String, &ExtensionPackage> =
            packages.iter().map(|p| (p.id.clone(), p)).collect();

        // Log enabled extensions whose folder has disappeared (never fatal).
        for id in enabled_map.keys() {
            if !pkg_by_id.contains_key(id) && logged_missing.insert(id.clone()) {
                log::warn(format!(
                    "Расширение {id} включено, но его папка не найдена — продолжаем без него"
                ));
            }
        }

        // Stop children that are no longer enabled/installed/valid.
        let to_stop: Vec<String> = children
            .keys()
            .filter(|id| {
                let desired = enabled_map.get(*id).copied().unwrap_or(false);
                let valid = pkg_by_id.get(*id).map(|p| p.valid).unwrap_or(false);
                let licensed = pkg_by_id
                    .get(*id)
                    .map(|p| {
                        if !requires_license(p) {
                            true
                        } else {
                            cached_license_state(p, &license_state)
                                .map(|(ok, _)| ok)
                                .unwrap_or_else(|| license_state_for(p).0)
                        }
                    })
                    .unwrap_or(true);
                !desired || !valid || !licensed
            })
            .cloned()
            .collect();
        for id in to_stop {
            if let Some(mut run) = children.remove(&id) {
                let _ = run.child.kill();
                let _ = run.child.wait();
                log::info(format!("Расширение {id} остановлено"));
            }
        }

        // Reap crashed/exited children.
        let mut exited: Vec<(String, String, Duration)> = Vec::new();
        for (id, child) in children.iter_mut() {
            if let Ok(Some(st)) = child.child.try_wait() {
                exited.push((id.clone(), st.to_string(), child.started.elapsed()));
            }
        }
        for (id, st, uptime) in exited {
            children.remove(&id);
            if let Ok(mut counts) = shared.ext_crashes.lock() {
                let n = counts.entry(id.clone()).or_insert(0);
                *n = n.saturating_add(1);
            }
            // A process that ran for a minute before exiting is not a crash
            // loop: start its backoff sequence from scratch.
            if uptime >= Duration::from_secs(60) {
                consecutive_failures.remove(&id);
            }
            let count = consecutive_failures.entry(id.clone()).or_insert(0);
            *count = count.saturating_add(1);
            let n = *count;
            let now_exit = Instant::now();
            let (next_at, msg, warn_text) = if n >= MAX_CONSECUTIVE_CRASHES {
                (
                    now_exit + Duration::from_secs(24 * 3600),
                    format!(
                        "процесс завершился ({st}); перезапуск остановлен после {n} сбоев подряд — выключите и включите расширение заново"
                    ),
                    format!(
                        "Процесс расширения {id} завершился ({st}); перезапуск остановлен после {n} сбоев подряд"
                    ),
                )
            } else {
                let delay = SPAWN_RETRY * 2u32.pow((n - 1).min(4));
                (
                    now_exit + delay,
                    format!(
                        "процесс завершился ({st}); перезапуск через {} с",
                        delay.as_secs()
                    ),
                    format!(
                        "Процесс расширения {id} завершился ({st}); перезапуск не раньше чем через {} с (сбой {n}/{MAX_CONSECUTIVE_CRASHES})",
                        delay.as_secs()
                    ),
                )
            };
            spawn_failures.insert(id.clone(), (next_at, msg));
            if logged_errors.insert(format!("exit:{id}:{st}:{n}")) {
                log::warn(warn_text);
            }
        }

        // Start enabled extensions that are valid and not running.
        for pkg in &packages {
            if !pkg.valid {
                continue;
            }
            if !enabled_map.get(&pkg.id).copied().unwrap_or(false) {
                continue;
            }
            if requires_license(pkg) {
                let (licensed, err) = cached_license_state(pkg, &license_state)
                    .unwrap_or_else(|| license_state_for(pkg));
                if !licensed {
                    if logged_errors.insert(format!("license:{}", pkg.id)) {
                        log::warn(format!(
                            "Расширение {} не запущено: {}",
                            pkg.id,
                            err.as_deref().unwrap_or("нет действующего лицензионного токена")
                        ));
                    }
                    continue;
                }
            }
            if children.contains_key(&pkg.id) {
                continue;
            }
            if let Some((next_at, _)) = spawn_failures.get(&pkg.id) {
                if now < *next_at {
                    continue;
                }
            }
            let Some(entry) = &pkg.entry else { continue };
            if !entry.is_file() {
                if logged_missing.insert(pkg.id.clone()) {
                    log::warn(format!("Расширение {}: файл {} не найден", pkg.id, entry.display()));
                }
                continue;
            }
            match ExtLink::create(&pkg.id) {
                Ok(link) => match spawn_extension(pkg, link.name()) {
                    Ok(child) => {
                        spawn_failures.remove(&pkg.id);
                        logged_errors.remove(&format!("spawn:{}", pkg.id));
                        logged_missing.remove(&pkg.id);
                        log::info(format!("Расширение {} запущено (PID {})", pkg.id, child.id()));
                        children.insert(
                            pkg.id.clone(),
                            ChildRun {
                                child,
                                link,
                                entry: entry.clone(),
                                started: Instant::now(),
                            },
                        );
                    }
                    Err(e) => {
                        spawn_failures.insert(pkg.id.clone(), (now + SPAWN_RETRY, e.clone()));
                        if logged_errors.insert(format!("spawn:{}", pkg.id)) {
                            log::warn(format!("Расширение {} не запущено: {e}", pkg.id));
                        }
                    }
                },
                Err(e) => {
                    spawn_failures.insert(pkg.id.clone(), (now + SPAWN_RETRY, e.clone()));
                    if logged_errors.insert(format!("spawn:{}", pkg.id)) {
                        log::warn(format!("Расширение {}: канал недоступен: {e}", pkg.id));
                    }
                }
            }
        }

        // Pick the single active extension that provides input capture.
        let active_id = packages
            .iter()
            .filter(|p| p.valid && children.contains_key(&p.id))
            .find(|p| p.capabilities.iter().any(|c| c == EXT_CAP_INPUT_CAPTURE))
            .map(|p| p.id.clone())
            .filter(|id| enabled_map.get(id).copied().unwrap_or(false));
        let active_link = active_id
            .as_ref()
            .and_then(|id| children.get(id))
            .map(|c| c.link.clone());
        let active_changed = active_id != last_active_id;
        if active_changed {
            last_ctl = None;
            if let Some(id) = &active_id {
                log::info(format!("Активное расширение ввода: {id}"));
            }
            last_active_id = active_id.clone();
        }

        // Publish active link to the engine, read control/heartbeat.
        let granted = shared.extension_capture_granted.load(Ordering::Relaxed);
        let now_ms = unsafe { GetTickCount() };
        let mut capture = false;
        let mut overlay = false;
        let active_ctl = match active_link.as_ref().and_then(|l| l.read_control()) {
            Some(ctl) => {
                last_ctl = Some((ctl, Instant::now()));
                Some(ctl)
            }
            None if active_link.is_some() => last_ctl.and_then(|(ctl, at)| {
                if at.elapsed() <= Duration::from_millis(100) {
                    Some(ctl)
                } else {
                    None
                }
            }),
            None => {
                last_ctl = None;
                None
            }
        };
        if let Some(ctl) = active_ctl {
            let fresh = now_ms.wrapping_sub(ctl.heartbeat_ms) < HEARTBEAT_STALE_MS;
            if fresh {
                overlay = ctl.overlay_visible != 0;
                capture = ctl.capture_input != 0 && granted;
            }
        }
        if capture != last_capture {
            log::info(format!(
                "Расширение: захват ввода {}",
                if capture { "включён" } else { "снят" }
            ));
            last_capture = capture;
        }
        shared.extension_capture.store(capture, Ordering::Relaxed);
        shared.extension_overlay.store(overlay, Ordering::Relaxed);
        if let Ok(mut slot) = shared.ext_link.lock() {
            *slot = active_link;
        }
        // Read-only observer links: enabled extensions with `input.observe`
        // (e.g. STT Mute trigger) get the controller stream without muting the
        // built-in layers. The active capture extension already gets ext_link.
        let observe_links: Vec<Arc<ExtLink>> =
            observer_extension_ids(&packages, &enabled_map, active_id.as_deref())
                .into_iter()
                .filter_map(|id| children.get(&id).map(|c| c.link.clone()))
                .collect();
        if let Ok(mut slot) = shared.ext_observe_links.lock() {
            *slot = observe_links;
        }

        // Rebuild info list for UI.
        let mut infos: Vec<ExtensionInfo> = Vec::new();
        for p in &packages {
            let enabled = enabled_map.get(&p.id).copied().unwrap_or(false);
            let is_running = children.contains_key(&p.id);
            let (licensed, license_error) = if requires_license(p) {
                cached_license_state(p, &license_state).unwrap_or_else(|| license_state_for(p))
            } else {
                (true, None)
            };
            let (status, error) = if !p.valid {
                ("invalid".to_string(), p.error.clone())
            } else if !licensed {
                ("unlicensed".to_string(), license_error.clone())
            } else if !enabled {
                ("disabled".to_string(), None)
            } else if is_running {
                if active_id.as_deref() == Some(p.id.as_str()) && capture {
                    ("active".to_string(), None)
                } else {
                    ("running".to_string(), None)
                }
            } else if let Some((_, e)) = spawn_failures.get(&p.id) {
                ("error".to_string(), Some(e.clone()))
            } else {
                ("starting".to_string(), None)
            };
            infos.push(ExtensionInfo {
                id: p.id.clone(),
                name: p.name.clone(),
                version: p.version.clone(),
                description: p.description.clone(),
                premium: requires_license(p),
                installed: true,
                valid: p.valid,
                enabled,
                running: is_running,
                status,
                error,
                capabilities: p.capabilities.clone(),
                license_required: requires_license(p),
                licensed,
                license_error: if licensed { None } else { license_error },
            });
        }
        if infos != last_infos {
            if let Ok(mut slot) = shared.extensions.lock() {
                *slot = infos.clone();
            }
            last_infos = infos;
        }

        std::thread::sleep(HOST_TICK);
    }

    // Shutdown: stop all extension processes and release the bridge.
    for (id, mut run) in children.drain() {
        let _ = run.child.kill();
        let _ = run.child.wait();
        log::info(format!("Расширение {id} остановлено при выходе"));
    }
    shared.extension_capture.store(false, Ordering::Relaxed);
    shared.extension_overlay.store(false, Ordering::Relaxed);
    shared.extension_capture_granted.store(false, Ordering::Relaxed);
    if let Ok(mut slot) = shared.ext_link.lock() {
        *slot = None;
    }
    log::info("Поток расширений остановлен");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dualsense::TouchPoint;

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("dsm_ext_{tag}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn write_ext(root: &Path, folder: &str, manifest: &str, entry: Option<&[u8]>) {
        let dir = root.join(folder);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("extension.json"), manifest).unwrap();
        if let Some(bytes) = entry {
            fs::write(dir.join("dummy.exe"), bytes).unwrap();
        }
    }

    #[test]
    fn valid_extension_id_rules() {
        assert!(valid_extension_id("swipe-keypad"));
        assert!(valid_extension_id("ab"));
        assert!(!valid_extension_id("a"));
        assert!(!valid_extension_id("Swipe-Keypad"));
        assert!(!valid_extension_id("swipe_keypad"));
        assert!(!valid_extension_id("swipe keypad"));
        assert!(!valid_extension_id("../evil"));
        assert!(!valid_extension_id(&"a".repeat(33)));
    }

    #[test]
    fn missing_extension_root_is_not_an_error() {
        let d = temp_dir("missing");
        let root = d.join("extensions");
        // Missing or empty root: no packages, no panic.
        assert!(discover_in_roots(std::slice::from_ref(&root)).is_empty());
        fs::create_dir_all(&root).unwrap();
        assert!(discover_in_roots(std::slice::from_ref(&root)).is_empty());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn manifest_validation_rejects_broken_and_traversal_entries() {
        let d = temp_dir("validate");
        let root = d.join("extensions");
        let good = r#"{"schema":1,"id":"swipe-keypad","name":"Swipe-KeyPad","version":"0.1.0","api":2,"min_app":"0.2.0","entry":"dummy.exe","description":"test","premium":true,"capabilities":["input.raw","input.capture","input.observe","bogus"]}"#;
        write_ext(&root, "swipe-keypad", good, Some(b"MZ"));
        let p = validate_package(&root.join("swipe-keypad"));
        assert!(p.valid, "{:?}", p.error);
        assert_eq!(p.name, "Swipe-KeyPad");
        assert_eq!(
            p.capabilities,
            vec!["input.raw".to_string(), "input.capture".to_string(), "input.observe".to_string()]
        );
        assert!(p.premium);

        // Known paid ids cannot opt out of licensing by editing extension.json
        // (e.g. setting "premium": false or shipping a modified folder copy).
        let free_lie = good.replace("\"premium\":true", "\"premium\":false");
        assert_ne!(free_lie, good);
        write_ext(&root, "swipe-keypad", &free_lie, Some(b"MZ"));
        let p_free = validate_package(&root.join("swipe-keypad"));
        assert!(p_free.valid, "{:?}", p_free.error);
        assert!(p_free.premium, "host paid-id list must override the manifest flag");
        assert!(requires_license(&p_free));
        assert!(is_paid_extension("swipe-keypad"));
        assert!(!is_paid_extension("stt"));

        // Path traversal / absolute / non-exe entries must never become valid.
        for entry in ["..\\..\\Windows\\System32\\cmd.exe", "C:\\Windows\\System32\\cmd.exe", "sub/dummy.exe", "dummy.txt", "CON.exe", ""] {
            let id = "bad-entry";
            let m = format!(r#"{{"schema":1,"id":"{id}","name":"Bad","version":"0.1.0","api":2,"entry":"{entry}"}}"#);
            write_ext(&root, id, &m, Some(b"MZ"));
            let p = validate_package(&root.join(id));
            assert!(!p.valid, "entry {entry:?} must be rejected");
            let _ = fs::remove_dir_all(root.join(id));
        }
        // Wrong id, wrong api, wrong schema, missing exe, broken JSON.
        write_ext(&root, "id-mismatch", &good.replace("swipe-keypad", "other-id"), Some(b"MZ"));
        assert!(!validate_package(&root.join("id-mismatch")).valid);
        write_ext(&root, "wrong-api", &good.replace("\"api\":2", "\"api\":9").replace("swipe-keypad", "wrong-api"), Some(b"MZ"));
        assert!(!validate_package(&root.join("wrong-api")).valid);
        // API 1 (Swipe-KeyPad 0.1.x) is incompatible with the API 2 host: the
        // optional extension is reported invalid and never spawned, core works.
        write_ext(&root, "old-api", &good.replace("\"api\":2", "\"api\":1").replace("swipe-keypad", "old-api"), Some(b"MZ"));
        let old = validate_package(&root.join("old-api"));
        assert!(!old.valid);
        assert!(old.error.unwrap_or_default().contains("API"), "error should mention API");
        write_ext(&root, "no-entry", &good.replace("swipe-keypad", "no-entry"), None);
        assert!(!validate_package(&root.join("no-entry")).valid);
        write_ext(&root, "broken", "{not json", Some(b"MZ"));
        assert!(!validate_package(&root.join("broken")).valid);
        write_ext(&root, "future-app", &good.replace("swipe-keypad", "future-app").replace("0.2.0", "9.9.9"), Some(b"MZ"));
        assert!(!validate_package(&root.join("future-app")).valid);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn invalid_high_priority_copy_does_not_shadow_valid_lower_priority_one() {
        let d = temp_dir("shadow");
        let high = d.join("user-ext");
        let low = d.join("bundled-ext");
        let good = r#"{"schema":1,"id":"swipe-keypad","name":"Swipe-KeyPad","version":"0.1.0","api":2,"entry":"dummy.exe","capabilities":["input.capture"]}"#;
        write_ext(&low, "swipe-keypad", good, Some(b"MZ"));
        write_ext(&high, "swipe-keypad", "{broken", Some(b"MZ"));
        let pkgs = discover_in_roots(&[high.clone(), low.clone()]);
        let pkg = pkgs.iter().find(|p| p.id == "swipe-keypad").cloned().expect("package");
        assert!(pkg.valid, "valid bundled copy must not be hidden: {:?}", pkg.error);
        assert!(pkg.folder.starts_with(&low));

        // A valid high-priority copy still wins over the lower-priority one.
        write_ext(&high, "swipe-keypad", &good.replace("0.1.0", "0.2.0"), Some(b"MZ"));
        let pkgs = discover_in_roots(&[high.clone(), low.clone()]);
        let pkg = pkgs.iter().find(|p| p.id == "swipe-keypad").cloned().expect("package");
        assert!(pkg.valid);
        assert_eq!(pkg.version, "0.2.0");
        assert!(pkg.folder.starts_with(&high));

        // Two broken copies: still reported as one invalid entry.
        write_ext(&high, "swipe-keypad", "{broken", Some(b"MZ"));
        let bad = d.join("bad-low");
        write_ext(&bad, "swipe-keypad", "{also broken", Some(b"MZ"));
        let pkgs = discover_in_roots(&[high, bad]);
        let pkg = pkgs.iter().find(|p| p.id == "swipe-keypad").cloned().expect("package");
        assert!(!pkg.valid && pkg.error.is_some());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn discovery_tolerates_bad_folder_and_keeps_valid_ones() {
        let d = temp_dir("discover");
        let root = d.join("ext");
        let good = r#"{"schema":1,"id":"good-ext","name":"Good","version":"0.1.0","api":2,"entry":"dummy.exe","capabilities":["input.capture"]}"#;
        write_ext(&root, "good-ext", good, Some(b"MZ"));
        write_ext(&root, "bad-ext", "{oops", Some(b"MZ"));
        let pkgs = discover_in_roots(std::slice::from_ref(&root));
        let good_pkg = pkgs.iter().find(|p| p.id == "good-ext").cloned();
        let bad_pkg = pkgs.iter().find(|p| p.id == "bad-ext").cloned();
        assert!(good_pkg.map(|p| p.valid).unwrap_or(false));
        let bad = bad_pkg.expect("bad folder should be reported as invalid");
        assert!(!bad.valid && bad.error.is_some());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn observer_extension_selection_excludes_active_disabled_invalid_and_non_observers() {
        let pkg = |id: &str, valid: bool, caps: &[&str]| ExtensionPackage {
            id: id.into(),
            name: id.into(),
            version: "0.1.1".into(),
            description: String::new(),
            premium: false,
            capabilities: caps.iter().map(|s| s.to_string()).collect(),
            folder: std::path::PathBuf::from(id),
            entry: None,
            valid,
            error: None,
        };
        let packages = vec![
            pkg("stt", true, &["input.observe", "overlay"]),
            pkg("swipe-keypad", true, &["input.capture"]),
            pkg("observer-capture", true, &["input.capture", "input.observe"]),
            pkg("disabled", true, &["input.observe"]),
            pkg("invalid", false, &["input.observe"]),
            pkg("plain", true, &["overlay"]),
        ];
        let mut enabled = BTreeMap::new();
        enabled.insert("stt".to_string(), true);
        enabled.insert("swipe-keypad".to_string(), true);
        enabled.insert("observer-capture".to_string(), true);
        enabled.insert("invalid".to_string(), true);
        enabled.insert("plain".to_string(), true);
        enabled.insert("disabled".to_string(), false);
        assert_eq!(
            observer_extension_ids(&packages, &enabled, Some("swipe-keypad")),
            vec!["stt".to_string(), "observer-capture".to_string()]
        );
        assert_eq!(
            observer_extension_ids(&packages, &enabled, Some("observer-capture")),
            vec!["stt".to_string()]
        );
        assert!(observer_extension_ids(&packages, &enabled, None).contains(&"stt".to_string()));
    }

    #[test]
    fn ext_link_publishes_state_and_reads_control() {
        let link = ExtLink::create("unit-test-ext").expect("mapping");
        let mut st = ControllerState {
            lx: 10,
            ly: 20,
            rx: 200,
            ry: 220,
            l2: 40,
            r2: 210,
            square: true,
            cross: true,
            dpad_up: true,
            ..ControllerState::default()
        };
        st.touch[0] = TouchPoint { active: true, id: 7, x: 1234, y: 567 };
        st.gyro = [123, -456, 789];
        st.accel = [-1000, 2000, -3000];
        st.sensor_timestamp = 0x0102_0304;
        st.full = true;
        link.publish_input(Some(&st), IN_CONNECTED | IN_FULL | IN_CAPTURE_GRANTED);
        let (flags, buttons, frame, lx, _ly, xy) = link.test_write_input_readback();
        // publish_input adds IN_MOTION_VALID for full reports.
        assert_eq!(flags, IN_CONNECTED | IN_FULL | IN_CAPTURE_GRANTED | IN_MOTION_VALID);
        assert_eq!(buttons & (BTN_SQUARE | BTN_CROSS | BTN_DPAD_UP), BTN_SQUARE | BTN_CROSS | BTN_DPAD_UP);
        assert_eq!(buttons & (BTN_CIRCLE | BTN_TRIANGLE), 0);
        assert!(frame >= 1);
        assert_eq!(lx, 10);
        assert_eq!(xy[0][0], 1234);
        assert_eq!(xy[1][0], 567);
        let (gyro, accel, ts, api) = link.test_read_motion();
        assert_eq!(api, EXT_API);
        assert_eq!(api, 2);
        assert_eq!(gyro, [123, -456, 789]);
        assert_eq!(accel, [-1000, 2000, -3000]);
        assert_eq!(ts, 0x0102_0304);
        // No control block written yet: heartbeat 0 is stale, capture is not granted by host code.
        let ctl = link.read_control();
        assert!(ctl.is_none() || ctl.unwrap().capture_input == 0);
        drop(link);
    }

    #[test]
    fn ext_link_motion_tail_is_cleared_for_neutral_and_simple_reports() {
        let link = ExtLink::create("unit-test-motion").expect("mapping");
        let mut st = ControllerState {
            gyro: [11, 22, 33],
            accel: [44, 55, 66],
            sensor_timestamp: 777,
            full: true,
            ..ControllerState::default()
        };
        link.publish_input(Some(&st), IN_CONNECTED | IN_FULL);
        let (flags, _, frame1, _, _, _) = link.test_write_input_readback();
        assert!(flags & IN_MOTION_VALID != 0);
        assert_eq!(link.test_read_motion().0, [11, 22, 33]);

        // Neutral frame (paused/passive/handoff/guard): zeros, flag cleared.
        link.publish_input(None, IN_CONNECTED);
        let (flags, _, frame2, _, _, _) = link.test_write_input_readback();
        assert_eq!(flags & IN_MOTION_VALID, 0);
        assert!(frame2 > frame1, "frame counter keeps incrementing");
        let (gyro, accel, ts, _) = link.test_read_motion();
        assert_eq!((gyro, accel, ts), ([0; 3], [0; 3], 0));

        // BT simple report (full=false) with junk motion: zeros, flag cleared.
        st.full = false;
        link.publish_input(Some(&st), IN_CONNECTED);
        let (flags, _, _, _, _, _) = link.test_write_input_readback();
        assert_eq!(flags & IN_MOTION_VALID, 0);
        let (gyro, accel, ts, _) = link.test_read_motion();
        assert_eq!((gyro, accel, ts), ([0; 3], [0; 3], 0));
        drop(link);
    }

    #[test]
    fn bundled_extension_manifest_matches_host_api_and_version() {
        // The dist copy is what the installer/portable zip ships and what the
        // manifest script reads; both it and the source manifest must be API 2.
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        for rel in [
            "extensions/swipe-keypad/extension.json",
            "dist/extensions/swipe-keypad/extension.json",
        ] {
            let path = root.join(rel);
            let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            let v: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert_eq!(v["api"], EXT_API, "{rel} api");
            assert_eq!(v["id"], "swipe-keypad", "{rel} id");
            let ver = v["version"].as_str().unwrap_or("");
            assert!(!ver.is_empty(), "{rel} version");
            let cargo = fs::read_to_string(root.join("extensions/swipe-keypad/Cargo.toml")).unwrap();
            let cargo_ver = cargo
                .lines()
                .find_map(|l| l.strip_prefix("version = \""))
                .and_then(|s| s.strip_suffix('"'))
                .unwrap_or("");
            assert_eq!(ver, cargo_ver, "{rel} version must match Cargo.toml");
            let min_app = v["min_app"].as_str().unwrap_or("");
            assert!(
                version_at_least(env!("CARGO_PKG_VERSION"), min_app),
                "{rel} min_app {min_app} must be satisfied by app {}",
                env!("CARGO_PKG_VERSION")
            );
        }
    }

    #[test]
    fn enabled_state_roundtrip_and_corrupt_file() {
        let d = temp_dir("state");
        let path = d.join("extensions.json");
        let mut map = BTreeMap::new();
        map.insert("swipe-keypad".to_string(), true);
        map.insert("Bad ID!".to_string(), true);
        save_enabled_at(&path, &map).unwrap();
        let loaded = load_enabled_at(&path);
        assert_eq!(loaded.get("swipe-keypad"), Some(&true));
        assert!(!loaded.contains_key("Bad ID!"));
        fs::write(&path, "{broken").unwrap();
        assert!(load_enabled_at(&path).is_empty());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn version_parser_accepts_prerelease_and_compares_numeric_core() {
        assert_eq!(parse_version("0.2.0"), Some((0, 2, 0)));
        assert_eq!(parse_version("0.2.0-alpha.1"), Some((0, 2, 0)));
        assert_eq!(parse_version("v0.2.0-alpha.1+build.7"), Some((0, 2, 0)));
        assert_eq!(parse_version("1.2.3-rc.1"), Some((1, 2, 3)));
        assert_eq!(parse_version("0.2"), Some((0, 2, 0)));
        for bad in ["", "abc", "0.2.0-", "0.2.0-+x", "0.2.0-alpha!", "1.2.3.4", "0.x.0", "0.2.0+"] {
            assert!(parse_version(bad).is_none(), "must reject {bad:?}");
        }
        // Prerelease of the same numeric core satisfies min_app = "0.2.0".
        assert!(version_at_least("0.2.0-alpha.1", "0.2.0"));
        assert!(version_at_least("0.2.0-alpha.1", "0.2.0-alpha.0"));
        assert!(version_at_least("0.2.1", "0.2.0"));
        assert!(!version_at_least("0.2.0-alpha.1", "0.2.1"));
        assert!(!version_at_least("0.1.9", "0.2.0"));
        assert!(!version_at_least("0.2.0-alpha.1", "9.9.9"));
        // The running package version (with or without a prerelease suffix)
        // is always accepted as min_app for itself.
        assert!(version_at_least(env!("CARGO_PKG_VERSION"), "0.2.0"));
    }

    #[test]
    fn cached_license_state_is_version_tagged() {
        let pkg = ExtensionPackage {
            id: "swipe-keypad".into(),
            name: "Swipe-KeyPad".into(),
            version: "0.3.2".into(),
            description: String::new(),
            premium: true,
            capabilities: Vec::new(),
            folder: PathBuf::from("swipe-keypad"),
            entry: Some(PathBuf::from("swipe-keypad.exe")),
            valid: true,
            error: None,
        };
        let mut state: HashMap<String, (String, bool, Option<String>)> = HashMap::new();
        // A cached grant for an older version must not unlock the updated package.
        state.insert("swipe-keypad".into(), ("0.3.0".into(), true, None));
        assert_eq!(cached_license_state(&pkg, &state), None);
        // A matching version returns the cached verdict (granted or denied).
        state.insert("swipe-keypad".into(), ("0.3.2".into(), false, Some("истёк".into())));
        assert_eq!(cached_license_state(&pkg, &state), Some((false, Some("истёк".into()))));
        state.insert("swipe-keypad".into(), ("0.3.2".into(), true, None));
        assert_eq!(cached_license_state(&pkg, &state), Some((true, None)));
        // Unknown/new package id is not in cache -> caller recomputes/fails closed.
        let mut newer = pkg.clone();
        newer.version = "0.4.0".into();
        assert_eq!(cached_license_state(&newer, &state), None);
    }
}
