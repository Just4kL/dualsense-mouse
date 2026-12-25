//! Sony controller HID input report parser: DualSense, DualSense Edge and
//! DualShock 4 (USB and Bluetooth).
//!
//! Report layouts follow the Linux `hid-playstation`/`hid-sony` drivers, SDL's
//! `SDL_hidapi_ps5.c` / `SDL_hidapi_ps4.c` and the public USB/Bluetooth HID
//! report descriptors. All byte indices in this module are 0-based and INCLUDE
//! the report ID byte as returned by hidapi on Windows.
//!
//! DualSense:
//! * USB: report ID `0x01`, 64 bytes, payload starts at byte 1.
//! * Bluetooth enhanced: report ID `0x31`, 78 bytes, payload starts at byte 2
//!   (one extra header byte) and ends with a CRC-32 over `0xA1 + report[..74]`.
//! * Bluetooth simple/DirectInput: report ID `0x01`, 10 (or 78 padded) bytes,
//!   no touchpad surface and no battery data.
//!
//! DualShock 4:
//! * USB: report ID `0x01`, 64 bytes, payload starts at byte 1 (54-byte state).
//! * Bluetooth enhanced: report IDs `0x11..=0x19`, 78 bytes, HID-present flag
//!   in bit 7 of byte 1, payload starts at byte 3, CRC-32 at bytes 74..78.
//! * Simple/fallback: report ID `0x01`, 10 bytes (no touch/gyro/battery).

pub const SONY_VENDOR_ID: u16 = 0x054C;
/// DualSense Wireless Controller.
pub const DUALSENSE_PRODUCT_ID: u16 = 0x0CE6;
/// DualSense Edge Wireless Controller (same input layout plus extra buttons).
pub const DUALSENSE_EDGE_PRODUCT_ID: u16 = 0x0DF2;
/// DualShock 4 (CUH-ZCT1).
pub const DUALSHOCK4_PRODUCT_ID: u16 = 0x05C4;
/// DualShock 4 v2 / Slim (CUH-ZCT2).
pub const DUALSHOCK4_V2_PRODUCT_ID: u16 = 0x09CC;
/// DualShock 4 USB wireless adaptor (dongle).
pub const DUALSHOCK4_DONGLE_PRODUCT_ID: u16 = 0x0BA0;

/// Logical touchpad resolution reported by the controller.
pub const TOUCHPAD_WIDTH: u16 = 1920;
pub const TOUCHPAD_HEIGHT: u16 = 1080;
/// DualShock 4 touchpad native Y range (1920x920, mapped to 1920x1080 so
/// cursor speed and relative swipes match DualSense).
pub const DUALSHOCK4_TOUCHPAD_HEIGHT: u32 = 920;

/// Which controller produced a report. Determines the input parser and a few
/// scale factors (DualShock 4 gyro units, touchpad Y range, output effects
/// report format). `XboxWireless` covers Xbox One / Series X|S / Elite pads:
/// they reuse the shared state but are parsed/emitted by `crate::xbox`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ControllerKind {
    #[default]
    DualSense,
    DualSenseEdge,
    DualShock4,
    XboxWireless,
}

impl ControllerKind {
    pub fn from_product_id(product_id: u16) -> Option<Self> {
        match product_id {
            DUALSENSE_PRODUCT_ID => Some(Self::DualSense),
            DUALSENSE_EDGE_PRODUCT_ID => Some(Self::DualSenseEdge),
            DUALSHOCK4_PRODUCT_ID | DUALSHOCK4_V2_PRODUCT_ID | DUALSHOCK4_DONGLE_PRODUCT_ID => {
                Some(Self::DualShock4)
            }
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::DualSense => "DualSense",
            Self::DualSenseEdge => "DualSense Edge",
            Self::DualShock4 => "DualShock 4",
            Self::XboxWireless => "Xbox Wireless Controller",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::DualSense => "dualsense",
            Self::DualSenseEdge => "dualsense_edge",
            Self::DualShock4 => "dualshock4",
            Self::XboxWireless => "xbox_wireless",
        }
    }

    pub fn is_dualshock4(self) -> bool {
        matches!(self, Self::DualShock4)
    }

    pub fn is_xbox(self) -> bool {
        matches!(self, Self::XboxWireless)
    }

    /// Degrees/second per raw gyro LSB. DualSense: ±2000 °/s over i16
    /// (2000/32767). DualShock 4: 16 LSB per °/s (1/16) per SDL/Linux.
    #[allow(dead_code)]
    pub fn gyro_dps_per_lsb(self) -> f64 {
        match self {
            Self::DualShock4 => 1.0 / 16.0,
            _ => 2000.0 / 32767.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Transport {
    #[default]
    Usb,
    Bluetooth,
}

impl Transport {
    #[allow(dead_code)]
    pub fn label(self) -> &'static str {
        match self {
            Self::Usb => "USB",
            Self::Bluetooth => "Bluetooth",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatteryState {
    Discharging,
    Charging,
    Charged,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Battery {
    /// 0..=100
    pub percent: u8,
    pub state: BatteryState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct TouchPoint {
    /// True while a finger is in contact with the pad.
    pub active: bool,
    /// Contact/index id (low 7 bits of the first byte). Not guaranteed stable.
    pub id: u8,
    /// 0..=1919
    pub x: u16,
    /// 0..=1079
    pub y: u16,
}

/// Fully decoded controller state for one input report.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct ControllerState {
    /// Controller model that produced this state (`DualSense` by default so
    /// synthetic/legacy states keep the original behavior).
    pub kind: ControllerKind,
    // Sticks: 0 = left/up, 128 = neutral, 255 = right/down.
    pub lx: u8,
    pub ly: u8,
    pub rx: u8,
    pub ry: u8,
    // Analog triggers: 0..=255.
    pub l2: u8,
    pub r2: u8,

    pub square: bool,
    pub cross: bool,
    pub circle: bool,
    pub triangle: bool,

    pub dpad_up: bool,
    pub dpad_right: bool,
    pub dpad_down: bool,
    pub dpad_left: bool,

    pub l1: bool,
    pub r1: bool,
    pub l2_digital: bool,
    pub r2_digital: bool,
    pub create: bool,
    pub options: bool,
    pub l3: bool,
    pub r3: bool,

    pub ps: bool,
    pub touchpad_click: bool,
    pub mute: bool,

    pub touch: [TouchPoint; 2],
    /// `None` in Bluetooth simple mode where battery is not reported.
    pub battery: Option<Battery>,
    pub transport: Transport,
    /// Payload byte that increments on every report (diagnostics/change detection).
    pub counter: u8,

    /// Raw motion sensors (full reports only): gyroscope XYZ and accelerometer
    /// XYZ as signed 16-bit little-endian values straight from the HID report.
    /// They are exposed as telemetry and intentionally not mapped to cursor
    /// movement (no drift/jitter in the mouse engine).
    pub gyro: [i16; 3],
    pub accel: [i16; 3],
    /// 32-bit controller sensor timestamp (also used as the BT LED-ready gate).
    pub sensor_timestamp: u32,

    /// True for full reports; false for Bluetooth simple reports (no touchpad/battery).
    pub full: bool,
}

impl ControllerState {
    /// Active trigger state with hysteresis-free threshold on the analog value,
    /// OR-ed with the controller's digital trigger bit.
    #[allow(dead_code)]
    pub fn l2_active(&self, threshold: u8) -> bool {
        self.l2 >= threshold || self.l2_digital
    }

    #[allow(dead_code)]
    pub fn r2_active(&self, threshold: u8) -> bool {
        self.r2 >= threshold || self.r2_digital
    }
}

/// Parse one HID input report (including report ID in `buf[0]`).
/// Returns `None` for unknown, truncated or corrupt reports. Test-only helper;
/// production code calls `parse_report_for` with the detected model/transport.
#[cfg(test)]
pub fn parse_report(buf: &[u8]) -> Option<ControllerState> {
    parse_report_for(ControllerKind::DualSense, false, buf)
}

/// Parse one HID input report for a known controller model. `bt_hint` is the
/// transport reported by hidapi and is used only for ambiguous reports (a
/// 10-byte simple report has no transport marker of its own).
pub fn parse_report_for(
    kind: ControllerKind,
    bt_hint: bool,
    buf: &[u8],
) -> Option<ControllerState> {
    match kind {
        ControllerKind::DualShock4 => parse_ds4_report(bt_hint, buf),
        ControllerKind::DualSense | ControllerKind::DualSenseEdge => parse_ds5_report(kind, buf),
        // Xbox pads use the XInput or Bluetooth HID backend in `crate::xbox`.
        ControllerKind::XboxWireless => None,
    }
}

fn parse_ds5_report(kind: ControllerKind, buf: &[u8]) -> Option<ControllerState> {
    let id = *buf.first()?;
    match id {
        // USB full report (64 bytes).
        0x01 if buf.len() == 64 => Some(parse_full(kind, &buf[1..], Transport::Usb)),
        // Bluetooth simple report: 10 bytes, or 78 bytes padded with unknown data.
        0x01 if buf.len() == 10 || buf.len() == 78 => {
            let mut st = parse_simple(&buf[1..]);
            st.kind = kind;
            Some(st)
        }
        // Bluetooth enhanced report: 78 bytes including CRC-32.
        0x31 => {
            if buf.len() < 78 {
                return None;
            }
            let raw = &buf[..78];
            if !verify_bt_crc(raw) {
                return None;
            }
            Some(parse_full(kind, &raw[2..66], Transport::Bluetooth))
        }
        _ => None,
    }
}

fn parse_ds4_report(bt_hint: bool, buf: &[u8]) -> Option<ControllerState> {
    let id = *buf.first()?;
    let simple_transport = if bt_hint {
        Transport::Bluetooth
    } else {
        Transport::Usb
    };
    match id {
        // 10-byte simple report (no touchpad/gyro/battery).
        0x01 if buf.len() == 10 => Some(parse_simple_ds4(&buf[1..], simple_transport)),
        // USB full report (64 bytes) or DS4 v2 Bluetooth report ID 0x01
        // (128 bytes / padded). Byte 31 bit 2 is the dongle "connected" flag
        // (0 = connected); direct USB/BT reports always have it clear.
        0x01 if buf.len() >= 64 => {
            if buf.len() > 31 && (buf[31] & 0x04) != 0 {
                return None;
            }
            let transport = if bt_hint {
                Transport::Bluetooth
            } else {
                Transport::Usb
            };
            Some(parse_full_ds4(&buf[1..55], transport))
        }
        // Bluetooth enhanced report 0x11..=0x19: 78 bytes, CRC at 74..78.
        0x11..=0x19 if buf.len() >= 78 => {
            let raw = &buf[..78];
            if raw[1] & 0x80 == 0 {
                return None; // frame without HID state
            }
            if !verify_bt_crc(raw) {
                return None;
            }
            Some(parse_full_ds4(&raw[3..57], Transport::Bluetooth))
        }
        _ => None,
    }
}

/// Parse the 54-byte DualShock 4 state packet (USB payload byte 0 / Bluetooth
/// `0x11` payload byte 3). Layout matches SDL `PS4StatePacket_t`.
fn parse_full_ds4(p: &[u8], transport: Transport) -> ControllerState {
    debug_assert!(p.len() >= 54);
    let mut st = ControllerState {
        kind: ControllerKind::DualShock4,
        lx: p[0],
        ly: p[1],
        rx: p[2],
        ry: p[3],
        l2: p[7],
        r2: p[8],
        transport,
        full: true,
        // DS4 has no report counter byte; keep 0 (callers detect changes by ts).
        counter: 0,
        ..ControllerState::default()
    };
    let b0 = p[4];
    let b1 = p[5];
    let b2 = p[6];
    apply_hat_and_face(&mut st, b0);
    st.l1 = b1 & 0x01 != 0;
    st.r1 = b1 & 0x02 != 0;
    st.l2_digital = b1 & 0x04 != 0;
    st.r2_digital = b1 & 0x08 != 0;
    st.create = b1 & 0x10 != 0; // Share
    st.options = b1 & 0x20 != 0;
    st.l3 = b1 & 0x40 != 0;
    st.r3 = b1 & 0x80 != 0;
    st.ps = b2 & 0x01 != 0;
    st.touchpad_click = b2 & 0x02 != 0;

    st.touch[0] = scale_ds4_touch(decode_touch(&p[34..38]));
    st.touch[1] = scale_ds4_touch(decode_touch(&p[38..42]));

    let le16 = |i: usize| i16::from_le_bytes([p[i], p[i + 1]]);
    st.gyro = [le16(12), le16(14), le16(16)];
    st.accel = [le16(18), le16(20), le16(22)];
    // Raw 16-bit timestamp in 5.33 µs units; hid.rs unwraps it into the
    // monotonic 1/3 µs timebase shared with DualSense.
    st.sensor_timestamp = u16::from_le_bytes([p[9], p[10]]) as u32;
    st.battery = decode_battery_ds4(p[29]);
    st
}

/// 10-byte simple DualShock 4 report: `[LX, LY, RX, RY, b0, b1, b2, L2, R2]`.
fn parse_simple_ds4(d: &[u8], transport: Transport) -> ControllerState {
    debug_assert!(d.len() >= 9);
    let mut st = ControllerState {
        kind: ControllerKind::DualShock4,
        lx: d[0],
        ly: d[1],
        rx: d[2],
        ry: d[3],
        l2: d[7],
        r2: d[8],
        transport,
        full: false,
        battery: None,
        ..ControllerState::default()
    };
    let b0 = d[4];
    let b1 = d[5];
    let b2 = d[6];
    apply_hat_and_face(&mut st, b0);
    st.l1 = b1 & 0x01 != 0;
    st.r1 = b1 & 0x02 != 0;
    st.l2_digital = b1 & 0x04 != 0;
    st.r2_digital = b1 & 0x08 != 0;
    st.create = b1 & 0x10 != 0;
    st.options = b1 & 0x20 != 0;
    st.l3 = b1 & 0x40 != 0;
    st.r3 = b1 & 0x80 != 0;
    st.ps = b2 & 0x01 != 0;
    st.touchpad_click = b2 & 0x02 != 0;
    st
}

/// Map DualShock 4 touchpad Y (native 0..920) into the 1920x1080 logical
/// space used by DualSense, the cursor engine and the web UI preview.
fn scale_ds4_touch(mut tp: TouchPoint) -> TouchPoint {
    let y = (tp.y as u32 * TOUCHPAD_HEIGHT as u32 / DUALSHOCK4_TOUCHPAD_HEIGHT) as u16;
    tp.y = y.min(TOUCHPAD_HEIGHT - 1);
    tp
}

/// DS4 battery/status byte: low nibble = level 0..10 (10% steps), bit 4 =
/// charging; level 11 while charging means fully charged (matches SDL).
fn decode_battery_ds4(byte: u8) -> Option<Battery> {
    let level = byte & 0x0F;
    let percent = (level.min(10) * 10 + 5).min(100);
    let battery = if byte & 0x10 != 0 {
        match level {
            0..=10 => Battery { percent, state: BatteryState::Charging },
            11 => Battery { percent: 100, state: BatteryState::Charged },
            _ => Battery { percent: 0, state: BatteryState::Unknown },
        }
    } else {
        Battery { percent, state: BatteryState::Discharging }
    };
    Some(battery)
}

/// Extends a wrapping 16-bit DualShock 4 sensor tick (5.33 µs units) into
/// the monotonic 1/3 µs timebase used by DualSense (`tick * 16`). Feed the raw
/// timestamp of every full DS4 report; the first call only seeds the counter
/// and returns 0 (the engine ignores the first report's dt anyway).
#[derive(Clone, Copy, Debug, Default)]
pub struct Ds4Timestamp {
    seeded: bool,
    last: u16,
    ticks: u32,
}

impl Ds4Timestamp {
    pub fn unwrap(&mut self, tick: u16) -> u32 {
        if !self.seeded {
            self.seeded = true;
            self.last = tick;
            self.ticks = 0;
            return 0;
        }
        let delta = tick.wrapping_sub(self.last) as u32;
        self.last = tick;
        self.ticks = self.ticks.wrapping_add(delta.saturating_mul(16));
        self.ticks
    }
}

/// Parse the 64-byte payload shared by USB `0x01` (starting at raw byte 1) and
/// Bluetooth `0x31` (starting at raw byte 2).
fn parse_full(kind: ControllerKind, p: &[u8], transport: Transport) -> ControllerState {
    debug_assert!(p.len() >= 54);
    let lx = p[0];
    let ly = p[1];
    let rx = p[2];
    let ry = p[3];
    let l2 = p[4];
    let r2 = p[5];
    let counter = p[6];

    let b0 = p[7];
    let b1 = p[8];
    let b2 = p[9];

    let mut st = ControllerState {
        kind,
        lx,
        ly,
        rx,
        ry,
        l2,
        r2,
        counter,
        transport,
        full: true,
        ..ControllerState::default()
    };

    // Byte 7 (USB raw 8): low nibble = D-pad hat, high nibble = face buttons.
    apply_hat_and_face(&mut st, b0);
    // Byte 8 (USB raw 9).
    st.l1 = b1 & 0x01 != 0;
    st.r1 = b1 & 0x02 != 0;
    st.l2_digital = b1 & 0x04 != 0;
    st.r2_digital = b1 & 0x08 != 0;
    st.create = b1 & 0x10 != 0;
    st.options = b1 & 0x20 != 0;
    st.l3 = b1 & 0x40 != 0;
    st.r3 = b1 & 0x80 != 0;
    // Byte 9 (USB raw 10).
    st.ps = b2 & 0x01 != 0;
    st.touchpad_click = b2 & 0x02 != 0;
    st.mute = b2 & 0x04 != 0;

    // Touch points: payload bytes 32..36 and 36..40 (USB raw 33..37 / 37..41).
    st.touch[0] = decode_touch(&p[32..36]);
    st.touch[1] = decode_touch(&p[36..40]);

    // Motion sensors (payload bytes 15..27; 32-bit sensor timestamp 27..31).
    let le16 = |i: usize| i16::from_le_bytes([p[i], p[i + 1]]);
    st.gyro = [le16(15), le16(17), le16(19)];
    st.accel = [le16(21), le16(23), le16(25)];
    st.sensor_timestamp = u32::from_le_bytes([p[27], p[28], p[29], p[30]]);

    // Battery/status byte: payload byte 52 (USB raw 53 / BT raw 54).
    st.battery = decode_battery(p[52]);

    st
}

/// Bluetooth simple report: report ID `0x01`, 10 bytes:
/// `[ID, LX, LY, RX, RY, buttons0, buttons1, buttons2, L2, R2]`.
fn parse_simple(d: &[u8]) -> ControllerState {
    debug_assert!(d.len() >= 9);
    let mut st = ControllerState {
        lx: d[0],
        ly: d[1],
        rx: d[2],
        ry: d[3],
        l2: d[7],
        r2: d[8],
        transport: Transport::Bluetooth,
        full: false,
        battery: None,
        counter: 0,
        ..ControllerState::default()
    };
    let b0 = d[4];
    let b1 = d[5];
    let b2 = d[6];
    apply_hat_and_face(&mut st, b0);
    st.l1 = b1 & 0x01 != 0;
    st.r1 = b1 & 0x02 != 0;
    st.l2_digital = b1 & 0x04 != 0;
    st.r2_digital = b1 & 0x08 != 0;
    st.create = b1 & 0x10 != 0;
    st.options = b1 & 0x20 != 0;
    st.l3 = b1 & 0x40 != 0;
    st.r3 = b1 & 0x80 != 0;
    st.ps = b2 & 0x01 != 0;
    st.touchpad_click = b2 & 0x02 != 0;
    st
}

fn apply_hat_and_face(st: &mut ControllerState, b0: u8) {
    let face = b0 >> 4;
    st.square = face & 0x01 != 0;
    st.cross = face & 0x02 != 0;
    st.circle = face & 0x04 != 0;
    st.triangle = face & 0x08 != 0;

    // 0=N, 1=NE, 2=E, 3=SE, 4=S, 5=SW, 6=W, 7=NW, 8..=15=neutral.
    let hat = b0 & 0x0F;
    st.dpad_up = matches!(hat, 0 | 1 | 7);
    st.dpad_right = matches!(hat, 1 | 2 | 3);
    st.dpad_down = matches!(hat, 3 | 4 | 5);
    st.dpad_left = matches!(hat, 5 | 6 | 7);
}

/// Decode one 4-byte touch point: `[flags_id, x_low, y_hi<<4 | x_hi, y_low]`.
fn decode_touch(t: &[u8]) -> TouchPoint {
    let active = (t[0] & 0x80) == 0;
    let id = t[0] & 0x7F;
    let x = t[1] as u16 | (((t[2] & 0x0F) as u16) << 8);
    let y = ((t[2] >> 4) as u16) | ((t[3] as u16) << 4);
    TouchPoint {
        active,
        id,
        x: x.min(TOUCHPAD_WIDTH - 1),
        y: y.min(TOUCHPAD_HEIGHT - 1),
    }
}

/// Battery byte: low nibble = 0..=10 (10% steps), high nibble = state.
fn decode_battery(byte: u8) -> Option<Battery> {
    let level = byte & 0x0F;
    let status = (byte >> 4) & 0x0F;
    let percent = (level.min(10) * 10 + 5).min(100);
    let battery = match status {
        0 => Battery { percent, state: BatteryState::Discharging },
        1 => Battery { percent, state: BatteryState::Charging },
        2 => Battery { percent: 100, state: BatteryState::Charged },
        _ => Battery { percent: 0, state: BatteryState::Unknown },
    };
    Some(battery)
}

/// Standard reflected CRC-32 (IEEE, poly 0xEDB88320, init/xorout 0xFFFFFFFF).
fn crc32_update(mut crc: u32, bytes: &[u8]) -> u32 {
    for &b in bytes {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    crc
}

/// CRC-32 of a Bluetooth `0x31` input report: standard CRC-32 over the HID
/// header byte `0xA1` followed by `raw[..74]`; the expected value is stored
/// little-endian in `raw[74..78]`.
pub fn verify_bt_crc(raw: &[u8]) -> bool {
    if raw.len() < 78 {
        return false;
    }
    let mut crc = 0xFFFF_FFFFu32;
    crc = crc32_update(crc, &[0xA1]);
    crc = crc32_update(crc, &raw[..74]);
    crc = !crc;
    let expected = u32::from_le_bytes([raw[74], raw[75], raw[76], raw[77]]);
    crc == expected
}

/// Fill bytes 74..78 of a Bluetooth output `0x31` effects packet with its
/// CRC-32: standard CRC over HID output header byte `0xA2` followed by
/// `raw[..74]` (matches SDL `HIDAPI_DriverPS5_InternalSendJoystickEffect`).
pub fn sign_bt_output(raw: &mut [u8]) {
    if raw.len() < 78 {
        return;
    }
    let mut crc = 0xFFFF_FFFFu32;
    crc = crc32_update(crc, &[0xA2]);
    crc = crc32_update(crc, &raw[..74]);
    crc = !crc;
    raw[74..78].copy_from_slice(&crc.to_le_bytes());
}

/// Fill bytes 74..78 of a 78-byte Bluetooth `0x31` packet with its CRC.
#[cfg(test)]
fn sign_bt_packet(raw: &mut [u8]) {
    assert_eq!(raw.len(), 78);
    let mut crc = 0xFFFF_FFFFu32;
    crc = crc32_update(crc, &[0xA1]);
    crc = crc32_update(crc, &raw[..74]);
    crc = !crc;
    raw[74..78].copy_from_slice(&crc.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Real USB report captured from the connected DualSense on this machine.
    const REAL_USB: [u8; 64] = [
        0x01, 0x7d, 0x82, 0x80, 0x7d, 0x00, 0x00, 0x6e, 0x08, 0x00, 0x00, 0x00, 0x55, 0xee, 0xf9,
        0x83, 0xfe, 0xff, 0xf9, 0xff, 0xf6, 0xff, 0x0f, 0x02, 0xcb, 0x1e, 0x79, 0x06, 0xb8, 0x66,
        0xc2, 0x99, 0x0c, 0x82, 0x92, 0x06, 0x02, 0x80, 0x00, 0x00, 0x00, 0x55, 0x09, 0x09, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x6c, 0x80, 0xc2, 0x99, 0x11, 0x08, 0x00, 0xbf, 0xba, 0x07, 0x1e,
        0xfb, 0x80, 0xd8, 0x8e,
    ];

    #[test]
    fn crc32_known_vector() {
        let crc = !crc32_update(0xFFFF_FFFF, b"123456789");
        assert_eq!(crc, 0xCBF4_3926);
    }

    #[test]
    fn parses_real_usb_report() {
        let st = parse_report(&REAL_USB).expect("real USB report must parse");
        assert_eq!(st.transport, Transport::Usb);
        assert!(st.full);
        assert_eq!((st.lx, st.ly, st.rx, st.ry), (0x7d, 0x82, 0x80, 0x7d));
        assert_eq!((st.l2, st.r2), (0, 0));
        assert_eq!(st.counter, 0x6e);
        assert!(!st.square && !st.cross && !st.circle && !st.triangle);
        assert!(!st.dpad_up && !st.dpad_down && !st.dpad_left && !st.dpad_right);
        assert!(!st.l1 && !st.r1 && !st.l2_digital && !st.r2_digital);
        // Raw 33 = 0x82 -> contact 1 inactive; raw 37 = 0x80 -> contact 2 inactive.
        assert!(!st.touch[0].active);
        assert!(!st.touch[1].active);
        assert_eq!(st.touch[0].id, 2);
        // Raw 53 = 0x11 -> charging, level 1 -> 15%.
        let bat = st.battery.unwrap();
        assert_eq!(bat.state, BatteryState::Charging);
        assert_eq!(bat.percent, 15);
    }

    fn usb_packet(fill: impl FnOnce(&mut [u8; 64])) -> [u8; 64] {
        let mut p = [0u8; 64];
        p[0] = 0x01;
        p[1] = 128;
        p[2] = 128;
        p[3] = 128;
        p[4] = 128;
        p[8] = 0x08; // hat neutral
        p[53] = 0x0A; // discharging, full
        fill(&mut p);
        p
    }

    #[test]
    fn usb_face_buttons_and_dpad() {
        // Square + Cross + D-pad Down.
        let p = usb_packet(|p| p[8] = 0x34);
        let st = parse_report(&p).unwrap();
        assert!(st.square && st.cross && !st.circle && !st.triangle);
        assert!(st.dpad_down && !st.dpad_up && !st.dpad_left && !st.dpad_right);

        let p = usb_packet(|p| p[8] = 0xC7); // Triangle + Circle + NW
        let st = parse_report(&p).unwrap();
        assert!(st.triangle && st.circle && !st.square && !st.cross);
        assert!(st.dpad_up && st.dpad_left && !st.dpad_down && !st.dpad_right);

        let p = usb_packet(|p| p[8] = 0xF2); // all face + E
        let st = parse_report(&p).unwrap();
        assert!(st.square && st.cross && st.circle && st.triangle);
        assert!(st.dpad_right && !st.dpad_up && !st.dpad_down && !st.dpad_left);
    }

    #[test]
    fn usb_bumper_trigger_and_system_buttons() {
        let p = usb_packet(|p| {
            p[9] = 0x01 | 0x02 | 0x04 | 0x10 | 0x20 | 0x80; // L1,R1,L2,Create,Options,R3
            p[10] = 0x01 | 0x02 | 0x04; // PS, touchpad click, mute
        });
        let st = parse_report(&p).unwrap();
        assert!(st.l1 && st.r1 && st.l2_digital && !st.r2_digital && st.create && st.options);
        assert!(!st.l3 && st.r3);
        assert!(st.ps && st.touchpad_click && st.mute);
    }

    #[test]
    fn usb_touch_points_decode_12bit_coordinates() {
        // Touch 0: active, id 5, x = 0x123 (291), y = 0x406 (1030), both within 1920x1080.
        // b1 = x & 0xFF = 0x23
        // b2 = ((y & 0x0F) << 4) | (x >> 8) = 0x61
        // b3 = y >> 4 = 0x40
        let p = usb_packet(|p| {
            p[33] = 0x05;
            p[34] = 0x23;
            p[35] = 0x61;
            p[36] = 0x40;
            // Touch 1 inactive.
            p[37] = 0x80;
        });
        let st = parse_report(&p).unwrap();
        assert!(st.touch[0].active);
        assert_eq!(st.touch[0].id, 5);
        assert_eq!((st.touch[0].x, st.touch[0].y), (0x123, 0x406));
        assert!(!st.touch[1].active);
    }

    #[test]
    fn battery_states() {
        let cases = [
            (0x0A, BatteryState::Discharging, 100),
            (0x00, BatteryState::Discharging, 5),
            (0x15, BatteryState::Charging, 55),
            (0x23, BatteryState::Charged, 100),
            (0xA5, BatteryState::Unknown, 0),
        ];
        for (byte, state, percent) in cases {
            let b = decode_battery(byte).unwrap();
            assert_eq!(b.state, state, "byte {byte:#04x}");
            assert_eq!(b.percent, percent, "byte {byte:#04x}");
        }
    }

    #[test]
    fn usb_motion_sensors_decode_signed_16bit_and_timestamp() {
        let p = usb_packet(|p| {
            // payload 15..27 == raw 16..28.
            p[16..18].copy_from_slice(&(-1234i16).to_le_bytes());
            p[18..20].copy_from_slice(&(2345i16).to_le_bytes());
            p[20..22].copy_from_slice(&(-32768i16).to_le_bytes());
            p[22..24].copy_from_slice(&(100i16).to_le_bytes());
            p[24..26].copy_from_slice(&(-200i16).to_le_bytes());
            p[26..28].copy_from_slice(&(300i16).to_le_bytes());
            p[28..32].copy_from_slice(&0x0102_0304u32.to_le_bytes());
        });
        let st = parse_report(&p).expect("USB report");
        assert_eq!(st.gyro, [-1234, 2345, i16::MIN]);
        assert_eq!(st.accel, [100, -200, 300]);
        assert_eq!(st.sensor_timestamp, 0x0102_0304);
    }

    /// Build a Bluetooth 0x31 report by shifting a USB payload by +1 in the
    /// raw report (payload starts at raw[2] instead of raw[1]) and signing it.
    fn bt_packet_from_usb_payload(payload60: &[u8; 63], header_byte: u8) -> Vec<u8> {
        // USB payload 0..62 maps to raw[2..65]; USB raw[1..64] == payload.
        let mut raw = vec![0u8; 78];
        raw[0] = 0x31;
        raw[1] = header_byte;
        raw[2..65].copy_from_slice(payload60);
        let mut arr = [0u8; 78];
        arr.copy_from_slice(&raw);
        sign_bt_packet(&mut arr);
        arr.to_vec()
    }

    #[test]
    fn parses_bt_enhanced_report_with_shifted_offsets() {
        let mut payload = [0u8; 63];
        payload[0] = 0x00; // LX far left
        payload[1] = 0xFF; // LY far down
        payload[2] = 0x40;
        payload[3] = 0xC0;
        payload[4] = 0x99; // L2
        payload[5] = 0x11; // R2
        payload[6] = 0x42; // counter
        payload[7] = 0xA4; // triangle+cross (0xA0) + hat down (4)
        payload[8] = 0x02 | 0x10; // R1 + Create
        payload[9] = 0x02; // touchpad click
        // Touch point 0 occupies payload bytes 32..36 (raw 34..38):
        // id 7, x = 0x234 (564): b1 = 0x34, b2 low nibble = 0x2;
        // y = 0x305 (773): b2 high nibble = (y & 0x0F) << 4 = 0x50, b3 = y >> 4 = 0x30.
        payload[32] = 0x07;
        payload[33] = 0x34;
        payload[34] = 0x52;
        payload[35] = 0x30;
        payload[36] = 0x80; // touch 1 inactive
        payload[52] = 0x27; // charged/full status=2
        let mut raw = vec![0u8; 78];
        raw[0] = 0x31;
        raw[1] = 0x05;
        raw[2..65].copy_from_slice(&payload);
        let mut arr = [0u8; 78];
        arr.copy_from_slice(&raw);
        sign_bt_packet(&mut arr);
        assert!(verify_bt_crc(&arr));

        let st = parse_report(&arr).expect("BT 0x31 must parse");
        assert_eq!(st.transport, Transport::Bluetooth);
        assert!(st.full);
        assert_eq!((st.lx, st.ly, st.rx, st.ry), (0x00, 0xFF, 0x40, 0xC0));
        assert_eq!((st.l2, st.r2), (0x99, 0x11));
        assert_eq!(st.counter, 0x42);
        assert!(st.triangle && st.cross && !st.square && !st.circle);
        assert!(st.dpad_down);
        assert!(st.r1 && st.create && !st.l1);
        assert!(st.touchpad_click && !st.ps);
        assert!(st.touch[0].active);
        assert_eq!(st.touch[0].id, 7);
        // x = 0x34 | (0x02 << 8) = 0x234; y = (0x52 >> 4) | (0x30 << 4) = 0x305
        assert_eq!((st.touch[0].x, st.touch[0].y), (0x234, 0x305));
        let bat = st.battery.unwrap();
        assert_eq!(bat.state, BatteryState::Charged);
        assert_eq!(bat.percent, 100);
    }

    #[test]
    fn bt_corrupt_crc_is_rejected() {
        let mut arr = [0u8; 78];
        arr[0] = 0x31;
        arr[1] = 0x01;
        arr[2] = 128;
        arr[3] = 128;
        arr[4] = 128;
        arr[5] = 128;
        arr[9] = 0x08;
        arr[54] = 0x0A;
        assert!(!verify_bt_crc(&arr));
        // Sign it properly, then flip one payload bit.
        let mut payload = [0u8; 63];
        payload[0] = 128;
        payload[1] = 128;
        payload[2] = 128;
        payload[3] = 128;
        payload[7] = 0x08;
        payload[52] = 0x0A;
        let signed = bt_packet_from_usb_payload(&payload, 0x01);
        assert!(parse_report(&signed).is_some());
        let mut broken = signed.clone();
        broken[9] ^= 0x80;
        assert!(parse_report(&broken).is_none());
        // Truncated BT report is rejected too.
        assert!(parse_report(&signed[..40]).is_none());
    }

    #[test]
    fn parses_bt_simple_report() {
        // Sample simple neutral packet from the DualSense docs.
        let raw = [
            0x01u8, 0x7d, 0x7e, 0x83, 0x82, 0x08, 0x00, 0x00, 0x00, 0x00,
        ];
        let st = parse_report(&raw).expect("simple packet must parse");
        assert_eq!(st.transport, Transport::Bluetooth);
        assert!(!st.full);
        assert_eq!((st.lx, st.ly, st.rx, st.ry), (0x7d, 0x7e, 0x83, 0x82));
        assert_eq!((st.l2, st.r2), (0, 0));
        assert!(st.battery.is_none());
        assert!(!st.touch[0].active && !st.touch[1].active);

        // Square + D-pad Up, R1, L2 digital, touchpad click, L2 = 0xCC.
        let raw = [
            0x01u8, 128, 128, 128, 128, 0x10, 0x02 | 0x04, 0x02, 0xCC, 0x00,
        ];
        let st = parse_report(&raw).unwrap();
        assert!(st.square && st.dpad_up && st.r1 && st.l2_digital && st.touchpad_click);
        assert_eq!(st.l2, 0xCC);
        assert!(st.l2_active(96));
    }

    #[test]
    fn rejects_unknown_or_truncated_reports() {
        assert!(parse_report(&[]).is_none());
        assert!(parse_report(&[0x02; 64]).is_none());
        assert!(parse_report(&REAL_USB[..63]).is_none());
        assert!(parse_report(&[0x01; 12]).is_none());
        assert!(parse_report(&[0x31; 77]).is_none());
    }

    // ---- DualShock 4 ----

    /// DS4 USB report (64 bytes incl. ID): `[0x01, payload54, padding...]`.
    fn ds4_usb_packet(fill: impl FnOnce(&mut [u8; 64])) -> [u8; 64] {
        let mut p = [0u8; 64];
        p[0] = 0x01;
        p[1] = 128; // LX
        p[2] = 128; // LY
        p[3] = 128; // RX
        p[4] = 128; // RY
        p[5] = 0x08; // hat neutral
        p[31] = 0x00; // connected flag clear
        p[30] = 0x0A; // discharging, level 10 (full)
        fill(&mut p);
        p
    }

    #[test]
    fn ds4_product_ids_map_to_kind() {
        assert_eq!(ControllerKind::from_product_id(DUALSENSE_PRODUCT_ID), Some(ControllerKind::DualSense));
        assert_eq!(ControllerKind::from_product_id(DUALSENSE_EDGE_PRODUCT_ID), Some(ControllerKind::DualSenseEdge));
        for pid in [DUALSHOCK4_PRODUCT_ID, DUALSHOCK4_V2_PRODUCT_ID, DUALSHOCK4_DONGLE_PRODUCT_ID] {
            assert_eq!(ControllerKind::from_product_id(pid), Some(ControllerKind::DualShock4));
        }
        assert_eq!(ControllerKind::from_product_id(0x1234), None);
        assert_eq!(ControllerKind::DualShock4.name(), "DualShock 4");
        assert!((ControllerKind::DualShock4.gyro_dps_per_lsb() - 0.0625).abs() < 1e-12);
    }

    #[test]
    fn ds4_usb_report_decodes_buttons_sticks_triggers() {
        let p = ds4_usb_packet(|p| {
            p[1] = 10;
            p[2] = 20;
            p[3] = 30;
            p[4] = 40;
            // payload[4] = raw[5]: Square + D-pad Down (0x14)
            p[5] = 0x14;
            // payload[5] = raw[6]: L1 | R1 | L2 | R2 | Share | Options | L3 | R3
            p[6] = 0xFF;
            // payload[6] = raw[7]: PS + touchpad click
            p[7] = 0x03;
            // payload[7] = raw[8] L2 analog, payload[8] = raw[9] R2 analog
            p[8] = 0xCC;
            p[9] = 0x77;
        });
        let st = parse_report_for(ControllerKind::DualShock4, false, &p).expect("DS4 USB");
        assert_eq!(st.kind, ControllerKind::DualShock4);
        assert_eq!(st.transport, Transport::Usb);
        assert!(st.full);
        assert_eq!((st.lx, st.ly, st.rx, st.ry), (10, 20, 30, 40));
        assert_eq!((st.l2, st.r2), (0xCC, 0x77));
        assert!(st.square && !st.cross && !st.circle && !st.triangle);
        assert!(st.dpad_down && !st.dpad_up && !st.dpad_left && !st.dpad_right);
        assert!(st.l1 && st.r1 && st.l2_digital && st.r2_digital);
        assert!(st.create && st.options && st.l3 && st.r3);
        assert!(st.ps && st.touchpad_click);
        assert!(!st.mute);
    }

    #[test]
    fn ds4_touch_motion_and_battery_decode() {
        // Touch 0: active, id 3, x = 0x123 (291), raw y = 0x100 (256) -> scaled to 300.
        // b1 = x & 0xFF = 0x23; b2 = ((y & 0x0F) << 4) | (x >> 8) = 0x01;
        // b3 = y >> 4 = 0x10.
        let p = ds4_usb_packet(|p| {
            // payload[34..38] == raw[35..39] (Touch 0: counter + 3 data bytes)
            p[35] = 0x03;
            p[36] = 0x23;
            p[37] = 0x01;
            p[38] = 0x10;
            // Touch 1 inactive (top bit set)
            p[39] = 0x80;
            // payload[12..18] == raw[13..19] gyro XYZ
            p[13..15].copy_from_slice(&(-1600i16).to_le_bytes());
            p[15..17].copy_from_slice(&(800i16).to_le_bytes());
            p[17..19].copy_from_slice(&(-321i16).to_le_bytes());
            // payload[18..24] == raw[19..25] accel XYZ
            p[19..21].copy_from_slice(&(100i16).to_le_bytes());
            p[21..23].copy_from_slice(&(-200i16).to_le_bytes());
            p[23..25].copy_from_slice(&(8192i16).to_le_bytes());
            // payload[9..11] == raw[10..12] 16-bit timestamp
            p[10..12].copy_from_slice(&0x1234u16.to_le_bytes());
            // payload[29] == raw[30] battery: charging, level 7 -> 75%
            p[30] = 0x17;
        });
        let st = parse_report_for(ControllerKind::DualShock4, false, &p).expect("DS4 USB");
        assert!(st.touch[0].active);
        assert_eq!(st.touch[0].id, 3);
        assert_eq!(st.touch[0].x, 0x123);
        // raw y 0x100 = 256 -> 256 * 1080 / 920 = 300.5 -> 300
        assert_eq!(st.touch[0].y, 300);
        assert!(!st.touch[1].active);
        assert_eq!(st.gyro, [-1600, 800, -321]);
        assert_eq!(st.accel, [100, -200, 8192]);
        assert_eq!(st.sensor_timestamp, 0x1234);
        let bat = st.battery.unwrap();
        assert_eq!(bat.state, BatteryState::Charging);
        assert_eq!(bat.percent, 75);

        // Battery variants (SDL): discharging 10 -> 100%, charging 11 -> charged,
        // charging 12 -> unknown.
        assert_eq!(decode_battery_ds4(0x0A).unwrap(), Battery { percent: 100, state: BatteryState::Discharging });
        assert_eq!(decode_battery_ds4(0x1B).unwrap(), Battery { percent: 100, state: BatteryState::Charged });
        assert_eq!(decode_battery_ds4(0x1C).unwrap().state, BatteryState::Unknown);
        assert_eq!(decode_battery_ds4(0x00).unwrap().percent, 5);
    }

    #[test]
    fn ds4_bluetooth_enhanced_and_simple_reports() {
        // BT enhanced: ID 0x11, byte1 bit7 = HID data present, payload at raw[3..57],
        // CRC at raw[74..78] over 0xA1 + raw[..74].
        let mut raw = vec![0u8; 78];
        raw[0] = 0x11;
        raw[1] = 0x80 | 0x04; // HID present + BT header byte
        raw[3] = 50; // LX
        raw[4] = 60; // LY
        raw[5] = 70; // RX
        raw[6] = 80; // RY
        raw[7] = 0xA2; // Triangle + Cross + D-pad Right (hat 2)
        raw[8] = 0x01 | 0x40; // L1 + L3
        raw[9] = 0x02; // touchpad click
        raw[10] = 0xEE; // L2 analog
        raw[11] = 0x44; // R2 analog
        raw[32] = 0x19; // payload[29] battery: charging, level 9 -> 95%
        raw[35] = 0x07; // touch0 counter/id; data follows
        raw[36] = 0x00;
        raw[37] = 0x00;
        raw[38] = 0x00;
        raw[39] = 0x80; // touch1 inactive
        {
            let mut arr = [0u8; 78];
            arr.copy_from_slice(&raw);
            sign_bt_packet(&mut arr);
            raw = arr.to_vec();
        }
        let st = parse_report_for(ControllerKind::DualShock4, true, &raw).expect("DS4 BT 0x11");
        assert_eq!(st.kind, ControllerKind::DualShock4);
        assert_eq!(st.transport, Transport::Bluetooth);
        assert!(st.full);
        assert_eq!((st.lx, st.ly, st.rx, st.ry), (50, 60, 70, 80));
        assert_eq!((st.l2, st.r2), (0xEE, 0x44));
        assert!(st.triangle && st.cross && !st.square && !st.circle);
        assert!(st.dpad_right && !st.dpad_up);
        assert!(st.l1 && st.l3 && !st.r1 && !st.r3);
        assert!(st.touchpad_click && !st.ps);
        assert_eq!(st.battery.unwrap().percent, 95);
        assert_eq!(st.battery.unwrap().state, BatteryState::Charging);

        // A frame without HID data or with a corrupt CRC is rejected.
        let mut no_data = raw.clone();
        no_data[1] = 0x04;
        assert!(parse_report_for(ControllerKind::DualShock4, true, &no_data).is_none());
        let mut bad_crc = raw.clone();
        bad_crc[10] ^= 0x01;
        assert!(parse_report_for(ControllerKind::DualShock4, true, &bad_crc).is_none());

        // 10-byte simple report (transport comes from the hidapi hint).
        let simple = [0x01u8, 128, 128, 128, 128, 0x14, 0x42, 0x03, 0xCC, 0x22];
        let st = parse_report_for(ControllerKind::DualShock4, true, &simple).expect("DS4 simple");
        assert_eq!(st.kind, ControllerKind::DualShock4);
        assert_eq!(st.transport, Transport::Bluetooth);
        assert!(!st.full);
        assert!(st.battery.is_none());
        assert_eq!((st.l2, st.r2), (0xCC, 0x22));
        assert!(st.square && st.dpad_down && st.r1 && st.l3 && st.ps && st.touchpad_click);
        let st = parse_report_for(ControllerKind::DualShock4, false, &simple).unwrap();
        assert_eq!(st.transport, Transport::Usb);

        // Dongle disconnected flag (raw byte 31 bit 2) rejects the report.
        let mut dongle = ds4_usb_packet(|_| {});
        dongle[31] = 0x04;
        assert!(parse_report_for(ControllerKind::DualShock4, false, &dongle).is_none());
    }

    #[test]
    fn ds4_timestamp_unwrap_handles_16bit_wrap() {
        let mut ts = Ds4Timestamp::default();
        assert_eq!(ts.unwrap(0xFFF0), 0);
        // 0xFFF0 -> 0x0010 across wrap = 32 ticks = 32 * 16 DS5 ticks.
        assert_eq!(ts.unwrap(0x0010), 32 * 16);
        // Monotonic follow-up.
        assert_eq!(ts.unwrap(0x0014), 36 * 16);
    }
}
