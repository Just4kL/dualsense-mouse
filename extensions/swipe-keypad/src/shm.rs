//! Client side of the host ↔ extension shared-memory channel.
//!
//! The host (DualSenseMouse.exe, `src/extensions.rs`) creates the mapping
//! `Local\DualSenseMouse.Ext.<id>.v1` (96 bytes, `#[repr(C)]`) before spawning
//! the extension. Layout and seqlock rules are documented in
//! `docs/EXTENSIONS.md`; `ExtShared` here must stay byte-identical to the
//! host's struct.

use std::sync::atomic::{AtomicI32, Ordering};
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE};
use windows_sys::Win32::System::Memory::{
    MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, FILE_MAP_READ, FILE_MAP_WRITE,
    MEMORY_MAPPED_VIEW_ADDRESS,
};
use windows_sys::Win32::System::SystemInformation::GetTickCount;

pub const EXT_MAGIC: u32 = 0x5853_4D44; // "DSMX" little-endian
pub const EXT_API: u32 = 1;

pub const IN_CONNECTED: u32 = 1 << 0;
pub const IN_FULL: u32 = 1 << 1;
pub const IN_GUARD_BLOCKED: u32 = 1 << 2;
pub const IN_CAPTURE_GRANTED: u32 = 1 << 3;
pub const IN_INPUT_ALLOWED: u32 = 1 << 4;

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

/// Host ↔ extension shared block (96 bytes). Must match `ExtShared` in the
/// host's `src/extensions.rs` byte for byte.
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
}

const _: () = assert!(std::mem::size_of::<ExtShared>() == 96);

#[derive(Clone, Copy, Debug, Default)]
pub struct Touch {
    pub active: bool,
    pub id: u8,
    pub x: u16,
    pub y: u16,
}

/// One decoded host input frame.
#[derive(Clone, Copy, Debug, Default)]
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
}

impl InputFrame {
    pub fn btn(&self, bit: u32) -> bool {
        self.buttons & bit != 0
    }
    pub fn connected(&self) -> bool {
        self.flags & IN_CONNECTED != 0
    }
    pub fn full(&self) -> bool {
        self.flags & IN_FULL != 0
    }
    pub fn capture_granted(&self) -> bool {
        self.flags & IN_CAPTURE_GRANTED != 0
    }
    pub fn input_allowed(&self) -> bool {
        self.flags & IN_INPUT_ALLOWED != 0
    }
    pub fn guard_blocked(&self) -> bool {
        self.flags & IN_GUARD_BLOCKED != 0
    }
}

pub struct Shm {
    handle: HANDLE,
    ptr: *mut ExtShared,
    name: String,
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
                    "OpenFileMappingW({name}): ошибка {}",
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
                return Err(format!("MapViewOfFile({name}): ошибка {e}"));
            }
            Ok(Shm { handle, ptr, name: name.to_string() })
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Seqlock read of the host's input block. Returns None if the block is
    /// being written, has a wrong magic/API or the seqlock never settles.
    pub fn read_input(&self) -> Option<InputFrame> {
        let p = self.ptr;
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
                let f = InputFrame {
                    flags: std::ptr::read_volatile(std::ptr::addr_of!((*p).in_flags)),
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
