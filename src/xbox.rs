//! Xbox Wireless Controller support (Xbox One, One S, Series X|S, Elite):
//! wired USB and Bluetooth.
//!
//! Two backends feed the same [`ControllerState`] used by the mouse engine:
//! * **XInput 1.4** (loaded dynamically, so there is no hard import-table
//!   dependency) reads wired controllers and any wireless pad Windows exposes
//!   through XInput (Series X|S over Bluetooth). `XInputGetBatteryInformation`
//!   distinguishes wired from wireless and reports an approximate charge.
//! * **Bluetooth HID** (`hidapi`, input report `0x01`) is the fallback for
//!   pads that Windows exposes only as a HID gamepad (for example Xbox One S
//!   over Bluetooth). Report layouts follow SDL `SDL_hidapi_xboxone.c` and
//!   xpadneo.
//!
//! Button mapping into the shared state: A/B/X/Y -> cross/circle/square/
//! triangle, View -> create, Menu -> options, Guide -> ps, Share -> mute,
//! sticks/triggers/D-pad as usual. Xbox pads have no touchpad or gyroscope.

use crate::dualsense::{Battery, BatteryState, ControllerKind, ControllerState, Transport};
use std::ffi::CString;
use windows_sys::Win32::Foundation::HMODULE;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

pub const MICROSOFT_VENDOR_ID: u16 = 0x045E;

/// Microsoft gamepad product IDs that can appear as a Bluetooth HID gamepad
/// (One/One S, Elite Series 2, Series X|S, BLE mode). Wired pads are handled
/// by XInput, not by the HID fallback.
pub const XBOX_HID_PRODUCT_IDS: &[u16] = &[
    0x02D1, 0x02DD, 0x02E0, 0x02E3, 0x02EA, 0x02FD, 0x0B00, 0x0B05, 0x0B12, 0x0B13, 0x0B20,
    0x0B22,
];

/// Analog trigger value treated as a digital press (DualSense reports a
/// separate digital bit; XInput/HID Xbox triggers are analog only).
pub const XBOX_TRIGGER_DIGITAL: u8 = 32;

// XInput button masks (xinput.h).
const XINPUT_GAMEPAD_DPAD_UP: u16 = 0x0001;
const XINPUT_GAMEPAD_DPAD_DOWN: u16 = 0x0002;
const XINPUT_GAMEPAD_DPAD_LEFT: u16 = 0x0004;
const XINPUT_GAMEPAD_DPAD_RIGHT: u16 = 0x0008;
const XINPUT_GAMEPAD_START: u16 = 0x0010;
const XINPUT_GAMEPAD_BACK: u16 = 0x0020;
const XINPUT_GAMEPAD_LEFT_THUMB: u16 = 0x0040;
const XINPUT_GAMEPAD_RIGHT_THUMB: u16 = 0x0080;
const XINPUT_GAMEPAD_LEFT_SHOULDER: u16 = 0x0100;
const XINPUT_GAMEPAD_RIGHT_SHOULDER: u16 = 0x0200;
const XINPUT_GAMEPAD_A: u16 = 0x1000;
const XINPUT_GAMEPAD_B: u16 = 0x2000;
const XINPUT_GAMEPAD_X: u16 = 0x4000;
const XINPUT_GAMEPAD_Y: u16 = 0x8000;

const XINPUT_FLAG_GAMEPAD: u32 = 1;
const XINPUT_CAPS_WIRELESS: u16 = 0x0004;
const BATTERY_DEVTYPE_GAMEPAD: u8 = 0;
const BATTERY_TYPE_WIRED: u8 = 1;
const BATTERY_TYPE_ALKALINE: u8 = 2;
const BATTERY_TYPE_NIMH: u8 = 3;
const BATTERY_TYPE_UNKNOWN: u8 = 0xFF;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct XInputGamepad {
    pub buttons: u16,
    pub left_trigger: u8,
    pub right_trigger: u8,
    pub thumb_lx: i16,
    pub thumb_ly: i16,
    pub thumb_rx: i16,
    pub thumb_ry: i16,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct XInputState {
    pub packet_number: u32,
    pub gamepad: XInputGamepad,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct XInputVibration {
    pub left_motor_speed: u16,
    pub right_motor_speed: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct XInputBatteryInformation {
    pub battery_type: u8,
    pub battery_level: u8,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct XInputCapabilities {
    _type: u8,
    _sub_type: u8,
    flags: u16,
    _gamepad: XInputGamepad,
    _vibration: XInputVibration,
}

type FnGetState = unsafe extern "system" fn(u32, *mut XInputState) -> u32;
type FnSetState = unsafe extern "system" fn(u32, *mut XInputVibration) -> u32;
type FnGetBattery = unsafe extern "system" fn(u32, u8, *mut XInputBatteryInformation) -> u32;
type FnGetCaps = unsafe extern "system" fn(u32, u32, *mut XInputCapabilities) -> u32;

/// Dynamically loaded XInput DLL. The module stays loaded for the lifetime of
/// the worker thread (one per process), so no explicit FreeLibrary is needed.
pub struct XInputApi {
    _module: HMODULE,
    get_state: FnGetState,
    set_state: Option<FnSetState>,
    get_battery: Option<FnGetBattery>,
    get_caps: Option<FnGetCaps>,
}

fn proc_address<T: Copy>(module: HMODULE, name: &str) -> Option<T> {
    let cname = CString::new(name).ok()?;
    let sym = unsafe { GetProcAddress(module, cname.as_ptr() as *const u8) }?;
    // SAFETY: each caller chooses `T` matching the documented XInput export.
    Some(unsafe { std::mem::transmute_copy::<_, T>(&sym) })
}

impl XInputApi {
    /// Load `xinput1_4.dll` (falling back to 1.3 / 9.1.0 on older systems).
    pub fn load() -> Result<Self, String> {
        let mut last = String::from("нет подходящей DLL");
        for dll in ["xinput1_4.dll", "xinput1_3.dll", "xinput9_1_0.dll"] {
            let wide = crate::win::to_wide(dll);
            let module = unsafe { LoadLibraryW(wide.as_ptr()) };
            if module.is_null() {
                last = format!("{dll} не загружена");
                continue;
            }
            let Some(get_state) = proc_address::<FnGetState>(module, "XInputGetState") else {
                last = format!("{dll}: нет XInputGetState");
                continue;
            };
            return Ok(Self {
                _module: module,
                get_state,
                set_state: proc_address::<FnSetState>(module, "XInputSetState"),
                get_battery: proc_address::<FnGetBattery>(module, "XInputGetBatteryInformation"),
                get_caps: proc_address::<FnGetCaps>(module, "XInputGetCapabilities"),
            });
        }
        Err(last)
    }

    /// Current state of `slot` (0..=3); `None` when the slot is disconnected.
    pub fn state(&self, slot: u32) -> Option<XInputState> {
        let mut st = XInputState::default();
        let rc = unsafe { (self.get_state)(slot, &mut st) };
        if rc == 0 {
            Some(st)
        } else {
            None
        }
    }

    /// First connected XInput slot, if any.
    pub fn connected_slot(&self) -> Option<u32> {
        (0..4).find(|&slot| self.state(slot).is_some())
    }

    /// Battery/transport info; `None` when the DLL or the slot does not expose it.
    pub fn battery_info(&self, slot: u32) -> Option<XInputBatteryInformation> {
        let f = self.get_battery?;
        let mut info = XInputBatteryInformation::default();
        let rc = unsafe { f(slot, BATTERY_DEVTYPE_GAMEPAD, &mut info) };
        if rc == 0 {
            Some(info)
        } else {
            None
        }
    }

    /// True when XInput reports the slot as a wireless device.
    pub fn is_wireless(&self, slot: u32) -> bool {
        let Some(f) = self.get_caps else {
            return false;
        };
        let mut caps = XInputCapabilities::default();
        let rc = unsafe { f(slot, XINPUT_FLAG_GAMEPAD, &mut caps) };
        rc == 0 && (caps.flags & XINPUT_CAPS_WIRELESS) != 0
    }

    /// Set both main rumble motors (0..=255). Returns false if the call failed
    /// or the loaded XInput version has no XInputSetState.
    pub fn set_rumble(&self, slot: u32, left: u8, right: u8) -> bool {
        let Some(f) = self.set_state else {
            return false;
        };
        let mut v = XInputVibration {
            left_motor_speed: left as u16 * 257,
            right_motor_speed: right as u16 * 257,
        };
        unsafe { f(slot, &mut v) == 0 }
    }
}

/// Map a signed XInput stick axis (-32768..=32767, +Y = up) to the shared
/// 0..=255 convention (0 = left/up, 128 = neutral, 255 = right/down).
/// `invert` flips Y because XInput's Y grows upward while our state's Y grows
/// downward.
pub fn axis_to_u8(v: i16, invert: bool) -> u8 {
    let mut n = (v as f64 / 32767.0).clamp(-1.0, 1.0);
    if invert {
        n = -n;
    }
    let scaled = if n >= 0.0 {
        128.0 + n * 127.0
    } else {
        128.0 + n * 128.0
    };
    scaled.round().clamp(0.0, 255.0) as u8
}

/// Convert one XInput gamepad sample into the shared controller state.
pub fn state_from_xinput(
    packet_number: u32,
    g: &XInputGamepad,
    transport: Transport,
    battery: Option<Battery>,
) -> ControllerState {
    let b = g.buttons;
    ControllerState {
        kind: ControllerKind::XboxWireless,
        lx: axis_to_u8(g.thumb_lx, false),
        ly: axis_to_u8(g.thumb_ly, true),
        rx: axis_to_u8(g.thumb_rx, false),
        ry: axis_to_u8(g.thumb_ry, true),
        l2: g.left_trigger,
        r2: g.right_trigger,
        cross: b & XINPUT_GAMEPAD_A != 0,
        circle: b & XINPUT_GAMEPAD_B != 0,
        square: b & XINPUT_GAMEPAD_X != 0,
        triangle: b & XINPUT_GAMEPAD_Y != 0,
        dpad_up: b & XINPUT_GAMEPAD_DPAD_UP != 0,
        dpad_right: b & XINPUT_GAMEPAD_DPAD_RIGHT != 0,
        dpad_down: b & XINPUT_GAMEPAD_DPAD_DOWN != 0,
        dpad_left: b & XINPUT_GAMEPAD_DPAD_LEFT != 0,
        l1: b & XINPUT_GAMEPAD_LEFT_SHOULDER != 0,
        r1: b & XINPUT_GAMEPAD_RIGHT_SHOULDER != 0,
        l2_digital: g.left_trigger >= XBOX_TRIGGER_DIGITAL,
        r2_digital: g.right_trigger >= XBOX_TRIGGER_DIGITAL,
        create: b & XINPUT_GAMEPAD_BACK != 0,
        options: b & XINPUT_GAMEPAD_START != 0,
        l3: b & XINPUT_GAMEPAD_LEFT_THUMB != 0,
        r3: b & XINPUT_GAMEPAD_RIGHT_THUMB != 0,
        // XInput 1.4 does not expose Guide or Share; the HID fallback does.
        ps: false,
        touchpad_click: false,
        mute: false,
        battery,
        transport,
        counter: (packet_number & 0xFF) as u8,
        full: true,
        ..ControllerState::default()
    }
}

/// Approximate charge percentage for an XInput battery level (0..=3).
pub fn battery_level_percent(level: u8) -> Option<u8> {
    match level {
        0 => Some(5),
        1 => Some(25),
        2 => Some(60),
        3 => Some(100),
        _ => None,
    }
}

/// Derive transport and battery from `XInputGetBatteryInformation` plus the
/// `XINPUT_CAPS_WIRELESS` capability flag.
pub fn xinput_transport_and_battery(
    info: Option<XInputBatteryInformation>,
    wireless_flag: bool,
) -> (Transport, Option<Battery>) {
    match info {
        Some(bi) if bi.battery_type == BATTERY_TYPE_WIRED => (
            Transport::Usb,
            Some(Battery {
                percent: 100,
                state: BatteryState::Charged,
            }),
        ),
        Some(bi) if bi.battery_type == 0 => {
            // BATTERY_TYPE_DISCONNECTED: battery data is unavailable. Wireless
            // pads are Bluetooth; a wired pad without battery data stays USB.
            let transport = if wireless_flag {
                Transport::Bluetooth
            } else {
                Transport::Usb
            };
            (transport, None)
        }
        Some(bi)
            if matches!(
                bi.battery_type,
                BATTERY_TYPE_ALKALINE | BATTERY_TYPE_NIMH | BATTERY_TYPE_UNKNOWN
            ) =>
        {
            let battery = battery_level_percent(bi.battery_level).map(|percent| Battery {
                percent,
                state: BatteryState::Discharging,
            });
            (Transport::Bluetooth, battery)
        }
        Some(_) => (Transport::Bluetooth, None),
        None => {
            let transport = if wireless_flag {
                Transport::Bluetooth
            } else {
                Transport::Usb
            };
            (transport, None)
        }
    }
}

/// True when this hidapi device is a Microsoft Xbox gamepad on Bluetooth that
/// the HID fallback should open. Wired pads are left to XInput.
pub fn is_xbox_hid_product(
    vendor_id: u16,
    product_id: u16,
    usage_page: u16,
    usage: u16,
    bluetooth: bool,
) -> bool {
    vendor_id == MICROSOFT_VENDOR_ID
        && bluetooth
        && usage_page == 0x01
        && usage == 0x05
        && XBOX_HID_PRODUCT_IDS.contains(&product_id)
}

fn scale_axis_u16(raw: u16) -> u8 {
    ((raw as u32 * 255 + 32767) / 65535) as u8
}

fn scale_trigger_u16(raw: u16) -> u8 {
    let v = raw.min(1023) as u32;
    ((v * 255 + 511) / 1023) as u8
}

/// Parse an Xbox Bluetooth HID input report (report ID `0x01`, 16..=39 bytes,
/// layout selected by the product ID and report length). Returns `None` for
/// non-state reports (guide/battery packets) or truncated buffers.
pub fn parse_bt_report(product_id: u16, buf: &[u8]) -> Option<ControllerState> {
    if buf.len() < 16 || buf[0] != 0x01 {
        return None;
    }
    let u16_at = |i: usize| u16::from_le_bytes([buf[i], buf[i + 1]]);
    let l2 = scale_trigger_u16(u16_at(9));
    let r2 = scale_trigger_u16(u16_at(11));
    let mut st = ControllerState {
        kind: ControllerKind::XboxWireless,
        lx: scale_axis_u16(u16_at(1)),
        ly: scale_axis_u16(u16_at(3)),
        rx: scale_axis_u16(u16_at(5)),
        ry: scale_axis_u16(u16_at(7)),
        l2,
        r2,
        l2_digital: l2 >= XBOX_TRIGGER_DIGITAL,
        r2_digital: r2 >= XBOX_TRIGGER_DIGITAL,
        transport: Transport::Bluetooth,
        full: true,
        battery: None,
        counter: 0,
        ..ControllerState::default()
    };
    let hat = buf[13] & 0x0F;
    st.dpad_up = matches!(hat, 1 | 2 | 8);
    st.dpad_right = matches!(hat, 2 | 3 | 4);
    st.dpad_down = matches!(hat, 4 | 5 | 6);
    st.dpad_left = matches!(hat, 6 | 7 | 8);

    let b14 = buf[14];
    let b15 = buf[15];
    // Series X|S uses the sparse 15-button layout; Elite Series 2 uses the
    // compact 10-button layout on Windows; One S sends compact on 16-byte
    // reports and sparse when a newer firmware emits the longer report.
    let sparse = match product_id {
        0x0B00 | 0x0B05 | 0x0B22 => false,
        0x0B12 | 0x0B13 | 0x0B20 => true,
        _ => buf.len() > 16,
    };
    if sparse {
        st.cross = b14 & 0x01 != 0;
        st.circle = b14 & 0x02 != 0;
        st.square = b14 & 0x08 != 0;
        st.triangle = b14 & 0x10 != 0;
        st.l1 = b14 & 0x40 != 0;
        st.r1 = b14 & 0x80 != 0;
        let share_capable = matches!(product_id, 0x0B12 | 0x0B13 | 0x0B20);
        st.create = (b15 & 0x04 != 0)
            || (!share_capable && buf.len() > 16 && (buf[16] & 0x01 != 0));
        st.options = b15 & 0x08 != 0;
        st.ps = b15 & 0x10 != 0;
        st.l3 = b15 & 0x20 != 0;
        st.r3 = b15 & 0x40 != 0;
        if share_capable && buf.len() > 16 {
            st.mute = buf[16] & 0x01 != 0;
        }
    } else {
        st.cross = b14 & 0x01 != 0;
        st.circle = b14 & 0x02 != 0;
        st.square = b14 & 0x04 != 0;
        st.triangle = b14 & 0x08 != 0;
        st.l1 = b14 & 0x10 != 0;
        st.r1 = b14 & 0x20 != 0;
        st.create = b14 & 0x40 != 0;
        st.options = b14 & 0x80 != 0;
        st.l3 = b15 & 0x01 != 0;
        st.r3 = b15 & 0x02 != 0;
        // Elite Series 2 longer reports carry Guide in byte 15 bit 2.
        if buf.len() > 17 {
            st.ps = b15 & 0x04 != 0;
        }
    }
    Some(st)
}

/// Xbox Bluetooth rumble output report (`0x03`, 9 bytes incl. ID), following
/// SDL/xpadneo: enable mask `0x0F`, trigger magnitudes, strong (left) and
/// weak (right) main motors in 0..=100, sustain `0xFF`, delay `0`, loop `0xEB`.
pub fn encode_bt_rumble(left: u8, right: u8) -> [u8; 9] {
    let mag = |v: u8| ((v as u16 * 100 + 127) / 255).min(100) as u8;
    [0x03, 0x0F, 0x00, 0x00, mag(left), mag(right), 0xFF, 0x00, 0xEB]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn neutral_bt(len: usize) -> Vec<u8> {
        let mut b = vec![0u8; len];
        b[0] = 0x01;
        b[1..3].copy_from_slice(&0x8000u16.to_le_bytes());
        b[3..5].copy_from_slice(&0x8000u16.to_le_bytes());
        b[5..7].copy_from_slice(&0x8000u16.to_le_bytes());
        b[7..9].copy_from_slice(&0x8000u16.to_le_bytes());
        b
    }

    #[test]
    fn xinput_axis_mapping_is_centered_and_directional() {
        assert_eq!(axis_to_u8(0, false), 128);
        assert_eq!(axis_to_u8(0, true), 128);
        assert_eq!(axis_to_u8(-32768, false), 0);
        assert_eq!(axis_to_u8(32767, false), 255);
        // Y is inverted: +32767 (up) -> 0, -32768 (down) -> 255.
        assert_eq!(axis_to_u8(32767, true), 0);
        assert_eq!(axis_to_u8(-32768, true), 255);
        assert!(axis_to_u8(-16384, false) < 128);
        assert!(axis_to_u8(16384, false) > 128);
    }

    #[test]
    fn xinput_buttons_triggers_and_sticks_map() {
        let g = XInputGamepad {
            buttons: XINPUT_GAMEPAD_A
                | XINPUT_GAMEPAD_B
                | XINPUT_GAMEPAD_X
                | XINPUT_GAMEPAD_Y
                | XINPUT_GAMEPAD_LEFT_SHOULDER
                | XINPUT_GAMEPAD_RIGHT_SHOULDER
                | XINPUT_GAMEPAD_BACK
                | XINPUT_GAMEPAD_START
                | XINPUT_GAMEPAD_LEFT_THUMB
                | XINPUT_GAMEPAD_RIGHT_THUMB
                | XINPUT_GAMEPAD_DPAD_UP
                | XINPUT_GAMEPAD_DPAD_DOWN
                | XINPUT_GAMEPAD_DPAD_LEFT
                | XINPUT_GAMEPAD_DPAD_RIGHT,
            left_trigger: 200,
            right_trigger: 20,
            thumb_lx: -32768,
            thumb_ly: 32767,
            thumb_rx: 32767,
            thumb_ry: -32768,
        };
        let st = state_from_xinput(0x1234, &g, Transport::Usb, None);
        assert_eq!(st.kind, ControllerKind::XboxWireless);
        assert!(st.cross && st.circle && st.square && st.triangle);
        assert!(st.l1 && st.r1 && st.create && st.options && st.l3 && st.r3);
        assert!(st.dpad_up && st.dpad_down && st.dpad_left && st.dpad_right);
        assert_eq!(st.l2, 200);
        assert_eq!(st.r2, 20);
        assert!(st.l2_digital && !st.r2_digital);
        assert_eq!(st.lx, 0);
        assert_eq!(st.ly, 0); // stick up
        assert_eq!(st.rx, 255);
        assert_eq!(st.ry, 255); // stick down
        assert_eq!(st.counter, 0x34);
        assert_eq!(st.transport, Transport::Usb);
        assert!(st.full);
        assert!(!st.ps && !st.touchpad_click && !st.mute);
    }

    #[test]
    fn xinput_battery_and_transport_are_honest() {
        let wired = XInputBatteryInformation {
            battery_type: BATTERY_TYPE_WIRED,
            battery_level: 3,
        };
        let (tr, bat) = xinput_transport_and_battery(Some(wired), true);
        assert_eq!(tr, Transport::Usb);
        assert_eq!(
            bat,
            Some(Battery {
                percent: 100,
                state: BatteryState::Charged
            })
        );
        let wireless = XInputBatteryInformation {
            battery_type: BATTERY_TYPE_ALKALINE,
            battery_level: 2,
        };
        let (tr, bat) = xinput_transport_and_battery(Some(wireless), true);
        assert_eq!(tr, Transport::Bluetooth);
        assert_eq!(
            bat,
            Some(Battery {
                percent: 60,
                state: BatteryState::Discharging
            })
        );
        let (tr, bat) = xinput_transport_and_battery(None, true);
        assert_eq!(tr, Transport::Bluetooth);
        assert_eq!(bat, None);
        let (tr, bat) = xinput_transport_and_battery(None, false);
        assert_eq!(tr, Transport::Usb);
        assert_eq!(bat, None);
        assert_eq!(battery_level_percent(0), Some(5));
        assert_eq!(battery_level_percent(4), None);
    }

    #[test]
    fn xbox_hid_candidates_are_microsoft_bt_gamepads_only() {
        assert!(is_xbox_hid_product(0x045E, 0x0B13, 0x01, 0x05, true));
        assert!(is_xbox_hid_product(0x045E, 0x02FD, 0x01, 0x05, true));
        assert!(is_xbox_hid_product(0x045E, 0x0B22, 0x01, 0x05, true));
        // Wired pads and non-gamepad collections are not opened by the fallback.
        assert!(!is_xbox_hid_product(0x045E, 0x0B12, 0x01, 0x05, false));
        assert!(!is_xbox_hid_product(0x045E, 0x0B13, 0x0C, 0x01, true));
        assert!(!is_xbox_hid_product(0x054C, 0x0CE6, 0x01, 0x05, true));
        assert!(!is_xbox_hid_product(0x045E, 0x1234, 0x01, 0x05, true));
    }

    #[test]
    fn bt_sparse_series_report_parses_sticks_triggers_hat_buttons_and_share() {
        let mut b = neutral_bt(17);
        b[1..3].copy_from_slice(&0x0000u16.to_le_bytes()); // LX left
        b[3..5].copy_from_slice(&0xFFFFu16.to_le_bytes()); // LY down
        b[5..7].copy_from_slice(&0x8000u16.to_le_bytes()); // RX center
        b[7..9].copy_from_slice(&0x0000u16.to_le_bytes()); // RY up
        b[9..11].copy_from_slice(&1023u16.to_le_bytes()); // LT full
        b[11..13].copy_from_slice(&0u16.to_le_bytes()); // RT zero
        b[13] = 3; // hat right
        b[14] = 0x01 | 0x02 | 0x40 | 0x80; // A, B, LB, RB
        b[15] = 0x04 | 0x08 | 0x10 | 0x20 | 0x40; // View, Menu, Guide, LS, RS
        b[16] = 0x01; // Share
        let st = parse_bt_report(0x0B13, &b).expect("Series BT report");
        assert_eq!(st.kind, ControllerKind::XboxWireless);
        assert_eq!(st.transport, Transport::Bluetooth);
        assert_eq!(st.lx, 0);
        assert_eq!(st.ly, 255);
        assert_eq!(st.rx, 128);
        assert_eq!(st.ry, 0);
        assert_eq!(st.l2, 255);
        assert_eq!(st.r2, 0);
        assert!(st.l2_digital && !st.r2_digital);
        assert!(st.dpad_right && !st.dpad_up && !st.dpad_down && !st.dpad_left);
        assert!(st.cross && st.circle && !st.square && !st.triangle);
        assert!(st.l1 && st.r1);
        assert!(st.create && st.options && st.ps && st.l3 && st.r3 && st.mute);
        assert!(st.full);
    }

    #[test]
    fn bt_compact_one_s_16_byte_report_parses() {
        let mut b = neutral_bt(16);
        b[13] = 1; // hat up
        b[14] = 0xFF; // A B X Y LB RB View Menu
        b[15] = 0x03; // LS RS
        let st = parse_bt_report(0x02FD, &b).expect("One S BT report");
        assert!(st.cross && st.circle && st.square && st.triangle);
        assert!(st.l1 && st.r1 && st.create && st.options && st.l3 && st.r3);
        assert!(!st.ps && !st.mute);
        assert!(st.dpad_up);
        assert_eq!(st.lx, 128);
        assert_eq!(st.ly, 128);
    }

    #[test]
    fn bt_compact_elite_long_report_maps_guide() {
        let mut b = neutral_bt(20);
        b[14] = 0xC0; // View + Menu
        b[15] = 0x04; // Guide (compact long report)
        let st = parse_bt_report(0x0B22, &b).expect("Elite v2 BT report");
        assert!(st.create && st.options && st.ps);
        assert!(!st.l3 && !st.r3);
    }

    #[test]
    fn bt_one_s_newer_long_report_uses_sparse_layout() {
        let mut b = neutral_bt(17);
        b[14] = 0x08 | 0x10; // X, Y in sparse layout
        b[15] = 0x08; // Menu
        b[16] = 0x01; // AC Back for non-share pads
        let st = parse_bt_report(0x02FD, &b).expect("One S sparse report");
        assert!(st.square && st.triangle);
        assert!(st.options);
        assert!(st.create, "AC Back in byte 16 maps to View");
        assert!(!st.mute);
    }

    #[test]
    fn bt_report_rejects_non_state_or_truncated_packets() {
        assert!(parse_bt_report(0x0B13, &[]).is_none());
        assert!(parse_bt_report(0x0B13, &[0x01; 15]).is_none());
        let mut guide = neutral_bt(17);
        guide[0] = 0x02;
        assert!(parse_bt_report(0x0B13, &guide).is_none());
        let mut battery = neutral_bt(17);
        battery[0] = 0x04;
        assert!(parse_bt_report(0x0B13, &battery).is_none());
    }

    #[test]
    fn bt_rumble_report_scales_to_0_100() {
        let off = encode_bt_rumble(0, 0);
        assert_eq!(off[0], 0x03);
        assert_eq!(off[1], 0x0F);
        assert_eq!(&off[2..4], &[0, 0]);
        assert_eq!(&off[4..6], &[0, 0]);
        assert_eq!(&off[6..9], &[0xFF, 0x00, 0xEB]);
        let full = encode_bt_rumble(255, 255);
        assert_eq!(&full[4..6], &[100, 100]);
        let half = encode_bt_rumble(170, 43);
        assert_eq!(half[4], 67); // 170 * 100 / 255 = 66.67 -> 67
        assert_eq!(half[5], 17);
    }

    #[test]
    fn xinput_dll_loads_and_slot_probe_does_not_panic() {
        match XInputApi::load() {
            Ok(api) => {
                for slot in 0..4 {
                    if let Some(st) = api.state(slot) {
                        let _ = state_from_xinput(
                            st.packet_number,
                            &st.gamepad,
                            Transport::Usb,
                            None,
                        );
                    }
                }
                let _ = api.connected_slot();
            }
            Err(e) => panic!("xinput1_4.dll должен быть доступен в Windows 10/11: {e}"),
        }
    }
}
