//! Power-aware DualSense output effects (lightbar, player LEDs, rumble,
//! adaptive-trigger resistance) plus the pure policy that decides when each
//! transport is allowed to use them.
//!
//! Protocol references (verified against SDL `SDL_hidapi_ps5.c` and
//! `dualsensectl`):
//! * USB effects report: report ID `0x02`, 48 bytes, 47-byte common struct at
//!   offset 1, no CRC.
//! * Bluetooth effects report: report ID `0x31`, 78 bytes, tag/sequence `0x00`,
//!   magic `0x10`, common struct at offset 3, CRC-32 over `0xA2 + raw[..74]`
//!   stored little-endian at `raw[74..78]`.
//!
//! Power policy (`GamepadFeedbackMode::Auto`, the default):
//! * USB: rich effects — mode/battery/anti-cheat lightbar colour, player LED
//!   pattern, short rumble cue on state changes, soft L2/R2 trigger resistance.
//! * Bluetooth: **battery-saving mode** — no periodic output reports, no
//!   rumble/trigger/audio traffic; after the connection LED animation settles
//!   the lightbar and player LEDs are switched off once. When the app releases
//!   the controller (handoff/pause/disable) the default lighting is restored.
//!
//! `Full` enables rich event-only effects on Bluetooth too (explicit opt-in,
//! costs battery). `Off` sends no effects at all. Microphone capture and audio
//! playback/haptics are deliberately never touched (privacy and BT power).

use crate::dualsense::{sign_bt_output, BatteryState, ControllerKind, ControllerState, Transport};
use crate::energy::{self, EnergyLevel};
use crate::game_feedback::{self, HapticDemand};
use crate::model::GamepadFeedbackMode;
use crate::state::{Mode, Shared};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

pub const USB_REPORT_ID: u8 = 0x02;
pub const BT_REPORT_ID: u8 = 0x31;
pub const BT_EFFECTS_MAGIC: u8 = 0x10;
/// Bluetooth connection LED animation settles before we override LEDs.
pub const BT_CONNECTION_READY_DELAY: Duration = Duration::from_secs(3);
pub const RUMBLE_PULSE: Duration = Duration::from_millis(90);
/// Minimum spacing between event rumble pulses. Scene/profile changes still
/// update the lightbar immediately, but a burst of switches (transient
/// fullscreen windows, shell panels, focus flicker) must not make the motors
/// twitch on every change.
pub const RUMBLE_COOLDOWN: Duration = Duration::from_millis(1800);
const POLL_INTERVAL: Duration = Duration::from_millis(40);

/// Player-indicator LED patterns from SDL/Linux (`| 0x20` = instant).
pub const PLAYER_LEDS: [u8; 7] = [0x04, 0x0A, 0x15, 0x1B, 0x1F, 0x11, 0x0E];

pub const LED_BLUE: (u8, u8, u8) = (40, 110, 255);
pub const LED_PURPLE: (u8, u8, u8) = (150, 70, 255);
pub const LED_AMBER: (u8, u8, u8) = (255, 150, 0);
pub const LED_RED: (u8, u8, u8) = (255, 55, 55);

/// Adaptive trigger mode `0x05` = off (all parameters zero).
pub const TRIGGER_OFF: [u8; 11] = [0x05, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
/// Adaptive trigger mode `0x21` = continuous feedback resistance: zones 7..9
/// active (bits 7,8,9 = `0x0380`), each zone strength 2/8 (stored as 1 in the
/// packed 3-bit field -> `0x09200000` little-endian).
pub const TRIGGER_SOFT_FEEDBACK: [u8; 11] = [
    0x21, 0x80, 0x03, 0x00, 0x00, 0x20, 0x09, 0, 0, 0, 0,
];

/// Common 47-byte `DS5EffectsState_t` subset. `None` fields leave the
/// corresponding hardware feature untouched (valid bits stay clear).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Effects {
    pub rumble_left: u8,
    pub rumble_right: u8,
    pub trigger_left: Option<[u8; 11]>,
    pub trigger_right: Option<[u8; 11]>,
    pub lightbar_color: Option<(u8, u8, u8)>,
    /// `Some(0x01)` = lightbar LED on, `Some(0x02)` = lightbar LED out.
    pub lightbar_setup: Option<u8>,
    /// `None` = untouched, `Some(0)` = all player LEDs off, otherwise pattern.
    pub player_leds: Option<u8>,
}

impl Effects {
    fn triggers_off(mut self) -> Self {
        self.trigger_left = Some(TRIGGER_OFF);
        self.trigger_right = Some(TRIGGER_OFF);
        self
    }
}

/// How DualSense rumble is encoded for a given controller firmware.
///
/// SDL (`SDL_hidapi_ps5.c`, `HIDAPI_DriverPS5_UpdateEffects`) and Linux
/// (`hid-playstation.c`) agree that the haptics-select bit (`valid_flag0` bit 1)
/// must accompany rumble; with only bit 0 the motors do not reliably move on
/// current firmware (observed live on firmware 0x0630: writes succeed, no
/// vibration). Two generations exist:
///
/// * `Enhanced` — firmware `>= 0x0224` (and DualSense Edge): `valid_flag0` bit 1
///   + `valid_flag2` bit 2 ("improved rumble emulation"), full-strength motors.
/// * `Legacy` — older firmware: `valid_flag0` bits 0 + 1 ("compatible
///   vibration" + haptics select), full-strength motors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RumbleMode {
    Legacy,
    Enhanced,
}

impl RumbleMode {
    /// SDL rule: firmware 0/unknown (e.g. feature report unavailable over
    /// Bluetooth before the enhanced report starts) or `>= 0x0224`, and any
    /// DualSense Edge, use improved rumble emulation.
    pub fn from_firmware(kind: ControllerKind, firmware: u16) -> Self {
        if kind == ControllerKind::DualSenseEdge || firmware == 0 || firmware >= 0x0224 {
            Self::Enhanced
        } else {
            Self::Legacy
        }
    }
}

/// Set the rumble enable bits and motor bytes on the 47-byte common struct.
/// `force_valid` keeps the valid bits and explicit zeroes for stop packets.
fn apply_rumble(c: &mut [u8], left: u8, right: u8, mode: RumbleMode, force_valid: bool) {
    if !force_valid && left == 0 && right == 0 {
        return;
    }
    match mode {
        RumbleMode::Enhanced => {
            c[0] |= 0x02; // haptics select (audio haptics off)
            c[38] |= 0x04; // valid_flag2: improved rumble emulation
        }
        RumbleMode::Legacy => {
            c[0] |= 0x02; // haptics select (audio haptics off)
            c[0] |= 0x01; // compatible vibration (rumble emulation)
        }
    }
    c[2] = right;
    c[3] = left;
}

/// Encode effects into one ready-to-write HID output report for `transport`
/// using the legacy DualSense rumble encoding (test helper; production code
/// uses `encode_with_mode`/`encode_for_mode`).
#[cfg(test)]
pub fn encode(transport: Transport, fx: &Effects) -> Vec<u8> {
    encode_with_mode(transport, fx, RumbleMode::Legacy)
}

/// Encode effects with an explicit DualSense rumble encoding mode.
pub fn encode_with_mode(transport: Transport, fx: &Effects, mode: RumbleMode) -> Vec<u8> {
    let (len, offset) = match transport {
        Transport::Usb => (48usize, 1usize),
        Transport::Bluetooth => (78usize, 3usize),
    };
    let mut raw = vec![0u8; len];
    match transport {
        Transport::Usb => raw[0] = USB_REPORT_ID,
        Transport::Bluetooth => {
            raw[0] = BT_REPORT_ID;
            raw[1] = 0x00; // tag and sequence
            raw[2] = BT_EFFECTS_MAGIC;
        }
    }
    let c = &mut raw[offset..offset + 47];
    apply_rumble(c, fx.rumble_left, fx.rumble_right, mode, false);
    if let Some(t) = &fx.trigger_right {
        c[0] |= 1 << 2; // right trigger motor enable
        c[10..21].copy_from_slice(t);
    }
    if let Some(t) = &fx.trigger_left {
        c[0] |= 1 << 3; // left trigger motor enable
        c[21..32].copy_from_slice(t);
    }
    if let Some(pattern) = fx.player_leds {
        c[1] |= 0x10; // player indicator control enable
        c[43] = pattern;
    }
    if let Some((r, g, b)) = fx.lightbar_color {
        c[1] |= 0x04; // lightbar colour control enable
        c[44] = r;
        c[45] = g;
        c[46] = b;
    }
    if let Some(setup) = fx.lightbar_setup {
        c[38] |= 0x02; // lightbar setup control enable
        c[41] = setup;
    }
    if transport == Transport::Bluetooth {
        sign_bt_output(&mut raw);
    }
    raw
}

/// DualShock 4 output report (lightbar RGB + rumble; no adaptive triggers or
/// player LEDs). Layout follows SDL `SDL_hidapi_ps4.c`:
/// * USB: report ID `0x05`, 32 bytes; byte 1 = effect mask (1 rumble, 2 LED),
///   struct at offset 4: [rumbleRight, rumbleLeft, R, G, B, ...].
/// * Bluetooth: report ID `0x11`, 78 bytes; byte 1 = `0xC0 | interval`,
///   byte 3 = mask, struct at offset 6, CRC-32 at bytes 74..78.
pub fn encode_ds4(transport: Transport, fx: &Effects) -> Vec<u8> {
    let (len, offset) = match transport {
        Transport::Usb => (32usize, 4usize),
        Transport::Bluetooth => (78usize, 6usize),
    };
    let led_requested = fx.lightbar_color.is_some() || fx.lightbar_setup.is_some();
    let rgb = match (fx.lightbar_setup, fx.lightbar_color) {
        (Some(0x02), _) => (0, 0, 0), // LIGHT_OUT / battery saving
        (_, Some(c)) => c,
        (Some(_), None) => LED_BLUE,
        _ => (0, 0, 0),
    };
    // Always include the rumble mask with explicit zeroes when idle, so a
    // finished pulse is actively stopped instead of lingering in the motors.
    let mask = 0x01 | if led_requested { 0x02 } else { 0x00 };
    let mut raw = vec![0u8; len];
    match transport {
        Transport::Usb => {
            raw[0] = 0x05;
            raw[1] = mask;
        }
        Transport::Bluetooth => {
            raw[0] = 0x11;
            raw[1] = 0xC0 | 0x04; // magic + 4 ms report interval
            raw[3] = mask;
        }
    }
    raw[offset] = fx.rumble_right;
    raw[offset + 1] = fx.rumble_left;
    if led_requested {
        raw[offset + 2] = rgb.0;
        raw[offset + 3] = rgb.1;
        raw[offset + 4] = rgb.2;
    }
    if transport == Transport::Bluetooth {
        sign_bt_output(&mut raw);
    }
    raw
}

/// Encode one output report for the given controller family (legacy DualSense
/// rumble encoding; DualShock 4 ignores the mode; test helper).
#[cfg(test)]
pub fn encode_for(kind: ControllerKind, transport: Transport, fx: &Effects) -> Vec<u8> {
    encode_for_mode(kind, transport, fx, RumbleMode::Legacy)
}

/// Encode one output report with an explicit DualSense rumble encoding mode.
pub fn encode_for_mode(
    kind: ControllerKind,
    transport: Transport,
    fx: &Effects,
    mode: RumbleMode,
) -> Vec<u8> {
    if kind.is_dualshock4() {
        encode_ds4(transport, fx)
    } else if kind.is_xbox() {
        // Xbox output is XInput rumble / Bluetooth HID report 0x03 and is
        // driven by `crate::xbox`; there is no DualSense-style effects packet.
        Vec::new()
    } else {
        encode_with_mode(transport, fx, mode)
    }
}

/// Minimal rumble-only output report used by the "Find gamepad" SOS locator
/// (0.2.10-beta-rc3). Unlike `encode`, it ALWAYS sets the vibration valid bits
/// required by `mode`, including for explicit zeroes, so the motors start
/// reliably and are actively stopped instead of lingering. Lightbar, triggers
/// and LEDs are left untouched.
pub fn encode_rumble_for(
    kind: ControllerKind,
    transport: Transport,
    left: u8,
    right: u8,
    mode: RumbleMode,
) -> Vec<u8> {
    if kind.is_xbox() {
        return Vec::new();
    }
    if kind.is_dualshock4() {
        return encode_ds4(
            transport,
            &Effects {
                rumble_left: left,
                rumble_right: right,
                ..Effects::default()
            },
        );
    }
    let (len, offset) = match transport {
        Transport::Usb => (48usize, 1usize),
        Transport::Bluetooth => (78usize, 3usize),
    };
    let mut raw = vec![0u8; len];
    match transport {
        Transport::Usb => raw[0] = USB_REPORT_ID,
        Transport::Bluetooth => {
            raw[0] = BT_REPORT_ID;
            raw[1] = 0x00;
            raw[2] = BT_EFFECTS_MAGIC;
        }
    }
    let c = &mut raw[offset..offset + 47];
    apply_rumble(c, left, right, mode, true);
    if transport == Transport::Bluetooth {
        sign_bt_output(&mut raw);
    }
    raw
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeedbackPolicy {
    Off,
    /// Bluetooth battery saving: LEDs off once, nothing periodic.
    PowerSave,
    /// Rich effects; adaptive-trigger resistance only on USB.
    Rich { triggers: bool },
}

pub fn policy(mode: GamepadFeedbackMode, transport: Transport) -> FeedbackPolicy {
    match mode {
        GamepadFeedbackMode::Off => FeedbackPolicy::Off,
        GamepadFeedbackMode::Auto => match transport {
            Transport::Usb => FeedbackPolicy::Rich { triggers: true },
            Transport::Bluetooth => FeedbackPolicy::PowerSave,
        },
        GamepadFeedbackMode::Full => match transport {
            Transport::Usb => FeedbackPolicy::Rich { triggers: true },
            Transport::Bluetooth => FeedbackPolicy::Rich { triggers: false },
        },
    }
}

/// Inputs sampled by the HID thread at ~25 Hz while a controller is connected.
#[derive(Clone, Copy, Debug)]
pub struct FeedbackInput {
    pub mode: Mode,
    pub app_enabled: bool,
    pub feedback_mode: GamepadFeedbackMode,
    pub anti_cheat_active: bool,
    pub battery_percent: Option<u8>,
    pub battery_discharging: bool,
    pub profile_index: usize,
    pub has_full_report: bool,
    /// Idle/energy level from the HID loop (active polling vs Eco/Deep/Sleep).
    pub energy_level: EnergyLevel,
    /// Live Forza telemetry haptic demand (inactive when no telemetry).
    pub game: HapticDemand,
    /// Legacy-game force feedback read from the virtual gamepad driver
    /// (`Shared.ffb_rumble`): (left/strong, right/weak) 0..255. Zero = off.
    pub ffb_rumble: (u8, u8),
}

impl FeedbackInput {
    pub fn from_shared(shared: &Shared, state: &ControllerState) -> Self {
        let cfg = shared.cfg_arc();
        let (mode, active_profile) = shared
            .runtime
            .lock()
            .map(|r| (r.mode, r.active_profile.clone()))
            .unwrap_or((Mode::Paused, None));
        let profile_index = active_profile
            .as_deref()
            .and_then(|id| cfg.profiles.iter().position(|p| p.id == id))
            .unwrap_or(0);
        let anti_cheat_active = shared
            .anti_cheat
            .lock()
            .map(|a| a.active)
            .unwrap_or(true);
        let (battery_percent, battery_discharging) = if state.full {
            match state.battery {
                Some(b) => (Some(b.percent), b.state == BatteryState::Discharging),
                None => (None, false),
            }
        } else {
            (None, false)
        };
        let game = shared
            .game_haptic
            .lock()
            .map(|g| *g)
            .unwrap_or_default();
        let packed = shared.ffb_rumble.load(Ordering::Relaxed);
        let ffb_rumble = ((packed & 0xFF) as u8, ((packed >> 8) & 0xFF) as u8);
        FeedbackInput {
            mode,
            app_enabled: shared.enabled.load(Ordering::Relaxed),
            feedback_mode: cfg.app.gamepad_feedback,
            anti_cheat_active,
            battery_percent,
            battery_discharging,
            profile_index,
            has_full_report: state.full,
            energy_level: energy::cached_level(shared),
            game,
            ffb_rumble,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Scene {
    color: (u8, u8, u8),
    player: u8,
}

fn scene_for(input: &FeedbackInput) -> Scene {
    let color = if input.battery_discharging
        && input.battery_percent.map(|p| p <= 20).unwrap_or(false)
    {
        LED_RED
    } else if input.anti_cheat_active {
        LED_AMBER
    } else {
        match input.mode {
            Mode::Mismatch => LED_PURPLE,
            _ => LED_BLUE,
        }
    };
    let player = PLAYER_LEDS[input.profile_index % PLAYER_LEDS.len()] | 0x20;
    Scene { color, player }
}

fn rich_effects(
    scene: Scene,
    triggers: bool,
    rumble: Option<(u8, u8)>,
    setup_on: bool,
) -> Effects {
    let mut fx = Effects {
        lightbar_color: Some(scene.color),
        player_leds: Some(scene.player),
        ..Effects::default()
    };
    if setup_on {
        fx.lightbar_setup = Some(0x01);
    }
    if triggers {
        fx.trigger_left = Some(TRIGGER_SOFT_FEEDBACK);
        fx.trigger_right = Some(TRIGGER_SOFT_FEEDBACK);
    }
    if let Some((left, right)) = rumble {
        fx.rumble_left = left;
        fx.rumble_right = right;
    }
    fx
}

fn restore_effects(transport: Transport) -> Effects {
    let fx = Effects {
        lightbar_setup: Some(0x01),
        lightbar_color: Some(LED_BLUE),
        player_leds: Some(PLAYER_LEDS[0] | 0x20),
        ..Effects::default()
    };
    match transport {
        Transport::Usb => fx.triggers_off(),
        Transport::Bluetooth => fx,
    }
}

fn power_save_effects() -> Effects {
    Effects {
        lightbar_setup: Some(0x02), // LIGHT_OUT
        player_leds: Some(0),
        ..Effects::default()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Applied {
    PowerSave,
    Rich { scene: Scene, triggers: bool },
}

/// Stateful scheduler driven by the HID read loop. It emits output reports
/// only on scene changes, one-shot event rumble, active game haptics changes
/// and restore transitions; polling frequency follows the energy level.
pub struct Runtime {
    kind: ControllerKind,
    transport: Transport,
    rumble_mode: RumbleMode,
    first_full_at: Option<Instant>,
    last_poll: Option<Instant>,
    applied: Option<Applied>,
    rumble_until: Option<Instant>,
    /// Time of the last scene-change rumble pulse (rate-limited by RUMBLE_COOLDOWN).
    last_pulse: Option<Instant>,
    /// Last game-driven demand/effects written while telemetry was active.
    game_demand: Option<HapticDemand>,
    game_fx: Option<Effects>,
    /// Legacy-game force feedback (virtual gamepad PID): whether it owns the
    /// output right now and the last stable packet written for it.
    ffb_active: bool,
    ffb_sent: Option<Effects>,
}

impl Runtime {
    pub fn new(kind: ControllerKind, transport: Transport, rumble_mode: RumbleMode) -> Self {
        Self {
            kind,
            transport,
            rumble_mode,
            first_full_at: None,
            last_poll: None,
            applied: None,
            rumble_until: None,
            last_pulse: None,
            game_demand: None,
            game_fx: None,
            ffb_active: false,
            ffb_sent: None,
        }
    }

    /// Cheap check so the HID loop does not sample config/runtime state at
    /// 500 Hz: effects are evaluated at most every 40 ms.
    pub fn due(&self, now: Instant) -> bool {
        !self
            .last_poll
            .map(|t| now.saturating_duration_since(t) < POLL_INTERVAL)
            .unwrap_or(false)
    }

    /// Returns packets to write to the controller (almost always empty).
    pub fn poll(&mut self, now: Instant, input: &FeedbackInput) -> Vec<Vec<u8>> {
        if !self.due(now) {
            return Vec::new();
        }
        let pol = policy(input.feedback_mode, self.transport);
        let app_owned =
            input.app_enabled && matches!(input.mode, Mode::Normal | Mode::Mismatch);
        // Legacy-game force feedback (virtual gamepad PID) wakes the effects
        // runtime even in Eco/Deep: a game actively requesting rumble is
        // activity, not idle.
        let ffb = input.ffb_rumble;
        let ffb_on = ffb.0 != 0 || ffb.1 != 0;
        let ffb_allowed = ffb_on
            && input.app_enabled
            && pol != FeedbackPolicy::Off
            && matches!(input.mode, Mode::Normal | Mode::Mismatch | Mode::Handoff);
        let energy_level = if ffb_allowed {
            EnergyLevel::Active
        } else {
            input.energy_level
        };
        // Energy saver slows polling in Eco/Deep and stops it completely in
        // Sleep. Sleep still lets the HID loop read input, so any real input
        // immediately wakes the controller and resumes polling.
        let Some(interval) = energy::feedback_poll_interval(energy_level) else {
            return Vec::new();
        };
        if let Some(last) = self.last_poll {
            if now.saturating_duration_since(last) < interval {
                return Vec::new();
            }
        }
        self.last_poll = Some(now);
        let mut out = Vec::new();
        if input.has_full_report {
            if self.first_full_at.is_none() {
                self.first_full_at = Some(now);
            }
        } else {
            // Bluetooth simple mode: no enhanced output/effects support.
            return out;
        }
        let restore_for_user = |out: &mut Vec<Vec<u8>>| {
            out.push(encode_for_mode(
                self.kind,
                self.transport,
                &restore_effects(self.transport),
                self.rumble_mode,
            ));
        };
        // Eco/Deep/Sleep: when the app owns the pad, switch lights/player LEDs
        // and trigger resistance off once, stop rumble and game haptics. A
        // game in Handoff keeps ownership; only our game haptics are dropped.
        if energy_level >= EnergyLevel::Eco {
            self.game_demand = None;
            self.game_fx = None;
            self.rumble_until = None;
            self.ffb_active = false;
            self.ffb_sent = None;
            if app_owned {
                if !matches!(self.applied, Some(Applied::PowerSave)) {
                    out.push(encode_for_mode(
                        self.kind,
                        self.transport,
                        &power_save_effects(),
                        self.rumble_mode,
                    ));
                    self.applied = Some(Applied::PowerSave);
                }
            } else if self.applied.is_some() {
                restore_for_user(&mut out);
                self.applied = None;
            }
            return out;
        }
        // Game haptics are allowed in Normal/Mismatch (app owns the pad) and in
        // Handoff (game owns it) while fresh telemetry is arriving.
        let game_handoff = input.game.active
            && input.app_enabled
            && input.mode == Mode::Handoff
            && pol != FeedbackPolicy::Off;
        let ffb_handoff = ffb_allowed && input.mode == Mode::Handoff;
        if !app_owned && !game_handoff && !ffb_handoff {
            if self.applied.is_some() || self.game_demand.is_some() || self.ffb_active {
                restore_for_user(&mut out);
                self.applied = None;
                self.game_demand = None;
                self.game_fx = None;
                self.rumble_until = None;
                self.ffb_active = false;
                self.ffb_sent = None;
            }
            return out;
        }
        if pol == FeedbackPolicy::Off {
            if self.applied.is_some() || self.game_demand.is_some() || self.ffb_active {
                restore_for_user(&mut out);
                self.applied = None;
                self.game_demand = None;
                self.game_fx = None;
                self.rumble_until = None;
                self.ffb_active = false;
                self.ffb_sent = None;
            }
            return out;
        }
        if input.game.active && (app_owned || game_handoff) {
            // Forza telemetry haptics take precedence over legacy FFB.
            self.ffb_active = false;
            self.ffb_sent = None;
            let Some(mut fx) =
                game_feedback::effects_for(&input.game, self.kind, self.transport, app_owned)
            else {
                return out;
            };
            if app_owned {
                let scene = scene_for(input);
                fx.lightbar_color = Some(scene.color);
                fx.player_leds = Some(scene.player);
                if matches!(self.applied, Some(Applied::PowerSave)) {
                    fx.lightbar_setup = Some(0x01);
                }
            } else if self.game_demand.is_none() {
                // First frame after Handoff: restore neutral game lighting
                // once, then only motors/triggers are written.
                fx.lightbar_setup = Some(0x01);
                fx.lightbar_color = Some(LED_BLUE);
                fx.player_leds = Some(PLAYER_LEDS[0] | 0x20);
            }
            // Transient lightbar setup is sent once and excluded from the
            // change comparison, otherwise the next frame would resend just to
            // drop the setup bit.
            let mut stable_fx = fx;
            stable_fx.lightbar_setup = None;
            if !app_owned {
                // In Handoff the neutral lighting reset is a one-shot; later
                // frames carry only motors/triggers and leave LEDs untouched.
                stable_fx.lightbar_color = None;
                stable_fx.player_leds = None;
            }
            if self.game_demand != Some(input.game) || self.game_fx != Some(stable_fx) {
                out.push(encode_for_mode(
                    self.kind,
                    self.transport,
                    &fx,
                    self.rumble_mode,
                ));
                self.game_demand = Some(input.game);
                self.game_fx = Some(stable_fx);
                self.applied = None;
                self.rumble_until = None;
            }
            return out;
        }
        // Legacy-game force feedback (virtual gamepad PID): app-owned modes
        // (Normal/Mismatch) keep the scene lightbar/triggers and add the
        // requested motor strengths; Handoff drives only the motors after a
        // one-shot neutral lighting reset. Repeated identical strengths are
        // deduplicated so idle polling costs nothing.
        if ffb_allowed {
            let setup_on = matches!(self.applied, Some(Applied::PowerSave));
            let fx = if app_owned {
                match pol {
                    FeedbackPolicy::Rich { triggers } => {
                        rich_effects(scene_for(input), triggers, Some(ffb), setup_on)
                    }
                    _ => Effects {
                        rumble_left: ffb.0,
                        rumble_right: ffb.1,
                        ..Effects::default()
                    },
                }
            } else {
                let mut e = Effects {
                    rumble_left: ffb.0,
                    rumble_right: ffb.1,
                    ..Effects::default()
                };
                if !self.ffb_active {
                    // First frame after Handoff: neutral lighting once.
                    e.lightbar_setup = Some(0x01);
                    e.lightbar_color = Some(LED_BLUE);
                    e.player_leds = Some(PLAYER_LEDS[0] | 0x20);
                }
                e
            };
            let mut stable = fx;
            stable.lightbar_setup = None;
            if !app_owned {
                stable.lightbar_color = None;
                stable.player_leds = None;
            }
            if !self.ffb_active || self.ffb_sent != Some(stable) {
                out.push(encode_for_mode(
                    self.kind,
                    self.transport,
                    &fx,
                    self.rumble_mode,
                ));
                self.ffb_sent = Some(stable);
                self.ffb_active = true;
                self.applied = None;
                self.game_demand = None;
                self.game_fx = None;
                self.rumble_until = None;
            }
            return out;
        }
        // FFB just ended while the app owns the pad: rebuild the normal scene
        // (rumble off) below. In Handoff the early branch above restored the
        // neutral user effects and returned.
        if self.ffb_active {
            self.ffb_active = false;
            self.ffb_sent = None;
            self.applied = None;
        }
        // No game demand: normal scene/event policy resumes. If game haptics
        // owned the output before, the next packet below rebuilds the scene.
        self.game_demand = None;
        self.game_fx = None;
        match pol {
            FeedbackPolicy::Off => {}
            FeedbackPolicy::PowerSave => {
                let ready = self
                    .first_full_at
                    .map(|t| now.saturating_duration_since(t) >= BT_CONNECTION_READY_DELAY)
                    .unwrap_or(false);
                if !ready {
                    return out;
                }
                if !matches!(self.applied, Some(Applied::PowerSave)) {
                    // One single report per connection/scene transition.
                    out.push(encode_for_mode(
                        self.kind,
                        self.transport,
                        &power_save_effects(),
                        self.rumble_mode,
                    ));
                    self.applied = Some(Applied::PowerSave);
                    self.rumble_until = None;
                }
            }
            FeedbackPolicy::Rich { triggers } => {
                let scene = scene_for(input);
                let want = Applied::Rich { scene, triggers };
                let prev = self.applied;
                // Finish a short event rumble pulse first.
                if let Some(until) = self.rumble_until {
                    if now >= until {
                        if prev == Some(want) {
                            out.push(encode_for_mode(
                                self.kind,
                                self.transport,
                                &rich_effects(scene, triggers, None, false),
                                self.rumble_mode,
                            ));
                        }
                        self.rumble_until = None;
                    }
                }
                if prev != Some(want) {
                    let setup_on = matches!(prev, Some(Applied::PowerSave));
                    // Rumble on state changes (profile/mode/anti-cheat/battery),
                    // but not on the very first scene after connect and at most
                    // once per RUMBLE_COOLDOWN (prevents motor twitching when
                    // foreground/profile flips happen in a burst).
                    let cooldown_ok = self
                        .last_pulse
                        .map(|t| now.saturating_duration_since(t) >= RUMBLE_COOLDOWN)
                        .unwrap_or(true);
                    let pulse = if matches!(prev, Some(Applied::Rich { .. })) && cooldown_ok {
                        Some((96u8, 48u8))
                    } else {
                        None
                    };
                    out.push(encode_for_mode(
                        self.kind,
                        self.transport,
                        &rich_effects(scene, triggers, pulse, setup_on),
                        self.rumble_mode,
                    ));
                    self.applied = Some(want);
                    if pulse.is_some() {
                        self.rumble_until = Some(now + RUMBLE_PULSE);
                        self.last_pulse = Some(now);
                    }
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_input() -> FeedbackInput {
        FeedbackInput {
            mode: Mode::Normal,
            app_enabled: true,
            feedback_mode: GamepadFeedbackMode::Auto,
            anti_cheat_active: false,
            battery_percent: Some(80),
            battery_discharging: true,
            profile_index: 0,
            has_full_report: true,
            energy_level: EnergyLevel::Active,
            game: HapticDemand::default(),
            ffb_rumble: (0, 0),
        }
    }

    #[test]
    fn usb_packet_layout_matches_sdl_and_dualsensectl_offsets() {
        let fx = Effects {
            rumble_left: 96,
            rumble_right: 48,
            trigger_left: Some(TRIGGER_OFF),
            trigger_right: Some(TRIGGER_SOFT_FEEDBACK),
            lightbar_color: Some((10, 20, 30)),
            lightbar_setup: None,
            player_leds: Some(0x04 | 0x20),
        };
        let raw = encode(Transport::Usb, &fx);
        assert_eq!(raw.len(), 48);
        assert_eq!(raw[0], 0x02);
        // common struct starts at raw[1]
        assert_eq!(raw[1] & 0x01, 0x01, "legacy compatible vibration enable");
        assert_eq!(raw[1] & 0x02, 0x02, "haptics select (audio haptics off)");
        assert_eq!(raw[1] & (1 << 2), 1 << 2, "right trigger motor enable");
        assert_eq!(raw[1] & (1 << 3), 1 << 3, "left trigger motor enable");
        assert_eq!(raw[2] & 0x10, 0x10, "player LED control enable");
        assert_eq!(raw[2] & 0x04, 0x04, "lightbar colour control enable");
        assert_eq!(raw[3], 48, "rumble right");
        assert_eq!(raw[4], 96, "rumble left");
        assert_eq!(&raw[11..22], &TRIGGER_SOFT_FEEDBACK);
        assert_eq!(&raw[22..33], &TRIGGER_OFF);
        assert_eq!(raw[44], 0x24, "player LED pattern instant");
        assert_eq!(&raw[45..48], &[10, 20, 30]);
    }

    #[test]
    fn bluetooth_packet_has_header_and_crc() {
        let fx = Effects {
            lightbar_setup: Some(0x02),
            player_leds: Some(0),
            ..Effects::default()
        };
        let raw = encode(Transport::Bluetooth, &fx);
        assert_eq!(raw.len(), 78);
        assert_eq!(raw[0], 0x31);
        assert_eq!(raw[1], 0x00);
        assert_eq!(raw[2], 0x10);
        // common at raw[3]: flag1 player enable, flag2 lightbar setup, LEDs.
        assert_eq!(raw[4] & 0x10, 0x10);
        assert_eq!(raw[41] & 0x02, 0x02, "valid_flag2 lightbar setup");
        assert_eq!(raw[44], 0x02, "lightbar setup = LIGHT_OUT");
        assert_eq!(raw[46], 0, "player LEDs off");
        // CRC is present and stable.
        let crc = u32::from_le_bytes([raw[74], raw[75], raw[76], raw[77]]);
        assert_ne!(crc, 0);
        let mut again = raw.clone();
        sign_bt_output(&mut again);
        assert_eq!(raw, again);
    }

    #[test]
    fn ds4_output_packets_use_ps4_report_ids_offsets_and_crc() {
        let fx = Effects {
            rumble_left: 96,
            rumble_right: 48,
            trigger_left: Some(TRIGGER_OFF),
            trigger_right: Some(TRIGGER_SOFT_FEEDBACK),
            lightbar_color: Some((10, 20, 30)),
            lightbar_setup: None,
            player_leds: Some(0x24),
        };
        // USB: 32 bytes, ID 0x05, mask rumble|LED, struct at offset 4.
        let raw = encode_for(ControllerKind::DualShock4, Transport::Usb, &fx);
        assert_eq!(raw.len(), 32);
        assert_eq!(raw[0], 0x05);
        assert_eq!(raw[1], 0x03);
        assert_eq!(raw[4], 48, "rumbleRight first");
        assert_eq!(raw[5], 96, "rumbleLeft second");
        assert_eq!(&raw[6..9], &[10, 20, 30]);

        // Bluetooth: 78 bytes, ID 0x11, magic 0xC4, mask at 3, struct at 6, CRC.
        let raw = encode_for(ControllerKind::DualShock4, Transport::Bluetooth, &fx);
        assert_eq!(raw.len(), 78);
        assert_eq!(raw[0], 0x11);
        assert_eq!(raw[1], 0xC4);
        assert_eq!(raw[3], 0x03);
        assert_eq!(raw[6], 48);
        assert_eq!(raw[7], 96);
        assert_eq!(&raw[8..11], &[10, 20, 30]);
        let crc = u32::from_le_bytes([raw[74], raw[75], raw[76], raw[77]]);
        assert_ne!(crc, 0);
        let mut again = raw.clone();
        sign_bt_output(&mut again);
        assert_eq!(raw, again);

        // LIGHT_OUT (battery saving) turns the RGB off explicitly, mask still
        // includes rumble so an in-flight pulse is stopped.
        let off = encode_for(ControllerKind::DualShock4, Transport::Usb, &power_save_effects());
        assert_eq!(off[0], 0x05);
        assert_eq!(off[1], 0x03);
        assert_eq!(&off[4..9], &[0, 0, 0, 0, 0]);
        // A DS5 effects packet still uses DS5 report IDs.
        let ds5 = encode_for(ControllerKind::DualSense, Transport::Usb, &fx);
        assert_eq!(ds5[0], 0x02);
        assert_eq!(ds5.len(), 48);
    }

    #[test]
    fn policy_auto_saves_bluetooth_and_enables_usb_rich() {
        assert_eq!(
            policy(GamepadFeedbackMode::Auto, Transport::Usb),
            FeedbackPolicy::Rich { triggers: true }
        );
        assert_eq!(
            policy(GamepadFeedbackMode::Auto, Transport::Bluetooth),
            FeedbackPolicy::PowerSave
        );
        assert_eq!(policy(GamepadFeedbackMode::Off, Transport::Usb), FeedbackPolicy::Off);
        assert_eq!(
            policy(GamepadFeedbackMode::Full, Transport::Bluetooth),
            FeedbackPolicy::Rich { triggers: false }
        );
    }

    #[test]
    fn scene_colors_reflect_mode_battery_and_anticheat() {
        let mut i = base_input();
        assert_eq!(scene_for(&i).color, LED_BLUE);
        i.mode = Mode::Mismatch;
        assert_eq!(scene_for(&i).color, LED_PURPLE);
        i.mode = Mode::Normal;
        i.battery_percent = Some(15);
        assert_eq!(scene_for(&i).color, LED_RED);
        i.battery_percent = Some(15);
        i.battery_discharging = false;
        i.anti_cheat_active = true;
        assert_eq!(scene_for(&i).color, LED_AMBER);
        i.profile_index = 9;
        assert_eq!(scene_for(&i).player, PLAYER_LEDS[2] | 0x20);
    }

    #[test]
    fn bluetooth_auto_waits_then_switches_leds_off_once_and_restores() {
        let mut rt = Runtime::new(ControllerKind::DualSense, Transport::Bluetooth, RumbleMode::Legacy);
        let input = base_input();
        let t0 = Instant::now();
        assert!(rt.poll(t0, &input).is_empty(), "waits for BT LED animation");
        // Still waiting at +2.5 s.
        assert!(rt
            .poll(t0 + Duration::from_millis(2500), &input)
            .is_empty());
        let pkts = rt.poll(t0 + BT_CONNECTION_READY_DELAY + Duration::from_millis(50), &input);
        assert_eq!(pkts.len(), 1);
        assert_eq!(pkts[0].len(), 78);
        assert_eq!(pkts[0][0], 0x31);
        assert_eq!(pkts[0][44], 0x02, "LIGHT_OUT");
        // Nothing periodic afterwards, even across a mode change.
        let t1 = t0 + Duration::from_secs(4);
        assert!(rt.poll(t1, &input).is_empty());
        let mut other = input;
        other.mode = Mode::Mismatch;
        assert!(rt.poll(t1 + Duration::from_millis(100), &other).is_empty());
        // Leaving app control restores default lighting once.
        let mut handoff = input;
        handoff.mode = Mode::Handoff;
        let restore = rt.poll(t1 + Duration::from_millis(200), &handoff);
        assert_eq!(restore.len(), 1);
        assert_eq!(restore[0][0], 0x31);
        assert_eq!(restore[0][44], 0x01, "LIGHT_ON on restore");
        assert_eq!(restore[0][46], PLAYER_LEDS[0] | 0x20);
        assert!(rt.poll(t1 + Duration::from_millis(300), &handoff).is_empty());
    }

    #[test]
    fn usb_rich_sends_scene_once_then_pulses_rumble_on_change() {
        let mut rt = Runtime::new(ControllerKind::DualSense, Transport::Usb, RumbleMode::Legacy);
        let input = base_input();
        let t0 = Instant::now();
        let first = rt.poll(t0, &input);
        assert_eq!(first.len(), 1);
        let p = &first[0];
        assert_eq!(p.len(), 48);
        assert_eq!(p[0], 0x02);
        assert_eq!(&p[45..48], &[LED_BLUE.0, LED_BLUE.1, LED_BLUE.2]);
        assert_eq!(p[1] & (1 << 2), 1 << 2, "trigger feedback enabled");
        assert_eq!(p[3], 0, "no rumble on first scene");
        // Stable state: no further writes at all.
        assert!(rt.poll(t0 + Duration::from_millis(100), &input).is_empty());
        // Mode change: scene + short rumble pulse, then rumble-off.
        let mut mismatch = input;
        mismatch.mode = Mode::Mismatch;
        let t1 = t0 + Duration::from_millis(200);
        let changed = rt.poll(t1, &mismatch);
        assert_eq!(changed.len(), 1);
        assert!(changed[0][3] > 0 && changed[0][4] > 0, "rumble pulse");
        assert_eq!(changed[0][1] & 0x03, 0x03, "legacy rumble + haptics select");
        assert_eq!(changed[0][39] & 0x04, 0, "no improved-rumble bit in legacy mode");
        assert_eq!(&changed[0][45..48], &[LED_PURPLE.0, LED_PURPLE.1, LED_PURPLE.2]);
        assert!(rt.poll(t1 + Duration::from_millis(50), &mismatch).is_empty());
        let off = rt.poll(t1 + RUMBLE_PULSE + Duration::from_millis(10), &mismatch);
        assert_eq!(off.len(), 1);
        assert_eq!(off[0][3], 0);
        assert_eq!(off[0][4], 0);
        // Leaving app control disables trigger effects and restores lighting.
        let mut handoff = input;
        handoff.mode = Mode::Handoff;
        let t2 = t1 + Duration::from_secs(1);
        let restore = rt.poll(t2, &handoff);
        assert_eq!(restore.len(), 1);
        assert_eq!(&restore[0][11..22], &TRIGGER_OFF);
        assert_eq!(&restore[0][22..33], &TRIGGER_OFF);
    }

    #[test]
    fn rapid_scene_changes_are_rate_limited_for_rumble_but_update_lightbar() {
        let mut rt = Runtime::new(ControllerKind::DualSense, Transport::Usb, RumbleMode::Legacy);
        let input = base_input();
        let t0 = Instant::now();
        let _ = rt.poll(t0, &input);
        // First scene change: pulse allowed (no previous pulse).
        let mut mismatch = input;
        mismatch.mode = Mode::Mismatch;
        let t1 = t0 + Duration::from_millis(200);
        let first = rt.poll(t1, &mismatch);
        assert_eq!(first.len(), 1);
        assert!(first[0][3] > 0 && first[0][4] > 0, "first change pulses");
        let _ = rt.poll(t1 + RUMBLE_PULSE + Duration::from_millis(10), &mismatch);
        // Second change inside the cooldown: lightbar updates, motors stay off.
        let mut handoff = input;
        handoff.mode = Mode::Handoff;
        let t2 = t1 + Duration::from_millis(400);
        let second = rt.poll(t2, &handoff);
        assert_eq!(second.len(), 1, "scene restore is still sent");
        assert_eq!(second[0][3], 0, "no rumble inside cooldown");
        assert_eq!(second[0][4], 0, "no rumble inside cooldown");
        // Back to app control inside the cooldown (first Rich scene after the
        // restore): lightbar is set, again without a pulse.
        let mut player1 = mismatch;
        player1.profile_index = 1;
        let t3 = t2 + Duration::from_millis(300);
        let third = rt.poll(t3, &player1);
        assert_eq!(third.len(), 1);
        assert_eq!(third[0][3], 0);
        // After the cooldown a new Rich scene change may pulse again.
        let mut player2 = player1;
        player2.profile_index = 2;
        let t4 = t1 + RUMBLE_COOLDOWN + Duration::from_millis(100);
        let fourth = rt.poll(t4, &player2);
        assert_eq!(fourth.len(), 1);
        assert!(fourth[0][3] > 0 && fourth[0][4] > 0, "pulse after cooldown");
    }

    #[test]
    fn enhanced_runtime_rumble_cue_uses_improved_emulation_bits() {
        let mut rt = Runtime::new(ControllerKind::DualSense, Transport::Usb, RumbleMode::Enhanced);
        let input = base_input();
        let t0 = Instant::now();
        let _ = rt.poll(t0, &input);
        let mut mismatch = input;
        mismatch.mode = Mode::Mismatch;
        let t1 = t0 + Duration::from_millis(200);
        let changed = rt.poll(t1, &mismatch);
        assert_eq!(changed.len(), 1);
        let p = &changed[0];
        assert!(p[3] > 0 && p[4] > 0, "rumble pulse");
        assert_eq!(p[1] & 0x02, 0x02, "haptics select");
        assert_eq!(p[1] & 0x01, 0, "enhanced emulation does not use the legacy bit");
        assert_eq!(p[39] & 0x04, 0x04, "improved rumble emulation valid bit");
        // When the pulse ends both rumble enable bits are cleared.
        let off = rt.poll(t1 + RUMBLE_PULSE + Duration::from_millis(10), &mismatch);
        assert_eq!(off.len(), 1);
        assert_eq!(off[0][1] & 0x02, 0, "haptics select cleared");
        assert_eq!(off[0][39] & 0x04, 0, "improved rumble bit cleared");
        assert_eq!(off[0][3], 0);
        assert_eq!(off[0][4], 0);
    }

    #[test]
    fn full_bluetooth_uses_event_effects_without_trigger_resistance() {
        let mut rt = Runtime::new(ControllerKind::DualSense, Transport::Bluetooth, RumbleMode::Legacy);
        let mut input = base_input();
        input.feedback_mode = GamepadFeedbackMode::Full;
        let t0 = Instant::now();
        let pkts = rt.poll(t0, &input);
        assert_eq!(pkts.len(), 1);
        let p = &pkts[0];
        assert_eq!(p[0], 0x31);
        // common at 3: triggers are not valid, colour + player LEDs are.
        assert_eq!(p[3] & ((1 << 2) | (1 << 3)), 0, "no trigger flags on BT");
        assert_eq!(p[4] & 0x10, 0x10);
        assert_eq!(p[4] & 0x04, 0x04);
        assert_eq!(&p[47..50], &[LED_BLUE.0, LED_BLUE.1, LED_BLUE.2]);
    }

    #[test]
    fn off_and_disabled_input_do_not_write() {
        let mut rt = Runtime::new(ControllerKind::DualSense, Transport::Usb, RumbleMode::Legacy);
        let mut input = base_input();
        input.feedback_mode = GamepadFeedbackMode::Off;
        let t0 = Instant::now();
        assert!(rt.poll(t0, &input).is_empty());
        input.feedback_mode = GamepadFeedbackMode::Auto;
        input.app_enabled = false;
        assert!(rt
            .poll(t0 + Duration::from_millis(100), &input)
            .is_empty());
        // BT simple reports cannot drive effects.
        let mut rt = Runtime::new(ControllerKind::DualSense, Transport::Usb, RumbleMode::Legacy);
        input = base_input();
        input.has_full_report = false;
        assert!(rt.poll(t0, &input).is_empty());
    }

    #[test]
    fn energy_eco_turns_outputs_off_and_sleep_stops_writes() {
        let mut rt = Runtime::new(ControllerKind::DualSense, Transport::Usb, RumbleMode::Legacy);
        let mut input = base_input();
        let t0 = Instant::now();
        let first = rt.poll(t0, &input);
        assert_eq!(first.len(), 1);
        assert_eq!(&first[0][45..48], &[LED_BLUE.0, LED_BLUE.1, LED_BLUE.2]);

        // Eco after 60 s idle: one LIGHT_OUT report, motors and triggers off.
        input.energy_level = EnergyLevel::Eco;
        let eco = rt.poll(t0 + Duration::from_millis(500), &input);
        assert_eq!(eco.len(), 1, "power-save transition");
        let p = &eco[0];
        assert_eq!(p[0], 0x02);
        assert_eq!(p[1] & 0x01, 0, "rumble disabled");
        assert_eq!(p[1] & ((1 << 2) | (1 << 3)), 0, "trigger motors disabled");
        assert_eq!(p[2] & 0x10, 0x10, "player LED control");
        assert_eq!(p[44], 0, "player LEDs off");
        assert_eq!(p[42], 0x02, "LIGHT_OUT");
        // Eco poll is throttled: no writes within 500 ms and none when stable.
        assert!(rt.poll(t0 + Duration::from_millis(600), &input).is_empty());
        assert!(rt.poll(t0 + Duration::from_millis(1000), &input).is_empty());
        // Deep has an even slower cadence and stays power-save.
        input.energy_level = EnergyLevel::Deep;
        assert!(rt.poll(t0 + Duration::from_secs(2), &input).is_empty());
        assert!(rt.poll(t0 + Duration::from_secs(6), &input).is_empty());
        // Sleep emits nothing at all; wake restores the rich scene.
        input.energy_level = EnergyLevel::Sleep;
        assert!(rt.poll(t0 + Duration::from_secs(12), &input).is_empty());
        input.energy_level = EnergyLevel::Active;
        let wake = rt.poll(t0 + Duration::from_secs(12) + Duration::from_secs(6), &input);
        assert_eq!(wake.len(), 1, "scene restored after wake");
        assert_eq!(&wake[0][45..48], &[LED_BLUE.0, LED_BLUE.1, LED_BLUE.2]);
        assert_ne!(wake[0][1] & ((1 << 2) | (1 << 3)), 0, "triggers restored");
    }

    #[test]
    fn game_haptics_work_in_handoff_and_restore_when_telemetry_stops() {
        let mut rt = Runtime::new(ControllerKind::DualSense, Transport::Usb, RumbleMode::Legacy);
        let mut input = base_input();
        input.mode = Mode::Handoff;
        input.game = HapticDemand {
            active: true,
            rumble_left: 120,
            rumble_right: 60,
            trigger_left: Some(crate::game_feedback::trigger_continuous(&[(7, 4)])),
            trigger_right: Some(crate::game_feedback::trigger_continuous(&[(7, 3)])),
        };
        let t0 = Instant::now();
        let first = rt.poll(t0, &input);
        assert_eq!(first.len(), 1);
        let p = &first[0];
        assert_eq!(p[0], 0x02);
        assert_eq!(p[1] & 0x01, 0x01, "rumble enabled");
        assert_eq!(p[3], 60, "right motor");
        assert_eq!(p[4], 120, "left motor");
        assert_eq!(p[1] & (1 << 2), 1 << 2, "right trigger enabled");
        assert_eq!(p[1] & (1 << 3), 1 << 3, "left trigger enabled");
        assert_eq!(&p[45..48], &[LED_BLUE.0, LED_BLUE.1, LED_BLUE.2]);
        // Identical demand is not resent.
        assert!(rt.poll(t0 + Duration::from_millis(100), &input).is_empty());
        // Changed haptics are sent immediately (next 40 ms poll).
        input.game.rumble_left = 180;
        let changed = rt.poll(t0 + Duration::from_millis(150), &input);
        assert_eq!(changed.len(), 1);
        assert_eq!(changed[0][4], 180);
        // Telemetry stops: one restore packet with triggers off and default LEDs.
        input.game = HapticDemand::default();
        let restore = rt.poll(t0 + Duration::from_millis(200), &input);
        assert_eq!(restore.len(), 1);
        assert_eq!(&restore[0][11..22], &TRIGGER_OFF);
        assert_eq!(&restore[0][22..33], &TRIGGER_OFF);
        assert_eq!(restore[0][44], PLAYER_LEDS[0] | 0x20);
        assert!(rt.poll(t0 + Duration::from_millis(300), &input).is_empty());
        // In Normal mode the app keeps its scene lights together with haptics.
        input.mode = Mode::Normal;
        input.game.active = true;
        let normal = rt.poll(t0 + Duration::from_millis(400), &input);
        assert_eq!(normal.len(), 1);
        assert_eq!(&normal[0][45..48], &[LED_BLUE.0, LED_BLUE.1, LED_BLUE.2]);
    }

    #[test]
    fn firmware_selects_enhanced_or_legacy_rumble() {
        assert_eq!(
            RumbleMode::from_firmware(ControllerKind::DualSense, 0x0223),
            RumbleMode::Legacy
        );
        assert_eq!(
            RumbleMode::from_firmware(ControllerKind::DualSense, 0x0224),
            RumbleMode::Enhanced
        );
        assert_eq!(
            RumbleMode::from_firmware(ControllerKind::DualSense, 0x0630),
            RumbleMode::Enhanced
        );
        // Unknown/0 (feature report unavailable) counts as updated firmware, as in SDL.
        assert_eq!(
            RumbleMode::from_firmware(ControllerKind::DualSense, 0),
            RumbleMode::Enhanced
        );
        assert_eq!(
            RumbleMode::from_firmware(ControllerKind::DualSenseEdge, 0x0100),
            RumbleMode::Enhanced
        );
    }

    #[test]
    fn enhanced_rumble_uses_haptics_select_and_flag2_improved_emulation() {
        let fx = Effects {
            rumble_left: 120,
            rumble_right: 60,
            ..Effects::default()
        };
        let usb = encode_with_mode(Transport::Usb, &fx, RumbleMode::Enhanced);
        assert_eq!(usb.len(), 48);
        assert_eq!(usb[1] & 0x02, 0x02, "haptics select / audio haptics off");
        assert_eq!(usb[1] & 0x01, 0, "enhanced emulation must not set the legacy bit");
        assert_eq!(usb[39] & 0x04, 0x04, "valid_flag2 improved rumble emulation");
        assert_eq!(usb[3], 60);
        assert_eq!(usb[4], 120);
        // Legacy uses bits 0+1 on flag0 and no flag2 enable.
        let legacy = encode_with_mode(Transport::Usb, &fx, RumbleMode::Legacy);
        assert_eq!(legacy[1] & 0x03, 0x03);
        assert_eq!(legacy[39] & 0x04, 0);
        // Bluetooth enhanced: same fields at offset 3 + valid CRC.
        let bt = encode_with_mode(Transport::Bluetooth, &fx, RumbleMode::Enhanced);
        assert_eq!(bt.len(), 78);
        assert_eq!(bt[0], BT_REPORT_ID);
        assert_eq!(bt[3] & 0x02, 0x02);
        assert_eq!(bt[41] & 0x04, 0x04);
        assert_eq!(bt[5], 60);
        assert_eq!(bt[6], 120);
        let mut again = bt.clone();
        sign_bt_output(&mut again);
        assert_eq!(bt, again);
    }

    #[test]
    fn rumble_only_packets_always_set_valid_bit_including_zero() {
        // DualSense USB, enhanced mode (firmware >= 0x0224): report 0x02,
        // flag0 bit 1 (haptics select) + flag2 bit 2 (improved rumble), motors [3]/[4].
        let on = encode_rumble_for(
            ControllerKind::DualSense,
            Transport::Usb,
            170,
            170,
            RumbleMode::Enhanced,
        );
        assert_eq!(on.len(), 48);
        assert_eq!(on[0], USB_REPORT_ID);
        assert_eq!(on[1] & 0x02, 0x02, "haptics select");
        assert_eq!(on[1] & 0x01, 0, "enhanced emulation uses flag2, not the legacy bit");
        assert_eq!(on[39] & 0x04, 0x04, "improved rumble emulation valid bit");
        assert_eq!(on[3], 170);
        assert_eq!(on[4], 170);
        let off = encode_rumble_for(
            ControllerKind::DualSense,
            Transport::Usb,
            0,
            0,
            RumbleMode::Enhanced,
        );
        assert_eq!(off[1] & 0x02, 0x02, "explicit zero keeps the haptics-select bit");
        assert_eq!(off[39] & 0x04, 0x04, "explicit zero keeps improved-rumble valid bit");
        assert_eq!(off[3], 0);
        assert_eq!(off[4], 0);

        // Legacy DualSense (firmware < 0x0224): flag0 bits 0+1, no flag2 enable.
        let leg = encode_rumble_for(
            ControllerKind::DualSense,
            Transport::Usb,
            170,
            170,
            RumbleMode::Legacy,
        );
        assert_eq!(leg[1] & 0x03, 0x03, "compatible vibration + haptics select");
        assert_eq!(leg[39] & 0x04, 0);
        assert_eq!(leg[3], 170);
        let leg_off = encode_rumble_for(
            ControllerKind::DualSense,
            Transport::Usb,
            0,
            0,
            RumbleMode::Legacy,
        );
        assert_eq!(leg_off[1] & 0x03, 0x03, "explicit zero keeps legacy valid bits");

        // DualSense Bluetooth enhanced: report 0x31, payload offset 3, valid CRC.
        let bt = encode_rumble_for(
            ControllerKind::DualSense,
            Transport::Bluetooth,
            170,
            0,
            RumbleMode::Enhanced,
        );
        assert_eq!(bt.len(), 78);
        assert_eq!(bt[0], BT_REPORT_ID);
        assert_eq!(bt[3] & 0x02, 0x02);
        assert_eq!(bt[41] & 0x04, 0x04);
        assert_eq!(bt[5], 0);
        assert_eq!(bt[6], 170);
        let crc = u32::from_le_bytes([bt[74], bt[75], bt[76], bt[77]]);
        assert_ne!(crc, 0);
        let mut again = bt.clone();
        crate::dualsense::sign_bt_output(&mut again);
        assert_eq!(bt, again, "BT rumble packet CRC must match sign_bt_output");

        // DualShock 4 USB: report 0x05, mask 0x01, right at [4], left at [5].
        let ds4 = encode_rumble_for(
            ControllerKind::DualShock4,
            Transport::Usb,
            170,
            0,
            RumbleMode::Enhanced,
        );
        assert_eq!(ds4.len(), 32);
        assert_eq!(ds4[0], 0x05);
        assert_eq!(ds4[1], 0x01);
        assert_eq!(ds4[4], 0);
        assert_eq!(ds4[5], 170);
    }

    #[test]
    fn external_ffb_rumble_drives_motors_in_normal_and_handoff_and_stops() {
        let mut rt = Runtime::new(ControllerKind::DualSense, Transport::Usb, RumbleMode::Legacy);
        let t0 = Instant::now();
        let mut input = base_input();
        input.ffb_rumble = (120, 40);
        // Even a low energy level is woken by active game FFB.
        input.energy_level = EnergyLevel::Deep;
        let first = rt.poll(t0, &input);
        assert_eq!(first.len(), 1, "first FFB frame must be written");
        // DualSense USB output: raw[0]=report id, common struct starts at [1];
        // rumble right at raw[3], rumble left at raw[4].
        assert_eq!((first[0][4], first[0][3]), (120, 40));
        // Identical sample is deduplicated (no extra USB traffic).
        assert!(rt.poll(t0 + Duration::from_millis(50), &input).is_empty());
        // Changed strengths are sent immediately.
        input.ffb_rumble = (200, 10);
        let changed = rt.poll(t0 + Duration::from_millis(100), &input);
        assert_eq!(changed.len(), 1);
        assert_eq!((changed[0][4], changed[0][3]), (200, 10));
        // FFB stops in app-owned mode: the normal scene packet restores
        // lighting/triggers with zero rumble.
        input.ffb_rumble = (0, 0);
        input.energy_level = EnergyLevel::Active;
        let stopped = rt.poll(t0 + Duration::from_millis(150), &input);
        assert_eq!(stopped.len(), 1, "scene must be rebuilt when FFB stops");
        assert_eq!((stopped[0][4], stopped[0][3]), (0, 0));
        assert!(rt
            .poll(t0 + Duration::from_millis(200), &input)
            .is_empty());

        // Handoff (old fullscreen game owns input): motors work, LEDs get a
        // one-shot neutral reset, and stopping restores the user effects.
        let mut rt2 = Runtime::new(ControllerKind::DualSense, Transport::Usb, RumbleMode::Legacy);
        let mut handoff = base_input();
        handoff.mode = Mode::Handoff;
        handoff.ffb_rumble = (90, 30);
        let h1 = rt2.poll(t0, &handoff);
        assert_eq!(h1.len(), 1);
        assert_eq!((h1[0][4], h1[0][3]), (90, 30));
        assert!(rt2.poll(t0 + Duration::from_millis(50), &handoff).is_empty());
        handoff.ffb_rumble = (0, 0);
        let h_stop = rt2.poll(t0 + Duration::from_millis(100), &handoff);
        assert_eq!(h_stop.len(), 1, "handoff stop must restore neutral effects");
        assert_eq!((h_stop[0][4], h_stop[0][3]), (0, 0));

        // Paused mode never vibrates.
        let mut rt3 = Runtime::new(ControllerKind::DualSense, Transport::Usb, RumbleMode::Legacy);
        let mut paused = base_input();
        paused.mode = Mode::Paused;
        paused.ffb_rumble = (150, 150);
        assert!(rt3.poll(t0, &paused).is_empty());
    }
}
