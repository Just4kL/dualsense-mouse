//! Client side of the host ↔ extension shared-memory channel.
//!
//! The host (DualSenseMouse.exe, `src/extensions.rs`) creates the mapping
//! `Local\DualSenseMouse.Ext.<id>.<nonce>.v2` (112 bytes, `#[repr(C)]`) before
//! spawning the extension. Layout and seqlock rules are documented in
//! `docs/EXTENSIONS.md`; `ExtShared` here must stay byte-identical to the
//! host's struct (API 2 appends the motion tail after the control block).

use std::sync::atomic::{AtomicI32, Ordering};
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE};
use windows_sys::Win32::System::Memory::{
    MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, FILE_MAP_READ, FILE_MAP_WRITE,
    MEMORY_MAPPED_VIEW_ADDRESS,
};
use windows_sys::Win32::System::SystemInformation::GetTickCount;

pub const EXT_MAGIC: u32 = 0x5853_4D44; // "DSMX" little-endian
pub const EXT_API: u32 = 2;

// Host API 2 wire flags/buttons (complete set kept for the shared-memory
// contract; the STT client only consumes a subset at runtime).
#[allow(dead_code)]
pub const IN_CONNECTED: u32 = 1 << 0;
#[allow(dead_code)]
pub const IN_FULL: u32 = 1 << 1;
#[allow(dead_code)]
pub const IN_GUARD_BLOCKED: u32 = 1 << 2;
#[allow(dead_code)]
pub const IN_CAPTURE_GRANTED: u32 = 1 << 3;
#[allow(dead_code)]
pub const IN_INPUT_ALLOWED: u32 = 1 << 4;
/// The motion tail (gyro/accel/sensor_timestamp) is valid for this frame.
pub const IN_MOTION_VALID: u32 = 1 << 5;

#[allow(dead_code)]
pub const BTN_SQUARE: u32 = 1 << 0;
#[allow(dead_code)]
pub const BTN_CROSS: u32 = 1 << 1;
#[allow(dead_code)]
pub const BTN_CIRCLE: u32 = 1 << 2;
#[allow(dead_code)]
pub const BTN_TRIANGLE: u32 = 1 << 3;
#[allow(dead_code)]
pub const BTN_DPAD_UP: u32 = 1 << 4;
#[allow(dead_code)]
pub const BTN_DPAD_RIGHT: u32 = 1 << 5;
#[allow(dead_code)]
pub const BTN_DPAD_DOWN: u32 = 1 << 6;
#[allow(dead_code)]
pub const BTN_DPAD_LEFT: u32 = 1 << 7;
#[allow(dead_code)]
pub const BTN_L1: u32 = 1 << 8;
#[allow(dead_code)]
pub const BTN_R1: u32 = 1 << 9;
#[allow(dead_code)]
pub const BTN_L2_DIGITAL: u32 = 1 << 10;
#[allow(dead_code)]
pub const BTN_R2_DIGITAL: u32 = 1 << 11;
#[allow(dead_code)]
pub const BTN_CREATE: u32 = 1 << 12;
#[allow(dead_code)]
pub const BTN_OPTIONS: u32 = 1 << 13;
#[allow(dead_code)]
pub const BTN_L3: u32 = 1 << 14;
#[allow(dead_code)]
pub const BTN_R3: u32 = 1 << 15;
#[allow(dead_code)]
pub const BTN_PS: u32 = 1 << 16;
#[allow(dead_code)]
pub const BTN_TOUCH_CLICK: u32 = 1 << 17;
pub const BTN_MUTE: u32 = 1 << 18;

/// Host ↔ extension shared block (112 bytes, API 2). Must match `ExtShared`
/// in the host's `src/extensions.rs` byte for byte. Bytes 0..96 are identical
/// to API 1; the motion tail is appended after the control block.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ExtShared {
    // host → extension input block (seqlock `in_seq`)
    pub in_seq: i32,
    pub in_magic: u32,
    pub in_api: u32,
    pub in_flags: u32,
    pub tick_ms: u32,
    pub frame_no: u32,
    pub buttons: u32,
    pub lx: u8,
    pub ly: u8,
    pub rx: u8,
    pub ry: u8,
    pub l2: u8,
    pub r2: u8,
    pub l2_digital: u8,
    pub r2_digital: u8,
    pub touch0_active: u8,
    pub touch0_id: u8,
    pub touch1_active: u8,
    pub touch1_id: u8,
    pub touch_x: [u16; 2],
    pub touch_y: [u16; 2],
    pub pad0: u32,
    // extension → host control block (seqlock `ctl_seq`)
    pub ctl_seq: i32,
    pub ctl_magic: u32,
    pub ctl_api: u32,
    pub capture_input: u32,
    pub overlay_visible: u32,
    pub heartbeat_ms: u32,
    pub status_code: u32,
    pub ctl_reserved: [u32; 4],
    // API 2: motion tail (written inside the `in_seq` seqlock)
    pub gyro: [i16; 3],
    pub accel: [i16; 3],
    pub sensor_timestamp: u32,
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

#[derive(Clone, Copy, Debug, Default)]
#[allow(dead_code)] // complete decoded touch record (wire contract)
pub struct Touch {
    pub active: bool,
    pub id: u8,
    pub x: u16,
    pub y: u16,
}

/// One decoded host input frame (API 2 wire contract; the STT client reads
/// only the flags, freshness/button bits and motion validity at runtime).
#[derive(Clone, Copy, Debug, Default)]
#[allow(dead_code)]
pub struct InputFrame {
    pub flags: u32,
    pub tick_ms: u32,
    pub frame_no: u32,
    pub buttons: u32,
    pub lx: u8,
    pub ly: u8,
    pub rx: u8,
    pub ry: u8,
    pub l2: u8,
    pub r2: u8,
    pub touch: [Touch; 2],
    /// Raw DualSense motion (API 2): valid only when `motion_valid()` is true.
    pub gyro: [i16; 3],
    pub accel: [i16; 3],
    pub sensor_timestamp: u32,
}

impl InputFrame {
    pub fn btn(&self, bit: u32) -> bool {
        self.buttons & bit != 0
    }
    /// True when the host marked the motion tail as valid for this frame
    /// (full report, input allowed). Otherwise gyro/accel/timestamp are zero.
    #[cfg(test)]
    pub fn motion_valid(&self) -> bool {
        self.flags & IN_MOTION_VALID != 0
    }
    /// Motion telemetry for diagnostics/tests; `None` when not valid.
    #[cfg(test)]
    pub fn motion(&self) -> Option<([i16; 3], [i16; 3], u32)> {
        if self.motion_valid() {
            Some((self.gyro, self.accel, self.sensor_timestamp))
        } else {
            None
        }
    }
}

/// Read-only Mute trigger from a host observer frame (`input.observe`).
/// Requires an allowed controller input, a connected pad, a frame not older
/// than 200 ms and the Mute button bit. Never consumes or captures input.
pub fn mute_trigger(frame: Option<InputFrame>, now_ms: u32) -> bool {
    match frame {
        Some(f) => {
            (f.flags & (IN_INPUT_ALLOWED | IN_CONNECTED)) == (IN_INPUT_ALLOWED | IN_CONNECTED)
                && now_ms.wrapping_sub(f.tick_ms) <= 200
                && f.btn(BTN_MUTE)
        }
        None => false,
    }
}

pub struct Shm {
    handle: HANDLE,
    ptr: *mut ExtShared,
}

unsafe impl Send for Shm {}

impl Shm {
    /// Open the mapping created by the host.
    pub fn open(name: &str) -> Result<Shm, String> {
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            let handle = OpenFileMappingW(FILE_MAP_READ | FILE_MAP_WRITE, 0, wide.as_ptr());
            if handle.is_null() {
                return Err(format!(
                    "OpenFileMappingW({name}) failed / ошибка {}",
                    GetLastError()
                ));
            }
            let view = MapViewOfFile(
                handle,
                FILE_MAP_READ | FILE_MAP_WRITE,
                0,
                0,
                std::mem::size_of::<ExtShared>(),
            );
            let ptr = view.Value as *mut ExtShared;
            if ptr.is_null() {
                let e = GetLastError();
                CloseHandle(handle);
                return Err(format!("MapViewOfFile({name}) failed / ошибка {e}"));
            }
            Ok(Shm { handle, ptr })
        }
    }

    /// Seqlock read of the host's input block. Returns None if the block is
    /// being written, has a wrong magic/API or the seqlock never settles.
    pub fn read_input(&self) -> Option<InputFrame> {
        read_input_ptr(self.ptr)
    }

    /// Publish the extension control block (capture flag, overlay visibility,
    /// heartbeat, debug status). Call at least every ~100 ms.
    pub fn write_control(&self, capture: bool, overlay: bool, status: u32) {
        let p = self.ptr;
        unsafe {
            let seq = &*(std::ptr::addr_of!((*p).ctl_seq) as *const AtomicI32);
            let s = seq.fetch_add(1, Ordering::SeqCst);
            std::ptr::write_volatile(std::ptr::addr_of_mut!((*p).capture_input), capture as u32);
            std::ptr::write_volatile(std::ptr::addr_of_mut!((*p).overlay_visible), overlay as u32);
            std::ptr::write_volatile(std::ptr::addr_of_mut!((*p).heartbeat_ms), GetTickCount());
            std::ptr::write_volatile(std::ptr::addr_of_mut!((*p).status_code), status);
            seq.store(s.wrapping_add(2), Ordering::SeqCst);
        }
    }
}

impl Drop for Shm {
    fn drop(&mut self) {
        unsafe {
            UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                Value: self.ptr as *mut std::ffi::c_void,
            });
            CloseHandle(self.handle);
        }
    }
}

/// Seqlock read of an `ExtShared` block (shared by `Shm::read_input` and unit
/// tests that use a stack-allocated block). The motion tail is read inside the
/// same `in_seq` odd→even window and only when `IN_MOTION_VALID` is set.
fn read_input_ptr(p: *const ExtShared) -> Option<InputFrame> {
    unsafe {
        let seq = &*(std::ptr::addr_of!((*p).in_seq) as *const AtomicI32);
        for _ in 0..32 {
            let s1 = seq.load(Ordering::SeqCst);
            if s1 & 1 != 0 {
                std::hint::spin_loop();
                continue;
            }
            let magic = std::ptr::read_volatile(std::ptr::addr_of!((*p).in_magic));
            let api = std::ptr::read_volatile(std::ptr::addr_of!((*p).in_api));
            let flags = std::ptr::read_volatile(std::ptr::addr_of!((*p).in_flags));
            let (gyro, accel, sensor_timestamp) = if flags & IN_MOTION_VALID != 0 {
                (
                    std::ptr::read_volatile(std::ptr::addr_of!((*p).gyro)),
                    std::ptr::read_volatile(std::ptr::addr_of!((*p).accel)),
                    std::ptr::read_volatile(std::ptr::addr_of!((*p).sensor_timestamp)),
                )
            } else {
                ([0i16; 3], [0i16; 3], 0u32)
            };
            let f = InputFrame {
                flags,
                tick_ms: std::ptr::read_volatile(std::ptr::addr_of!((*p).tick_ms)),
                frame_no: std::ptr::read_volatile(std::ptr::addr_of!((*p).frame_no)),
                buttons: std::ptr::read_volatile(std::ptr::addr_of!((*p).buttons)),
                lx: std::ptr::read_volatile(std::ptr::addr_of!((*p).lx)),
                ly: std::ptr::read_volatile(std::ptr::addr_of!((*p).ly)),
                rx: std::ptr::read_volatile(std::ptr::addr_of!((*p).rx)),
                ry: std::ptr::read_volatile(std::ptr::addr_of!((*p).ry)),
                l2: std::ptr::read_volatile(std::ptr::addr_of!((*p).l2)),
                r2: std::ptr::read_volatile(std::ptr::addr_of!((*p).r2)),
                touch: [
                    Touch {
                        active: std::ptr::read_volatile(std::ptr::addr_of!((*p).touch0_active)) != 0,
                        id: std::ptr::read_volatile(std::ptr::addr_of!((*p).touch0_id)),
                        x: std::ptr::read_volatile(std::ptr::addr_of!(((*p).touch_x[0])) as *const u16),
                        y: std::ptr::read_volatile(std::ptr::addr_of!(((*p).touch_y[0])) as *const u16),
                    },
                    Touch {
                        active: std::ptr::read_volatile(std::ptr::addr_of!((*p).touch1_active)) != 0,
                        id: std::ptr::read_volatile(std::ptr::addr_of!((*p).touch1_id)),
                        x: std::ptr::read_volatile(std::ptr::addr_of!(((*p).touch_x[1])) as *const u16),
                        y: std::ptr::read_volatile(std::ptr::addr_of!(((*p).touch_y[1])) as *const u16),
                    },
                ],
                gyro,
                accel,
                sensor_timestamp,
            };
            let s2 = seq.load(Ordering::SeqCst);
            if s1 == s2 {
                if magic == EXT_MAGIC && api == EXT_API {
                    return Some(f);
                }
                return None;
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(flags: u32) -> ExtShared {
        ExtShared {
            in_seq: 2,
            in_magic: EXT_MAGIC,
            in_api: EXT_API,
            in_flags: flags,
            tick_ms: 1234,
            frame_no: 7,
            buttons: BTN_SQUARE | BTN_CROSS,
            lx: 10,
            ly: 20,
            rx: 128,
            ry: 128,
            l2: 0,
            r2: 0,
            l2_digital: 0,
            r2_digital: 0,
            touch0_active: 1,
            touch0_id: 3,
            touch1_active: 0,
            touch1_id: 0,
            touch_x: [500, 0],
            touch_y: [300, 0],
            pad0: 0,
            ctl_seq: 0,
            ctl_magic: 0,
            ctl_api: 0,
            capture_input: 0,
            overlay_visible: 0,
            heartbeat_ms: 0,
            status_code: 0,
            ctl_reserved: [0; 4],
            gyro: [111, -222, 333],
            accel: [-444, 555, -666],
            sensor_timestamp: 123_456_789,
        }
    }

    #[test]
    fn api2_motion_tail_is_decoded_only_when_valid() {
        let b = block(IN_CONNECTED | IN_FULL | IN_MOTION_VALID);
        let f = read_input_ptr(&b).expect("valid frame");
        assert_eq!(f.frame_no, 7);
        assert!(f.btn(BTN_SQUARE) && f.btn(BTN_CROSS));
        assert_eq!(f.touch[0].x, 500);
        assert!(f.motion_valid());
        assert_eq!(f.gyro, [111, -222, 333]);
        assert_eq!(f.accel, [-444, 555, -666]);
        assert_eq!(f.sensor_timestamp, 123_456_789);
        assert_eq!(f.motion(), Some(([111, -222, 333], [-444, 555, -666], 123_456_789)));

        // Flag cleared: the tail must read as zeros even if stale bytes remain.
        let b = block(IN_CONNECTED | IN_FULL);
        let f = read_input_ptr(&b).expect("valid frame");
        assert!(!f.motion_valid());
        assert_eq!(f.gyro, [0; 3]);
        assert_eq!(f.accel, [0; 3]);
        assert_eq!(f.sensor_timestamp, 0);
        assert_eq!(f.motion(), None);
    }

    #[test]
    fn api_mismatch_and_odd_seqlock_are_rejected() {
        let mut b = block(IN_CONNECTED | IN_FULL | IN_MOTION_VALID);
        b.in_api = 1; // old host API: must be rejected, never misread
        assert!(read_input_ptr(&b).is_none());
        b.in_api = EXT_API;
        b.in_magic = 0;
        assert!(read_input_ptr(&b).is_none());
        // A permanently odd seqlock (host mid-write) never settles -> None.
        let mut b = block(IN_CONNECTED);
        b.in_seq = 1;
        assert!(read_input_ptr(&b).is_none());
        // Default frame has no motion.
        assert!(!InputFrame::default().motion_valid());
        assert_eq!(InputFrame::default().motion(), None);
    }

    #[test]
    fn mute_trigger_requires_allowed_connected_fresh_mute_frame() {
        let mut f = InputFrame {
            flags: IN_CONNECTED | IN_INPUT_ALLOWED,
            tick_ms: 1000,
            buttons: BTN_MUTE,
            ..InputFrame::default()
        };
        assert!(mute_trigger(Some(f), 1000));
        assert!(mute_trigger(Some(f), 1200));
        assert!(!mute_trigger(Some(f), 1201), "frame older than 200 ms is stale");
        assert!(!mute_trigger(None, 1000));
        f.tick_ms = 1201;
        assert!(!mute_trigger(Some(f), 1000), "future timestamp is rejected");
        f.tick_ms = 1000;
        f.buttons = BTN_CROSS;
        assert!(!mute_trigger(Some(f), 1000), "other buttons must not trigger");
        f.buttons = BTN_MUTE;
        f.flags = IN_CONNECTED;
        assert!(!mute_trigger(Some(f), 1000), "paused/blocked input is ignored");
        f.flags = IN_INPUT_ALLOWED;
        assert!(!mute_trigger(Some(f), 1000), "disconnected pad is ignored");
        // Host capability missing/older versions: zeroed frame -> never triggers.
        assert!(!mute_trigger(Some(InputFrame::default()), 0));
    }
}
