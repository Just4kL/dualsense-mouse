//! Game-driven haptics for Forza Horizon (5/6) using the official UDP
//! "Data Out" telemetry stream. No game memory, hooks or injection are used.
//!
//! In Forza: Settings → HUD and Gameplay → Data Out = On, IP `127.0.0.1`,
//! port 5300 (configurable). The UDP socket is bound strictly to loopback
//! (`127.0.0.1`) so telemetry from other hosts/LAN is never accepted. FH5/FH6
//! send 324-byte little-endian packets
//! (323 in some builds, same layout; Motorsport 2023 uses 331 bytes with the
//! dash block at offset 232). The feature is opt-in because the game may
//! provide its own haptics; both can write to the controller otherwise.
//!
//! The UDP thread parses packets and publishes a small `HapticDemand` for the
//! feedback runtime (which owns the HID output handle). Gear changes produce
//! a short asymmetric kick, RPM gives a soft engine note, rumble strips /
//! suspension movement add road vibration, tire slip adds a scrub and a rapid
//! speed loss (impact) produces a strong pulse. L2/R2 get progressive trigger
//! resistance on DualSense over USB.

use crate::dualsense::{ControllerKind, Transport};
use crate::energy;
use crate::feedback::{Effects, TRIGGER_OFF};
use crate::model::GameHapticsSettings;
use crate::state::Shared;
use serde_json::{json, Value};
use std::net::UdpSocket;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Telemetry older than this means the race/menu is no longer streaming.
pub const TELEMETRY_STALE: Duration = Duration::from_millis(300);
/// Bind strictly to loopback: the game and app are on the same PC. Never
/// listen on `0.0.0.0` (LAN/other hosts could inject telemetry).
pub const FORZA_BIND_ADDR: &str = "127.0.0.1";
const SOCKET_POLL_MS: u64 = 50;
const GEAR_PULSE_MS: u64 = 130;
const IMPACT_PULSE_MS: u64 = 170;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ForzaTelemetry {
    pub race_on: bool,
    pub timestamp_ms: u32,
    pub rpm: f32,
    pub idle_rpm: f32,
    pub max_rpm: f32,
    /// Speed from the dash block, m/s.
    pub speed_ms: f32,
    pub throttle: f32,
    pub brake: f32,
    /// Raw Forza gear byte (0 reverse, 1..10 forward, 11 neutral).
    pub raw_gear: u8,
    /// Normalized: -1 reverse, 0 neutral, 1..10 forward.
    pub gear: i8,
    pub accel: [f32; 3],
    pub rumble_strip: [bool; 4],
    pub surface_rumble: [f32; 4],
    pub slip_ratio: [f32; 4],
    pub combined_slip: [f32; 4],
    pub suspension_m: [f32; 4],
}

fn read_f32(d: &[u8], off: usize) -> Option<f32> {
    let b: [u8; 4] = d.get(off..off + 4)?.try_into().ok()?;
    Some(f32::from_le_bytes(b))
}
fn read_i32(d: &[u8], off: usize) -> Option<i32> {
    let b: [u8; 4] = d.get(off..off + 4)?.try_into().ok()?;
    Some(i32::from_le_bytes(b))
}
fn read_f32x4(d: &[u8], off: usize) -> Option<[f32; 4]> {
    Some([
        read_f32(d, off)?,
        read_f32(d, off + 4)?,
        read_f32(d, off + 8)?,
        read_f32(d, off + 12)?,
    ])
}
fn read_i32x4(d: &[u8], off: usize) -> Option<[i32; 4]> {
    Some([
        read_i32(d, off)?,
        read_i32(d, off + 4)?,
        read_i32(d, off + 8)?,
        read_i32(d, off + 12)?,
    ])
}
fn finite(v: f32, fallback: f32) -> f32 {
    if v.is_finite() {
        v
    } else {
        fallback
    }
}

/// Parse one Forza Data Out packet. Returns `None` for sizes Forza does not
/// send. All reads are bounds-checked.
pub fn parse_packet(data: &[u8]) -> Option<ForzaTelemetry> {
    let dash = match data.len() {
        323 | 324 => 244usize, // FH5/FH6 (and FH4-style Horizon layout)
        331 => 232usize,       // Forza Motorsport 2023 Car Dash
        _ => return None,
    };
    if data.len() < dash + 79 {
        return None;
    }
    let race_on = read_i32(data, 0)? != 0;
    let max_rpm = finite(read_f32(data, 8)?, 8000.0).max(0.0);
    let idle_rpm = finite(read_f32(data, 12)?, 900.0).max(0.0);
    let rpm = finite(read_f32(data, 16)?, 0.0).max(0.0);
    let speed = finite(read_f32(data, dash + 12)?, 0.0).max(0.0);
    let throttle = data.get(dash + 71).copied().unwrap_or(0) as f32 / 255.0;
    let brake = data.get(dash + 72).copied().unwrap_or(0) as f32 / 255.0;
    let raw_gear = data.get(dash + 75).copied().unwrap_or(11);
    let gear = match raw_gear {
        0 => -1,
        1..=10 => raw_gear as i8,
        _ => 0,
    };
    let slip_ratio = read_f32x4(data, 84)?;
    let rumble = read_i32x4(data, 116)?;
    let surface_rumble = read_f32x4(data, 148)?;
    let combined_slip = read_f32x4(data, 180)?;
    let suspension_m = read_f32x4(data, 196)?;
    Some(ForzaTelemetry {
        race_on,
        timestamp_ms: read_i32(data, 4)? as u32,
        rpm,
        idle_rpm: if idle_rpm > 0.0 && idle_rpm < max_rpm.max(1.0) { idle_rpm } else { 900.0 },
        max_rpm: if max_rpm > 0.0 { max_rpm } else { 8000.0 },
        speed_ms: speed,
        throttle,
        brake,
        raw_gear,
        gear,
        accel: [
            finite(read_f32(data, 20)?, 0.0),
            finite(read_f32(data, 24)?, 0.0),
            finite(read_f32(data, 28)?, 0.0),
        ],
        rumble_strip: [rumble[0] != 0, rumble[1] != 0, rumble[2] != 0, rumble[3] != 0],
        surface_rumble: surface_rumble.map(|v| finite(v, 0.0).abs()),
        slip_ratio: slip_ratio.map(|v| finite(v, 0.0)),
        combined_slip: combined_slip.map(|v| finite(v, 0.0)),
        suspension_m: suspension_m.map(|v| finite(v, 0.0)),
    })
}

/// What the feedback runtime should currently apply. `active == false` means
/// there is no live game telemetry and normal app feedback policy applies.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HapticDemand {
    pub active: bool,
    pub rumble_left: u8,
    pub rumble_right: u8,
    pub trigger_left: Option<[u8; 11]>,
    pub trigger_right: Option<[u8; 11]>,
}

/// Build a DualSense continuous-resistance trigger effect (mode 0x21).
/// Each tuple is `(zone 0..9, strength 1..8)`; zones are packed as a 10-bit
/// mask and 3-bit strengths (strength 1 stores code 0). With zones 7..9 and
/// strength 2 this produces the same bytes as `TRIGGER_SOFT_FEEDBACK`.
pub fn trigger_continuous(zones: &[(u8, u8)]) -> [u8; 11] {
    let mut out = [0u8; 11];
    out[0] = 0x21;
    let mut mask = 0u16;
    let mut packed = 0u32;
    for &(zone, strength) in zones {
        if zone >= 10 {
            continue;
        }
        let code = (strength.clamp(1, 8) - 1) as u32;
        mask |= 1u16 << zone;
        packed |= code << (zone as u32 * 3);
    }
    out[1..3].copy_from_slice(&mask.to_le_bytes());
    out[3..7].copy_from_slice(&packed.to_le_bytes());
    out
}

fn add_amp(left: &mut u8, right: &mut u8, amount: u32) {
    *left = (*left as u32).saturating_add(amount).min(230) as u8;
    *right = (*right as u32).saturating_add(amount).min(230) as u8;
}

/// Stateful mapper from telemetry frames to haptic demand. Pure w.r.t. time
/// (caller passes `now`) so unit tests can drive gear shifts/impacts exactly.
pub struct ForzaHaptics {
    last_gear: Option<u8>,
    gear_pulse_until: Option<Instant>,
    gear_pulse_amp: u8,
    impact_until: Option<Instant>,
    impact_amp: u8,
    last_speed: Option<(Instant, f32)>,
    last_suspension: Option<[f32; 4]>,
    pub last_event: &'static str,
}

impl Default for ForzaHaptics {
    fn default() -> Self {
        Self::new()
    }
}

impl ForzaHaptics {
    pub fn new() -> Self {
        Self {
            last_gear: None,
            gear_pulse_until: None,
            gear_pulse_amp: 0,
            impact_until: None,
            impact_amp: 0,
            last_speed: None,
            last_suspension: None,
            last_event: "",
        }
    }

    pub fn reset(&mut self) {
        self.last_gear = None;
        self.gear_pulse_until = None;
        self.gear_pulse_amp = 0;
        self.impact_until = None;
        self.impact_amp = 0;
        self.last_speed = None;
        self.last_suspension = None;
    }

    pub fn on_frame(
        &mut self,
        t: &ForzaTelemetry,
        cfg: &GameHapticsSettings,
        now: Instant,
    ) -> HapticDemand {
        if !t.race_on {
            self.last_gear = None;
            self.last_speed = None;
            self.last_suspension = None;
            self.gear_pulse_until = None;
            self.impact_until = None;
            return HapticDemand::default();
        }
        let mut left = 0u8;
        let mut right = 0u8;
        let mut event: &'static str = "";

        // Gear shift detection (0 = reverse, 1..10 = gears, 11 = neutral).
        if self.last_gear != Some(t.raw_gear) {
            if let Some(prev) = self.last_gear {
                let both_drive_gears = prev != 11 && t.raw_gear != 11;
                if both_drive_gears && cfg.gear_pulse {
                    let up = (prev == 0 && t.raw_gear > 0) || (prev != 0 && t.raw_gear > prev);
                    let amp = if up { 92u8.saturating_add(t.raw_gear.min(6) * 8) } else { 78u8 };
                    self.gear_pulse_amp = amp.min(150);
                    self.gear_pulse_until = Some(now + Duration::from_millis(GEAR_PULSE_MS));
                    event = "gear";
                }
            }
            self.last_gear = Some(t.raw_gear);
        }

        // Impact: rapid speed loss between consecutive frames.
        if let Some((prev_at, prev_speed)) = self.last_speed {
            let dt = now.saturating_duration_since(prev_at).as_secs_f32();
            if dt > 0.0 && dt <= 0.25 && prev_speed > 4.0 && prev_speed - t.speed_ms > 8.0 {
                let drop = prev_speed - t.speed_ms;
                self.impact_amp = (115.0 + drop * 7.0).round().clamp(120.0, 230.0) as u8;
                self.impact_until = Some(now + Duration::from_millis(IMPACT_PULSE_MS));
                event = "impact";
            }
        }
        self.last_speed = Some((now, t.speed_ms));

        if cfg.rumble {
            // Short decaying pulses first.
            let gear_pulse = active_pulse(
                &mut self.gear_pulse_until, self.gear_pulse_amp, now, GEAR_PULSE_MS,
            );
            let impact_pulse = active_pulse(
                &mut self.impact_until, self.impact_amp, now, IMPACT_PULSE_MS,
            );
            if impact_pulse > 0 {
                add_amp(&mut left, &mut right, impact_pulse);
                event = "impact";
            } else if gear_pulse > 0 {
                add_amp(&mut left, &mut right, gear_pulse);
                if event.is_empty() {
                    event = "gear";
                }
            }

            // Engine note: gentle continuous motor vibration at high RPM under load.
            let rpm_norm = ((t.rpm - t.idle_rpm) / (t.max_rpm - t.idle_rpm).max(1.0)).clamp(0.0, 1.0);
            if rpm_norm > 0.55 && t.throttle > 0.12 {
                let amp = ((rpm_norm - 0.55) / 0.45 * 26.0 * (0.35 + 0.65 * t.throttle)).min(26.0);
                add_amp(&mut left, &mut right, amp.round() as u32);
            }

            // Rumble strips / surface roughness / suspension movement.
            let strip = t.rumble_strip.iter().any(|&b| b)
                || t.surface_rumble.iter().fold(0.0f32, |a, &b| a.max(b)) > 0.7;
            let susp_delta = self
                .last_suspension
                .map(|p| {
                    (0..4)
                        .map(|i| (t.suspension_m[i] - p[i]).abs())
                        .sum::<f32>()
                        / 4.0
                })
                .unwrap_or(0.0);
            self.last_suspension = Some(t.suspension_m);
            if strip && t.speed_ms > 3.0 {
                add_amp(&mut left, &mut right, 68);
                if event.is_empty() {
                    event = "rumble";
                }
            } else if susp_delta > 0.006 && t.speed_ms > 3.0 {
                let amp = (susp_delta * 2400.0).clamp(8.0, 55.0);
                add_amp(&mut left, &mut right, amp.round() as u32);
                if event.is_empty() {
                    event = "bump";
                }
            }

            // Tire slip / drift scrub.
            let slip = t
                .slip_ratio
                .iter()
                .chain(t.combined_slip.iter())
                .fold(0.0f32, |a, &b| a.max(b.abs()));
            if slip > 0.38 && t.speed_ms > 5.0 && t.throttle > 0.2 {
                let amp = ((slip - 0.38) * 62.0).clamp(14.0, 72.0);
                add_amp(&mut left, &mut right, amp.round() as u32);
                if event.is_empty() {
                    event = "slip";
                }
            }
        }

        // Progressive adaptive triggers (DualSense USB only; runtime gates).
        let (trigger_left, trigger_right) = if cfg.triggers {
            let lt = if t.brake > 0.04 {
                let s = (2.0 + t.brake * 5.0).round().clamp(2.0, 7.0) as u8;
                trigger_continuous(&[(5, s), (6, s), (7, s), (8, s), (9, s)])
            } else {
                TRIGGER_OFF
            };
            let rt = if t.throttle > 0.04 {
                let s = (2.0 + t.throttle * 3.0).round().clamp(2.0, 5.0) as u8;
                trigger_continuous(&[(7, s), (8, s), (9, s)])
            } else {
                TRIGGER_OFF
            };
            (Some(lt), Some(rt))
        } else {
            (None, None)
        };

        if !event.is_empty() {
            self.last_event = event;
        }
        HapticDemand {
            active: true,
            rumble_left: left,
            rumble_right: right,
            trigger_left,
            trigger_right,
        }
    }
}

/// Remaining amplitude of a decaying pulse (linear fade to zero).
fn active_pulse(until: &mut Option<Instant>, amp: u8, now: Instant, ms: u64) -> u32 {
    match *until {
        Some(t) if now < t => {
            let total = Duration::from_millis(ms).as_secs_f32().max(0.001);
            let remaining = t.duration_since(now).as_secs_f32().min(total);
            (amp as f32 * remaining / total).round() as u32
        }
        Some(_) => {
            *until = None;
            0
        }
        None => 0,
    }
}

/// Snapshot for the web UI card.
#[derive(Clone, Debug, Default)]
pub struct GameFeedbackStatus {
    pub enabled: bool,
    pub listening: bool,
    pub port: u16,
    pub error: Option<String>,
    pub packets: u64,
    pub active: bool,
    pub speed_kmh: f32,
    pub rpm: f32,
    pub gear: i8,
    pub rumble_left: u8,
    pub rumble_right: u8,
    pub last_event: String,
    pub last_packet_ms: u32,
}

pub fn status_json(shared: &Shared) -> Value {
    let st = shared
        .game_status
        .lock()
        .map(|s| s.clone())
        .unwrap_or_default();
    let age_ms = if st.last_packet_ms == 0 {
        u32::MAX
    } else {
        energy::now_tick_ms().wrapping_sub(st.last_packet_ms)
    };
    let active = st.enabled && st.active && age_ms <= 1500;
    json!({
        "enabled": st.enabled,
        "listening": st.listening,
        "port": st.port,
        "error": st.error,
        "packets": st.packets,
        "active": active,
        "age_ms": if age_ms == u32::MAX { Value::Null } else { json!(age_ms) },
        "speed_kmh": (st.speed_kmh * 10.0).round() / 10.0,
        "rpm": st.rpm.round(),
        "gear": st.gear,
        "rumble_left": st.rumble_left,
        "rumble_right": st.rumble_right,
        "last_event": st.last_event,
    })
}

fn clear_demand(shared: &Shared) {
    if let Ok(mut g) = shared.game_haptic.lock() {
        *g = HapticDemand::default();
    }
}

/// Background thread: owns the optional Forza UDP socket and publishes the
/// latest haptic demand for the HID feedback runtime.
pub fn run(shared: Arc<Shared>) {
    let mut socket: Option<UdpSocket> = None;
    let mut bound_port: u16 = 0;
    let mut mapper = ForzaHaptics::new();
    let mut last_packet: Option<Instant> = None;
    let mut last_error: Option<String> = None;
    let mut buf = [0u8; 1024];
    while shared.is_running() {
        let cfg = shared
            .cfg
            .read()
            .map(|c| c.app.game_haptics.clone())
            .unwrap_or_default();
        if !cfg.enabled {
            socket = None;
            bound_port = 0;
            last_packet = None;
            mapper.reset();
            clear_demand(&shared);
            if let Ok(mut st) = shared.game_status.lock() {
                st.enabled = false;
                st.listening = false;
                st.active = false;
                st.error = None;
            }
            last_error = None;
            std::thread::sleep(Duration::from_millis(150));
            continue;
        }
        if socket.is_none() || bound_port != cfg.port {
            socket = None;
            bound_port = 0;
            last_packet = None;
            mapper.reset();
            clear_demand(&shared);
            match UdpSocket::bind((FORZA_BIND_ADDR, cfg.port)) {
                Ok(s) => {
                    let _ = s.set_read_timeout(Some(Duration::from_millis(SOCKET_POLL_MS)));
                    bound_port = cfg.port;
                    socket = Some(s);
                    last_error = None;
                    crate::log::info(format!(
                        "Игровая отдача Forza: UDP {FORZA_BIND_ADDR}:{} (Data Out -> 127.0.0.1:{})",
                        cfg.port, cfg.port
                    ));
                    if let Ok(mut st) = shared.game_status.lock() {
                        st.enabled = true;
                        st.listening = true;
                        st.port = cfg.port;
                        st.error = None;
                    }
                }
                Err(e) => {
                    let msg = format!("UDP-порт {} недоступен: {e}", cfg.port);
                    if last_error.as_deref() != Some(msg.as_str()) {
                        crate::log::warn(format!("Игровая отдача Forza: {msg}"));
                        last_error = Some(msg.clone());
                    }
                    if let Ok(mut st) = shared.game_status.lock() {
                        st.enabled = true;
                        st.listening = false;
                        st.port = cfg.port;
                        st.error = Some(msg);
                        st.active = false;
                    }
                    std::thread::sleep(Duration::from_millis(500));
                    continue;
                }
            }
        }
        let Some(sock) = socket.as_ref() else {
            std::thread::sleep(Duration::from_millis(100));
            continue;
        };
        match sock.recv_from(&mut buf) {
            Ok((n, _from)) => {
                let Some(t) = parse_packet(&buf[..n]) else {
                    continue;
                };
                let now = Instant::now();
                let demand = mapper.on_frame(&t, &cfg, now);
                last_packet = Some(now);
                if t.race_on {
                    energy::note_activity(&shared);
                }
                if let Ok(mut g) = shared.game_haptic.lock() {
                    *g = demand;
                }
                if let Ok(mut st) = shared.game_status.lock() {
                    st.enabled = true;
                    st.listening = true;
                    st.port = cfg.port;
                    st.error = None;
                    st.packets = st.packets.saturating_add(1);
                    st.active = t.race_on;
                    st.speed_kmh = t.speed_ms * 3.6;
                    st.rpm = t.rpm;
                    st.gear = t.gear;
                    st.rumble_left = demand.rumble_left;
                    st.rumble_right = demand.rumble_right;
                    st.last_packet_ms = energy::now_tick_ms();
                    if !mapper.last_event.is_empty() {
                        st.last_event = mapper.last_event.to_string();
                    }
                }
            }
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                if last_packet
                    .map(|t| t.elapsed() >= TELEMETRY_STALE)
                    .unwrap_or(false)
                {
                    last_packet = None;
                    mapper.reset();
                    clear_demand(&shared);
                    if let Ok(mut st) = shared.game_status.lock() {
                        st.active = false;
                        st.rumble_left = 0;
                        st.rumble_right = 0;
                    }
                }
            }
            Err(e) => {
                let msg = format!("ошибка UDP: {e}");
                if last_error.as_deref() != Some(msg.as_str()) {
                    crate::log::warn(format!("Игровая отдача Forza: {msg}"));
                    last_error = Some(msg.clone());
                }
                if let Ok(mut st) = shared.game_status.lock() {
                    st.error = Some(msg);
                    st.active = false;
                }
                clear_demand(&shared);
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
    clear_demand(&shared);
}

/// Build the game-driven effects for the current controller. Returns `None`
/// when no game demand should be applied. `Triggers` require DualSense USB.
pub fn effects_for(
    demand: &HapticDemand,
    kind: ControllerKind,
    transport: Transport,
    app_owned: bool,
) -> Option<Effects> {
    if !demand.active || kind.is_xbox() {
        return None;
    }
    let triggers_ok = !kind.is_dualshock4() && transport == Transport::Usb;
    let mut fx = Effects::default();
    fx.rumble_left = demand.rumble_left;
    fx.rumble_right = demand.rumble_right;
    if triggers_ok {
        fx.trigger_left = demand.trigger_left;
        fx.trigger_right = demand.trigger_right;
    } else if app_owned {
        // Preserve the existing soft trigger resistance on DS4/BT app-owned
        // controllers; DS4 encodes only rumble anyway.
        fx.trigger_left = Some(crate::feedback::TRIGGER_SOFT_FEEDBACK);
        fx.trigger_right = Some(crate::feedback::TRIGGER_SOFT_FEEDBACK);
    }
    Some(fx)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_packet() -> Vec<u8> {
        let mut d = vec![0u8; 324];
        d[0..4].copy_from_slice(&1i32.to_le_bytes()); // race on
        d[8..12].copy_from_slice(&8000f32.to_le_bytes());
        d[12..16].copy_from_slice(&900f32.to_le_bytes());
        d[16..20].copy_from_slice(&3500f32.to_le_bytes());
        d[20..24].copy_from_slice(&1.0f32.to_le_bytes());
        d[256..260].copy_from_slice(&30.0f32.to_le_bytes()); // speed m/s
        d[319] = 3; // gear 3
        d[315] = 128; // throttle 0.5
        d
    }

    #[test]
    fn telemetry_socket_is_loopback_only() {
        assert_eq!(FORZA_BIND_ADDR, "127.0.0.1");
        let s = UdpSocket::bind((FORZA_BIND_ADDR, 0)).expect("loopback UDP bind works");
        assert_eq!(s.local_addr().unwrap().ip().to_string(), "127.0.0.1");
    }

    #[test]
    fn parses_horizon_324_and_323_packets() {
        let mut d = sample_packet();
        let t = parse_packet(&d).expect("324");
        assert!(t.race_on);
        assert_eq!(t.raw_gear, 3);
        assert_eq!(t.gear, 3);
        assert!((t.speed_ms - 30.0).abs() < 0.01);
        assert!((t.throttle - 128.0 / 255.0).abs() < 0.01);
        assert_eq!(parse_packet(&d[..323]).map(|x| x.gear), Some(3));
        // Reverse / neutral mapping.
        d[319] = 0;
        assert_eq!(parse_packet(&d).unwrap().gear, -1);
        d[319] = 11;
        assert_eq!(parse_packet(&d).unwrap().gear, 0);
        // Wrong size is ignored.
        assert!(parse_packet(&[0u8; 10]).is_none());
        assert!(parse_packet(&[0u8; 325]).is_none());
    }

    #[test]
    fn trigger_continuous_matches_existing_soft_effect_and_scales() {
        assert_eq!(
            trigger_continuous(&[(7, 2), (8, 2), (9, 2)]),
            crate::feedback::TRIGGER_SOFT_FEEDBACK
        );
        let strong = trigger_continuous(&[(5, 7), (9, 2)]);
        assert_eq!(strong[0], 0x21);
        let mask = u16::from_le_bytes([strong[1], strong[2]]);
        assert_eq!(mask, (1 << 5) | (1 << 9));
        let packed = u32::from_le_bytes([strong[3], strong[4], strong[5], strong[6]]);
        assert_eq!((packed >> 15) & 7, 6, "zone 5 strength 7 -> code 6");
        assert_eq!((packed >> 27) & 7, 1, "zone 9 strength 2 -> code 1");
    }

    #[test]
    fn gear_change_gives_a_decaying_pulse_and_impact_is_stronger() {
        let cfg = GameHapticsSettings::default();
        let mut h = ForzaHaptics::new();
        let t0 = Instant::now();
        let mut t = parse_packet(&sample_packet()).unwrap();
        let d0 = h.on_frame(&t, &cfg, t0);
        assert!(d0.active);
        assert_eq!((d0.rumble_left, d0.rumble_right), (0, 0), "no pulse on first frame");
        assert!(h.last_event.is_empty());

        // Upshift 3 -> 4: pulse on that frame, decays, gone after 130 ms.
        t.raw_gear = 4;
        t.gear = 4;
        let d1 = h.on_frame(&t, &cfg, t0 + Duration::from_millis(20));
        assert!(d1.rumble_left > 80, "gear kick: {}", d1.rumble_left);
        assert_eq!(h.last_event, "gear");
        let later = h.on_frame(&t, &cfg, t0 + Duration::from_millis(155));
        assert!(later.rumble_left < d1.rumble_left);
        let gone = h.on_frame(&t, &cfg, t0 + Duration::from_millis(200));
        assert_eq!(gone.rumble_left, 0);
        // Same gear does not retrigger.
        let still = h.on_frame(&t, &cfg, t0 + Duration::from_millis(240));
        assert_eq!(still.rumble_left, 0);

        // Sudden speed loss triggers impact.
        let before = parse_packet(&sample_packet()).unwrap();
        let mut after = before.clone();
        after.speed_ms = 18.0; // -12 m/s
        let mut h2 = ForzaHaptics::new();
        h2.on_frame(&before, &cfg, t0);
        let impact = h2.on_frame(&after, &cfg, t0 + Duration::from_millis(30));
        assert!(impact.rumble_left >= 150, "impact amp: {}", impact.rumble_left);
        assert_eq!(h2.last_event, "impact");
        // Disabling rumble drops motor output but keeps telemetry active.
        let no_rumble = GameHapticsSettings { rumble: false, ..cfg.clone() };
        let mut h3 = ForzaHaptics::new();
        h3.on_frame(&before, &no_rumble, t0);
        let silent = h3.on_frame(&after, &no_rumble, t0 + Duration::from_millis(30));
        assert_eq!((silent.rumble_left, silent.rumble_right), (0, 0));
        assert!(silent.active);
    }

    #[test]
    fn rumble_strip_slip_and_trigger_demand_are_mapped() {
        let cfg = GameHapticsSettings::default();
        let now = Instant::now();
        let mut t = parse_packet(&sample_packet()).unwrap();
        t.rumble_strip[1] = true;
        t.brake = 0.8;
        let mut h = ForzaHaptics::new();
        let d = h.on_frame(&t, &cfg, now);
        assert!(d.rumble_left >= 60, "strip: {}", d.rumble_left);
        assert_eq!(h.last_event, "rumble");
        let lt = d.trigger_left.expect("brake trigger");
        let rt = d.trigger_right.expect("throttle trigger");
        assert_eq!(lt[0], 0x21);
        assert_eq!(rt[0], 0x21);
        let brake_mask = u16::from_le_bytes([lt[1], lt[2]]);
        let throttle_mask = u16::from_le_bytes([rt[1], rt[2]]);
        assert!(brake_mask & (1 << 5) != 0, "brake zones start earlier");
        assert!(throttle_mask & (1 << 3) == 0);
        assert!(throttle_mask & (1 << 7) != 0);
        // No inputs -> explicit trigger off, no stale resistance.
        t.brake = 0.0;
        t.throttle = 0.0;
        let d2 = h.on_frame(&t, &cfg, now + Duration::from_millis(20));
        assert_eq!(d2.trigger_left, Some(TRIGGER_OFF));
        assert_eq!(d2.trigger_right, Some(TRIGGER_OFF));
        // Menu frame (race_on=false) clears demand.
        t.race_on = false;
        let d3 = h.on_frame(&t, &cfg, now + Duration::from_millis(40));
        assert!(!d3.active);
    }

    #[test]
    fn effects_for_gates_triggers_to_dualsense_usb_but_keeps_rumble() {
        let mut d = HapticDemand::default();
        d.active = true;
        d.rumble_left = 50;
        d.rumble_right = 40;
        d.trigger_left = Some(TRIGGER_OFF);
        d.trigger_right = Some(TRIGGER_OFF);
        let usb = effects_for(&d, ControllerKind::DualSense, Transport::Usb, false).unwrap();
        assert!(usb.trigger_left.is_some() && usb.rumble_left == 50);
        let bt = effects_for(&d, ControllerKind::DualSense, Transport::Bluetooth, false).unwrap();
        assert!(bt.trigger_left.is_none(), "no trigger writes on BT");
        assert_eq!(bt.rumble_left, 50);
        let ds4 = effects_for(&d, ControllerKind::DualShock4, Transport::Usb, false).unwrap();
        assert!(ds4.trigger_left.is_none(), "DS4 has no adaptive triggers");
        assert_eq!(ds4.rumble_right, 40);
        let mut inactive = d;
        inactive.active = false;
        assert!(effects_for(&inactive, ControllerKind::DualSense, Transport::Usb, true).is_none());
    }
}
