//! Deterministic controller -> input engine v2.
//!
//! * Profile bindings: every button/chord/trigger maps to an `Action`.
//! * Cursor stick = cursor (`app.mouse_stick`: left by default, right optional),
//!   the other stick = per-profile scroll, touchpad = accelerated cursor.
//! * Face buttons: × accept (LMB), ○ cancel (Esc), △ context menu (RMB),
//!   □ function key (chords; in browser profiles □ + left stick = browser
//!   gestures modelled on Yandex Browser).
//! * Always-on system layer: L3+R3 = Alt+Enter; Arrow + touchpad swipe matrix
//!   (↓+↑↓ minimize all, ↑+↑↓ restore all, plus recommended media/desktop actions).
//! * In Handoff only the system layer is active; profile input is off.
//! * In Mismatch (cursor window != foreground) only cursor movement, mouse
//!   buttons and the system layer stay live; keyboard/macro/launch/scroll
//!   actions remain blocked until the window is activated (the cursor itself
//!   must never freeze on another window).
//! * Secret code: D-pad ↑↑↓↓←→←→ then × (Cross) on the focused web UI.

use crate::dualsense::{ControllerState, TouchPoint};
use crate::inject2::mod_vk;
use crate::log;
use crate::model::{
    Action, AppSettings, BaseSettings, ConfigV2, CursorModeV2, DoomSettings, GyroActivation,
    HWheelMode, MacroStep, MouseButtonName, MouseMode, MouseStick, Profile, ProfileKind, ScrollMode,
};
use crate::state::Mode;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;

pub const L2R3_HOLD_MS: u64 = 150;

// ---- Timings ----
const STALL_RESET_S: f64 = 0.040;
const DT_MAX_S: f64 = 0.008;
const TOUCH_GAP_S: f64 = 0.040;
const TOUCH_JUMP_UNITS: f64 = 300.0;
const SCROLL_TAU_MS: f64 = 25.0;
const SCROLL_IDLE_RESET_S: f64 = 0.10;
const WHEEL_EMIT_INTERVAL_MS: u64 = 8;
const FULL_WHEEL_CHUNK: f64 = 120.0;
const SMOOTH_WHEEL_CHUNK: f64 = 40.0;
const WHEEL_ACC_CAP: f64 = 240.0;
const TAP_HOLD_MS: u64 = 22;
const COMBO_MOD_DELAY_MS: u64 = 8;
const COMBO_HOLD_MS: u64 = 28;
const COMBO_RELEASE_GAP_MS: u64 = 8;
const REPEAT_DELAY_MS: u64 = 400;
const REPEAT_INTERVAL_MS: u64 = 50;
const SYS_L3R3_HOLD_MS: u64 = L2R3_HOLD_MS;

// Swipe thresholds (touchpad units 1920x1080)
const SWIPE_MIN_MS: u64 = 80;
const SWIPE_MAX_MS: u64 = 600;
const SWIPE_MIN_DIST: f64 = 400.0;
const SWIPE_DOMINANCE: f64 = 1.6;
const ZIGZAG_SEGMENT: f64 = 320.0;
const ZIGZAG_MAX_MS: u64 = 800;
const ZIGZAG_FIRST_MAX_MS: u64 = 450;

// Gyro aiming. DualSense raw gyro is ±2000 °/s over i16 (nominal 16.384 LSB
// per °/s); the sensor timestamp ticks at 3 MHz (3 ticks per µs, 4 ms report =
// 12000 ticks). Per-unit calibration (feature report 0x05) is not read, so a
// slow auto-bias removes zero-rate drift and the UI exposes sensitivity.
#[cfg(test)]
const GYRO_DPS_PER_LSB: f64 = 2000.0 / 32767.0;
const GYRO_TICKS_PER_SEC: f64 = 3_000_000.0;
const GYRO_MAX_REPORT_DT_S: f64 = 0.05;
const GYRO_STALE_S: f64 = 0.05;
const GYRO_BIAS_TAU_MS: f64 = 1000.0;
const GYRO_BIAS_STILL_DPS: f64 = 1.5;
const GYRO_BIAS_MAX_DPS: f64 = 5.0;
const GYRO_MIN_SPEED_DPS: f64 = 0.02;

// Browser gesture detector (hold □ + move the cursor stick). The algorithm is
// all-or-nothing: a malformed sequence fires nothing (never a degraded
// shortcut), and any claimed stick motion suppresses the bare □ tap.
const GESTURE_LOW: f64 = 0.30; // magnitude below this = neutral (hysteresis)
const GESTURE_HIGH: f64 = 0.45; // magnitude needed to claim/enter a direction
const GESTURE_DOMINANCE: f64 = 1.35; // |axis| >= 1.35 * |other axis| → direction
const GESTURE_MIN_SEG_MS: u64 = 70; // a direction must hold this long
const GESTURE_MAX_MS: u64 = 2000; // whole gesture cap
const GESTURE_MAX_SEGS: usize = 4;

// Input-tester window move session: hold L1+L2+□+× for this long, then move
// the window with the left stick (profile layer is paused for the session).
const TESTER_HOLD_MS: u64 = 120;
const TESTER_L2_ON: u8 = 96;
const TESTER_L2_OFF: u8 = 64;
const TESTER_STICK_DEADZONE: f64 = 0.15;
const TESTER_STICK_CURVE: f64 = 1.7;
const TESTER_STICK_SPEED: f64 = 1100.0;

/// Extra per-tick context supplied by the service loop (defaults for tests).
#[derive(Clone, Copy, Debug, Default)]
pub struct TickFlags {
    /// 15-second move session for the input-tester window is active.
    pub tester_move: bool,
    /// An optional extension (e.g. Swipe-KeyPad) owns input: mute every
    /// built-in profile/system layer/tester/secret code while the extension
    /// receives the raw state through the extension bridge.
    pub capture_input: bool,
}

// ---- DOOM secret code: gamepad → DOOM direct input (Mode::Doom) ----
// DOOM is a keyboard game; while it runs the normal profile/system layers are
// off and the DualSense is translated into DOOM actions. The resulting DOOM
// key states and taps are published through a shared-memory channel read by
// doom.exe itself (no SendInput, no window-focus dependency).
const DOOM_STICK_ON: f64 = 0.38;
const DOOM_STICK_OFF: f64 = 0.22;
const DOOM_TRIG_ON: u8 = 64;
const DOOM_TRIG_OFF: u8 = 24;
const DOOM_PS_HOLD_MS: u64 = 1000;
/// Delay between the Konami code and the automatic DOOM launch: first the
/// original retro boot splash + theme play, then the game window opens.
pub const DOOM_LAUNCH_DELAY_MS: u64 = 2700;

// DOOM key codes (doomkeys.h). They are what doom.exe expects on its input
// queue, so the shared-memory bridge carries them verbatim.
pub const DK_LEFT: u16 = 0xAC; // KEY_LEFTARROW
pub const DK_UP: u16 = 0xAD; // KEY_UPARROW
pub const DK_RIGHT: u16 = 0xAE; // KEY_RIGHTARROW
pub const DK_DOWN: u16 = 0xAF; // KEY_DOWNARROW
pub const DK_STRAFE_L: u16 = 0xA0; // KEY_STRAFE_L
pub const DK_STRAFE_R: u16 = 0xA1; // KEY_STRAFE_R
pub const DK_USE: u16 = 0xA2; // KEY_USE
pub const DK_FIRE: u16 = 0xA3; // KEY_FIRE
pub const DK_ENTER: u16 = 13;
pub const DK_ESCAPE: u16 = 27;
pub const DK_TAB: u16 = 9;
pub const DK_SHIFT: u16 = 0x80 + 0x36; // KEY_RSHIFT
pub const DK_Y: u16 = b'y' as u16;
/// RC8: jump and weapon cycling for the standard gamepad layout. Jump is sent
/// as a held key (`key_jump` = '/'), while `[`/`]` are one-shot taps handled by
/// G_Responder even when an old default.cfg stores 0 for the weapon keys.
pub const DK_JUMP: u16 = b'/' as u16;
pub const DK_PREV_WEAPON: u16 = b'[' as u16;
pub const DK_NEXT_WEAPON: u16 = b']' as u16;
/// Canonical order of held DOOM keys (stable output for tests and the sink).
pub const DOOM_KEY_ORDER: [u16; 13] = [
    DK_UP, DK_DOWN, DK_LEFT, DK_RIGHT, DK_STRAFE_L, DK_STRAFE_R, DK_FIRE, DK_USE, DK_SHIFT,
    DK_JUMP, DK_TAB, DK_PREV_WEAPON, DK_NEXT_WEAPON,
];

/// One tick of gamepad → DOOM bridge output, written to the shared memory
/// packet consumed by doom.exe. `held` is the complete set of DOOM keys that
/// must be down; `taps` is an ordered list of keys to press+release once.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DoomOutput {
    pub active: bool,
    pub held: Vec<u16>,
    pub taps: Vec<u16>,
}

pub trait Sink {
    fn move_cursor(&mut self, dx: i32, dy: i32, mode: CursorModeV2);
    fn mouse_button(&mut self, button: MouseButtonName, down: bool);
    fn wheel(&mut self, vertical: bool, delta: i32);
    /// Wheel with a modifier held for this single packet only (Ctrl/Shift +
    /// wheel up/down for horizontal scrolling). The sink sends down → wheel →
    /// up as one batch so the modifier can never stick.
    fn wheel_mod(&mut self, _vk: u16, _delta: i32) {}
    fn key(&mut self, vk: u16, down: bool);
    fn launch(&mut self, target: &str);
    fn system(&mut self, name: &str);
    /// Play the original retro boot splash + Doom theme (Konami completed).
    fn doom(&mut self);
    /// Launch DOOM (the splash/tune has finished / user pressed the shortcut).
    fn launch_doom(&mut self);
    /// Close the running DOOM window gracefully (hold PS in Mode::Doom).
    fn close_doom(&mut self) {}
    /// Publish the gamepad → DOOM bridge state (Mode::Doom). The real sink
    /// writes it into the shared-memory packet read by doom.exe.
    fn doom_state(&mut self, _out: &DoomOutput, _settings: &DoomSettings) {}
    fn release_all(&mut self);
    /// Report a raw input front (button/chord/system combo/gesture) to the
    /// optional input-tester overlay. Default: no-op (tests ignore it).
    fn note_input(&mut self, _label: &'static str) {}
    /// Publish the input-tester window drag state (`active`, velocity px/s).
    fn tester_drag(&mut self, _active: bool, _vx: f32, _vy: f32) {}
    /// Forward the physical controller to the virtual HID gamepad for legacy
    /// games (driver ABI 2). `state = None` / `enabled = false` centers it.
    fn virtual_gamepad(&mut self, _state: Option<&ControllerState>, _enabled: bool) {}
}

#[derive(Clone, Debug, Default)]
pub struct EngineStats {
    pub stick_vx: f64,
    pub stick_vy: f64,
    pub touch_speed: f64,
    pub touch_gain: f64,
    pub scroll_h_rate: f64,
    pub scroll_v_rate: f64,
    /// Smoothed gyro aim angular speed (degrees/second).
    pub gyro_speed: f64,
    /// Cursor-space aim velocity components (degrees/second): +X right, +Y
    /// down; exposed to the UI so the direction check can show where the
    /// cursor would move after inversion/deadzone/smoothing.
    pub gyro_vx: f64,
    pub gyro_vy: f64,
    /// Effective gyro gain (pixels per degree, including dynamic boost).
    pub gyro_gain: f64,
    /// True while gyro aiming is enabled, active and receiving motion.
    pub gyro_active: bool,
}

#[derive(Clone, Copy, Debug)]
struct TouchAnchor {
    slot: usize,
    x: u16,
    y: u16,
    time: Instant,
}

#[derive(Clone, Copy, Debug)]
struct PendingKey {
    at: Instant,
    vk: u16,
    down: bool,
    /// 0 = ordinary profile combo; non-zero = macro run owner.
    owner: u32,
}

/// One active macro playback: events are already scheduled in `queue` with
/// `owner`, so cancelling removes future events and lifts the keys that were
/// already pressed by this run.
#[derive(Clone, Debug)]
struct MacroRun {
    owner: u32,
    source: String,
    end: Instant,
    repeat: bool,
    cancel_on_release: bool,
    steps: Vec<MacroStep>,
    /// Keys of this run that are currently down (updated by flush_queue).
    down: Vec<u16>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HeldMode {
    /// Partner pressed without □ (or with a Disabled/unbound □-chord): its own
    /// binding was applied on press; apply_release is due on release.
    Bare,
    /// Partner triggered its `square+partner` chord; chord release is due on
    /// release or when □ is released first.
    Chord,
    /// Press was swallowed (□ gesture claimed, or □ released while the partner
    /// was held after a chord); no action may fire on release.
    Suppressed,
}

#[derive(Clone, Debug)]
struct ActiveChord {
    source: String,
    action: Action,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gesture {
    Left,
    Right,
    Down,
    Up,
    UpDown,
}

#[derive(Clone, Debug)]
struct SwipeTrack {
    start: Instant,
    x0: i32,
    y0: i32,
    min_y: i32,
    t_min: Instant,
    max_after_min: i32,
    last_x: i32,
    last_y: i32,
}

/// Recognizes single-finger swipes while exactly one Arrow key is held before
/// the touch starts. Evaluated on finger release.
#[derive(Clone, Debug)]
pub struct SwipeDetector {
    armed_row: Option<usize>,
    track: Option<SwipeTrack>,
    touching: bool,
    multi: bool,
    cancelled: bool,
}

impl Default for SwipeDetector {
    fn default() -> Self {
        Self {
            armed_row: None,
            track: None,
            touching: false,
            multi: false,
            cancelled: false,
        }
    }
}

impl SwipeDetector {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    fn primary(touch: &[TouchPoint; 2]) -> Option<(i32, i32)> {
        match (touch[0].active, touch[1].active) {
            (true, false) => Some((touch[0].x as i32, touch[0].y as i32)),
            (false, true) => Some((touch[1].x as i32, touch[1].y as i32)),
            _ => None,
        }
    }

    fn evaluate(&self, tr: &SwipeTrack, now: Instant) -> Option<Gesture> {
        let dur = now.saturating_duration_since(tr.start).as_millis() as u64;
        if dur < SWIPE_MIN_MS {
            return None;
        }
        let up_from_start = (tr.y0 - tr.min_y) as f64;
        let down_after = (tr.max_after_min - tr.min_y) as f64;
        let t_to_min = tr.t_min.saturating_duration_since(tr.start).as_millis() as u64;
        if dur <= ZIGZAG_MAX_MS
            && up_from_start >= ZIGZAG_SEGMENT
            && down_after >= ZIGZAG_SEGMENT
            && t_to_min <= ZIGZAG_FIRST_MAX_MS
        {
            return Some(Gesture::UpDown);
        }
        if dur > SWIPE_MAX_MS {
            return None;
        }
        let dx = (tr.last_x - tr.x0) as f64;
        let dy = (tr.last_y - tr.y0) as f64;
        let ax = dx.abs();
        let ay = dy.abs();
        if ax >= SWIPE_MIN_DIST && ax >= SWIPE_DOMINANCE * ay {
            return Some(if dx < 0.0 { Gesture::Left } else { Gesture::Right });
        }
        if ay >= SWIPE_MIN_DIST && ay >= SWIPE_DOMINANCE * ax {
            return Some(if dy < 0.0 { Gesture::Up } else { Gesture::Down });
        }
        None
    }
}

pub struct Engine {
    // profile processing
    profile_live: bool,
    profile_id: Option<String>,
    /// True while Mode::Mismatch is active: cursor movement and mouse-button
    /// actions stay live so the pointer can never freeze over another window
    /// (keyboard/macros/scroll/launch are still blocked by the foreign-input
    /// guard until the foreground window matches the cursor target).
    profile_mismatch: bool,
    active: bool,
    synced: bool,
    prev: ControllerState,
    last_tick: Option<Instant>,
    fx: f64,
    fy: f64,
    stick_vx: f64,
    stick_vy: f64,
    touch_anchor: Option<TouchAnchor>,
    touch_speed: f64,
    touch_gain: f64,
    // gyro aiming (cursor-space degrees/second, after bias/deadzone/smoothing)
    gyro_x: f64,
    gyro_y: f64,
    gyro_ema_x: f64,
    gyro_ema_y: f64,
    gyro_speed: f64,
    gyro_gain: f64,
    gyro_active: bool,
    gyro_last_ts: u32,
    gyro_ts_valid: bool,
    gyro_no_report_s: f64,
    gyro_bias_x: f64,
    gyro_bias_y: f64,
    scroll_vx: f64,
    scroll_vy: f64,
    acc_h: f64,
    acc_v: f64,
    scroll_idle_h: f64,
    scroll_idle_v: f64,
    last_wheel_emit: Option<Instant>,
    // browser gestures (□ + cursor stick in browser profiles)
    gesture: BrowserGesture,
    gesture_suppressing: bool,
    // input-tester window move session
    tester_hold_since: Option<Instant>,
    tester_l2_held: bool,
    tester_drag_active: bool,
    square_held: bool,
    /// A □-chord already fired during this □ hold (gestures are suppressed).
    square_used_chord: bool,
    /// Every currently pressed □-partner with how its press was handled.
    held_partners: BTreeMap<&'static str, HeldMode>,
    /// Partner id → active □-chord (one per partner, released together with □
    /// or the partner so Mouse Hold / repeat chords never stick).
    active_chords: BTreeMap<&'static str, ActiveChord>,
    /// Recorded keyboard macros (at most one run at a time, plus finish time).
    macro_seq: u32,
    macro_runs: Vec<MacroRun>,
    l2_active: bool,
    r2_active: bool,
    mouse_holds: [u8; 3],
    repeats: BTreeMap<String, Instant>,
    queue: Vec<PendingKey>,
    // system layer
    sys_synced: bool,
    prev_sys: ControllerState,
    arrows_now: [bool; 4], // [up, down, left, right]
    swipe: SwipeDetector,
    l3r3_since: Option<Instant>,
    l3r3_fired: bool,
    pending_sys: Vec<String>,
    // secret code (DOOM launch)
    egg_progress: usize,
    egg_start: Option<Instant>,
    egg_last: Option<Instant>,
    egg_cooldown_until: Option<Instant>,
    // After the short Konami sequence: tune plays for 2 s, then DOOM starts.
    doom_arm_at: Option<Instant>,
    // Mode::Doom: gamepad → DOOM keyboard bridge.
    doom_input: DoomInput,
    doom_active: bool,
    stats: EngineStats,
}

impl Default for Engine {
    fn default() -> Self {
        Self::new()
    }
}

impl Engine {
    pub fn new() -> Self {
        Self {
            profile_live: false,
            profile_id: None,
            profile_mismatch: false,
            active: false,
            synced: false,
            prev: ControllerState::default(),
            last_tick: None,
            fx: 0.0,
            fy: 0.0,
            stick_vx: 0.0,
            stick_vy: 0.0,
            touch_anchor: None,
            touch_speed: 0.0,
            touch_gain: 0.0,
            gyro_x: 0.0,
            gyro_y: 0.0,
            gyro_ema_x: 0.0,
            gyro_ema_y: 0.0,
            gyro_speed: 0.0,
            gyro_gain: 0.0,
            gyro_active: false,
            gyro_last_ts: 0,
            gyro_ts_valid: false,
            gyro_no_report_s: 0.0,
            gyro_bias_x: 0.0,
            gyro_bias_y: 0.0,
            scroll_vx: 0.0,
            scroll_vy: 0.0,
            acc_h: 0.0,
            acc_v: 0.0,
            scroll_idle_h: 0.0,
            scroll_idle_v: 0.0,
            last_wheel_emit: None,
            gesture: BrowserGesture::default(),
            gesture_suppressing: false,
            tester_hold_since: None,
            tester_l2_held: false,
            tester_drag_active: false,
            square_held: false,
            square_used_chord: false,
            held_partners: BTreeMap::new(),
            active_chords: BTreeMap::new(),
            macro_seq: 0,
            macro_runs: Vec::new(),
            l2_active: false,
            r2_active: false,
            mouse_holds: [0; 3],
            repeats: BTreeMap::new(),
            queue: Vec::new(),
            sys_synced: false,
            prev_sys: ControllerState::default(),
            arrows_now: [false; 4],
            swipe: SwipeDetector::default(),
            l3r3_since: None,
            l3r3_fired: false,
            pending_sys: Vec::new(),
            egg_progress: 0,
            egg_start: None,
            egg_last: None,
            egg_cooldown_until: None,
            doom_arm_at: None,
            doom_input: DoomInput::default(),
            doom_active: false,
            stats: EngineStats::default(),
        }
    }

    #[allow(dead_code)]
    pub fn stats(&self) -> &EngineStats {
        &self.stats
    }

    fn clear_profile_state(&mut self) {
        self.profile_mismatch = false;
        self.active = false;
        self.synced = false;
        self.prev = ControllerState::default();
        self.clear_dynamics();
        self.gesture.reset();
        self.gesture_suppressing = false;
        self.square_held = false;
        self.square_used_chord = false;
        self.held_partners.clear();
        self.active_chords.clear();
        self.macro_runs.clear();
        self.l2_active = false;
        self.r2_active = false;
        self.mouse_holds = [0; 3];
        self.repeats.clear();
        self.queue.clear();
    }

    fn clear_dynamics(&mut self) {
        self.fx = 0.0;
        self.fy = 0.0;
        self.stick_vx = 0.0;
        self.stick_vy = 0.0;
        self.touch_anchor = None;
        self.touch_speed = 0.0;
        self.touch_gain = 0.0;
        self.reset_gyro_runtime();
        self.stats.gyro_speed = 0.0;
        self.stats.gyro_vx = 0.0;
        self.stats.gyro_vy = 0.0;
        self.stats.gyro_gain = 0.0;
        self.stats.gyro_active = false;
        self.scroll_vx = 0.0;
        self.scroll_vy = 0.0;
        self.acc_h = 0.0;
        self.acc_v = 0.0;
        self.scroll_idle_h = 0.0;
        self.scroll_idle_v = 0.0;
        self.last_wheel_emit = None;
    }

    /// Drop transient gyro motion state (sub-pixel filters, timestamp anchor
    /// and stats). The learned zero-rate bias survives profile switches,
    /// pauses and stalls; it is reset by `abort` (guard/stop) and `Engine::new`.
    fn zero_gyro_motion(&mut self) {
        self.gyro_x = 0.0;
        self.gyro_y = 0.0;
        self.gyro_ema_x = 0.0;
        self.gyro_ema_y = 0.0;
        self.gyro_speed = 0.0;
        self.gyro_gain = 0.0;
        self.gyro_active = false;
    }

    fn reset_gyro_runtime(&mut self) {
        self.zero_gyro_motion();
        self.gyro_last_ts = 0;
        self.gyro_ts_valid = false;
        self.gyro_no_report_s = 0.0;
    }

    fn reset_gyro_bias(&mut self) {
        self.gyro_bias_x = 0.0;
        self.gyro_bias_y = 0.0;
    }

    fn clear_system_state(&mut self) {
        self.sys_synced = false;
        self.prev_sys = ControllerState::default();
        self.swipe.reset();
        self.l3r3_since = None;
        self.l3r3_fired = false;
        self.pending_sys.clear();
        self.egg_progress = 0;
        self.egg_start = None;
        self.egg_last = None;
        self.doom_arm_at = None;
    }

    fn deactivate_profile(&mut self, sink: &mut dyn Sink) {
        sink.release_all();
        self.clear_profile_state();
        self.profile_live = false;
        self.profile_id = None;
    }

    /// Stop everything and lift held keys/buttons (called on shutdown).
    pub fn stop(&mut self, sink: &mut dyn Sink) {
        if self.doom_active {
            let out = DoomOutput { active: false, held: Vec::new(), taps: Vec::new() };
            sink.doom_state(&out, &DoomSettings::default());
            self.doom_input.forget();
            self.doom_active = false;
        }
        self.end_tester_drag(sink);
        sink.release_all();
        self.clear_profile_state();
        self.clear_system_state();
        self.last_tick = None;
        self.arrows_now = [false; 4];
        self.profile_live = false;
        self.profile_id = None;
    }

    /// Drop all input state without calling the sink. Used while Windows
    /// blocks synthetic input (UAC secure desktop / elevated foreground):
    /// pending releases are tracked by the sink and replayed on resume.
    /// The caller must also publish `tester_drag(false, 0, 0)`.
    pub fn abort(&mut self) {
        self.clear_profile_state();
        self.reset_gyro_bias();
        self.clear_system_state();
        self.last_tick = None;
        self.arrows_now = [false; 4];
        self.profile_live = false;
        self.profile_id = None;
        self.tester_hold_since = None;
        self.tester_l2_held = false;
        self.tester_drag_active = false;
        // Sink.suspend() remembers the held keys (including DOOM keys) for resume.
        self.doom_input.forget();
        self.doom_active = false;
    }

    /// Stop a tester-window drag and reset its hold timers.
    fn end_tester_drag(&mut self, sink: &mut dyn Sink) {
        self.tester_hold_since = None;
        self.tester_l2_held = false;
        if self.tester_drag_active {
            self.tester_drag_active = false;
            sink.tester_drag(false, 0.0, 0.0);
            log::info("Тестер ввода: окно зафиксировано");
        }
    }

    /// Move session for the input-tester window. While armed the profile layer
    /// is paused (no bindings, cursor or gestures), so holding L1+L2+□+× for
    /// 120 ms and moving the left stick drags the window without firing
    /// Alt+Tab, Telegram or LMB on the way.
    fn process_tester_move(&mut self, now: Instant, st: &ControllerState, armed: bool, sink: &mut dyn Sink) {
        if !armed {
            self.end_tester_drag(sink);
            return;
        }
        // L2 hysteresis (independent of profile thresholds, which may be 8..250).
        let l2_ok = if st.l2_digital || st.l2 >= TESTER_L2_ON {
            true
        } else if st.l2 <= TESTER_L2_OFF {
            false
        } else {
            self.tester_l2_held
        };
        self.tester_l2_held = l2_ok;
        let all = st.l1 && st.square && st.cross && l2_ok;
        if !all {
            self.end_tester_drag(sink);
            return;
        }
        let start = *self.tester_hold_since.get_or_insert(now);
        if !self.tester_drag_active
            && now.saturating_duration_since(start) >= Duration::from_millis(TESTER_HOLD_MS)
        {
            self.tester_drag_active = true;
            log::info("Тестер ввода: перемещение окна (L1+L2+□+× + левый стик)");
        }
        if self.tester_drag_active {
            let (vx, vy) = tester_move_velocity(normalize_axis(st.lx), normalize_axis(st.ly));
            sink.tester_drag(true, vx as f32, vy as f32);
        }
    }

    /// One engine step. `mode` and `profile` come from the watcher/arbiter.
    #[allow(dead_code, clippy::too_many_arguments)]
    pub fn tick(
        &mut self,
        now: Instant,
        state: Option<&ControllerState>,
        cfg: &ConfigV2,
        mode: Mode,
        profile: Option<&Profile>,
        ui_focused: bool,
        sink: &mut dyn Sink,
    ) {
        self.tick_ex(now, state, cfg, mode, profile, ui_focused, TickFlags::default(), sink);
    }

    /// One engine step with service-loop flags (tester move session).
    #[allow(clippy::too_many_arguments)]
    pub fn tick_ex(
        &mut self,
        now: Instant,
        state: Option<&ControllerState>,
        cfg: &ConfigV2,
        mode: Mode,
        profile: Option<&Profile>,
        ui_focused: bool,
        flags: TickFlags,
        sink: &mut dyn Sink,
    ) {
        // ---- Legacy gamepad bridge (driver ABI 2) ----
        // Independent of the mouse/profile layers: while enabled and in a
        // mode that accepts game input, the physical controller state is
        // mirrored to the driver's HID Game Pad collection. Handoff disables
        // only the mouse/keyboard emulation (the game owns input), so the
        // legacy gamepad keeps feeding old fullscreen/Steam games — the main
        // target of this bridge. Every other mode (Doom, pause/passive,
        // extension capture, tester move, guard) sends a neutral report so
        // axes/buttons cannot stick in a legacy game.
        let pad_enabled = cfg.app.legacy_gamepad;
        let pad_state = if pad_enabled
            && matches!(mode, Mode::Normal | Mode::Mismatch | Mode::Handoff)
            && !flags.capture_input
            && !flags.tester_move
        {
            state
        } else {
            None
        };
        sink.virtual_gamepad(pad_state, pad_enabled);

        // ---- DOOM secret code (Mode::Doom): gamepad → DOOM direct channel ----
        // Profile bindings, cursor, wheel, gestures, tester and system shortcuts
        // are all off; the gamepad only drives DOOM actions (movement, fire,
        // use, run, menus) published to doom.exe through shared memory. This
        // works regardless of which window currently owns the OS focus.
        if mode == Mode::Doom {
            if self.profile_live || self.sys_synced || self.active {
                sink.release_all();
            }
            self.clear_profile_state();
            self.clear_system_state();
            self.last_tick = None;
            self.arrows_now = [false; 4];
            self.profile_live = false;
            self.profile_id = None;
            self.end_tester_drag(sink);
            match state {
                Some(st_ref) => {
                    self.doom_active = true;
                    self.doom_input.process(now, st_ref, &cfg.doom, sink);
                }
                None => {
                    if self.doom_active {
                        self.doom_input.release(sink, &cfg.doom);
                        self.doom_active = false;
                    } else {
                        self.doom_input.forget();
                    }
                }
            }
            return;
        }
        if self.doom_active {
            // Leaving DOOM: release every key the bridge still holds.
            self.doom_input.release(sink, &cfg.doom);
            self.doom_active = false;
        }
        // ---- Extension capture (e.g. Swipe-KeyPad): mute all built-in layers ----
        // Mirrors the DOOM branch: release everything once, clear profile/system
        // state (including the secret code progress) and inject nothing while
        // the extension owns input. Raw controller/touchpad data still reaches
        // the extension through the host bridge in engine_worker.
        if flags.capture_input {
            if self.profile_live || self.sys_synced || self.active {
                sink.release_all();
            }
            self.clear_profile_state();
            self.clear_system_state();
            self.last_tick = None;
            self.arrows_now = [false; 4];
            self.profile_live = false;
            self.profile_id = None;
            self.end_tester_drag(sink);
            return;
        }
        let system_on = matches!(mode, Mode::Normal | Mode::Handoff | Mode::Mismatch);
        if !system_on {
            if self.profile_live || self.sys_synced || self.active {
                sink.release_all();
            }
            self.clear_profile_state();
            self.clear_system_state();
            self.last_tick = None;
            self.arrows_now = [false; 4];
            self.profile_live = false;
            self.profile_id = None;
            self.end_tester_drag(sink);
            return;
        }
        let Some(st_ref) = state else {
            if self.profile_live || self.sys_synced || self.active {
                sink.release_all();
            }
            self.clear_profile_state();
            self.clear_system_state();
            self.last_tick = None;
            self.arrows_now = [false; 4];
            self.profile_live = false;
            self.profile_id = None;
            self.end_tester_drag(sink);
            return;
        };
        let st = *st_ref;

        // ---- timestep ----
        let raw_dt = self
            .last_tick
            .map(|t| now.saturating_duration_since(t).as_secs_f64())
            .unwrap_or(0.0);
        self.last_tick = Some(now);
        let mut dt = raw_dt.clamp(0.0, DT_MAX_S);
        let stalled = raw_dt > STALL_RESET_S;
        if stalled {
            self.clear_dynamics();
            self.gesture.invalidate();
            self.end_tester_drag(sink);
            dt = 0.0;
        }

        // ---- Arrow keys (physical keyboard) ----
        let arrows = read_arrows();
        let prev_arrows = self.arrows_now;
        self.arrows_now = arrows;

        // ---- profile transitions ----
        // During the tester move session the profile layer is paused entirely.
        // Mode::Mismatch keeps a restricted profile pass (cursor + mouse
        // buttons only) so the pointer never freezes when it leaves the
        // foreground window; entering/leaving Mismatch resets held actions.
        let mismatch_mode = mode == Mode::Mismatch;
        let profile_live = matches!(mode, Mode::Normal | Mode::Mismatch)
            && profile.is_some()
            && !flags.tester_move;
        let pid = profile.map(|p| p.id.as_str());
        let changed = profile_live != self.profile_live
            || (profile_live && self.profile_id.as_deref() != pid)
            || (profile_live && mismatch_mode != self.profile_mismatch);
        if changed {
            self.deactivate_profile(sink);
            self.profile_live = profile_live;
            self.profile_id = if profile_live { pid.map(str::to_string) } else { None };
            self.profile_mismatch = profile_live && mismatch_mode;
            self.last_tick = Some(now);
        }

        // ---- system layer (always active, also in Handoff/Mismatch) ----
        if self.sys_synced {
            let prev_sys = self.prev_sys;
            self.process_system(now, &st, &prev_sys, arrows, prev_arrows, ui_focused, sink);
        } else {
            self.sys_synced = true;
            self.swipe.reset();
            // First tick after resume: only latch prev, no edges fire.
        }
        self.prev_sys = st;

        // ---- input-tester window move session (profile layer is paused) ----
        self.process_tester_move(now, &st, flags.tester_move, sink);

        // ---- profile layer ----
        if profile_live && !changed {
            if let Some(p) = profile {
                if !self.synced {
                    self.synced = true;
                    self.prev = st;
                } else if !matches!(mode, Mode::Normal | Mode::Mismatch) {
                    // unreachable (profile_live implies Normal or Mismatch)
                } else {
                    self.active = true;
                    self.flush_queue(now, sink);
                    self.process_motion(
                        now,
                        dt,
                        &st,
                        &cfg.base,
                        &cfg.app,
                        p,
                        ui_focused,
                        sink,
                        mismatch_mode,
                    );
                    self.process_buttons(now, &st, p, sink, mismatch_mode);
                    self.prev = st;
                    self.flush_queue(now, sink);
                }
            }
        }
        // DOOM arming is evaluated last: on the tick that completes L1+R1+L2+R2
        // the profile pass above still treated the side buttons as suppressed.
        self.process_doom_arm(now, sink);
        // Keep the queue drained only in normal profile mode; other modes
        // already dropped it via deactivate_profile().
    }

    // ------------------------------------------------------------------
    // Cursor / scroll
    // ------------------------------------------------------------------

    fn any_arrow(&self) -> bool {
        self.arrows_now.iter().any(|b| *b)
    }

    #[allow(clippy::too_many_arguments)]
    fn process_motion(
        &mut self,
        now: Instant,
        dt: f64,
        st: &ControllerState,
        base: &BaseSettings,
        app: &AppSettings,
        p: &Profile,
        ui_focused: bool,
        sink: &mut dyn Sink,
        mismatch: bool,
    ) {
        // ---- cursor stick / scroll stick (app.mouse_stick) ----
        let (cx_raw, cy_raw, sx_raw, sy_raw) = match app.mouse_stick {
            MouseStick::Left => (st.lx, st.ly, st.rx, st.ry),
            MouseStick::Right => (st.rx, st.ry, st.lx, st.ly),
        };
        let cnx = normalize_axis(cx_raw);
        let cny = normalize_axis(cy_raw);

        // ---- browser gestures: hold □ + move the LEFT stick ----
        // While □ is held in a browser profile the left stick draws a gesture
        // (it is the stick the left thumb can move while the right thumb holds
        // □, in both cursor layouts): freeze cursor, touchpad and wheel, feed
        // the detector. Never while the settings UI itself is focused
        // (gestures would hit the browser tab).
        let gestures_on = p.kind == ProfileKind::Browser
            && app.browser_gestures
            && !ui_focused
            && !mismatch;
        if !gestures_on {
            self.gesture.reset();
        } else if self.square_held && !self.square_used_chord {
            if !self.gesture_suppressing {
                self.gesture_suppressing = true;
                self.clear_dynamics();
            }
            self.gesture.feed(now, normalize_axis(st.lx), normalize_axis(st.ly));
            self.reset_gyro_runtime();
            self.stats.stick_vx = 0.0;
            self.stats.stick_vy = 0.0;
            self.stats.touch_speed = 0.0;
            self.stats.gyro_speed = 0.0;
            self.stats.gyro_vx = 0.0;
            self.stats.gyro_vy = 0.0;
            self.stats.gyro_gain = 0.0;
            self.stats.gyro_active = false;
            self.stats.scroll_h_rate = 0.0;
            self.stats.scroll_v_rate = 0.0;
            return;
        }
        self.gesture_suppressing = false;

        // ---- cursor stick -> cursor ----
        let (tx, ty) = stick_target(cnx, cny, base);
        let a = smoothing_alpha(dt, base.stick_smoothing_ms as f64);
        self.stick_vx += (tx - self.stick_vx) * a;
        self.stick_vy += (ty - self.stick_vy) * a;
        if tx == 0.0 && self.stick_vx.abs() < 0.5 {
            self.stick_vx = 0.0;
        }
        if ty == 0.0 && self.stick_vy.abs() < 0.5 {
            self.stick_vy = 0.0;
        }
        if dt > 0.0 {
            self.fx += self.stick_vx * dt;
            self.fy += self.stick_vy * dt;
        }

        // ---- touchpad -> accelerated cursor ----
        let base_gain = base.tp_base_sensitivity.clamp(0.01, 20.0) as f64;
        if self.touch_gain <= 0.0 {
            self.touch_gain = base_gain;
        }
        let arrows_held = self.any_arrow();
        if st.full && !arrows_held {
            if let Some((slot, x, y)) = primary_touch(&st.touch) {
                match self.touch_anchor {
                    None => {
                        self.touch_anchor = Some(TouchAnchor { slot, x, y, time: now });
                        self.touch_speed = 0.0;
                        self.touch_gain = base_gain;
                    }
                    Some(anchor) if anchor.slot != slot => {
                        self.touch_anchor = Some(TouchAnchor { slot, x, y, time: now });
                        self.touch_speed = 0.0;
                        self.touch_gain = base_gain;
                    }
                    Some(anchor) if anchor.x == x && anchor.y == y => {
                        let tau = base.tp_smoothing_ms as f64;
                        if tau <= 0.05 {
                            self.touch_speed = 0.0;
                        } else if dt > 0.0 {
                            self.touch_speed *= (-dt / (tau / 1000.0)).exp();
                        }
                        self.touch_gain = base_gain * accel_boost(
                            self.touch_speed,
                            base.tp_accel_ref as f64,
                            base.tp_accel_strength as f64,
                            base.tp_accel_max as f64,
                            base.tp_accel_exp as f64,
                        );
                    }
                    Some(anchor) => {
                        let dt_s = now.saturating_duration_since(anchor.time).as_secs_f64();
                        let dx = x as f64 - anchor.x as f64;
                        let dy = y as f64 - anchor.y as f64;
                        let dist = dx.hypot(dy);
                        if dt_s > TOUCH_GAP_S || dist > TOUCH_JUMP_UNITS || dt_s <= 0.0 {
                            self.touch_anchor = Some(TouchAnchor { slot, x, y, time: now });
                            self.touch_speed = 0.0;
                            self.touch_gain = base_gain;
                        } else {
                            let speed = dist / dt_s;
                            let tau = base.tp_smoothing_ms as f64;
                            let alpha = smoothing_alpha(dt, tau);
                            self.touch_speed += (speed - self.touch_speed) * alpha;
                            let boost = accel_boost(
                                self.touch_speed,
                                base.tp_accel_ref as f64,
                                base.tp_accel_strength as f64,
                                base.tp_accel_max as f64,
                                base.tp_accel_exp as f64,
                            );
                            self.touch_gain = (base_gain * boost).min(base.tp_accel_max.max(1.0) as f64);
                            self.fx += dx * self.touch_gain;
                            self.fy += dy * self.touch_gain;
                            // Time measures finger movement only; keep original anchor time
                            // while moving? Update position but keep time progression for speed.
                            self.touch_anchor = Some(TouchAnchor { slot, x, y, time: now });
                        }
                    }
                }
            } else {
                self.touch_anchor = None;
                self.touch_speed = 0.0;
                self.touch_gain = base_gain;
            }
        } else {
            // No touchpad data (BT simple) or a system gesture is in progress:
            // cursor integration from touchpad is frozen.
            self.touch_anchor = None;
            self.touch_speed *= 0.5;
            if self.touch_speed < 1.0 {
                self.touch_speed = 0.0;
            }
            self.touch_gain = base_gain;
        }

        // ---- gyro -> smoothed dynamic cursor aim ----
        // Runs after stick/touchpad so all cursor sources share the sub-pixel
        // accumulator and a single move_cursor emission per tick. A profile may
        // override the global gyro settings without touching stick/touchpad.
        // Gyro aiming stays muted in Mismatch (and all non-Normal modes).
        if mismatch {
            self.reset_gyro_runtime();
        } else {
            let gyro_base = p.effective_gyro(base);
            self.process_gyro_aim(dt, &st, &gyro_base, p);
        }

        // Emit accumulated cursor pixels once per tick.
        let dx = self.fx.trunc();
        let dy = self.fy.trunc();
        self.fx -= dx;
        self.fy -= dy;
        if dx != 0.0 || dy != 0.0 {
            sink.move_cursor(dx as i32, dy as i32, base.cursor_mode);
        }

        // ---- scroll stick -> scroll (per-profile mode) ----
        let sc = &p.scroll;
        let rx = normalize_axis(sx_raw);
        let ry = normalize_axis(sy_raw);
        let dz = sc.deadzone as f64;
        let exp = sc.curve as f64;
        let mut target_h = match sc.mode {
            ScrollMode::Horizontal | ScrollMode::Both => axis_shape(rx, dz, exp) * sc.h_speed as f64,
            ScrollMode::Vertical => 0.0,
        };
        if sc.invert_h {
            target_h = -target_h;
        }
        let mut target_v = match sc.mode {
            ScrollMode::Vertical | ScrollMode::Both => axis_shape(-ry, dz, exp) * sc.v_speed as f64,
            ScrollMode::Horizontal => 0.0,
        };
        if mismatch {
            // Wheel/focus semantics need the foreground window to match;
            // foreign-input guard keeps scrolling silent in Mismatch.
            target_h = 0.0;
            target_v = 0.0;
            self.scroll_vx = 0.0;
            self.scroll_vy = 0.0;
            self.acc_h = 0.0;
            self.acc_v = 0.0;
        }
        if target_h != 0.0 && self.scroll_vx != 0.0 && self.scroll_vx.signum() != target_h.signum() {
            self.scroll_vx = 0.0;
            self.acc_h = 0.0;
        }
        if target_v != 0.0 && self.scroll_vy != 0.0 && self.scroll_vy.signum() != target_v.signum() {
            self.scroll_vy = 0.0;
            self.acc_v = 0.0;
        }
        let alpha = smoothing_alpha(dt, SCROLL_TAU_MS);
        self.scroll_vx += (target_h - self.scroll_vx) * alpha;
        self.scroll_vy += (target_v - self.scroll_vy) * alpha;
        if target_h == 0.0 && self.scroll_vx.abs() < 0.02 {
            self.scroll_vx = 0.0;
        }
        if target_v == 0.0 && self.scroll_vy.abs() < 0.02 {
            self.scroll_vy = 0.0;
        }
        if dt > 0.0 {
            if target_h != 0.0 {
                self.scroll_idle_h = 0.0;
            } else {
                self.scroll_idle_h += dt;
            }
            if target_v != 0.0 {
                self.scroll_idle_v = 0.0;
            } else {
                self.scroll_idle_v += dt;
            }
            if self.scroll_idle_h > SCROLL_IDLE_RESET_S {
                self.acc_h = 0.0;
            }
            if self.scroll_idle_v > SCROLL_IDLE_RESET_S {
                self.acc_v = 0.0;
            }
            self.acc_h = accumulate_wheel(self.acc_h, self.scroll_vx, dt);
            self.acc_v = accumulate_wheel(self.acc_v, self.scroll_vy, dt);
        }
        let can_emit = !mismatch
            && self
                .last_wheel_emit
                .map_or(true, |t| now.saturating_duration_since(t) >= Duration::from_millis(WHEEL_EMIT_INTERVAL_MS));
        if can_emit {
            let chunk = if sc.smooth { SMOOTH_WHEEL_CHUNK } else { FULL_WHEEL_CHUNK };
            let mut emitted = false;
            if let Some(delta) = take_wheel_chunk(&mut self.acc_h, chunk) {
                match sc.h_mode {
                    HWheelMode::Native => sink.wheel(false, delta),
                    // Ctrl + wheel up = right, Ctrl + wheel down = left.
                    HWheelMode::CtrlWheel => {
                        sink.wheel_mod(crate::inject2::VK_LCONTROL, delta)
                    }
                    // Shift + wheel down = right (browser/Excel convention).
                    HWheelMode::ShiftWheel => {
                        sink.wheel_mod(crate::inject2::VK_LSHIFT, -delta)
                    }
                }
                emitted = true;
            }
            // Vertical wheel goes as a plain wheel right after the horizontal
            // packet: with both axes deflected the stick scrolls diagonally and
            // the Ctrl/Shift modifier only lives inside the horizontal batch.
            if let Some(delta) = take_wheel_chunk(&mut self.acc_v, chunk) {
                sink.wheel(true, delta);
                emitted = true;
            }
            if emitted {
                self.last_wheel_emit = Some(now);
            }
        }

        self.stats.stick_vx = self.stick_vx;
        self.stats.stick_vy = self.stick_vy;
        self.stats.touch_speed = self.touch_speed;
        self.stats.touch_gain = self.touch_gain;
        self.stats.gyro_speed = self.gyro_speed;
        self.stats.gyro_vx = if self.gyro_active { self.gyro_x } else { 0.0 };
        self.stats.gyro_vy = if self.gyro_active { self.gyro_y } else { 0.0 };
        self.stats.gyro_gain = self.gyro_gain;
        self.stats.gyro_active = self.gyro_active;
        self.stats.scroll_h_rate = self.scroll_vx;
        self.stats.scroll_v_rate = self.scroll_vy;
    }

    /// Gyro aiming: raw DualSense gyro -> cursor-space degrees/second ->
    /// auto-bias -> radial deadzone -> tiered low-pass smoothing -> dynamic
    /// acceleration boost -> accumulator `fx/fy`. Integration is report-
    /// accurate: the previous report's velocity is applied over the sensor-
    /// timestamp delta of the new report, so the 500 Hz engine ticking on a
    /// ~250 Hz controller report never double-counts or drifts.
    fn process_gyro_aim(&mut self, dt: f64, st: &ControllerState, base: &BaseSettings, p: &Profile) {
        if !base.gyro_enabled || !st.full {
            self.reset_gyro_runtime();
            return;
        }
        let ts = st.sensor_timestamp;
        let new_report = !self.gyro_ts_valid || ts != self.gyro_last_ts;
        let held = gyro_activation_held(st, base.gyro_activation, p);
        if !new_report {
            self.gyro_no_report_s += dt.max(0.0);
            if !held {
                self.reset_gyro_runtime();
            } else if self.gyro_no_report_s > GYRO_STALE_S {
                // Keep the timestamp anchor so the repeated stale report is not
                // mistaken for a fresh one; just stop all motion until the
                // controller timestamp advances again.
                self.zero_gyro_motion();
            }
            return;
        }

        // Elapsed sensor time since the previous full report (0 on the first
        // report, after a reconnect or on an implausible timestamp jump).
        let dt_s = if self.gyro_ts_valid {
            let ticks = ts.wrapping_sub(self.gyro_last_ts);
            let s = ticks as f64 / GYRO_TICKS_PER_SEC;
            if s > 0.0 && s <= GYRO_MAX_REPORT_DT_S {
                s
            } else {
                0.0
            }
        } else {
            0.0
        };
        self.gyro_last_ts = ts;
        self.gyro_ts_valid = true;
        self.gyro_no_report_s = 0.0;

        // Raw cursor-space rotation: gyro[0] = pitch (raw + = far edge rises =
        // aim up = cursor -Y), gyro[1] = yaw (raw + = turn left = cursor -X).
        // Both cursor axes are therefore the negated raw axes; invert_x/y and
        // sensitivity are user-adjustable.
        // DualSense: ±2000 °/s over i16; DualShock 4: 16 LSB per °/s.
        let dps_per_lsb = st.kind.gyro_dps_per_lsb();
        let raw_x = -(st.gyro[1] as f64) * dps_per_lsb;
        let raw_y = -(st.gyro[0] as f64) * dps_per_lsb;

        // Auto-bias: learn the zero-rate offset only while nearly stationary;
        // frozen during real aiming and clamped to ±5 °/s.
        if raw_x.hypot(raw_y) < GYRO_BIAS_STILL_DPS {
            let dt_b = if dt_s > 0.0 { dt_s } else { dt.clamp(0.0, GYRO_MAX_REPORT_DT_S) };
            let a = smoothing_alpha(dt_b, GYRO_BIAS_TAU_MS);
            self.gyro_bias_x += (raw_x - self.gyro_bias_x) * a;
            self.gyro_bias_y += (raw_y - self.gyro_bias_y) * a;
            self.gyro_bias_x = self.gyro_bias_x.clamp(-GYRO_BIAS_MAX_DPS, GYRO_BIAS_MAX_DPS);
            self.gyro_bias_y = self.gyro_bias_y.clamp(-GYRO_BIAS_MAX_DPS, GYRO_BIAS_MAX_DPS);
        }

        if !held {
            self.reset_gyro_runtime();
            return;
        }

        // Apply the previous report's smoothed velocity over the interval that
        // just elapsed (only if that report was actively aiming as well).
        if self.gyro_active && dt_s > 0.0 {
            self.fx += self.gyro_x * self.gyro_gain * dt_s;
            self.fy += self.gyro_y * self.gyro_gain * dt_s;
        }

        let sign_x = if base.gyro_invert_x { -1.0 } else { 1.0 };
        let sign_y = if base.gyro_invert_y { -1.0 } else { 1.0 };
        let mut tx = (raw_x - self.gyro_bias_x) * sign_x;
        let mut ty = (raw_y - self.gyro_bias_y) * sign_y;

        // Radial deadzone: subtract along the vector so the output is
        // continuous at the boundary and the direction is preserved.
        let dz = base.gyro_deadzone.max(0.0) as f64;
        let mag = tx.hypot(ty);
        if mag <= dz || mag <= 0.0 {
            tx = 0.0;
            ty = 0.0;
        } else {
            let k = (mag - dz) / mag;
            tx *= k;
            ty *= k;
        }
        let target_speed = tx.hypot(ty);

        // Tiered smoothing: full EMA at slow speeds (soft, even aim lines),
        // fading to raw passthrough above `gyro_smooth_threshold` so fast
        // turns stay responsive. threshold <= 0 disables smoothing entirely.
        let dt_f = if dt_s > 0.0 { dt_s } else { dt.clamp(0.0, GYRO_MAX_REPORT_DT_S) };
        let theta = base.gyro_smooth_threshold.max(0.0) as f64;
        if theta <= 0.0 || base.gyro_smoothing_ms <= 0.0 {
            self.gyro_ema_x = tx;
            self.gyro_ema_y = ty;
            self.gyro_x = tx;
            self.gyro_y = ty;
        } else {
            let alpha = smoothing_alpha(dt_f, base.gyro_smoothing_ms as f64);
            self.gyro_ema_x += (tx - self.gyro_ema_x) * alpha;
            self.gyro_ema_y += (ty - self.gyro_ema_y) * alpha;
            let w = ((target_speed - theta * 0.5) / (theta * 0.5)).clamp(0.0, 1.0);
            self.gyro_x = tx * w + self.gyro_ema_x * (1.0 - w);
            self.gyro_y = ty * w + self.gyro_ema_y * (1.0 - w);
            if target_speed == 0.0 && self.gyro_x.hypot(self.gyro_y) < GYRO_MIN_SPEED_DPS {
                self.gyro_x = 0.0;
                self.gyro_y = 0.0;
            }
        }

        let speed = self.gyro_x.hypot(self.gyro_y);
        let boost = accel_boost(
            speed,
            base.gyro_accel_ref as f64,
            base.gyro_accel_strength as f64,
            base.gyro_accel_max as f64,
            base.gyro_accel_exp as f64,
        );
        self.gyro_gain = base.gyro_sensitivity.max(0.0) as f64 * boost;
        self.gyro_speed = speed;
        self.gyro_active = true;
    }

    // ------------------------------------------------------------------
    // Buttons / triggers / chords
    // ------------------------------------------------------------------

    fn process_buttons(
        &mut self,
        now: Instant,
        st: &ControllerState,
        p: &Profile,
        sink: &mut dyn Sink,
        mismatch: bool,
    ) {
        let prev = self.prev;

        // Repeating taps (R2 Enter by default, any Key action with repeat=true).
        // In Mismatch keyboard actions are blocked, so no repeats are queued.
        if mismatch {
            self.repeats.clear();
        } else {
            let due: Vec<String> = self
                .repeats
                .iter()
                .filter(|(_, t)| **t <= now)
                .map(|(k, _)| k.clone())
                .collect();
            for key in due {
                let action = self.binding_for_key(p, &key);
                match action {
                    Action::Key { vk, mods, repeat } if repeat => {
                        self.queue_combo(now, vk, &mods);
                        if let Some(t) = self.repeats.get_mut(&key) {
                            *t = now + Duration::from_millis(REPEAT_INTERVAL_MS);
                        }
                    }
                    _ => {
                        self.repeats.remove(&key);
                    }
                }
            }
        }

        // Square = function key. Any other control X can get its own binding
        // on the □ layer (`square+X`):
        //  * □ held, gesture not claimed, `square+X` bound → chord fires
        //    (several different chords may fire during one □ hold);
        //  * □ held, gesture claimed → partner press is swallowed;
        //  * □ held, `square+X` unbound → X keeps its ordinary action;
        //  * X was held before □ went down → its ordinary action stays.
        // Once any chord fired, browser gestures are cancelled for this hold.
        if st.square && !prev.square {
            self.square_held = true;
            self.square_used_chord = false;
            self.gesture.reset();
        }

        // Partner table with per-profile trigger thresholds (L2/R2 hysteresis).
        let l2 = st.l2 >= p.l2_threshold || st.l2_digital;
        let r2 = st.r2 >= p.r2_threshold || st.r2_digital;
        let l2_was = self.l2_active;
        let r2_was = self.r2_active;
        self.l2_active = l2;
        self.r2_active = r2;
        let table: [(&'static str, bool, bool); 18] = [
            ("cross", st.cross, prev.cross),
            ("circle", st.circle, prev.circle),
            ("triangle", st.triangle, prev.triangle),
            ("l1", st.l1, prev.l1),
            ("r1", st.r1, prev.r1),
            ("l2", l2, l2_was),
            ("r2", r2, r2_was),
            ("l3", st.l3, prev.l3),
            ("r3", st.r3, prev.r3),
            ("dpad_up", st.dpad_up, prev.dpad_up),
            ("dpad_down", st.dpad_down, prev.dpad_down),
            ("dpad_left", st.dpad_left, prev.dpad_left),
            ("dpad_right", st.dpad_right, prev.dpad_right),
            ("create", st.create, prev.create),
            ("options", st.options, prev.options),
            ("ps", st.ps, prev.ps),
            ("mute", st.mute, prev.mute),
            ("touch_click", st.touchpad_click, prev.touchpad_click),
        ];
        for (key, cur, pr) in table {
            // The final Cross of the Konami sequence (and Cross while the
            // launch splash/tune plays) must not click the settings page or
            // fire a profile binding; the same goes for its release.
            if key == "cross" && self.doom_arm_at.is_some() {
                continue;
            }
            if cur && !pr {
                let plain = p.binding(key);
                if self.square_held && st.square {
                    if self.gesture.is_claimed() {
                        // □ + stick already draws a browser gesture: stray
                        // buttons must not fire until □ is released.
                        self.held_partners.insert(key, HeldMode::Suppressed);
                        continue;
                    }
                    let chord_src = format!("square+{key}");
                    let chord_action = p.binding(&chord_src);
                    if !matches!(chord_action, Action::Disabled) {
                        self.square_used_chord = true;
                        self.gesture.cancel_hold();
                        self.held_partners.insert(key, HeldMode::Chord);
                        self.active_chords.insert(
                            key,
                            ActiveChord {
                                source: chord_src.clone(),
                                action: chord_action.clone(),
                            },
                        );
                        self.apply_press(now, &chord_src, &chord_action, sink, mismatch);
                    } else {
                        self.held_partners.insert(key, HeldMode::Bare);
                        self.apply_press(now, key, &plain, sink, mismatch);
                    }
                } else {
                    self.held_partners.insert(key, HeldMode::Bare);
                    self.apply_press(now, key, &plain, sink, mismatch);
                }
            } else if !cur && pr {
                match self.held_partners.remove(key) {
                    Some(HeldMode::Bare) => {
                        let a = p.binding(key);
                        self.apply_release(now, key, &a, sink);
                    }
                    Some(HeldMode::Chord) => {
                        if let Some(ch) = self.active_chords.remove(key) {
                            self.apply_chord_release(now, &ch, sink);
                        }
                    }
                    Some(HeldMode::Suppressed) | None => {}
                }
            }
        }

        // Square released: a gesture claim is resolved by the detector (matched
        // → queue the shortcut, unmatched → nothing); a plain tap without a
        // chord or stick motion still runs the profile's `square` binding.
        if !st.square && prev.square {
            if self.square_held {
                if self.gesture.is_claimed() {
                    if !self.square_used_chord {
                        if let Some((vk, mods, label)) = self.gesture.finish(now) {
                            sink.note_input(label);
                            let mods: Vec<String> = mods.iter().map(|m| m.to_string()).collect();
                            self.queue_combo(now, vk, &mods);
                        }
                    }
                } else if !self.square_used_chord {
                    let a = p.binding("square");
                    self.apply_press(now, "square", &a, sink, mismatch);
                    self.apply_release(now, "square", &a, sink);
                }
            }
            // Release every chord whose partner is still held; that partner
            // must not fire anything on its later release.
            let still_active: Vec<(&'static str, ActiveChord)> = self
                .active_chords
                .iter()
                .map(|(k, v)| (*k, v.clone()))
                .collect();
            self.active_chords.clear();
            for (partner, ch) in still_active {
                if let Some(mode) = self.held_partners.get_mut(partner) {
                    *mode = HeldMode::Suppressed;
                }
                self.apply_chord_release(now, &ch, sink);
            }
            self.gesture.reset();
            self.square_held = false;
            self.square_used_chord = false;
        }

        // Repeating macros restart once their scheduled run ends while the
        // source is still held; finished runs are forgotten.
        let ended: Vec<MacroRun> = self
            .macro_runs
            .iter()
            .filter(|r| now >= r.end)
            .cloned()
            .collect();
        for run in ended {
            self.macro_runs.retain(|r| r.owner != run.owner);
            if run.repeat && self.macro_source_held(&run.source, st) {
                self.schedule_macro(now, &run.source, &run.steps, true, run.cancel_on_release);
            }
        }
    }

    fn macro_source_held(&self, source: &str, st: &ControllerState) -> bool {
        if source.starts_with("square+") {
            return self.active_chords.values().any(|c| c.source == source);
        }
        match source {
            "square" => self.square_held,
            "l2" => self.l2_active,
            "r2" => self.r2_active,
            "cross" => st.cross,
            "circle" => st.circle,
            "triangle" => st.triangle,
            "l1" => st.l1,
            "r1" => st.r1,
            "l3" => st.l3,
            "r3" => st.r3,
            "dpad_up" => st.dpad_up,
            "dpad_down" => st.dpad_down,
            "dpad_left" => st.dpad_left,
            "dpad_right" => st.dpad_right,
            "create" => st.create,
            "options" => st.options,
            "ps" => st.ps,
            "mute" => st.mute,
            "touch_click" => st.touchpad_click,
            _ => false,
        }
    }

    fn binding_for_key(&self, p: &Profile, key: &str) -> Action {
        p.binding(key)
    }

    /// Release a □-chord. Chord macros are always cancelled on release (even
    /// without `cancel_on_release`), because the chord only exists while □ or
    /// the partner is held.
    fn apply_chord_release(&mut self, now: Instant, ch: &ActiveChord, sink: &mut dyn Sink) {
        self.repeats.remove(&ch.source);
        self.cancel_macro_by_source(&ch.source, sink);
        self.apply_release(now, &ch.source, &ch.action, sink);
    }

    fn apply_press(
        &mut self,
        now: Instant,
        key: &str,
        action: &Action,
        sink: &mut dyn Sink,
        mismatch: bool,
    ) {
        // Input-tester overlay: every press front is shown, including buttons
        // whose binding is "Ничего" — that is what makes it an input test.
        if let Some(label) = source_input_label(key) {
            sink.note_input(label);
        }
        // Foreign-input guard: in Mismatch only mouse-button actions are safe
        // to deliver (clicks go to the window under the cursor and activate
        // it); keys/macros/launchers/profile system actions stay blocked.
        if mismatch && !matches!(action, Action::Disabled | Action::Mouse { .. }) {
            return;
        }
        match action {
            Action::Disabled => {}
            Action::Key { vk, mods, repeat } => {
                self.queue_combo(now, *vk, mods);
                if *repeat {
                    // Only repeating for held sources; square/chord taps remove it on release.
                    self.repeats
                        .insert(key.to_string(), now + Duration::from_millis(REPEAT_DELAY_MS));
                }
            }
            Action::Mouse { button, mode } => {
                let idx = match button {
                    MouseButtonName::Left => 0,
                    MouseButtonName::Right => 1,
                    MouseButtonName::Middle => 2,
                };
                match mode {
                    MouseMode::Hold => {
                        if self.mouse_holds[idx] == 0 {
                            sink.mouse_button(*button, true);
                        }
                        self.mouse_holds[idx] = self.mouse_holds[idx].saturating_add(1);
                    }
                    MouseMode::Tap => {
                        sink.mouse_button(*button, true);
                        sink.mouse_button(*button, false);
                    }
                }
            }
            Action::Launch { target } => sink.launch(target),
            Action::System { name } => {
                if name == "alt_enter" || name == "minimize_all" || name == "restore_all" {
                    sink.system(name);
                } else if is_win_combo(name) && self.any_arrow() {
                    self.pending_sys.push(name.clone());
                } else {
                    sink.system(name);
                }
            }
            Action::Macro { steps, repeat, cancel_on_release } => {
                // Single active macro: a new macro pressed while another one
                // is still playing is ignored rather than interleaved.
                self.schedule_macro(now, key, steps, *repeat, *cancel_on_release);
            }
        }
    }

    fn apply_release(&mut self, _now: Instant, key: &str, action: &Action, sink: &mut dyn Sink) {
        self.repeats.remove(key);
        match action {
            Action::Mouse { button, mode: MouseMode::Hold } => {
                let idx = match button {
                    MouseButtonName::Left => 0,
                    MouseButtonName::Right => 1,
                    MouseButtonName::Middle => 2,
                };
                if self.mouse_holds[idx] > 0 {
                    self.mouse_holds[idx] -= 1;
                    if self.mouse_holds[idx] == 0 {
                        sink.mouse_button(*button, false);
                    }
                }
            }
            Action::Macro { cancel_on_release, .. } => {
                if *cancel_on_release {
                    self.cancel_macro_by_source(key, sink);
                }
            }
            _ => {}
        }
    }

    // ---- Macro scheduling / cancellation ----

    fn schedule_macro(
        &mut self,
        now: Instant,
        source: &str,
        steps: &[MacroStep],
        repeat: bool,
        cancel_on_release: bool,
    ) -> bool {
        if !self.macro_runs.is_empty() || steps.is_empty() {
            return false;
        }
        self.macro_seq = self.macro_seq.wrapping_add(1).max(1);
        let owner = self.macro_seq;
        let before = self.queue.len();
        let mut t = now;
        for step in steps {
            if step.vk == 0 || step.vk > 254 {
                continue;
            }
            let hold = if step.hold_ms > 0 { Some(step.hold_ms as u64) } else { None };
            let end = push_combo_events(&mut self.queue, owner, t, step.vk, &step.mods, hold);
            t = end + Duration::from_millis(step.pause_ms as u64);
        }
        if self.queue.len() == before {
            return false;
        }
        self.queue.sort_by_key(|e| e.at);
        self.macro_runs.push(MacroRun {
            owner,
            source: source.to_string(),
            end: t,
            repeat,
            cancel_on_release,
            steps: steps.to_vec(),
            down: Vec::new(),
        });
        true
    }

    fn cancel_macro_by_source(&mut self, source: &str, sink: &mut dyn Sink) {
        let owners: Vec<u32> = self
            .macro_runs
            .iter()
            .filter(|r| r.source == source)
            .map(|r| r.owner)
            .collect();
        for owner in owners {
            self.cancel_macro(owner, sink);
        }
    }

    fn cancel_macro(&mut self, owner: u32, sink: &mut dyn Sink) {
        self.queue.retain(|e| e.owner != owner);
        if let Some(pos) = self.macro_runs.iter().position(|r| r.owner == owner) {
            let run = self.macro_runs.remove(pos);
            // Lift only the keys this run actually pressed (future events were
            // removed above; keys not yet flushed are never sent).
            for vk in run.down.into_iter().rev() {
                sink.key(vk, false);
            }
        }
    }

    fn queue_combo(&mut self, now: Instant, vk: u16, mods: &[String]) {
        push_combo_events(&mut self.queue, 0, now, vk, mods, None);
        self.queue.sort_by_key(|e| e.at);
    }

    fn flush_queue(&mut self, now: Instant, sink: &mut dyn Sink) {
        while let Some(pos) = self.queue.iter().position(|e| e.at <= now) {
            let e = self.queue.remove(pos);
            if e.owner != 0 {
                if let Some(run) = self.macro_runs.iter_mut().find(|r| r.owner == e.owner) {
                    if e.down {
                        run.down.push(e.vk);
                    } else if let Some(i) = run.down.iter().position(|k| *k == e.vk) {
                        run.down.remove(i);
                    }
                }
            }
            sink.key(e.vk, e.down);
        }
    }

    // ------------------------------------------------------------------
    // Always-on system layer
    // ------------------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    fn process_system(
        &mut self,
        now: Instant,
        st: &ControllerState,
        prev: &ControllerState,
        arrows: [bool; 4],
        prev_arrows: [bool; 4],
        ui_focused: bool,
        sink: &mut dyn Sink,
    ) {
        // ---- L3 + R3 hold -> Alt+Enter ----
        if st.l3 && st.r3 {
            match self.l3r3_since {
                None => self.l3r3_since = Some(now),
                Some(t) => {
                    if !self.l3r3_fired && now.saturating_duration_since(t) >= Duration::from_millis(SYS_L3R3_HOLD_MS) {
                        self.l3r3_fired = true;
                        sink.note_input("L3 + R3");
                        sink.system("alt_enter");
                    }
                }
            }
        } else {
            self.l3r3_since = None;
            self.l3r3_fired = false;
        }

        // ---- Arrow + touchpad swipe matrix ----
        let gesture = self.swipe.feed(now, &st.touch, arrows, prev_arrows);
        if let Some((row, g)) = gesture {
            self.system_gesture(row, g, sink);
        }

        // Deferred Win-combos that conflict with a held arrow key.
        if !self.any_arrow() && !self.pending_sys.is_empty() {
            let pending: Vec<String> = self.pending_sys.drain(..).collect();
            for name in pending {
                sink.system(&name);
            }
        }

        // ---- Secret code: D-pad ↑↑↓↓←→←→ × (X) while our web UI is focused ----
        let edges: [(bool, bool, char); 5] = [
            (st.dpad_up, prev.dpad_up, 'U'),
            (st.dpad_down, prev.dpad_down, 'D'),
            (st.dpad_left, prev.dpad_left, 'L'),
            (st.dpad_right, prev.dpad_right, 'R'),
            (st.cross, prev.cross, 'A'),
        ];
        for (cur, pr, ch) in edges {
            if cur && !pr {
                self.egg_feed(ch, now, ui_focused, sink);
            }
        }
        if !ui_focused && self.egg_progress != 0 {
            self.egg_progress = 0;
            self.egg_start = None;
            self.egg_last = None;
        }
    }

    fn system_gesture(&mut self, row: usize, g: Gesture, sink: &mut dyn Sink) {
        // rows: 0 Up, 1 Down, 2 Left, 3 Right
        let action: Option<&str> = match (row, g) {
            (1, Gesture::UpDown) => Some("minimize_all"),
            (0, Gesture::UpDown) => Some("restore_all"),
            (0, Gesture::Up) => Some("volume_up"),
            (0, Gesture::Down) => Some("volume_down"),
            (0, Gesture::Left) => Some("media_prev"),
            (0, Gesture::Right) => Some("media_next"),
            (1, Gesture::Up) => Some("screenshot"),
            (1, Gesture::Left) => Some("desktop_prev"),
            (1, Gesture::Right) => Some("desktop_next"),
            (2, Gesture::UpDown) => Some("task_view"),
            (2, Gesture::Left) => Some("desktop_prev"),
            (3, Gesture::Right) => Some("desktop_next"),
            _ => None,
        };
        if let Some(name) = action {
            if let Some(label) = swipe_input_label(row, g) {
                sink.note_input(label);
            }
            if is_win_combo(name) && !matches!(name, "minimize_all" | "restore_all") && self.any_arrow() {
                self.pending_sys.push(name.to_string());
            } else {
                sink.system(name);
            }
        }
    }

    /// After the short Konami sequence plays the tune for 2 s, then starts
    /// DOOM automatically. No extra side-button or wait-for-user step.
    fn process_doom_arm(&mut self, now: Instant, sink: &mut dyn Sink) {
        if let Some(arm_at) = self.doom_arm_at {
            if now >= arm_at {
                self.doom_arm_at = None;
                sink.launch_doom();
            }
        }
    }

    fn egg_feed(&mut self, ch: char, now: Instant, ui_focused: bool, sink: &mut dyn Sink) {
        // Short sequence: ↑ ↑ ↓ ↓ ← → ← → × (Cross is "A").
        const SEQ: &str = "UUDDLRLRA";
        if !ui_focused {
            self.egg_progress = 0;
            return;
        }
        if let Some(cool) = self.egg_cooldown_until {
            if now < cool {
                return;
            }
        }
        let timed_out = self
            .egg_last
            .map(|t| now.saturating_duration_since(t) > Duration::from_millis(1500))
            .unwrap_or(false)
            || self
                .egg_start
                .map(|t| now.saturating_duration_since(t) > Duration::from_millis(8000))
            .unwrap_or(false);
        if timed_out {
            self.egg_progress = 0;
            self.egg_start = None;
        }
        let expected = SEQ.as_bytes()[self.egg_progress.min(SEQ.len() - 1)] as char;
        if ch == expected {
            if self.egg_progress == 0 {
                self.egg_start = Some(now);
            }
            self.egg_last = Some(now);
            self.egg_progress += 1;
            if self.egg_progress >= SEQ.len() {
                self.egg_progress = 0;
                self.egg_start = None;
                self.egg_last = None;
                self.egg_cooldown_until = Some(now + Duration::from_secs(3));
                sink.doom();
                // DOOM starts automatically once the retro boot splash and the
                // theme have played (2.7 s covers the synthesized 2.6 s audio).
                self.doom_arm_at = Some(now + Duration::from_millis(DOOM_LAUNCH_DELAY_MS));
            }
        } else {
            // Wrong button: reset, but treat a leading Up as the start of a new attempt.
            if ch == 'U' {
                self.egg_progress = 1;
                self.egg_start = Some(now);
                self.egg_last = Some(now);
            } else {
                self.egg_progress = 0;
                self.egg_start = None;
                self.egg_last = None;
            }
        }
    }
}

impl SwipeDetector {
    /// Feed one tick of touch data. Returns an armed gesture on finger release.
    fn feed(
        &mut self,
        now: Instant,
        touch: &[TouchPoint; 2],
        arrows: [bool; 4],
        prev_arrows: [bool; 4],
    ) -> Option<(usize, Gesture)> {
        let both = touch[0].active && touch[1].active;
        let primary = Self::primary(touch);
        if both {
            self.multi = true;
            self.touching = true;
            self.track = None;
            self.armed_row = None;
            return None;
        }
        if self.multi {
            if primary.is_none() {
                self.multi = false;
                self.touching = false;
            }
            return None;
        }
        match primary {
            Some((x, y)) => {
                if !self.touching {
                    // Touch start: arm only when exactly one arrow was already held
                    // before this tick (arrow pressed before touch).
                    self.touching = true;
                    self.armed_row = None;
                    self.track = None;
                    let held: Vec<usize> = (0..4).filter(|i| prev_arrows[*i] && arrows[*i]).collect();
                    if held.len() == 1 {
                        self.armed_row = Some(held[0]);
                        self.track = Some(SwipeTrack {
                            start: now,
                            x0: x,
                            y0: y,
                            min_y: y,
                            t_min: now,
                            max_after_min: y,
                            last_x: x,
                            last_y: y,
                        });
                    }
                    return None;
                }
                let armed = self.armed_row?;
                if !arrows[armed] {
                    self.cancelled = true;
                    self.track = None;
                    return None;
                }
                if self.cancelled {
                    return None;
                }
                if let Some(tr) = self.track.as_mut() {
                    tr.last_x = x;
                    tr.last_y = y;
                    if y < tr.min_y {
                        tr.min_y = y;
                        tr.t_min = now;
                        tr.max_after_min = y;
                    } else if y > tr.max_after_min {
                        tr.max_after_min = y;
                    }
                }
                None
            }
            None => {
                if !self.touching {
                    self.cancelled = false;
                    return None;
                }
                self.touching = false;
                self.cancelled = false;
                let row = self.armed_row.take();
                let track = self.track.take();
                if let (Some(row), Some(tr)) = (row, track) {
                    if arrows[row] {
                        if let Some(g) = self.evaluate(&tr, now) {
                            return Some((row, g));
                        }
                    }
                }
                None
            }
        }
    }

}

// ---------------------------------------------------------------------------
// Browser gestures: hold □ + move the cursor stick (browser profiles only)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GestureDir {
    Up,
    Down,
    Left,
    Right,
}

/// Recognizes Yandex-Browser-style mouse gestures drawn with the left stick
/// while □ (function key) is held. The recognised direction sequence is
/// evaluated once when □ is released:
///
/// * ← back (Alt+Left)            * → forward (Alt+Right)
/// * →← restore last closed tab (Ctrl+Shift+T)
/// * ↓→ close tab (Ctrl+W)        * ↓↑ reload (F5)
/// * ↑ open Tablo / new tab (Ctrl+T)
///
/// Strict all-or-nothing: segments must hold at least 70 ms, a change of
/// direction is confirmed through a candidate state, too-short or malformed
/// sequences invalidate the whole gesture (nothing fires, never a degraded
/// shortcut), and any stick motion while □ is held claims the hold so the bare
/// □ binding never fires afterwards.
#[derive(Clone, Debug, Default)]
struct BrowserGesture {
    /// Cursor stick went past the entry threshold while □ was held: suppress
    /// the bare □ tap even if the gesture does not match a shortcut.
    claimed: bool,
    /// Malformed sequence: nothing fires, but the hold stays claimed.
    invalid: bool,
    /// The stick was near neutral at least once since □ went down; a gesture
    /// never starts from a leftover deflection.
    armed: bool,
    seq: Vec<GestureDir>,
    /// Confirmed active direction + the time it was first proposed.
    active: Option<(GestureDir, Instant)>,
    /// Pending new direction waiting out GESTURE_MIN_SEG_MS.
    candidate: Option<(GestureDir, Instant)>,
    /// First claimed motion of this hold (gesture age cap).
    started: Option<Instant>,
}

impl BrowserGesture {
    fn reset(&mut self) {
        *self = Self::default();
    }

    fn is_claimed(&self) -> bool {
        self.claimed
    }

    fn is_active(&self) -> bool {
        self.claimed || self.active.is_some() || self.candidate.is_some() || !self.seq.is_empty()
    }

    /// A tick stall or a chord press breaks the motion: keep the claim so □
    /// never turns into its bare binding, but fire nothing.
    fn invalidate(&mut self) {
        if self.is_active() {
            self.invalid = true;
            self.active = None;
            self.candidate = None;
        }
    }

    /// Chord won the hold (□+R1 / □+D-pad). Stop recording; preserve `claimed`.
    fn cancel_hold(&mut self) {
        if self.active.is_some() || self.candidate.is_some() || !self.seq.is_empty() {
            self.invalid = true;
        }
        self.active = None;
        self.candidate = None;
        self.seq.clear();
    }

    fn direction(nx: f64, ny: f64) -> Option<GestureDir> {
        if nx >= GESTURE_DOMINANCE * ny.abs() {
            Some(GestureDir::Right)
        } else if -nx >= GESTURE_DOMINANCE * ny.abs() {
            Some(GestureDir::Left)
        } else if ny >= GESTURE_DOMINANCE * nx.abs() {
            Some(GestureDir::Down)
        } else if -ny >= GESTURE_DOMINANCE * nx.abs() {
            Some(GestureDir::Up)
        } else {
            None
        }
    }

    fn push_segment(&mut self, d: GestureDir) -> bool {
        if self.seq.len() >= GESTURE_MAX_SEGS {
            self.invalid = true;
            return false;
        }
        self.seq.push(d);
        true
    }

    /// Feed one engine tick with the normalized left-stick vector
    /// (x right, y down, each −1..1).
    fn feed(&mut self, now: Instant, nx: f64, ny: f64) {
        if self.invalid {
            return;
        }
        if let Some(start) = self.started {
            if now.saturating_duration_since(start) > Duration::from_millis(GESTURE_MAX_MS) {
                self.invalid = true;
                self.active = None;
                self.candidate = None;
                return;
            }
        }
        let mag = nx.hypot(ny);
        if mag <= GESTURE_LOW {
            // Neutral zone: close the active segment; a pending direction that
            // never held long enough invalidates the whole gesture.
            self.armed = true;
            if let Some((d, _)) = self.active.take() {
                if !self.push_segment(d) {
                    return;
                }
            }
            if self.candidate.is_some() {
                self.invalid = true;
            }
            return;
        }
        if mag < GESTURE_HIGH {
            return; // hysteresis band: keep whatever state we are in
        }
        self.claimed = true;
        if !self.armed {
            return; // stick was already deflected when □ went down
        }
        // The 2 s gesture age cap starts only once an armed deflection begins,
        // so a stick that was already moving before □ was pressed cannot
        // poison the following gesture.
        if self.started.is_none() {
            self.started = Some(now);
        }
        let Some(dir) = Self::direction(nx, ny) else {
            return; // 45° diagonal zone: keep the current direction/state
        };
        let min_seg = Duration::from_millis(GESTURE_MIN_SEG_MS);
        match self.active {
            None => match self.candidate {
                Some((cd, ct)) if cd == dir => {
                    if now.saturating_duration_since(ct) >= min_seg {
                        self.candidate = None;
                        self.active = Some((dir, ct));
                    }
                }
                // A pending direction replaced before it lasted long enough:
                // a too-short segment invalidates the whole gesture.
                Some(_) => {
                    self.invalid = true;
                    self.candidate = None;
                }
                None => self.candidate = Some((dir, now)),
            },
            Some((ad, _)) => {
                if dir == ad {
                    self.candidate = None;
                } else {
                    match self.candidate {
                        Some((cd, ct)) if cd == dir => {
                            if now.saturating_duration_since(ct) >= min_seg {
                                self.candidate = None;
                                if !self.push_segment(ad) {
                                    return;
                                }
                                self.active = Some((dir, ct));
                            }
                        }
                        // Another new direction arrived while the candidate was
                        // still unconfirmed: short segment → invalidate.
                        Some((cd, _)) if cd != ad => {
                            self.invalid = true;
                            self.candidate = None;
                        }
                        _ => self.candidate = Some((dir, now)),
                    }
                }
            }
        }
    }

    /// □ released: finalize the sequence and map it to (vk, modifiers, label).
    fn finish(&mut self, now: Instant) -> Option<(u16, &'static [&'static str], &'static str)> {
        if self.invalid {
            return None;
        }
        if self.candidate.is_some() {
            self.invalid = true; // direction change never held long enough
        }
        if let Some((d, t)) = self.active.take() {
            if now.saturating_duration_since(t) < Duration::from_millis(GESTURE_MIN_SEG_MS) {
                self.invalid = true;
            } else if !self.push_segment(d) {
                return None;
            }
        }
        if self.invalid {
            return None;
        }
        // Yandex Browser mouse gestures: ← back, → forward, →← restore closed
        // tab, ↓→ close tab, ↓↑ reload, ↑ open Tablo (new tab + address bar).
        match self.seq.as_slice() {
            [GestureDir::Left] => Some((0x25, &["alt"], "Жест ← назад")),
            [GestureDir::Right] => Some((0x27, &["alt"], "Жест → вперёд")),
            [GestureDir::Right, GestureDir::Left] => {
                Some((0x54, &["ctrl", "shift"], "Жест →← вернуть вкладку"))
            }
            [GestureDir::Down, GestureDir::Right] => {
                Some((0x57, &["ctrl"], "Жест ↓→ закрыть вкладку"))
            }
            [GestureDir::Down, GestureDir::Up] => Some((0x74, &[], "Жест ↓↑ обновить")),
            [GestureDir::Up] => Some((0x54, &["ctrl"], "Жест ↑ новая вкладка")),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------
// DOOM gamepad → direct shared-memory input (Mode::Doom)
// ---------------------------------------------------------------------------

/// Translates the DualSense into DOOM actions according to `config.doom`
/// (classic layout by default):
/// * left stick / D-pad → arrows (forward/back/turn; menus navigate);
/// * right stick ←/→ → strafe (DOOM KEY_STRAFE_L/R);
/// * × → Enter + Y taps (menus / Y-N prompts) while held as fire in game;
/// * ○ / Options → Esc; Create → confirm; □ / L2 → use; R2 → fire; R1 → run;
/// * △ → automap; hold PS for 1 s → close DOOM gracefully.
/// Output is published every tick as `DoomOutput` (held DOOM keys + ordered
/// key taps) through `Sink::doom_state`; the real sink writes it into shared
/// memory that doom.exe reads directly. No OS focus or SendInput is involved.
#[derive(Default)]
struct DoomInput {
    /// DOOM keys currently held (stable canonical order).
    held: Vec<u16>,
    /// Effective on/off state of every gamepad control on the previous tick.
    prev: BTreeMap<&'static str, bool>,
    synced: bool,
    /// Hold-to-close timers: control id → (pressed at, already fired).
    close_since: BTreeMap<&'static str, (Instant, bool)>,
}

impl DoomInput {
    fn schmitt(cur: bool, v: f64, on: f64, off: f64) -> bool {
        if v >= on {
            true
        } else if v <= off {
            false
        } else {
            cur
        }
    }

    fn trigger(cur: bool, digital: bool, value: u8) -> bool {
        digital || value >= DOOM_TRIG_ON || (cur && value > DOOM_TRIG_OFF)
    }

    fn sort_held(keys: &mut Vec<u16>) {
        keys.sort_by_key(|vk| DOOM_KEY_ORDER.iter().position(|k| k == vk).unwrap_or(usize::MAX));
        keys.dedup();
    }

    /// Clear local state without touching the sink (Windows guard suspend
    /// makes the real sink publish "inactive" itself).
    fn forget(&mut self) {
        self.held.clear();
        self.prev.clear();
        self.close_since.clear();
        self.synced = false;
    }

    /// Publish "bridge inactive, no keys held" (leaving DOOM / state stale).
    fn release(&mut self, sink: &mut dyn Sink, settings: &DoomSettings) {
        self.forget();
        let out = DoomOutput {
            active: false,
            held: Vec::new(),
            taps: Vec::new(),
        };
        sink.doom_state(&out, settings);
    }

    fn process(
        &mut self,
        now: Instant,
        st: &ControllerState,
        settings: &DoomSettings,
        sink: &mut dyn Sink,
    ) {
        let nx = normalize_axis(st.lx);
        let ny = normalize_axis(st.ly);
        let rx = normalize_axis(st.rx);
        let ry = normalize_axis(st.ry);
        let prev_of = |id: &str| *self.prev.get(id).unwrap_or(&false);

        let mut on: BTreeMap<&'static str, bool> = BTreeMap::new();
        on.insert("ls_up", Self::schmitt(prev_of("ls_up"), -ny, DOOM_STICK_ON, DOOM_STICK_OFF));
        on.insert("ls_down", Self::schmitt(prev_of("ls_down"), ny, DOOM_STICK_ON, DOOM_STICK_OFF));
        on.insert("ls_left", Self::schmitt(prev_of("ls_left"), -nx, DOOM_STICK_ON, DOOM_STICK_OFF));
        on.insert("ls_right", Self::schmitt(prev_of("ls_right"), nx, DOOM_STICK_ON, DOOM_STICK_OFF));
        on.insert("rs_up", Self::schmitt(prev_of("rs_up"), -ry, DOOM_STICK_ON, DOOM_STICK_OFF));
        on.insert("rs_down", Self::schmitt(prev_of("rs_down"), ry, DOOM_STICK_ON, DOOM_STICK_OFF));
        on.insert("rs_left", Self::schmitt(prev_of("rs_left"), -rx, DOOM_STICK_ON, DOOM_STICK_OFF));
        on.insert("rs_right", Self::schmitt(prev_of("rs_right"), rx, DOOM_STICK_ON, DOOM_STICK_OFF));
        on.insert("dpad_up", st.dpad_up);
        on.insert("dpad_down", st.dpad_down);
        on.insert("dpad_left", st.dpad_left);
        on.insert("dpad_right", st.dpad_right);
        on.insert("cross", st.cross);
        on.insert("circle", st.circle);
        on.insert("triangle", st.triangle);
        on.insert("square", st.square);
        on.insert("l1", st.l1);
        on.insert("r1", st.r1);
        on.insert("l2", Self::trigger(prev_of("l2"), st.l2_digital, st.l2));
        on.insert("r2", Self::trigger(prev_of("r2"), st.r2_digital, st.r2));
        on.insert("l3", st.l3);
        on.insert("r3", st.r3);
        on.insert("create", st.create);
        on.insert("options", st.options);
        on.insert("touch_click", st.touchpad_click);
        on.insert("ps", st.ps);

        // Latch on the first tick in DOOM: buttons already held when DOOM
        // starts do not emit menu taps (held movement still works).
        let was = if self.synced {
            self.prev.clone()
        } else {
            on.clone()
        };
        self.prev = on.clone();
        self.synced = true;

        let mut held: Vec<u16> = Vec::with_capacity(8);
        let mut taps: Vec<u16> = Vec::new();
        for (id, _, _) in crate::model::DOOM_CONTROLS {
            let active = *on.get(id).unwrap_or(&false);
            let pressed = active && !*was.get(id).unwrap_or(&false);
            let action = settings.action_for(id);
            match action {
                "forward" => {
                    if active {
                        held.push(DK_UP);
                    }
                }
                "backward" => {
                    if active {
                        held.push(DK_DOWN);
                    }
                }
                "turn_left" => {
                    if active {
                        held.push(DK_LEFT);
                    }
                }
                "turn_right" => {
                    if active {
                        held.push(DK_RIGHT);
                    }
                }
                "strafe_left" => {
                    if active {
                        held.push(DK_STRAFE_L);
                    }
                }
                "strafe_right" => {
                    if active {
                        held.push(DK_STRAFE_R);
                    }
                }
                "jump" => {
                    if active {
                        held.push(DK_JUMP);
                    }
                }
                "prev_weapon" => {
                    if pressed {
                        taps.push(DK_PREV_WEAPON);
                    }
                }
                "next_weapon" => {
                    if pressed {
                        taps.push(DK_NEXT_WEAPON);
                    }
                }
                "fire" | "accept_fire" => {
                    if active {
                        held.push(DK_FIRE);
                    }
                    if action == "accept_fire" && pressed {
                        // Menu accept (Enter) + Y for "Quit Game" Y/N prompts.
                        taps.push(DK_ENTER);
                        taps.push(DK_Y);
                    }
                }
                "use" => {
                    if active {
                        held.push(DK_USE);
                    }
                }
                "run" => {
                    if active {
                        held.push(DK_SHIFT);
                    }
                }
                "map" => {
                    if pressed {
                        taps.push(DK_TAB);
                    }
                }
                "confirm" => {
                    if pressed {
                        taps.push(DK_ENTER);
                        taps.push(DK_Y);
                    }
                }
                "cancel" => {
                    if pressed {
                        taps.push(DK_ESCAPE);
                    }
                }
                "close" => {
                    if active {
                        let entry = self.close_since.entry(*id).or_insert((now, false));
                        if !entry.1
                            && now.saturating_duration_since(entry.0)
                                >= Duration::from_millis(DOOM_PS_HOLD_MS)
                        {
                            entry.1 = true;
                            sink.close_doom();
                        }
                    } else {
                        self.close_since.remove(id);
                    }
                }
                _ => {
                    self.close_since.remove(id);
                }
            }
        }
        Self::sort_held(&mut held);
        self.held = held.clone();
        let out = DoomOutput {
            active: true,
            held,
            taps,
        };
        sink.doom_state(&out, settings);
    }
}

/// Schedule one key combo (modifiers down → key down → hold → key up →
/// modifiers up) into `queue` with a given owner (0 = ordinary profile combo,
/// non-zero = macro run) and return the timestamp of the last scheduled event.
fn push_combo_events(
    queue: &mut Vec<PendingKey>,
    owner: u32,
    start: Instant,
    vk: u16,
    mods: &[String],
    hold_override_ms: Option<u64>,
) -> Instant {
    let mut mvs: Vec<u16> = Vec::new();
    for m in mods {
        if let Some(mv) = mod_vk(m) {
            if !mvs.contains(&mv) {
                mvs.push(mv);
            }
        }
    }
    let mod_delay = Duration::from_millis(COMBO_MOD_DELAY_MS);
    let gap = Duration::from_millis(COMBO_RELEASE_GAP_MS);
    let mut t = start;
    if mvs.is_empty() {
        queue.push(PendingKey { at: t, vk, down: true, owner });
        t += Duration::from_millis(hold_override_ms.unwrap_or(TAP_HOLD_MS));
        queue.push(PendingKey { at: t, vk, down: false, owner });
        return t;
    }
    for mv in &mvs {
        t += mod_delay;
        queue.push(PendingKey { at: t, vk: *mv, down: true, owner });
    }
    t += Duration::from_millis(10);
    queue.push(PendingKey { at: t, vk, down: true, owner });
    t += Duration::from_millis(hold_override_ms.unwrap_or(COMBO_HOLD_MS));
    queue.push(PendingKey { at: t, vk, down: false, owner });
    for mv in mvs.iter().rev() {
        t += gap;
        queue.push(PendingKey { at: t, vk: *mv, down: false, owner });
    }
    t
}

/// Short Russian labels for the input-tester overlay.
fn source_input_label(key: &str) -> Option<&'static str> {
    Some(match key {
        "cross" => "× Крест",
        "circle" => "○ Круг",
        "triangle" => "△ Треугольник",
        "square" => "□ Квадрат",
        "l1" => "L1",
        "r1" => "R1",
        "l2" => "L2",
        "r2" => "R2",
        "l3" => "L3",
        "r3" => "R3",
        "dpad_up" => "D-pad ↑",
        "dpad_down" => "D-pad ↓",
        "dpad_left" => "D-pad ←",
        "dpad_right" => "D-pad →",
        "create" => "Create",
        "options" => "Options",
        "ps" => "PS",
        "mute" => "Mute",
        "touch_click" => "Клик тачпада",
        "square+cross" => "□ + ×",
        "square+circle" => "□ + ○",
        "square+triangle" => "□ + △",
        "square+l1" => "□ + L1",
        "square+r1" => "□ + R1",
        "square+l2" => "□ + L2",
        "square+r2" => "□ + R2",
        "square+l3" => "□ + L3",
        "square+r3" => "□ + R3",
        "square+dpad_up" => "□ + D-pad ↑",
        "square+dpad_down" => "□ + D-pad ↓",
        "square+dpad_left" => "□ + D-pad ←",
        "square+dpad_right" => "□ + D-pad →",
        "square+create" => "□ + Create",
        "square+options" => "□ + Options",
        "square+ps" => "□ + PS",
        "square+mute" => "□ + Mute",
        "square+touch_click" => "□ + клик тачпада",
        _ => return None,
    })
}

/// Label of a touchpad swipe paired with a held Arrow key.
fn swipe_input_label(row: usize, g: Gesture) -> Option<&'static str> {
    Some(match (row, g) {
        (1, Gesture::UpDown) => "↓ + свайп ↑↓ (свернуть окна)",
        (0, Gesture::UpDown) => "↑ + свайп ↑↓ (развернуть окна)",
        (0, Gesture::Up) => "↑ + свайп ↑ (громкость +)",
        (0, Gesture::Down) => "↑ + свайп ↓ (громкость −)",
        (0, Gesture::Left) => "↑ + свайп ← (пред. трек)",
        (0, Gesture::Right) => "↑ + свайп → (след. трек)",
        (1, Gesture::Up) => "↓ + свайп ↑ (скриншот)",
        (1, Gesture::Left) => "↓ + свайп ← (пред. стол)",
        (1, Gesture::Right) => "↓ + свайп → (след. стол)",
        (2, Gesture::UpDown) => "← + свайп ↑↓ (обзор задач)",
        (2, Gesture::Left) => "← + свайп ← (пред. стол)",
        (3, Gesture::Right) => "→ + свайп → (след. стол)",
        _ => return None,
    })
}

/// Velocity of the tester window for a normalized left-stick vector
/// (x right, y down, each −1..1), in virtual-screen pixels per second.
fn tester_move_velocity(nx: f64, ny: f64) -> (f64, f64) {
    let mag = nx.hypot(ny);
    if mag <= TESTER_STICK_DEADZONE || mag <= 0.0 {
        return (0.0, 0.0);
    }
    let scaled = ((mag - TESTER_STICK_DEADZONE) / (1.0 - TESTER_STICK_DEADZONE)).clamp(0.0, 1.0);
    let speed = TESTER_STICK_SPEED * scaled.powf(TESTER_STICK_CURVE);
    (nx / mag * speed, ny / mag * speed)
}

// ---------------------------------------------------------------------------
// Pure helpers
// ---------------------------------------------------------------------------

fn read_arrows() -> [bool; 4] {
    let vks = [0x26u16, 0x28, 0x25, 0x27];
    let mut out = [false; 4];
    for (i, vk) in vks.iter().enumerate() {
        let state = unsafe { GetAsyncKeyState(*vk as i32) };
        out[i] = (state as u16) & 0x8000 != 0;
    }
    out
}

fn is_win_combo(name: &str) -> bool {
    matches!(
        name,
        "screenshot" | "desktop_prev" | "desktop_next" | "task_view" | "minimize_window"
    )
}

pub fn normalize_axis(raw: u8) -> f64 {
    ((raw as f64 - 128.0) / 127.0).clamp(-1.0, 1.0)
}

fn stick_target(nx: f64, ny: f64, base: &BaseSettings) -> (f64, f64) {
    let dz = (base.stick_deadzone as f64).clamp(0.0, 0.95);
    let mag = nx.hypot(ny);
    if mag <= dz || mag <= 0.0 {
        return (0.0, 0.0);
    }
    let scaled = ((mag - dz) / (1.0 - dz)).clamp(0.0, 1.0);
    let speed = base.stick_speed.max(0.0) as f64 * scaled.powf(base.stick_curve.max(0.1) as f64);
    // RC9.6: deflection boost — small tilts stay precise, full deflection is
    // up to stick_boost_max times faster (strength = 0 disables it).
    let strength = base.stick_boost_strength.max(0.0) as f64;
    let boost = if strength > 0.0 {
        let max_boost = (base.stick_boost_max as f64).max(1.0);
        let exp = (base.stick_boost_exp as f64).max(0.1);
        (1.0 + strength * scaled.powf(exp)).clamp(1.0, max_boost)
    } else {
        1.0
    };
    let speed = speed * boost;
    (nx / mag * speed, ny / mag * speed)
}

fn axis_shape(n: f64, dz: f64, exp: f64) -> f64 {
    let a = n.abs();
    if a <= dz || dz >= 0.999 {
        return 0.0;
    }
    let scaled = ((a - dz) / (1.0 - dz)).clamp(0.0, 1.0);
    n.signum() * scaled.powf(exp.max(0.1))
}

/// Whether the gyro activation control is held for the active profile.
/// Digital trigger thresholds follow the profile's own L2/R2 thresholds.
fn gyro_activation_held(st: &ControllerState, activation: GyroActivation, p: &Profile) -> bool {
    match activation {
        GyroActivation::Always => true,
        GyroActivation::L2 => st.l2 >= p.l2_threshold || st.l2_digital,
        GyroActivation::R2 => st.r2 >= p.r2_threshold || st.r2_digital,
        GyroActivation::L1 => st.l1,
        GyroActivation::R1 => st.r1,
        GyroActivation::L3 => st.l3,
        GyroActivation::R3 => st.r3,
        GyroActivation::TouchpadClick => st.touchpad_click,
    }
}

pub fn accel_boost(speed: f64, ref_speed: f64, strength: f64, max_boost: f64, exp: f64) -> f64 {
    let cap = max_boost.max(1.0);
    if strength <= 0.0 || speed <= 0.0 {
        return 1.0;
    }
    let ratio = speed / ref_speed.max(1.0);
    (1.0 + strength * ratio.powf(exp.max(0.05))).clamp(1.0, cap)
}

fn smoothing_alpha(dt: f64, tau_ms: f64) -> f64 {
    if tau_ms <= 0.05 {
        return 1.0;
    }
    if dt <= 0.0 {
        return 0.0;
    }
    1.0 - (-dt / (tau_ms / 1000.0)).exp()
}

fn primary_touch(touch: &[TouchPoint; 2]) -> Option<(usize, u16, u16)> {
    if touch[0].active {
        Some((0, touch[0].x, touch[0].y))
    } else if touch[1].active {
        Some((1, touch[1].x, touch[1].y))
    } else {
        None
    }
}

fn accumulate_wheel(acc: f64, rate_notches_s: f64, dt: f64) -> f64 {
    if rate_notches_s == 0.0 {
        return acc;
    }
    let mut acc = if acc != 0.0 && acc.signum() != rate_notches_s.signum() {
        0.0
    } else {
        acc
    };
    acc += rate_notches_s * FULL_WHEEL_CHUNK * dt;
    acc.clamp(-WHEEL_ACC_CAP, WHEEL_ACC_CAP)
}

fn take_wheel_chunk(acc: &mut f64, chunk: f64) -> Option<i32> {
    if acc.abs() + 1e-9 >= chunk {
        let sign = acc.signum();
        *acc -= sign * chunk;
        Some((sign * chunk).round() as i32)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inject2::{VK_ESCAPE, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_TAB};
    use crate::model::ConfigV2;

    #[derive(Clone, Debug, PartialEq)]
    enum Ev {
        Move(i32, i32, CursorModeV2),
        Mouse(MouseButtonName, bool),
        Wheel(bool, i32),
        WheelMod(u16, i32),
        Key(u16, bool),
        Launch(String),
        System(String),
        Doom,
        LaunchDoom,
        CloseDoom,
        DoomState(DoomOutput),
        ReleaseAll,
    }

    #[derive(Default)]
    struct MockSink {
        events: Vec<Ev>,
        /// Input-tester overlay reporting (kept separate from `events` so
        /// existing action-sequence tests stay unchanged).
        inputs: Vec<&'static str>,
        drag: Vec<(bool, f32, f32)>,
        /// Legacy gamepad bridge calls: (enabled, mapped payload).
        pads: Vec<(bool, Option<crate::driver::DsmGamepadInput>)>,
    }

    impl Sink for MockSink {
        fn move_cursor(&mut self, dx: i32, dy: i32, mode: CursorModeV2) {
            self.events.push(Ev::Move(dx, dy, mode));
        }
        fn mouse_button(&mut self, button: MouseButtonName, down: bool) {
            self.events.push(Ev::Mouse(button, down));
        }
        fn wheel(&mut self, vertical: bool, delta: i32) {
            self.events.push(Ev::Wheel(vertical, delta));
        }
        fn wheel_mod(&mut self, vk: u16, delta: i32) {
            self.events.push(Ev::WheelMod(vk, delta));
        }
        fn key(&mut self, vk: u16, down: bool) {
            self.events.push(Ev::Key(vk, down));
        }
        fn launch(&mut self, target: &str) {
            self.events.push(Ev::Launch(target.to_string()));
        }
        fn system(&mut self, name: &str) {
            self.events.push(Ev::System(name.to_string()));
        }
        fn doom(&mut self) {
            self.events.push(Ev::Doom);
        }
        fn launch_doom(&mut self) {
            self.events.push(Ev::LaunchDoom);
        }
        fn close_doom(&mut self) {
            self.events.push(Ev::CloseDoom);
        }
        fn doom_state(&mut self, out: &DoomOutput, _settings: &DoomSettings) {
            self.events.push(Ev::DoomState(out.clone()));
        }
        fn release_all(&mut self) {
            self.events.push(Ev::ReleaseAll);
        }
        fn note_input(&mut self, label: &'static str) {
            self.inputs.push(label);
        }
        fn tester_drag(&mut self, active: bool, vx: f32, vy: f32) {
            self.drag.push((active, vx, vy));
        }
        fn virtual_gamepad(&mut self, state: Option<&ControllerState>, enabled: bool) {
            self.pads
                .push((enabled, state.map(crate::driver::gamepad_from_state)));
        }
    }

    struct Rig {
        engine: Engine,
        sink: MockSink,
        t0: Instant,
        cfg: ConfigV2,
        mode: Mode,
        profile_id: Option<String>,
    }

    impl Rig {
        fn new(profile: &str) -> Self {
            let cfg = ConfigV2::default();
            let mut r = Self {
                engine: Engine::new(),
                sink: MockSink::default(),
                t0: Instant::now(),
                cfg,
                mode: Mode::Normal,
                profile_id: Some(profile.to_string()),
            };
            r.tick_at(0, &neutral());
            r.tick_at(2, &neutral());
            r.sink.events.clear();
            r
        }

        fn tick_at(&mut self, ms: u64, st: &ControllerState) {
            self.tick_mode(ms, st, self.mode);
        }

        fn tick_mode(&mut self, ms: u64, st: &ControllerState, mode: Mode) {
            let now = self.t0 + Duration::from_millis(ms);
            let cfg = self.cfg.clone();
            let profile = self
                .profile_id
                .as_deref()
                .and_then(|id| cfg.find_profile(id))
                .cloned();
            self.engine
                .tick(now, Some(st), &cfg, mode, profile.as_ref(), false, &mut self.sink);
        }

        fn tick_ui(&mut self, ms: u64, st: &ControllerState, ui_focused: bool) {
            let now = self.t0 + Duration::from_millis(ms);
            let cfg = self.cfg.clone();
            let profile = self
                .profile_id
                .as_deref()
                .and_then(|id| cfg.find_profile(id))
                .cloned();
            self.engine
                .tick(now, Some(st), &cfg, self.mode, profile.as_ref(), ui_focused, &mut self.sink);
        }

        fn tick_flags(&mut self, ms: u64, st: &ControllerState, flags: TickFlags) {
            let now = self.t0 + Duration::from_millis(ms);
            let cfg = self.cfg.clone();
            let profile = self
                .profile_id
                .as_deref()
                .and_then(|id| cfg.find_profile(id))
                .cloned();
            self.engine.tick_ex(
                now,
                Some(st),
                &cfg,
                self.mode,
                profile.as_ref(),
                false,
                flags,
                &mut self.sink,
            );
        }

        fn take(&mut self) -> Vec<Ev> {
            std::mem::take(&mut self.sink.events)
        }
    }

    fn neutral() -> ControllerState {
        ControllerState {
            lx: 128,
            ly: 128,
            rx: 128,
            ry: 128,
            transport: crate::dualsense::Transport::Usb,
            full: true,
            ..ControllerState::default()
        }
    }

    fn touch(x: u16, y: u16) -> TouchPoint {
        TouchPoint { active: true, id: 1, x, y }
    }

    /// Test helper that directly pushes an action through an action executor
    /// implemented via the same queueing helpers.
    fn rig_with_custom() -> ConfigV2 {
        ConfigV2::default()
    }

    #[test]
    fn defaults_hold_expected_bindings() {
        let cfg = rig_with_custom();
        let d = cfg.desktop_profile();
        // Schema v6 "Рабочий стол": × = LMB, ○ = RMB (context menu), △ = Esc.
        assert_eq!(d.binding("cross"), Action::mouse(MouseButtonName::Left, MouseMode::Hold));
        assert_eq!(d.binding("circle"), Action::mouse(MouseButtonName::Right, MouseMode::Hold));
        assert_eq!(d.binding("triangle"), Action::key(0x1B, &[]));
        assert_eq!(d.binding("square"), Action::Disabled);
        assert_eq!(d.binding("square+l1"), Action::key(0x43, &["ctrl"]));
        assert_eq!(d.binding("square+r1"), Action::key(0x56, &["ctrl"]));
        assert_eq!(d.binding("l2"), Action::launch("telegram"));
        assert_eq!(d.binding("r2"), Action::key_repeat(0x0D, &[]));
        assert_eq!(cfg.app.mouse_stick, MouseStick::Left);
        assert!(cfg.app.browser_gestures);
        let tg = cfg.find_profile("telegram").unwrap();
        assert_eq!(tg.scroll.mode, ScrollMode::Vertical);
        let desk = cfg.desktop_profile();
        assert_eq!(desk.scroll.mode, ScrollMode::Horizontal);
    }

    #[test]
    fn cross_is_lmb_hold_and_releases() {
        let mut r = Rig::new("desktop");
        let mut st = neutral();
        st.cross = true;
        r.tick_at(4, &st);
        assert_eq!(r.take(), vec![Ev::Mouse(MouseButtonName::Left, true)]);
        st.cross = false;
        r.tick_at(8, &st);
        assert_eq!(r.take(), vec![Ev::Mouse(MouseButtonName::Left, false)]);
    }

    #[test]
    fn square_is_a_function_key_without_bare_tap_and_chord_pastes() {
        let mut r = Rig::new("desktop");
        let mut st = neutral();
        st.square = true;
        r.tick_at(4, &st);
        st.square = false;
        r.tick_at(8, &st);
        for ms in (9..80).step_by(1) {
            r.tick_at(ms, &st);
        }
        assert!(r.take().is_empty(), "bare Square tap must do nothing by default");

        // Chord: Square + R1 -> Ctrl+V and no bare Square action.
        let mut r = Rig::new("desktop");
        let mut st = neutral();
        st.square = true;
        r.tick_at(4, &st);
        st.r1 = true;
        r.tick_at(8, &st);
        st.square = false;
        st.r1 = false;
        for ms in (9..90).step_by(1) {
            r.tick_at(ms, &st);
        }
        let ev = r.take();
        assert_eq!(
            ev,
            vec![
                Ev::Key(VK_LCONTROL, true),
                Ev::Key(0x56, true),
                Ev::Key(0x56, false),
                Ev::Key(VK_LCONTROL, false),
            ]
        );

        // Chord: Square + L1 -> Ctrl+C (copy), L1's Alt+Tab must not fire.
        let mut r = Rig::new("desktop");
        let mut st = neutral();
        st.square = true;
        r.tick_at(4, &st);
        st.l1 = true;
        r.tick_at(8, &st);
        st.square = false;
        st.l1 = false;
        for ms in (9..90).step_by(1) {
            r.tick_at(ms, &st);
        }
        assert_eq!(r.take(), ctrl_key(0x43));
    }

    #[test]
    fn r2_is_enter_with_repeat() {
        let mut r = Rig::new("desktop");
        let mut st = neutral();
        st.r2 = 200;
        r.tick_at(4, &st);
        for ms in (5..=460).step_by(2) {
            r.tick_at(ms, &st);
        }
        let keys: Vec<Ev> = r.take().into_iter().filter(|e| matches!(e, Ev::Key(0x0D, _))).collect();
        let downs = keys.iter().filter(|e| matches!(e, Ev::Key(_, true))).count();
        assert!(downs >= 3, "downs={downs}, {keys:?}");
    }

    #[test]
    fn l2_threshold_launches_telegram_once() {
        let mut r = Rig::new("desktop");
        let mut st = neutral();
        st.l2 = 50;
        r.tick_at(4, &st);
        assert!(r.take().is_empty());
        st.l2 = 120;
        r.tick_at(8, &st);
        r.tick_at(12, &st);
        assert_eq!(r.take(), vec![Ev::Launch("telegram".into())]);
    }

    #[test]
    fn left_stick_moves_cursor_analog() {
        let mut r = Rig::new("desktop");
        let mut st = neutral();
        st.lx = 255;
        let mut total = 0i32;
        for ms in (4..=304).step_by(4) {
            r.tick_at(ms, &st);
            for e in r.take() {
                if let Ev::Move(dx, _, _) = e {
                    total += dx;
                }
            }
        }
        // Full deflection includes the RC9.6 boost (default ×1.5 at the edge).
        assert!(total > 100 && total < 800, "total={total}");
    }

    #[test]
    fn right_stick_is_horizontal_only_on_desktop() {
        let mut r = Rig::new("desktop");
        let mut st = neutral();
        st.rx = 255;
        st.ry = 0; // vertical component must be ignored on desktop (horizontal mode)
        let mut events = Vec::new();
        for ms in (4..=504).step_by(4) {
            r.tick_at(ms, &st);
            events.extend(r.take());
        }
        assert!(events.iter().any(|e| matches!(e, Ev::Wheel(false, d) if *d > 0)), "{events:?}");
        assert!(!events.iter().any(|e| matches!(e, Ev::Wheel(true, _))), "{events:?}");
        assert!(!events.iter().any(|e| matches!(e, Ev::Move(..))), "{events:?}");
    }

    #[test]
    fn telegram_profile_scrolls_vertically() {
        let mut r = Rig::new("telegram");
        let mut st = neutral();
        st.ry = 0; // stick up -> wheel up (positive)
        let mut events = Vec::new();
        for ms in (4..=604).step_by(4) {
            r.tick_at(ms, &st);
            events.extend(r.take());
        }
        assert!(events.iter().any(|e| matches!(e, Ev::Wheel(true, d) if *d > 0)), "{events:?}");
        assert!(!events.iter().any(|e| matches!(e, Ev::Wheel(false, _))), "{events:?}");
    }

    #[test]
    fn scroll_reversal_does_not_linger() {
        let mut r = Rig::new("desktop");
        let mut st = neutral();
        st.rx = 0;
        for ms in (4..=304).step_by(4) {
            r.tick_at(ms, &st);
        }
        let _ = r.take();
        st.rx = 255;
        let mut events = Vec::new();
        for ms in (308..=608).step_by(4) {
            r.tick_at(ms, &st);
            events.extend(r.take());
        }
        let wheels: Vec<i32> = events
            .iter()
            .filter_map(|e| match e {
                Ev::Wheel(false, d) => Some(*d),
                _ => None,
            })
            .collect();
        assert!(!wheels.is_empty() && wheels.iter().all(|d| *d > 0), "{wheels:?}");
    }

    #[test]
    fn stick_boost_keeps_fine_control_and_accelerates_full_deflection() {
        let base = BaseSettings::default();
        let (fx, _) = stick_target(1.0, 0.0, &base);
        let expected_full = base.stick_speed as f64 * (1.0 + base.stick_boost_strength as f64).min(base.stick_boost_max as f64);
        assert!((fx - expected_full).abs() < 1e-6, "full={fx} expected={expected_full}");
        // A small deflection (just above the deadzone) gets a much smaller
        // boost factor than full deflection: precision is preserved.
        let mut no_boost = base.clone();
        no_boost.stick_boost_strength = 0.0;
        let (small, _) = stick_target(0.25, 0.0, &base);
        let (small_ref, _) = stick_target(0.25, 0.0, &no_boost);
        assert!(small > small_ref && small / small_ref < 1.15, "small={small} ref={small_ref}");
        // Disabling the boost reproduces the old curve exactly; clamped
        // settings keep insane values finite and bounded.
        let (full_ref, _) = stick_target(1.0, 0.0, &no_boost);
        assert!((full_ref - base.stick_speed as f64).abs() < 1e-6);
        let mut wild = base.clone();
        wild.stick_boost_strength = 99.0;
        wild.stick_boost_max = 99.0;
        wild.stick_boost_exp = 99.0;
        let wild = wild.clamped();
        assert_eq!((wild.stick_boost_strength, wild.stick_boost_max, wild.stick_boost_exp), (3.0, 4.0, 4.0));
    }

    #[test]
    fn touchpad_fast_finger_accelerates_more_than_slow() {
        fn move_by(step: u16, gap_ms: u64) -> i32 {
            let mut r = Rig::new("desktop");
            let mut x = 500u16;
            let mut total = 0;
            let st0 = neutral();
            for ms in (4..=gap_ms).step_by(4) {
                r.tick_at(ms, &st0);
            }
            let _ = r.take();
            let mut t = gap_ms + 4;
            let mut st = st0;
            for _ in 0..8 {
                x += step;
                st.touch[0] = touch(x, 300);
                r.tick_at(t, &st);
                for e in r.take() {
                    if let Ev::Move(dx, _, _) = e {
                        total += dx;
                    }
                }
                t += gap_ms;
            }
            total
        }
        let slow = move_by(10, 40);
        let fast = move_by(80, 16);
        assert!(slow > 0 && fast > slow * 2, "slow={slow} fast={fast}");
    }

    #[test]
    fn handoff_mode_only_system_shortcuts() {
        let mut r = Rig::new("desktop");
        r.mode = Mode::Handoff;
        let mut st = neutral();
        st.cross = true;
        st.lx = 255;
        st.rx = 255;
        for ms in (4..=204).step_by(4) {
            r.tick_mode(ms, &st, Mode::Handoff);
        }
        let ev = r.take();
        assert!(!ev.iter().any(|e| matches!(e, Ev::Move(..) | Ev::Mouse(..) | Ev::Wheel(..))), "{ev:?}");
    }

    #[test]
    fn l3_r3_hold_sends_alt_enter_once_in_handoff() {
        let mut r = Rig::new("desktop");
        r.mode = Mode::Handoff;
        let mut st = neutral();
        st.l3 = true;
        st.r3 = true;
        for ms in (4..=80).step_by(4) {
            r.tick_mode(ms, &st, Mode::Handoff);
        }
        r.take();
        for ms in (84..=300).step_by(4) {
            r.tick_mode(ms, &st, Mode::Handoff);
        }
        let ev = r.take();
        assert_eq!(ev, vec![Ev::System("alt_enter".into())]);
    }

    #[test]
    fn swipe_detector_recognizes_single_and_zigzag() {
        // Direct detector tests with synthetic touch samples.
        let mut d = SwipeDetector::default();
        let t0 = Instant::now();
        let arrows = [false, true, false, false]; // Arrow Down held
        let mut touch_st = [TouchPoint::default(); 2];
        touch_st[0] = TouchPoint { active: true, id: 1, x: 500, y: 500 };
        // Arrow was already held on the previous tick when the touch starts.
        assert!(d.feed(t0, &touch_st, arrows, arrows).is_none());
        // Move up to y=100 (swipe up) then release.
        let tc = t0 + Duration::from_millis(80);
        touch_st[0].y = 100;
        assert!(d.feed(tc, &touch_st, arrows, arrows).is_none());
        touch_st[0] = TouchPoint::default();
        let rel = t0 + Duration::from_millis(150);
        let out = d.feed(rel, &touch_st, arrows, arrows);
        assert_eq!(out, Some((1, Gesture::Up)));

        // Zigzag up+down.
        let mut d = SwipeDetector::default();
        let t0 = Instant::now();
        touch_st[0] = TouchPoint { active: true, id: 1, x: 500, y: 700 };
        assert!(d.feed(t0, &touch_st, arrows, arrows).is_none());
        touch_st[0].y = 300;
        assert!(d.feed(t0 + Duration::from_millis(100), &touch_st, arrows, arrows).is_none());
        touch_st[0].y = 700;
        assert!(d.feed(t0 + Duration::from_millis(220), &touch_st, arrows, arrows).is_none());
        touch_st[0] = TouchPoint::default();
        let rel = t0 + Duration::from_millis(300);
        let out = d.feed(rel, &touch_st, arrows, arrows);
        assert_eq!(out, Some((1, Gesture::UpDown)));
    }

    #[test]
    fn swipe_requires_arrow_held_before_touch() {
        let mut d = SwipeDetector::default();
        let t0 = Instant::now();
        let arrows = [true, false, false, false];
        let no = [false; 4];
        let mut touch_st = [TouchPoint::default(); 2];
        touch_st[0] = TouchPoint { active: true, id: 1, x: 500, y: 300 };
        // Touch starts before the arrow is held: not armed.
        assert!(d.feed(t0, &touch_st, no, no).is_none());
        touch_st[0].y = 800;
        assert!(d.feed(t0 + Duration::from_millis(100), &touch_st, arrows, no).is_none());
        touch_st[0] = TouchPoint::default();
        assert!(d.feed(t0 + Duration::from_millis(150), &touch_st, arrows, arrows).is_none());
    }

    #[test]
    fn konami_sequence_triggers_doom_and_is_reset_by_errors() {
        if read_arrows() != [false; 4] {
            return; // Requires no physical arrow keys held while testing.
        }
        let mut r = Rig::new("desktop");
        // Short sequence: ↑ ↑ ↓ ↓ ← → ← → × (ends with Cross only).
        let seq: &[fn(&mut ControllerState)] = &[
            |s| s.dpad_up = true,
            |s| s.dpad_up = true,
            |s| s.dpad_down = true,
            |s| s.dpad_down = true,
            |s| s.dpad_left = true,
            |s| s.dpad_right = true,
            |s| s.dpad_left = true,
            |s| s.dpad_right = true,
            |s| s.cross = true,
        ];
        fn press(r: &mut Rig, t: &mut u64, set: impl Fn(&mut ControllerState)) {
            let mut st = neutral();
            set(&mut st);
            let now = r.t0 + Duration::from_millis(*t);
            let cfg = r.cfg.clone();
            let p = cfg.find_profile("desktop").cloned();
            r.engine
                .tick(now, Some(&st), &cfg, Mode::Normal, p.as_ref(), true, &mut r.sink);
            *t += 40;
            // Release tick: edges require a release between presses.
            let rel = neutral();
            let now = r.t0 + Duration::from_millis(*t);
            r.engine
                .tick(now, Some(&rel), &cfg, Mode::Normal, p.as_ref(), true, &mut r.sink);
            *t += 30;
        }
        let tick = |r: &mut Rig, t: u64, st: &ControllerState| {
            let now = r.t0 + Duration::from_millis(t);
            let cfg = r.cfg.clone();
            let p = cfg.find_profile("desktop").cloned();
            r.engine
                .tick(now, Some(st), &cfg, Mode::Normal, p.as_ref(), true, &mut r.sink);
        };
        let mut t = 4u64;
        // First a wrong attempt: Up, Up, Down, Down, Left, Triangle -> reset.
        for set in &seq[..5] {
            press(&mut r, &mut t, *set);
        }
        press(&mut r, &mut t, |s| s.triangle = true);
        r.take();

        for set in seq {
            press(&mut r, &mut t, *set);
        }
        let t_seq_end = t;
        let ev = r.take();
        assert!(ev.contains(&Ev::Doom), "{ev:?}");
        // The final Cross must start the sequence, not click the settings page.
        assert!(!ev.iter().any(|e| matches!(e, Ev::Mouse(..))), "Cross click leaked: {ev:?}");
        assert!(!ev.contains(&Ev::LaunchDoom), "must wait for the 2 s tune first");

        // During the retro splash/tune DOOM is not launched yet.
        tick(&mut r, t_seq_end + 1000, &neutral());
        assert!(!r.take().contains(&Ev::LaunchDoom));
        tick(&mut r, t_seq_end + 2600, &neutral());
        assert!(!r.take().contains(&Ev::LaunchDoom), "splash still playing at 2.6 s");

        // After ~2.7 s DOOM launches automatically — no side buttons needed.
        tick(&mut r, t_seq_end + 2800, &neutral());
        let ev = r.take();
        assert!(ev.contains(&Ev::LaunchDoom), "DOOM did not auto-launch: {ev:?}");
        assert!(r.engine.doom_arm_at.is_none());

        // Side buttons after the sequence keep their normal bindings; in
        // particular the launch does not require or suppress L1/R1/L2/R2.
        let mut st = neutral();
        st.l1 = true;
        tick(&mut r, t_seq_end + 2900, &st);
        for ms in (2910..3000).step_by(5) {
            tick(&mut r, t_seq_end + ms, &neutral());
        }
        let ev = r.take();
        assert!(ev.iter().any(|e| matches!(e, Ev::Key(..))), "L1 should still work: {ev:?}");
    }

    #[test]
    fn circle_is_rmb_triangle_escape_and_l1_alt_tab_taps() {
        // Desktop profile (schema v6): ○ = right mouse button hold.
        let mut r = Rig::new("desktop");
        let mut st = neutral();
        st.circle = true;
        r.tick_at(4, &st);
        assert_eq!(r.take(), vec![Ev::Mouse(MouseButtonName::Right, true)]);
        r.tick_at(8, &neutral());
        assert_eq!(r.take(), vec![Ev::Mouse(MouseButtonName::Right, false)]);

        // △ = cancel → Esc tap on the desktop profile.
        let mut st = neutral();
        st.triangle = true;
        r.tick_at(12, &st);
        r.tick_at(16, &neutral());
        for ms in (18..70).step_by(2) {
            r.tick_at(ms, &neutral());
        }
        let keys: Vec<Ev> = r.take().into_iter().filter(|e| matches!(e, Ev::Key(..))).collect();
        assert_eq!(keys, vec![Ev::Key(VK_ESCAPE, true), Ev::Key(VK_ESCAPE, false)]);

        // Browser profiles keep the common v4 layer: ○ = Esc tap.
        let mut r = Rig::new("browser");
        let mut st = neutral();
        st.circle = true;
        r.tick_at(4, &st);
        r.tick_at(8, &neutral());
        for ms in (10..60).step_by(2) {
            r.tick_at(ms, &neutral());
        }
        let keys: Vec<Ev> = r.take().into_iter().filter(|e| matches!(e, Ev::Key(..))).collect();
        assert_eq!(keys, vec![Ev::Key(VK_ESCAPE, true), Ev::Key(VK_ESCAPE, false)]);

        // L1 = Alt+Tab.
        let mut r = Rig::new("desktop");
        let mut st = neutral();
        st.l1 = true;
        r.tick_at(4, &st);
        r.tick_at(8, &neutral());
        for ms in (10..90).step_by(2) {
            r.tick_at(ms, &neutral());
        }
        let keys: Vec<Ev> = r.take().into_iter().filter(|e| matches!(e, Ev::Key(..))).collect();
        assert_eq!(
            keys,
            vec![
                Ev::Key(crate::inject2::VK_LMENU, true),
                Ev::Key(VK_TAB, true),
                Ev::Key(VK_TAB, false),
                Ev::Key(crate::inject2::VK_LMENU, false),
            ]
        );
    }

    #[test]
    fn circle_is_right_mouse_button_on_desktop() {
        let mut r = Rig::new("desktop");
        let mut st = neutral();
        st.circle = true;
        r.tick_at(4, &st);
        assert_eq!(r.take(), vec![Ev::Mouse(MouseButtonName::Right, true)]);
        r.tick_at(8, &neutral());
        assert_eq!(r.take(), vec![Ev::Mouse(MouseButtonName::Right, false)]);
    }

    #[test]
    fn every_remaining_button_can_be_bound() {
        let sources = [
            "l3", "r3", "create", "options", "ps", "mute", "touch_click",
            "dpad_up", "dpad_down", "dpad_left", "dpad_right",
        ];
        for src in sources {
            let mut r = Rig::new("desktop");
            r.cfg
                .find_profile_mut("desktop")
                .unwrap()
                .bindings
                .insert(src.to_string(), Action::launch("telegram"));
            let mut st = neutral();
            match src {
                "l3" => st.l3 = true,
                "r3" => st.r3 = true,
                "create" => st.create = true,
                "options" => st.options = true,
                "ps" => st.ps = true,
                "mute" => st.mute = true,
                "touch_click" => st.touchpad_click = true,
                "dpad_up" => st.dpad_up = true,
                "dpad_down" => st.dpad_down = true,
                "dpad_left" => st.dpad_left = true,
                "dpad_right" => st.dpad_right = true,
                _ => unreachable!(),
            }
            r.tick_at(4, &st);
            let ev = r.take();
            assert!(ev.contains(&Ev::Launch("telegram".into())), "{src}: {ev:?}");
            r.tick_at(8, &neutral());
        }
    }

    #[test]
    fn system_gesture_matrix_maps_to_expected_actions() {
        let cases: &[(usize, Gesture, &str)] = &[
            (1, Gesture::UpDown, "minimize_all"),
            (0, Gesture::UpDown, "restore_all"),
            (0, Gesture::Up, "volume_up"),
            (0, Gesture::Down, "volume_down"),
            (0, Gesture::Left, "media_prev"),
            (0, Gesture::Right, "media_next"),
            (1, Gesture::Up, "screenshot"),
            (1, Gesture::Left, "desktop_prev"),
            (1, Gesture::Right, "desktop_next"),
            (2, Gesture::UpDown, "task_view"),
            (2, Gesture::Left, "desktop_prev"),
            (3, Gesture::Right, "desktop_next"),
        ];
        for (row, gesture, expected) in cases {
            let mut r = Rig::new("desktop");
            r.engine.system_gesture(*row, *gesture, &mut r.sink);
            assert_eq!(r.take(), vec![Ev::System((*expected).to_string())], "row={row} g={gesture:?}");
        }
        // Free slots do nothing.
        for (row, gesture) in [(1, Gesture::Down), (3, Gesture::Left), (2, Gesture::Up)] {
            let mut r = Rig::new("desktop");
            r.engine.system_gesture(row, gesture, &mut r.sink);
            assert!(r.take().is_empty(), "row={row} g={gesture:?}");
        }
    }

    // ---- v4 layout, mouse stick and browser gestures ----

    /// Hold □ in `profile`, draw the given stick segments (lx, ly, ms), then
    /// release □ on a neutral stick and drain the queued shortcut.
    fn gesture_events(profile: &str, steps: &[(u8, u8, u64)]) -> Vec<Ev> {
        let mut r = Rig::new(profile);
        let mut t = 4u64;
        let mut st = neutral();
        st.square = true;
        r.tick_at(t, &st);
        t += 4;
        for _ in 0..4 {
            r.tick_at(t, &st);
            t += 4;
        }
        for &(lx, ly, ms) in steps {
            let mut s = st;
            s.lx = lx;
            s.ly = ly;
            let end = t + ms;
            while t < end {
                r.tick_at(t, &s);
                t += 4;
            }
        }
        r.tick_at(t, &neutral());
        t += 4;
        for _ in 0..45 {
            r.tick_at(t, &neutral());
            t += 4;
        }
        r.take()
    }

    fn alt_key(vk: u16) -> Vec<Ev> {
        vec![Ev::Key(VK_LMENU, true), Ev::Key(vk, true), Ev::Key(vk, false), Ev::Key(VK_LMENU, false)]
    }

    fn ctrl_key(vk: u16) -> Vec<Ev> {
        vec![Ev::Key(VK_LCONTROL, true), Ev::Key(vk, true), Ev::Key(vk, false), Ev::Key(VK_LCONTROL, false)]
    }

    #[test]
    fn browser_gestures_map_to_yandex_shortcuts() {
        assert_eq!(gesture_events("browser", &[(0, 128, 120)]), alt_key(0x25));
        assert_eq!(gesture_events("browser", &[(255, 128, 120)]), alt_key(0x27));
        assert_eq!(
            gesture_events("browser", &[(255, 128, 120), (0, 128, 120)]),
            vec![
                Ev::Key(VK_LCONTROL, true),
                Ev::Key(VK_LSHIFT, true),
                Ev::Key(0x54, true),
                Ev::Key(0x54, false),
                Ev::Key(VK_LSHIFT, false),
                Ev::Key(VK_LCONTROL, false),
            ]
        );
        assert_eq!(gesture_events("browser", &[(128, 255, 120), (255, 128, 120)]), ctrl_key(0x57));
        assert_eq!(
            gesture_events("browser", &[(128, 255, 120), (128, 0, 120)]),
            vec![Ev::Key(0x74, true), Ev::Key(0x74, false)]
        );
        assert_eq!(gesture_events("browser", &[(128, 0, 120)]), ctrl_key(0x54));
        // The ЯНДЕКС preset profile carries the same gesture set.
        assert_eq!(gesture_events("yandex", &[(128, 255, 120), (255, 128, 120)]), ctrl_key(0x57));
    }

    #[test]
    fn browser_gesture_is_all_or_nothing() {
        let cases: &[&[(u8, u8, u64)]] = &[
            // too-short first segment (↓ 40 ms then ↑): never degrades to Ctrl+T
            &[(128, 255, 40), (128, 0, 120)],
            // too-short first segment (→ 30 ms then ←): never degrades to Alt+Left
            &[(255, 128, 30), (0, 128, 120)],
            // two separate right flicks (R, neutral, R) must not collapse to [R]
            &[(255, 128, 120), (128, 128, 40), (255, 128, 120)],
            // 45° diagonal only: no direction
            &[(210, 210, 150)],
            // ↓ then ← is not a gesture
            &[(128, 255, 120), (0, 128, 120)],
            // gesture longer than 2 s is rejected
            &[(255, 128, 2150)],
        ];
        for steps in cases {
            let ev = gesture_events("browser", steps);
            assert!(ev.is_empty(), "steps={steps:?} produced {ev:?}");
        }
    }

    #[test]
    fn browser_square_chords_suppress_partner_bindings() {
        // □ + R1 → only Ctrl+V; R1's own Ctrl+T must not fire.
        let mut r = Rig::new("browser");
        let mut st = neutral();
        st.square = true;
        r.tick_at(4, &st);
        st.r1 = true;
        r.tick_at(8, &st);
        st.square = false;
        st.r1 = false;
        for ms in (9..130).step_by(1) {
            r.tick_at(ms, &st);
        }
        assert_eq!(r.take(), ctrl_key(0x56));

        // □ + D-pad ↓ → minimize_window only; D-pad ↓'s PageDown must not fire.
        let mut r = Rig::new("browser");
        let mut st = neutral();
        st.square = true;
        r.tick_at(4, &st);
        st.dpad_down = true;
        r.tick_at(8, &st);
        st.square = false;
        st.dpad_down = false;
        for ms in (9..60).step_by(1) {
            r.tick_at(ms, &st);
        }
        assert_eq!(r.take(), vec![Ev::System("minimize_window".into())]);

        // □ + L1 → Ctrl+C only; L1's own Alt+Tab (browser profile) must not fire.
        let mut r = Rig::new("browser");
        let mut st = neutral();
        st.square = true;
        r.tick_at(4, &st);
        st.l1 = true;
        r.tick_at(8, &st);
        st.square = false;
        st.l1 = false;
        for ms in (9..130).step_by(1) {
            r.tick_at(ms, &st);
        }
        assert_eq!(r.take(), ctrl_key(0x43));
    }

    #[test]
    fn browser_gesture_claim_blocks_stray_chords() {
        let mut r = Rig::new("browser");
        let mut t = 4u64;
        let mut st = neutral();
        st.square = true;
        r.tick_at(t, &st);
        t += 4;
        for _ in 0..4 {
            r.tick_at(t, &st);
            t += 4;
        }
        st.lx = 255;
        for _ in 0..30 {
            r.tick_at(t, &st);
            t += 4;
        }
        st.r1 = true; // stray R1 while the gesture is in progress
        for _ in 0..4 {
            r.tick_at(t, &st);
            t += 4;
        }
        r.tick_at(t, &neutral());
        t += 4;
        for _ in 0..45 {
            r.tick_at(t, &neutral());
            t += 4;
        }
        assert_eq!(r.take(), alt_key(0x27));
    }

    #[test]
    fn browser_gestures_need_browser_profile_focus_and_setting() {
        // Desktop profile: □ + stick never fires a shortcut; the cursor moves.
        let ev = gesture_events("desktop", &[(255, 128, 120)]);
        assert!(!ev.iter().any(|e| matches!(e, Ev::Key(..))), "{ev:?}");
        assert!(ev.iter().any(|e| matches!(e, Ev::Move(..))), "{ev:?}");

        // Settings UI focused: gestures are off so they can never hit the browser tab.
        let mut r = Rig::new("browser");
        let mut t = 4u64;
        let mut st = neutral();
        st.square = true;
        r.tick_ui(t, &st, true);
        t += 4;
        for _ in 0..4 {
            r.tick_ui(t, &st, true);
            t += 4;
        }
        st.lx = 255;
        for _ in 0..30 {
            r.tick_ui(t, &st, true);
            t += 4;
        }
        r.tick_ui(t, &neutral(), true);
        t += 4;
        for _ in 0..45 {
            r.tick_ui(t, &neutral(), true);
            t += 4;
        }
        let ev = r.take();
        assert!(!ev.iter().any(|e| matches!(e, Ev::Key(..))), "{ev:?}");
        assert!(ev.iter().any(|e| matches!(e, Ev::Move(..))), "{ev:?}");

        // Feature switch off: same as a non-browser profile.
        let mut r = Rig::new("browser");
        r.cfg.app.browser_gestures = false;
        let mut t = 4u64;
        let mut st = neutral();
        st.square = true;
        r.tick_at(t, &st);
        t += 4;
        for _ in 0..4 {
            r.tick_at(t, &st);
            t += 4;
        }
        st.lx = 255;
        for _ in 0..30 {
            r.tick_at(t, &st);
            t += 4;
        }
        r.tick_at(t, &neutral());
        t += 4;
        for _ in 0..45 {
            r.tick_at(t, &neutral());
            t += 4;
        }
        let ev = r.take();
        assert!(!ev.iter().any(|e| matches!(e, Ev::Key(..))), "{ev:?}");
        assert!(ev.iter().any(|e| matches!(e, Ev::Move(..))), "{ev:?}");
    }

    #[test]
    fn square_custom_binding_still_fires_on_a_bare_tap() {
        let mut r = Rig::new("desktop");
        r.cfg
            .find_profile_mut("desktop")
            .unwrap()
            .bindings
            .insert("square".into(), Action::launch("telegram"));
        let mut st = neutral();
        st.square = true;
        r.tick_at(4, &st);
        r.tick_at(8, &neutral());
        assert_eq!(r.take(), vec![Ev::Launch("telegram".into())]);
    }

    #[test]
    fn mouse_stick_right_swaps_cursor_and_scroll() {
        // Right stick → cursor (Move); left stick → horizontal wheel.
        let mut r = Rig::new("desktop");
        r.cfg.app.mouse_stick = MouseStick::Right;
        let mut st = neutral();
        st.rx = 255;
        let mut events = Vec::new();
        for ms in (4..=304).step_by(4) {
            r.tick_at(ms, &st);
            events.extend(r.take());
        }
        assert!(events.iter().any(|e| matches!(e, Ev::Move(dx, _, _) if *dx > 0)), "{events:?}");
        assert!(!events.iter().any(|e| matches!(e, Ev::Wheel(..))), "{events:?}");

        let mut r = Rig::new("desktop");
        r.cfg.app.mouse_stick = MouseStick::Right;
        let mut st = neutral();
        st.lx = 255;
        let mut events = Vec::new();
        for ms in (4..=504).step_by(4) {
            r.tick_at(ms, &st);
            events.extend(r.take());
        }
        assert!(events.iter().any(|e| matches!(e, Ev::Wheel(false, d) if *d > 0)), "{events:?}");
        assert!(!events.iter().any(|e| matches!(e, Ev::Move(..))), "{events:?}");
    }

    #[test]
    fn abort_drops_held_state_without_reinjecting() {
        let mut r = Rig::new("desktop");
        let mut st = neutral();
        st.cross = true;
        r.tick_at(4, &st);
        assert_eq!(r.take(), vec![Ev::Mouse(MouseButtonName::Left, true)]);
        // Windows guard engages: engine drops state without calling the sink.
        r.engine.abort();
        // Still physically held on resume: only a ReleaseAll boundary, no new down.
        r.tick_at(8, &st);
        assert_eq!(r.take(), vec![Ev::ReleaseAll]);
        // Releasing the button after abort does not emit an unpaired mouse-up.
        r.tick_at(12, &neutral());
        assert!(r.take().is_empty());
        // A fresh press works normally again.
        st.cross = true;
        r.tick_at(16, &st);
        assert_eq!(r.take(), vec![Ev::Mouse(MouseButtonName::Left, true)]);
    }

    #[test]
    fn browser_gestures_always_use_left_stick() {
        // Even with cursor = right stick, the right thumb holds □, so gestures
        // are drawn with the left stick; the right stick is frozen meanwhile.
        let mut r = Rig::new("browser");
        r.cfg.app.mouse_stick = MouseStick::Right;
        let mut t = 4u64;
        let mut st = neutral();
        st.square = true;
        r.tick_at(t, &st);
        t += 4;
        for _ in 0..4 {
            r.tick_at(t, &st);
            t += 4;
        }
        st.rx = 255; // cursor stick deflected: must neither move nor gesture
        for _ in 0..30 {
            r.tick_at(t, &st);
            t += 4;
        }
        st.rx = 128;
        st.lx = 0; // left stick left → back
        for _ in 0..30 {
            r.tick_at(t, &st);
            t += 4;
        }
        r.tick_at(t, &neutral());
        t += 4;
        for _ in 0..45 {
            r.tick_at(t, &neutral());
            t += 4;
        }
        let ev = r.take();
        assert!(!ev.iter().any(|e| matches!(e, Ev::Move(..))), "{ev:?}");
        assert_eq!(ev, alt_key(0x25));
    }

    #[test]
    fn ctrl_wheel_horizontal_and_diagonal_scroll() {
        // Diagonal stick with Both + CtrlWheel: plain vertical wheel plus a
        // Ctrl+wheel packet for the horizontal axis, never HWHEEL.
        let mut r = Rig::new("desktop");
        {
            let sc = &mut r.cfg.find_profile_mut("desktop").unwrap().scroll;
            sc.mode = ScrollMode::Both;
            sc.h_mode = HWheelMode::CtrlWheel;
            sc.h_speed = 12.0;
            sc.v_speed = 9.0;
            sc.smooth = false;
        }
        let mut st = neutral();
        st.rx = 255; // right → horizontal right
        st.ry = 0; // up → vertical wheel up
        let mut events = Vec::new();
        for ms in (4..=704).step_by(4) {
            r.tick_at(ms, &st);
            events.extend(r.take());
        }
        assert!(
            events.iter().any(|e| matches!(e, Ev::WheelMod(vk, d) if *vk == 0xA2 && *d > 0)),
            "{events:?}"
        );
        assert!(
            events.iter().any(|e| matches!(e, Ev::Wheel(true, d) if *d > 0)),
            "{events:?}"
        );
        assert!(
            !events.iter().any(|e| matches!(e, Ev::Wheel(false, _))),
            "no native HWHEEL in CtrlWheel mode: {events:?}"
        );
        // Only the horizontal packet carries the Ctrl modifier.
        assert!(
            !events.iter().any(|e| matches!(e, Ev::WheelMod(vk, _) if *vk != 0xA2)),
            "{events:?}"
        );
    }

    #[test]
    fn ctrl_and_shift_wheel_modes_respect_scroll_axis_and_sign() {
        // Vertical-only profile ignores rx entirely, even with CtrlWheel selected.
        let mut r = Rig::new("desktop");
        {
            let sc = &mut r.cfg.find_profile_mut("desktop").unwrap().scroll;
            sc.mode = ScrollMode::Vertical;
            sc.h_mode = HWheelMode::CtrlWheel;
        }
        let mut st = neutral();
        st.rx = 255;
        st.ry = 255; // down → wheel down (negative)
        let mut events = Vec::new();
        for ms in (4..=504).step_by(4) {
            r.tick_at(ms, &st);
            events.extend(r.take());
        }
        assert!(!events.iter().any(|e| matches!(e, Ev::WheelMod(..))), "{events:?}");
        assert!(events.iter().any(|e| matches!(e, Ev::Wheel(true, d) if *d < 0)), "{events:?}");

        // ShiftWheel: stick right → Shift + wheel down (negative delta).
        let mut r = Rig::new("desktop");
        {
            let sc = &mut r.cfg.find_profile_mut("desktop").unwrap().scroll;
            sc.mode = ScrollMode::Horizontal;
            sc.h_mode = HWheelMode::ShiftWheel;
        }
        let mut st = neutral();
        st.rx = 255;
        let mut events = Vec::new();
        for ms in (4..=504).step_by(4) {
            r.tick_at(ms, &st);
            events.extend(r.take());
        }
        assert!(
            events.iter().any(|e| matches!(e, Ev::WheelMod(vk, d) if *vk == 0xA0 && *d < 0)),
            "{events:?}"
        );
        assert!(!events.iter().any(|e| matches!(e, Ev::Wheel(..))), "{events:?}");
    }

    // ---- input-tester overlay: move session + reported fronts ----

    fn armed() -> TickFlags {
        TickFlags {
            tester_move: true,
            ..TickFlags::default()
        }
    }

    fn combo_state(square: bool, l2: u8, lx: u8) -> ControllerState {
        let mut s = neutral();
        s.l1 = true;
        s.square = square;
        s.cross = true;
        s.l2 = l2;
        s.lx = lx;
        s
    }

    #[test]
    fn tester_move_velocity_shape() {
        assert_eq!(tester_move_velocity(0.0, 0.0), (0.0, 0.0));
        assert_eq!(tester_move_velocity(0.1, 0.0), (0.0, 0.0)); // inside deadzone
        let (vx, vy) = tester_move_velocity(1.0, 0.0);
        assert!((vx - TESTER_STICK_SPEED).abs() < 0.01 && vy.abs() < 0.01, "{vx} {vy}");
        let (dx, dy) = tester_move_velocity(-1.0, -1.0);
        assert!(dx < -500.0 && dy < -500.0 && (dx - dy).abs() < 0.01, "{dx} {dy}");
        let (sx, sy) = tester_move_velocity(0.5, 0.0);
        assert!(sx > 50.0 && sx < TESTER_STICK_SPEED && sy == 0.0, "{sx} {sy}");
    }

    #[test]
    fn tester_move_session_drags_with_combo_and_fires_nothing() {
        let mut r = Rig::new("desktop");
        r.take();
        r.sink.inputs.clear();
        r.sink.drag.clear();
        let st = combo_state(true, 200, 255);
        let mut t = 4u64;
        r.tick_flags(t, &st, armed()); // first session tick: profile layer pauses (ReleaseAll)
        r.take();
        while t < 124 {
            t += 10;
            r.tick_flags(t, &st, armed());
        }
        // t = 124 ms: 120 ms since the first held tick → drag starts.
        let last = *r.sink.drag.last().expect("drag velocity must be published at 120 ms");
        assert!(last.0 && last.1 > 800.0 && last.2.abs() < 0.01, "drag={last:?}");
        assert!(r.take().is_empty(), "profile layer must be paused during the move session");
        assert!(r.sink.inputs.is_empty());

        // L2 inside the hysteresis band keeps dragging; below the low threshold stops.
        let mut s = st;
        s.l2 = 80;
        t += 10;
        r.tick_flags(t, &s, armed());
        assert!(r.sink.drag.last().unwrap().0, "hysteresis should keep the drag");
        s.l2 = 50;
        t += 10;
        r.tick_flags(t, &s, armed());
        assert_eq!(*r.sink.drag.last().unwrap(), (false, 0.0, 0.0));
        // Still no Alt+Tab / Telegram / LMB while the combo was held.
        assert!(r.take().is_empty());
    }

    #[test]
    fn tester_move_debounce_missing_button_and_disarm() {
        // Short hold (<120 ms) never starts a drag.
        let mut r = Rig::new("desktop");
        let st = combo_state(true, 200, 128);
        let mut t = 4u64;
        r.tick_flags(t, &st, armed());
        r.take();
        for _ in 0..9 {
            t += 10;
            r.tick_flags(t, &st, armed()); // up to 94 ms
        }
        assert!(r.sink.drag.iter().all(|d| !d.0), "{:?}", r.sink.drag);
        assert!(r.take().is_empty());

        // Missing × never drags even after a long hold.
        let mut s = combo_state(true, 200, 255);
        s.cross = false;
        for _ in 0..25 {
            t += 10;
            r.tick_flags(t, &s, armed());
        }
        assert!(r.sink.drag.iter().all(|d| !d.0), "{:?}", r.sink.drag);
        assert!(r.take().is_empty());

        // Start a drag, then the 15 s session expires: the drag stops and the
        // profile layer re-latches without firing the still-held buttons.
        let st = combo_state(true, 200, 255);
        for _ in 0..14 {
            t += 10;
            r.tick_flags(t, &st, armed());
        }
        assert!(r.sink.drag.last().map(|d| d.0).unwrap_or(false), "{:?}", r.sink.drag);
        r.take();
        t += 10;
        r.tick_flags(t, &st, TickFlags::default());
        assert_eq!(*r.sink.drag.last().unwrap(), (false, 0.0, 0.0));
        t += 10;
        r.tick_flags(t, &st, TickFlags::default());
        t += 10;
        r.tick_flags(t, &neutral(), TickFlags::default());
        assert_eq!(r.take(), vec![Ev::ReleaseAll], "held buttons must not fire on disarm");
        // After a full release a fresh × press clicks normally again.
        t += 10;
        r.tick_flags(t, &st, TickFlags::default());
        let ev = r.take();
        assert!(ev.contains(&Ev::Mouse(MouseButtonName::Left, true)), "{ev:?}");
    }

    #[test]
    fn input_tester_fronts_cover_buttons_chords_triggers_and_system() {
        let mut r = Rig::new("desktop");
        r.sink.inputs.clear();
        let mut st = neutral();
        st.cross = true;
        r.tick_at(4, &st);
        r.tick_at(8, &neutral());
        // Unbound D-pad ↑ and Create still report their fronts.
        st = neutral();
        st.dpad_up = true;
        r.tick_at(12, &st);
        r.tick_at(16, &neutral());
        st = neutral();
        st.create = true;
        r.tick_at(20, &st);
        r.tick_at(24, &neutral());
        // □ + R1 chord: one chord front, no separate R1 front.
        st = neutral();
        st.square = true;
        r.tick_at(28, &st);
        st.r1 = true;
        r.tick_at(32, &st);
        r.tick_at(36, &neutral());
        // Trigger threshold front.
        st = neutral();
        st.l2 = 200;
        r.tick_at(40, &st);
        r.tick_at(44, &neutral());
        // System combo L3+R3 (hold ≥ 150 ms).
        st = neutral();
        st.l3 = true;
        st.r3 = true;
        let mut ms = 48;
        while ms <= 224 {
            r.tick_at(ms, &st);
            ms += 4;
        }
        r.tick_at(ms, &neutral());
        r.tick_at(ms + 4, &neutral());
        let inp = &r.sink.inputs;
        assert_eq!(inp.iter().filter(|l| **l == "× Крест").count(), 1, "{inp:?}");
        assert!(inp.contains(&"D-pad ↑"), "{inp:?}");
        assert!(inp.contains(&"Create"), "{inp:?}");
        assert!(inp.contains(&"□ + R1"), "{inp:?}");
        assert!(!inp.contains(&"R1"), "chord partner must not report separately: {inp:?}");
        assert!(inp.contains(&"L2"), "{inp:?}");
        assert!(inp.contains(&"L3 + R3"), "{inp:?}");
    }

    #[test]
    fn input_tester_reports_browser_gesture_label() {
        let mut r = Rig::new("browser");
        let mut t = 4u64;
        let mut st = neutral();
        st.square = true;
        r.tick_at(t, &st);
        t += 4;
        for _ in 0..4 {
            r.tick_at(t, &st);
            t += 4;
        }
        st.lx = 0; // left → back
        for _ in 0..30 {
            r.tick_at(t, &st);
            t += 4;
        }
        r.tick_at(t, &neutral());
        t += 4;
        for _ in 0..45 {
            r.tick_at(t, &neutral());
            t += 4;
        }
        assert!(r.sink.inputs.contains(&"Жест ← назад"), "{:?}", r.sink.inputs);
    }

    #[test]
    fn square_chords_release_mouse_hold_on_square_or_partner_release() {
        // □ + R1 = LMB Hold → one down, one up when R1 is released first.
        let mut r = Rig::new("desktop");
        r.cfg
            .find_profile_mut("desktop")
            .unwrap()
            .bindings
            .insert("square+r1".into(), Action::mouse(MouseButtonName::Left, MouseMode::Hold));
        let mut st = neutral();
        st.square = true;
        r.tick_at(4, &st);
        st.r1 = true;
        r.tick_at(8, &st);
        assert_eq!(r.take(), vec![Ev::Mouse(MouseButtonName::Left, true)]);
        st.r1 = false; // □ still held
        r.tick_at(12, &st);
        assert_eq!(r.take(), vec![Ev::Mouse(MouseButtonName::Left, false)]);
        r.tick_at(16, &neutral());
        st = neutral();
        st.cross = true;
        r.tick_at(20, &st);
        assert_eq!(r.take(), vec![Ev::Mouse(MouseButtonName::Left, true)]);
        r.tick_at(24, &neutral());
        assert_eq!(r.take(), vec![Ev::Mouse(MouseButtonName::Left, false)]);

        // Release □ first while R1 stays held → the chord still releases.
        let mut r = Rig::new("desktop");
        r.cfg
            .find_profile_mut("desktop")
            .unwrap()
            .bindings
            .insert("square+r1".into(), Action::mouse(MouseButtonName::Left, MouseMode::Hold));
        let mut st = neutral();
        st.square = true;
        r.tick_at(4, &st);
        st.r1 = true;
        r.tick_at(8, &st);
        r.take();
        st.square = false; // R1 still held
        r.tick_at(12, &st);
        assert_eq!(r.take(), vec![Ev::Mouse(MouseButtonName::Left, false)]);
        r.tick_at(16, &neutral());
        assert!(r.take().is_empty(), "releasing R1 later must not emit a second mouse-up");
    }

    #[test]
    fn square_chord_repeat_stops_on_square_or_partner_release() {
        let repeat_action = Action::key_repeat(0x43, &[]);
        // □ + L1 repeat stops when □ is released.
        let mut r = Rig::new("desktop");
        r.cfg
            .find_profile_mut("desktop")
            .unwrap()
            .bindings
            .insert("square+l1".into(), repeat_action.clone());
        let mut st = neutral();
        st.square = true;
        r.tick_at(4, &st);
        st.l1 = true;
        r.tick_at(8, &st);
        let mut t = 12u64;
        while t <= 550 {
            r.tick_at(t, &st);
            t += 2;
        }
        let downs_before = r
            .take()
            .iter()
            .filter(|e| matches!(e, Ev::Key(0x43, true)))
            .count();
        assert!(downs_before >= 2, "repeat should fire while both held: {downs_before}");
        st.square = false;
        st.l1 = false;
        r.tick_at(t, &st);
        t += 2;
        r.take();
        while t <= 900 {
            r.tick_at(t, &st);
            t += 2;
        }
        assert!(
            r.take().iter().all(|e| !matches!(e, Ev::Key(0x43, _))),
            "repeat must stop after releasing □"
        );

        // □ + R1 repeat stops when R1 is released while □ stays held.
        let mut r = Rig::new("desktop");
        r.cfg
            .find_profile_mut("desktop")
            .unwrap()
            .bindings
            .insert("square+r1".into(), repeat_action);
        let mut st = neutral();
        st.square = true;
        r.tick_at(4, &st);
        st.r1 = true;
        r.tick_at(8, &st);
        let mut t = 12u64;
        while t <= 550 {
            r.tick_at(t, &st);
            t += 2;
        }
        assert!(
            r.take().iter().any(|e| matches!(e, Ev::Key(0x43, true))),
            "repeat should start"
        );
        st.r1 = false; // □ stays held
        r.tick_at(t, &st);
        t += 2;
        r.take();
        while t <= 900 {
            r.tick_at(t, &st);
            t += 2;
        }
        assert!(
            r.take().iter().all(|e| !matches!(e, Ev::Key(0x43, _))),
            "repeat must stop when the partner is released"
        );
    }

    #[test]
    fn gesture_age_cap_starts_after_armed() {
        // A stick already deflected when □ goes down must not poison the next
        // gesture through the 2-second age cap.
        let mut r = Rig::new("browser");
        let mut t = 4u64;
        let mut st = neutral();
        st.lx = 255; // moving before □
        r.tick_at(t, &st);
        t += 4;
        st.square = true; // □ pressed while the stick is still right
        r.tick_at(t, &st);
        t += 4;
        r.take();
        for _ in 0..520 {
            r.tick_at(t, &st);
            t += 4;
        }
        st.lx = 128; // neutral: arms the detector
        for _ in 0..8 {
            r.tick_at(t, &st);
            t += 4;
        }
        st.lx = 0; // left → back
        for _ in 0..30 {
            r.tick_at(t, &st);
            t += 4;
        }
        r.tick_at(t, &neutral());
        t += 4;
        for _ in 0..45 {
            r.tick_at(t, &neutral());
            t += 4;
        }
        assert_eq!(r.take(), alt_key(0x25));
    }

    // ---- Macros & the generalized □ layer ----

    #[test]
    fn macro_plays_steps_with_modifiers_hold_and_pauses() {
        let mut r = Rig::new("desktop");
        let action = Action::macro_steps(
            vec![
                MacroStep::new(0x43, &["ctrl"], 0, 100), // Ctrl+C tap, pause 100 ms
                MacroStep::new(0x0D, &[], 60, 0),        // Enter held 60 ms
            ],
            false,
            false,
        );
        r.cfg.find_profile_mut("desktop").unwrap().bindings.insert("l3".into(), action);
        let mut st = neutral();
        st.l3 = true;
        let mut keys: Vec<(u16, bool)> = Vec::new();
        let collect = |ev: Vec<Ev>, out: &mut Vec<(u16, bool)>| {
            for e in ev {
                if let Ev::Key(vk, down) = e {
                    out.push((vk, down));
                }
            }
        };
        r.tick_at(4, &st);
        collect(r.take(), &mut keys);
        st.l3 = false;
        r.tick_at(8, &st);
        collect(r.take(), &mut keys);
        for ms in (10..320).step_by(2) {
            r.tick_at(ms, &neutral());
            collect(r.take(), &mut keys);
        }
        assert_eq!(
            keys,
            vec![
                (VK_LCONTROL, true),
                (0x43, true),
                (0x43, false),
                (VK_LCONTROL, false),
                (0x0D, true),
                (0x0D, false),
            ],
            "Ctrl+C tap, then Enter held 60 ms after a 100 ms pause"
        );
        assert!(r.engine.macro_runs.is_empty(), "macro run forgotten after completion");
    }

    #[test]
    fn macro_repeat_restarts_while_held_and_stops_on_release() {
        let mut r = Rig::new("desktop");
        let action = Action::macro_steps(
            vec![MacroStep::new(0x41, &[], 0, 80)], // A tap, pause 80 ms
            true,
            false,
        );
        r.cfg.find_profile_mut("desktop").unwrap().bindings.insert("r3".into(), action);
        let mut st = neutral();
        st.r3 = true;
        let mut downs = 0usize;
        let mut tap_times: Vec<u64> = Vec::new();
        for ms in (4..=260).step_by(2) {
            r.tick_at(ms, &st);
            for e in r.take() {
                if e == Ev::Key(0x41, true) {
                    downs += 1;
                    tap_times.push(ms);
                }
            }
        }
        assert!(downs >= 2, "held repeat macro must restart: {tap_times:?}");
        // Release: the current iteration finishes, no further taps appear.
        let mut after_release = 0usize;
        for ms in (262..=900).step_by(2) {
            r.tick_at(ms, &neutral());
            for e in r.take() {
                if e == Ev::Key(0x41, true) {
                    after_release += 1;
                }
            }
        }
        // At most the iteration that was already scheduled before release.
        assert!(after_release <= 1, "repeat must stop after release: {after_release}");
        assert!(r.engine.macro_runs.is_empty(), "repeat run is forgotten after release");
    }

    #[test]
    fn macro_on_square_chord_runs_and_cancels_on_release_without_leaking_l1() {
        let mut r = Rig::new("desktop");
        let action = Action::macro_steps(
            vec![
                MacroStep::new(0x41, &[], 200, 0), // A held 200 ms
                MacroStep::new(0x42, &[], 0, 0),   // B tap (must never fire)
            ],
            false,
            false, // chord macros are cancelled on release even without this flag
        );
        r.cfg
            .find_profile_mut("desktop")
            .unwrap()
            .bindings
            .insert("square+l1".into(), action);
        let mut st = neutral();
        st.square = true;
        st.l1 = true;
        r.tick_at(4, &st);
        let ev = r.take();
        assert_eq!(ev, vec![Ev::Key(0x41, true)], "L1's own Alt+Tab is suppressed: {ev:?}");
        r.tick_at(8, &st);
        assert!(r.take().is_empty());
        // Release both while A is still held: A is lifted immediately, B never fires.
        r.tick_at(12, &neutral());
        let ev = r.take();
        assert_eq!(ev, vec![Ev::Key(0x41, false)], "{ev:?}");
        for ms in (14..500).step_by(2) {
            r.tick_at(ms, &neutral());
            let late = r.take();
            assert!(late.is_empty(), "cancelled macro leaked events at {ms} ms: {late:?}");
        }
        assert!(r.engine.macro_runs.is_empty());
    }

    #[test]
    fn macro_is_cancelled_when_its_source_is_released_with_cancel_flag() {
        let mut r = Rig::new("desktop");
        let action = Action::macro_steps(
            vec![
                MacroStep::new(0x41, &[], 150, 50),
                MacroStep::new(0x42, &[], 0, 0),
            ],
            false,
            true,
        );
        r.cfg.find_profile_mut("desktop").unwrap().bindings.insert("r3".into(), action);
        let mut st = neutral();
        st.r3 = true;
        r.tick_at(4, &st);
        assert_eq!(r.take(), vec![Ev::Key(0x41, true)]);
        st.r3 = false;
        r.tick_at(20, &st);
        let ev = r.take();
        assert!(ev.contains(&Ev::Key(0x41, false)), "{ev:?}");
        assert!(!ev.iter().any(|e| matches!(e, Ev::Key(0x42, _))), "B must not fire: {ev:?}");
    }

    #[test]
    fn square_layer_overrides_any_button_and_falls_back_when_unbound() {
        let mut r = Rig::new("desktop");
        let p = r.cfg.find_profile_mut("desktop").unwrap();
        p.bindings.insert("l3".into(), Action::key(0x77, &[])); // bare L3 = F8
        p.bindings.insert("square+l3".into(), Action::key(0x78, &[])); // □+L3 = F9
        p.bindings.insert("r3".into(), Action::key(0x79, &[])); // bare R3 = F10, no □ chord
        // Press □, then L3: F9 (not F8). While L3 is still held press R3:
        // unbound □+R3 falls back to the ordinary R3 action F10.
        let mut st = neutral();
        st.square = true;
        r.tick_at(4, &st);
        assert!(r.take().is_empty());
        st.l3 = true;
        r.tick_at(8, &st);
        let ev = r.take();
        assert_eq!(ev, vec![Ev::Key(0x78, true)], "□+L3 must fire F9 down; bare F8 suppressed");
        let mut l3_up = false;
        let mut ms = 10u64;
        while ms < 80 {
            r.tick_at(ms, &st);
            for e in r.take() {
                if e == Ev::Key(0x78, false) {
                    l3_up = true;
                } else if matches!(e, Ev::Key(0x77, _)) {
                    panic!("bare L3 F8 leaked: {e:?}");
                }
            }
            ms += 2;
        }
        assert!(l3_up, "□+L3 tap must complete while held");
        st.r3 = true;
        r.tick_at(ms, &st);
        assert_eq!(
            r.take(),
            vec![Ev::Key(0x79, true)],
            "unbound □+R3 must run the ordinary R3 action"
        );
        let mut got_up = false;
        for extra in (ms + 2..=ms + 40).step_by(2) {
            r.tick_at(extra, &st);
            if r.take().contains(&Ev::Key(0x79, false)) {
                got_up = true;
            }
        }
        assert!(got_up, "ordinary R3 tap must complete while held with □");
        // Release everything.
        let ms = ms + 44;
        st.l3 = false;
        st.r3 = false;
        st.square = false;
        r.tick_at(ms, &st);
        r.take();
        assert!(r.engine.active_chords.is_empty());
    }

    #[test]
    fn square_layer_mouse_hold_chord_releases_with_square_and_does_not_fire_bare_circle() {
        let mut r = Rig::new("desktop");
        r.cfg
            .find_profile_mut("desktop")
            .unwrap()
            .bindings
            .insert("square+circle".into(), Action::mouse(MouseButtonName::Middle, MouseMode::Hold));
        let mut st = neutral();
        st.square = true;
        r.tick_at(4, &st);
        r.take();
        st.circle = true;
        r.tick_at(8, &st);
        assert_eq!(r.take(), vec![Ev::Mouse(MouseButtonName::Middle, true)]);
        // Release □ first while ○ remains held: the chord lifts its middle button;
        // ○'s own RMB hold must never start.
        st.square = false;
        r.tick_at(12, &st);
        assert_eq!(r.take(), vec![Ev::Mouse(MouseButtonName::Middle, false)]);
        st.circle = false;
        r.tick_at(16, &st);
        assert!(r.take().is_empty(), "suppressed partner must not fire on release");
    }

    #[test]
    fn square_pressed_after_partner_does_not_retroactively_fire_chord() {
        let mut r = Rig::new("desktop");
        r.cfg
            .find_profile_mut("desktop")
            .unwrap()
            .bindings
            .insert("square+circle".into(), Action::mouse(MouseButtonName::Middle, MouseMode::Hold));
        let mut st = neutral();
        st.circle = true; // bare ○ = RMB hold
        r.tick_at(4, &st);
        assert_eq!(r.take(), vec![Ev::Mouse(MouseButtonName::Right, true)]);
        st.square = true; // □ pressed while ○ is already held: no chord
        r.tick_at(8, &st);
        assert!(r.take().is_empty());
        st.square = false; // bare □ is Disabled on desktop
        r.tick_at(12, &st);
        assert!(r.take().is_empty(), "no middle click, no bare square action");
        st.circle = false;
        r.tick_at(16, &st);
        assert_eq!(r.take(), vec![Ev::Mouse(MouseButtonName::Right, false)]);
    }

    #[test]
    fn square_layer_trigger_chord_and_threshold() {
        let mut r = Rig::new("desktop");
        r.cfg
            .find_profile_mut("desktop")
            .unwrap()
            .bindings
            .insert("square+l2".into(), Action::key(0x78, &[])); // F9
        let mut st = neutral();
        st.square = true;
        r.tick_at(4, &st);
        r.take();
        st.l2 = 60; // below profile threshold 96: ignored
        r.tick_at(8, &st);
        assert!(r.take().is_empty());
        st.l2 = 200;
        r.tick_at(12, &st);
        assert_eq!(r.take(), vec![Ev::Key(0x78, true)], "□+L2 must fire F9, not launch Telegram");
        let mut l2_up = false;
        for ms in (14..=40).step_by(2) {
            r.tick_at(ms, &st);
            for e in r.take() {
                assert!(!matches!(e, Ev::Launch(_)), "L2 launch leaked: {e:?}");
                if e == Ev::Key(0x78, false) {
                    l2_up = true;
                }
            }
        }
        assert!(l2_up, "□+L2 tap must complete");
        st.l2 = 0;
        st.square = false;
        r.tick_at(44, &st);
        r.take();
        // Releasing □ while L2 stays held must not launch Telegram afterwards.
        st.square = true;
        r.tick_at(20, &st);
        r.take();
        st.l2 = 200;
        r.tick_at(24, &st);
        r.take();
        st.square = false;
        r.tick_at(28, &st);
        assert!(r.take().is_empty());
        st.l2 = 0;
        r.tick_at(32, &st);
        assert!(r.take().is_empty());
    }

    #[test]
    fn square_layer_gesture_claim_suppresses_partner_buttons() {
        let mut r = Rig::new("browser");
        // Start □, draw a left swipe (back), press R1 mid-gesture (must be
        // swallowed), release □ → gesture shortcut Alt+Left fires, no Ctrl+T.
        let mut st = neutral();
        st.square = true;
        let mut t = 4u64;
        r.tick_at(t, &st);
        t += 4;
        for _ in 0..4 {
            r.tick_at(t, &st);
            t += 4;
        }
        st.lx = 0;
        for _ in 0..25 {
            r.tick_at(t, &st);
            t += 4;
        }
        st.r1 = true;
        r.tick_at(t, &st);
        t += 4;
        st.r1 = false;
        r.tick_at(t, &st);
        t += 4;
        // Release □ while the swipe direction is still held (as in real use).
        st.square = false;
        r.tick_at(t, &st);
        t += 4;
        for _ in 0..60 {
            r.tick_at(t, &neutral());
            t += 4;
        }
        let ev = r.take();
        let keys: Vec<(u16, bool)> = ev
            .iter()
            .filter_map(|e| if let Ev::Key(v, d) = e { Some((*v, *d)) } else { None })
            .collect();
        assert!(keys.contains(&(0x25, true)), "gesture back (Alt+Left) expected: {keys:?}");
        assert!(!keys.iter().any(|(v, _)| *v == 0x54), "stray R1 (Ctrl+T) must be suppressed mid-gesture: {keys:?}");
        assert!(!keys.iter().any(|(v, _)| *v == 0x09), "no stray Tab/chord during gesture: {keys:?}");
    }

    // ---- DOOM secret code: gamepad → direct DOOM input (Mode::Doom) ----

    fn last_doom(ev: &[Ev]) -> DoomOutput {
        ev.iter()
            .rev()
            .find_map(|e| match e {
                Ev::DoomState(o) => Some(o.clone()),
                _ => None,
            })
            .expect("DoomState output expected")
    }

    #[test]
    fn doom_mode_bridges_gamepad_to_doom_keys() {
        let mut r = Rig::new("desktop");
        r.mode = Mode::Doom;
        let mut st = neutral();
        // Entering DOOM releases the profile layer once and publishes neutral.
        r.tick_flags(4, &st, TickFlags::default());
        let ev = r.take();
        assert!(ev.contains(&Ev::ReleaseAll), "{ev:?}");
        let out = last_doom(&ev);
        assert!(out.active && out.held.is_empty() && out.taps.is_empty(), "{out:?}");

        // × hold: jump held (key_jump); no menu tap in the RC8 standard layout.
        st.cross = true;
        r.tick_flags(10, &st, TickFlags::default());
        let out = last_doom(&r.take());
        assert_eq!(out.held, vec![DK_JUMP]);
        assert!(out.taps.is_empty(), "{out:?}");
        st.cross = false;
        r.tick_flags(20, &st, TickFlags::default());
        let out = last_doom(&r.take());
        assert!(out.held.is_empty() && out.taps.is_empty(), "{out:?}");

        // ○ press (cancel): Esc tap; held ○ does not repeat the tap.
        st.circle = true;
        r.tick_flags(30, &st, TickFlags::default());
        let out = last_doom(&r.take());
        assert_eq!(out.taps, vec![DK_ESCAPE]);
        r.tick_flags(34, &st, TickFlags::default());
        assert!(last_doom(&r.take()).taps.is_empty());
        st.circle = false;
        r.tick_flags(40, &st, TickFlags::default());
        assert!(last_doom(&r.take()).taps.is_empty());

        // □ hold: fire held until release.
        st.square = true;
        r.tick_flags(50, &st, TickFlags::default());
        assert_eq!(last_doom(&r.take()).held, vec![DK_FIRE]);
        st.square = false;
        r.tick_flags(60, &st, TickFlags::default());
        assert!(last_doom(&r.take()).held.is_empty());

        // L1/R1: one-shot previous/next weapon taps on press, no repeat while held.
        st.l1 = true;
        r.tick_flags(64, &st, TickFlags::default());
        let out = last_doom(&r.take());
        assert!(out.held.is_empty(), "{out:?}");
        assert_eq!(out.taps, vec![DK_PREV_WEAPON]);
        r.tick_flags(68, &st, TickFlags::default());
        assert!(last_doom(&r.take()).taps.is_empty(), "held L1 must not repeat");
        st.l1 = false;
        r.tick_flags(70, &st, TickFlags::default());
        st.r1 = true;
        r.tick_flags(74, &st, TickFlags::default());
        let out = last_doom(&r.take());
        assert!(out.held.is_empty(), "{out:?}");
        assert_eq!(out.taps, vec![DK_NEXT_WEAPON]);
        r.tick_flags(78, &st, TickFlags::default());
        assert!(last_doom(&r.take()).taps.is_empty(), "held R1 must not repeat");
        st.r1 = false;
        r.tick_flags(80, &st, TickFlags::default());

        // L2 uses/opens (threshold + hysteresis).
        st.l2 = 200;
        r.tick_flags(84, &st, TickFlags::default());
        assert_eq!(last_doom(&r.take()).held, vec![DK_USE]);
        st.l2 = 40; // above OFF threshold 24: stays on (hysteresis)
        r.tick_flags(88, &st, TickFlags::default());
        assert_eq!(last_doom(&r.take()).held, vec![DK_USE]);
        st.l2 = 0;
        r.tick_flags(92, &st, TickFlags::default());
        assert!(last_doom(&r.take()).held.is_empty());

        // Left stick up → forward; left stick left → strafe left;
        // right stick left → turn left (not strafe).
        st.ly = 0;
        r.tick_flags(100, &st, TickFlags::default());
        assert_eq!(last_doom(&r.take()).held, vec![DK_UP]);
        st.ly = 128;
        st.lx = 0;
        r.tick_flags(110, &st, TickFlags::default());
        assert_eq!(last_doom(&r.take()).held, vec![DK_STRAFE_L]);
        st.lx = 128;
        st.rx = 0;
        r.tick_flags(120, &st, TickFlags::default());
        assert_eq!(last_doom(&r.take()).held, vec![DK_LEFT]);
        st.rx = 128;
        r.tick_flags(130, &st, TickFlags::default());
        assert!(last_doom(&r.take()).held.is_empty());

        // △ → Tab (automap); Options → Esc; Create → Enter + Y; L3 → Shift held.
        st.triangle = true;
        r.tick_flags(140, &st, TickFlags::default());
        assert_eq!(last_doom(&r.take()).taps, vec![DK_TAB]);
        st.triangle = false;
        r.tick_flags(144, &st, TickFlags::default());
        st.options = true;
        r.tick_flags(148, &st, TickFlags::default());
        assert_eq!(last_doom(&r.take()).taps, vec![DK_ESCAPE]);
        st.options = false;
        r.tick_flags(152, &st, TickFlags::default());
        st.create = true;
        r.tick_flags(156, &st, TickFlags::default());
        assert_eq!(last_doom(&r.take()).taps, vec![DK_ENTER, DK_Y]);
        st.create = false;
        r.tick_flags(160, &st, TickFlags::default());
        st.l3 = true;
        r.tick_flags(164, &st, TickFlags::default());
        assert_eq!(last_doom(&r.take()).held, vec![DK_SHIFT]);
        st.l3 = false;
        r.tick_flags(168, &st, TickFlags::default());
        assert!(last_doom(&r.take()).held.is_empty());

        // D-pad works like the stick; R2 fires.
        st.dpad_down = true;
        r.tick_flags(174, &st, TickFlags::default());
        assert_eq!(last_doom(&r.take()).held, vec![DK_DOWN]);
        st.dpad_down = false;
        r.tick_flags(178, &st, TickFlags::default());
        st.r2 = 200;
        r.tick_flags(182, &st, TickFlags::default());
        assert_eq!(last_doom(&r.take()).held, vec![DK_FIRE]);
        st.r2 = 0;
        r.tick_flags(186, &st, TickFlags::default());
        assert!(last_doom(&r.take()).held.is_empty());
    }

    #[test]
    fn doom_mode_latches_on_entry_and_supports_custom_controls() {
        let mut r = Rig::new("desktop");
        r.mode = Mode::Doom;
        // Buttons already held when DOOM starts: movement/jump are held, but
        // no menu tap fires (cross latched).
        let mut st = neutral();
        st.cross = true;
        st.ly = 0;
        r.tick_flags(4, &st, TickFlags::default());
        let out = last_doom(&r.take());
        assert_eq!(out.held, vec![DK_UP, DK_JUMP], "canonical order");
        assert!(out.taps.is_empty(), "no tap on entry: {out:?}");
        st.cross = false;
        st.ly = 128;
        r.tick_flags(10, &st, TickFlags::default());
        assert!(last_doom(&r.take()).held.is_empty());

        // Custom mapping: × uses, □ fires, D-pad ↑ cancels, no run/close.
        let mut ds = DoomSettings::default();
        ds.layout = "custom".into();
        ds.bindings = crate::model::doom_bindings_classic()
            .into_iter()
            .map(|(k, v)| {
                let v = match k.as_str() {
                    "cross" => "use",
                    "square" => "accept_fire",
                    "dpad_up" => "cancel",
                    "r1" => "none",
                    "ps" => "none",
                    _ => v.as_str(),
                };
                (k, v.to_string())
            })
            .collect();
        r.cfg.doom = ds.clamped();
        st.cross = true;
        r.tick_flags(20, &st, TickFlags::default());
        let out = last_doom(&r.take());
        assert_eq!(out.held, vec![DK_USE]);
        assert!(out.taps.is_empty(), "{out:?}");
        st.cross = false;
        st.square = true;
        r.tick_flags(30, &st, TickFlags::default());
        let out = last_doom(&r.take());
        assert_eq!(out.held, vec![DK_FIRE]);
        assert_eq!(out.taps, vec![DK_ENTER, DK_Y]);
        st.square = false;
        st.dpad_up = true;
        r.tick_flags(40, &st, TickFlags::default());
        let out = last_doom(&r.take());
        assert!(out.held.is_empty());
        assert_eq!(out.taps, vec![DK_ESCAPE]);
        st.dpad_up = false;
        st.r1 = true;
        r.tick_flags(50, &st, TickFlags::default());
        assert!(last_doom(&r.take()).held.is_empty(), "run is unbound in this custom layout");
    }

    #[test]
    fn doom_mode_ps_hold_closes_and_leaving_releases_keys() {
        let mut r = Rig::new("desktop");
        r.mode = Mode::Doom;
        let mut st = neutral();
        r.tick_flags(4, &st, TickFlags::default());
        r.take();
        st.square = true; // hold fire (RC8 standard layout)
        r.tick_flags(10, &st, TickFlags::default());
        assert_eq!(last_doom(&r.take()).held, vec![DK_FIRE]);
        // Hold PS ≥ 1 s → CloseDoom exactly once; held keys stay held.
        st.ps = true;
        let mut closed_at = None;
        for t in (20..=1500).step_by(20) {
            r.tick_flags(t, &st, TickFlags::default());
            let ev = r.take();
            if ev.contains(&Ev::CloseDoom) {
                assert!(closed_at.is_none(), "CloseDoom must fire once per hold");
                closed_at = Some(t);
            }
            let out = last_doom(&ev);
            assert_eq!(out.held, vec![DK_FIRE], "held fire must stay stable at {t} ms");
            assert!(out.taps.is_empty(), "no key tap repeats: {out:?}");
        }
        let t_closed = closed_at.expect("holding PS for 1.5 s must request closing DOOM");
        assert!(t_closed >= 1020, "closed too early at {t_closed} ms");
        st.ps = false;
        r.tick_flags(1520, &st, TickFlags::default());
        r.take();
        // Leaving DOOM (process exited): the bridge publishes inactive and the
        // normal profile resumes on the next tick.
        r.mode = Mode::Normal;
        st.square = false;
        r.tick_flags(1540, &st, TickFlags::default());
        let ev = r.take();
        let out = last_doom(&ev);
        assert!(!out.active && out.held.is_empty(), "leaving DOOM must release keys: {out:?}");
    }

    #[test]
    fn extension_capture_mutes_builtin_layers_and_relatches_cleanly() {
        let cap_flags = TickFlags {
            tester_move: false,
            capture_input: true,
        };
        let mut r = Rig::new("desktop");
        let mut st = neutral();
        st.cross = true; // LMB hold
        r.tick_at(4, &st);
        assert_eq!(r.take(), vec![Ev::Mouse(MouseButtonName::Left, true)]);

        // Entering capture while Cross + chord keys are held releases the mouse
        // button once and then injects nothing at all.
        let mut held = neutral();
        held.cross = true;
        held.square = true;
        held.l1 = true;
        held.l3 = true;
        held.r3 = true;
        held.dpad_up = true;
        r.tick_flags(8, &held, cap_flags);
        let ev = r.take();
        assert_eq!(ev, vec![Ev::ReleaseAll], "capture must release held inputs once");

        for t in (10..=400).step_by(10) {
            r.tick_flags(t, &held, cap_flags);
            let ev = r.take();
            assert!(ev.is_empty(), "capture leaked events at {t} ms: {ev:?}");
        }

        // Leaving capture with keys still held only latches them: no chord, no
        // L3+R3 system action and no release actions fire.
        r.tick_flags(410, &held, TickFlags::default());
        let ev = r.take();
        assert!(
            !ev.iter().any(|e| matches!(e, Ev::Key(..) | Ev::Mouse(..) | Ev::System(..) | Ev::Launch(..))),
            "leaving capture must latch held buttons: {ev:?}"
        );
        r.tick_flags(420, &neutral(), TickFlags::default());
        let ev = r.take();
        assert!(
            !ev.iter().any(|e| matches!(e, Ev::Key(..) | Ev::Mouse(..) | Ev::System(..) | Ev::Launch(..))),
            "releases after capture must not emit actions: {ev:?}"
        );

        // A fresh press after capture works normally (Alt down is queued after
        // the combo modifier delay, so tick through the combo window).
        let mut st2 = neutral();
        st2.l1 = true;
        let mut ev = Vec::new();
        r.tick_at(430, &st2);
        ev.extend(r.take());
        for ms in (432..=480).step_by(2) {
            r.tick_at(ms, &st2);
            ev.extend(r.take());
        }
        assert!(ev.contains(&Ev::Key(crate::inject2::VK_LMENU, true)), "profile must resume: {ev:?}");
    }

    #[test]
    fn doom_mode_stale_state_publishes_inactive() {
        let mut r = Rig::new("desktop");
        r.mode = Mode::Doom;
        let mut st = neutral();
        st.square = true;
        r.tick_flags(4, &st, TickFlags::default());
        assert_eq!(last_doom(&r.take()).held, vec![DK_FIRE]);
        // Controller report went stale: state = None while DOOM is still running.
        let now = r.t0 + Duration::from_millis(20);
        let cfg = r.cfg.clone();
        r.engine.tick_ex(now, None, &cfg, Mode::Doom, None, false, TickFlags::default(), &mut r.sink);
        let out = last_doom(&r.take());
        assert!(!out.active && out.held.is_empty() && out.taps.is_empty(), "{out:?}");
    }

    // ---- Gyro aiming ----

    /// Full HID report with motion at `ms` (sensor timestamp = 3 ticks/µs).
    fn gyro_report(ms: u64, raw: [i16; 3]) -> ControllerState {
        let mut st = neutral();
        st.gyro = raw;
        st.sensor_timestamp = (ms as u32).wrapping_mul(3000);
        st.counter = ((ms / 4) & 0xff) as u8;
        st
    }

    /// Raw gyro[1] (yaw) for a desired cursor-right speed in °/s: raw +yaw
    /// turns left, so cursor-right is a negative raw yaw.
    fn yaw_raw(right_dps: f64) -> i16 {
        -(right_dps / GYRO_DPS_PER_LSB).round() as i16
    }

    /// Raw gyro[0] (pitch) for a desired aim-up speed in °/s: raw +pitch
    /// tilts the far edge up, which moves the cursor up (-Y).
    fn pitch_raw(up_dps: f64) -> i16 {
        (up_dps / GYRO_DPS_PER_LSB).round() as i16
    }

    fn enable_gyro(r: &mut Rig, f: impl FnOnce(&mut BaseSettings)) {
        r.cfg.base.gyro_enabled = true;
        // Most motion tests exercise the aiming math directly; the safe
        // hold-L3 default is covered by its own test.
        r.cfg.base.gyro_activation = GyroActivation::Always;
        f(&mut r.cfg.base);
    }

    fn sum_moves(r: &mut Rig) -> (i32, i32) {
        let mut dx = 0;
        let mut dy = 0;
        for e in r.take() {
            if let Ev::Move(x, y, _) = e {
                dx += x;
                dy += y;
            }
        }
        (dx, dy)
    }

    /// Run `ms` from `4..=end` at 4 ms report spacing, returning (dx, dy).
    fn run_yaw(r: &mut Rig, raw_yaw: i16, start_ms: u64, end_ms: u64) -> (i32, i32) {
        let mut total = (0, 0);
        let mut ms = start_ms;
        while ms <= end_ms {
            r.tick_at(ms, &gyro_report(ms, [0, raw_yaw, 0]));
            let (dx, dy) = sum_moves(r);
            total.0 += dx;
            total.1 += dy;
            ms += 4;
        }
        total
    }

    #[test]
    fn gyro_is_disabled_by_default_and_moves_nothing() {
        let mut r = Rig::new("desktop");
        assert!(!r.cfg.base.gyro_enabled);
        assert_eq!(r.cfg.base.gyro_activation, GyroActivation::L3);
        let raw = [pitch_raw(80.0), yaw_raw(80.0), 500];
        let (dx, dy) = run_yaw(&mut r, raw[1], 4, 404);
        assert_eq!((dx, dy), (0, 0), "gyro must be opt-in");
        assert!(!r.engine.stats().gyro_active);
        assert_eq!(r.engine.stats().gyro_gain, 0.0);
        assert_eq!(r.engine.stats().gyro_vx, 0.0);
        assert_eq!(r.engine.stats().gyro_vy, 0.0);

        // Enabling the new default (hold L3) must not move the cursor until L3
        // is actually held, then aims and stops the moment L3 is released.
        r.cfg.base.gyro_enabled = true;
        let (dx, dy) = run_yaw(&mut r, yaw_raw(100.0), 4, 204);
        assert_eq!((dx, dy), (0, 0), "hold-L3 default must not aim without L3");
        let mut r = Rig::new("desktop");
        r.cfg.base.gyro_enabled = true;
        // L3 is pressed via the pad state; a plain neutral state keeps it up.
        let mut st = gyro_report(4, [0, yaw_raw(100.0), 0]);
        st.l3 = true;
        r.tick_at(4, &st);
        let mut st = gyro_report(8, [0, yaw_raw(100.0), 0]);
        st.l3 = true;
        r.tick_at(8, &st);
        assert!(r.engine.stats().gyro_active, "held L3 must activate aiming");
        assert!(r.engine.stats().gyro_vx > 50.0);
        let (dx, _) = sum_moves(&mut r);
        assert!(dx > 0, "held L3 yaw must move cursor right: dx={dx}");
    }

    #[test]
    fn gyro_dualshock4_raw_units_produce_same_speed_as_dualsense() {
        // DS4 reports 16 LSB per °/s; 100 °/s right yaw = raw -1600.
        let mut r = Rig::new("desktop");
        enable_gyro(&mut r, |b| {
            b.gyro_deadzone = 0.0;
            b.gyro_smooth_threshold = 0.0;
            b.gyro_accel_strength = 0.0;
            b.gyro_sensitivity = 12.0;
        });
        let mut dx = 0;
        let mut dy = 0;
        for ms in (4..=404).step_by(4) {
            let mut st = gyro_report(ms, [0, -1600, 0]);
            st.kind = crate::dualsense::ControllerKind::DualShock4;
            r.tick_at(ms, &st);
            let (mx, my) = sum_moves(&mut r);
            dx += mx;
            dy += my;
        }
        assert!((470..=490).contains(&dx), "DS4 dx={dx}");
        assert_eq!(dy, 0);
        let stats = r.engine.stats().clone();
        assert!((stats.gyro_speed - 100.0).abs() < 0.5, "DS4 speed={}", stats.gyro_speed);
        assert!((stats.gyro_vx - 100.0).abs() < 0.5, "DS4 vx={}", stats.gyro_vx);
    }

    #[test]
    fn gyro_maps_yaw_to_x_and_pitch_to_y_with_expected_signs() {
        // Cursor-right yaw -> +X only.
        let mut r = Rig::new("desktop");
        enable_gyro(&mut r, |b| {
            b.gyro_deadzone = 0.0;
            b.gyro_smooth_threshold = 0.0;
            b.gyro_accel_strength = 0.0;
            b.gyro_sensitivity = 12.0;
        });
        // 100 °/s for 400 ms of integrated sensor time -> ~480 px.
        let (dx, dy) = run_yaw(&mut r, yaw_raw(100.0), 4, 404);
        assert!((470..=490).contains(&dx), "dx={dx}");
        assert_eq!(dy, 0, "pure yaw must not move Y");
        let st = r.engine.stats().clone();
        assert!(st.gyro_active);
        assert!((st.gyro_speed - 100.0).abs() < 0.5, "speed={}", st.gyro_speed);
        assert!((st.gyro_gain - 12.0).abs() < 0.01, "gain={}", st.gyro_gain);
        assert!((st.gyro_vx - 100.0).abs() < 0.5, "vx={}", st.gyro_vx);
        assert!(st.gyro_vy.abs() < 0.01, "vy={}", st.gyro_vy);

        // Tilt up -> cursor up (-Y), no X.
        let mut r = Rig::new("desktop");
        enable_gyro(&mut r, |b| {
            b.gyro_deadzone = 0.0;
            b.gyro_smooth_threshold = 0.0;
            b.gyro_accel_strength = 0.0;
            b.gyro_sensitivity = 12.0;
        });
        for ms in (4..=404).step_by(4) {
            r.tick_at(ms, &gyro_report(ms, [pitch_raw(100.0), 0, 0]));
        }
        let (dx, dy) = sum_moves(&mut r);
        assert_eq!(dx, 0, "pure pitch must not move X");
        assert!((-490..=-470).contains(&dy), "dy={dy}");

        // Inversion flags flip the corresponding axis only.
        let mut r = Rig::new("desktop");
        enable_gyro(&mut r, |b| {
            b.gyro_deadzone = 0.0;
            b.gyro_smooth_threshold = 0.0;
            b.gyro_accel_strength = 0.0;
            b.gyro_invert_x = true;
            b.gyro_invert_y = true;
        });
        for ms in (4..=204).step_by(4) {
            r.tick_at(ms, &gyro_report(ms, [pitch_raw(50.0), yaw_raw(50.0), 0]));
        }
        let (dx, dy) = sum_moves(&mut r);
        assert!(dx < -100, "inverted X must move left: dx={dx}");
        assert!(dy > 100, "inverted Y must move down: dy={dy}");
    }

    #[test]
    fn gyro_fast_turn_gets_dynamic_speed_boost() {
        fn run(dps: f64) -> (i32, f64, f64) {
            let mut r = Rig::new("desktop");
            enable_gyro(&mut r, |b| {
                b.gyro_deadzone = 0.0;
                b.gyro_smooth_threshold = 0.0;
                b.gyro_sensitivity = 12.0;
                // Defaults: strength 0.5, max 2.0, ref 80, exp 1.3.
            });
            let (dx, dy) = run_yaw(&mut r, yaw_raw(dps), 4, 404);
            assert_eq!(dy, 0);
            let st = r.engine.stats().clone();
            (dx, st.gyro_speed, st.gyro_gain)
        }
        let (slow_dx, slow_speed, slow_gain) = run(20.0);
        let (fast_dx, fast_speed, fast_gain) = run(160.0);
        assert!(slow_speed > 19.5 && slow_speed < 20.5, "slow={slow_speed}");
        assert!(fast_speed > 159.0 && fast_speed < 161.0, "fast={fast_speed}");
        // 20 °/s: 1 + 0.5*(20/80)^1.3 ≈ 1.08; 160 °/s hits the 2.0× cap.
        assert!(slow_gain > 12.5 && slow_gain < 13.5, "slow_gain={slow_gain}");
        assert!((fast_gain - 24.0).abs() < 0.05, "fast_gain={fast_gain}");
        assert!(fast_gain > slow_gain * 1.6);
        // Effective px per degree is higher for the fast turn too.
        let slow_per_deg = slow_dx as f64 / (slow_speed * 0.4);
        let fast_per_deg = fast_dx as f64 / (fast_speed * 0.4);
        assert!(fast_per_deg > slow_per_deg * 1.6, "slow={slow_per_deg} fast={fast_per_deg}");
        // And the faster turn covers more pixels.
        assert!(fast_dx > slow_dx * 5);
        // boost helper itself: monotonic, capped, strength=0 -> 1.
        assert_eq!(accel_boost(0.0, 80.0, 0.5, 2.0, 1.3), 1.0);
        assert_eq!(accel_boost(1000.0, 80.0, 0.5, 2.0, 1.3), 2.0);
        assert_eq!(accel_boost(160.0, 80.0, 0.0, 2.0, 1.3), 1.0);
        assert!(accel_boost(40.0, 80.0, 0.5, 2.0, 1.3) < accel_boost(80.0, 80.0, 0.5, 2.0, 1.3));
    }

    #[test]
    fn gyro_rest_jitter_is_suppressed_and_auto_bias_stops_drift() {
        // ±6 counts ≈ ±0.37 °/s sits inside the default 0.4 °/s deadzone.
        let mut r = Rig::new("desktop");
        enable_gyro(&mut r, |_| {});
        let mut total = (0, 0);
        for ms in (4..=504).step_by(4) {
            let jitter = if (ms / 4) % 2 == 0 { 6 } else { -6 };
            r.tick_at(ms, &gyro_report(ms, [jitter, -jitter, jitter]));
            let (dx, dy) = sum_moves(&mut r);
            total.0 += dx;
            total.1 += dy;
        }
        assert_eq!(total, (0, 0), "jitter inside the deadzone must not move the cursor");

        // Constant 1.46 °/s zero-rate bias (24 counts, below the 1.5 °/s
        // calibration gate): initially creeps, after ~3 s it is learned away.
        let mut r = Rig::new("desktop");
        enable_gyro(&mut r, |b| {
            b.gyro_deadzone = 0.4;
            b.gyro_smooth_threshold = 0.0;
            b.gyro_accel_strength = 0.0;
        });
        let raw = [0, -24, 0];
        let mut early = 0;
        let mut late = 0;
        for ms in (4..=3044).step_by(4) {
            r.tick_at(ms, &gyro_report(ms, raw));
            let (dx, _) = sum_moves(&mut r);
            if ms <= 304 {
                early += dx;
            } else if ms > 2744 {
                late += dx;
            }
        }
        assert!(early >= 2, "before learning, bias should creep a little: {early}");
        assert_eq!(late, 0, "learned bias must stop the drift completely");
        assert!(r.engine.gyro_bias_x > 1.2, "bias={}", r.engine.gyro_bias_x);
    }

    #[test]
    fn gyro_smoothing_softens_slow_lines_and_passes_fast_turns_raw() {
        fn run(threshold: f32, dps: f64) -> (f64, f64, i32) {
            let mut r = Rig::new("desktop");
            enable_gyro(&mut r, |b| {
                b.gyro_deadzone = 0.0;
                b.gyro_accel_strength = 0.0;
                b.gyro_smoothing_ms = 50.0;
                b.gyro_smooth_threshold = threshold;
                b.gyro_sensitivity = 12.0;
            });
            let raw = yaw_raw(dps);
            r.tick_at(4, &gyro_report(4, [0, raw, 0]));
            let first = r.engine.stats().gyro_speed;
            // ~200 ms of reports, then read the settled speed.
            let mut total = 0;
            for ms in (8..=204).step_by(4) {
                r.tick_at(ms, &gyro_report(ms, [0, raw, 0]));
                total += sum_moves(&mut r).0;
            }
            let settled = r.engine.stats().gyro_speed;
            (first, settled, total)
        }
        // Slow 2 °/s: below threshold/2 -> full EMA (τ = 50 ms): soft start.
        let (slow_first, slow_settled, slow_px) = run(8.0, 2.0);
        let (raw_first, raw_settled, raw_px) = run(0.0, 2.0);
        assert!(raw_first > 1.9, "unsmoothed must respond on the first report: {raw_first}");
        assert!(slow_first < raw_first * 0.25, "first={slow_first} raw={raw_first}");
        assert!(slow_settled > 1.85 && slow_settled < 2.05, "settled={slow_settled}");
        assert!(raw_settled > 1.9);
        // Over 200 ms the smoothed line travels noticeably less far.
        assert!(slow_px < raw_px, "slow_px={slow_px} raw_px={raw_px}");

        // Fast 40 °/s: above threshold -> raw passthrough on the first report.
        let (fast_first, _, _) = run(8.0, 40.0);
        assert!(fast_first > 39.0, "fast turn must not be slowed: {fast_first}");
    }

    #[test]
    fn gyro_reversal_is_symmetric_and_tail_stops() {
        let mut r = Rig::new("desktop");
        enable_gyro(&mut r, |b| {
            b.gyro_deadzone = 0.0;
            b.gyro_smooth_threshold = 0.0;
            b.gyro_accel_strength = 0.0;
            b.gyro_sensitivity = 12.0;
        });
        let mut total = (0, 0);
        // +60 °/s right for 200 ms, then -60 °/s (left) for 200 ms.
        for ms in (4..=200).step_by(4) {
            r.tick_at(ms, &gyro_report(ms, [0, yaw_raw(60.0), 0]));
            let (dx, dy) = sum_moves(&mut r);
            total.0 += dx;
            total.1 += dy;
        }
        assert!(total.0 > 100, "first half must move right: {total:?}");
        for ms in (204..=404).step_by(4) {
            r.tick_at(ms, &gyro_report(ms, [0, yaw_raw(-60.0), 0]));
            let (dx, dy) = sum_moves(&mut r);
            total.0 += dx;
            total.1 += dy;
        }
        assert!(total.0.abs() <= 3, "equal opposite turns must cancel: {total:?}");
        assert_eq!(total.1, 0);
        // Going idle: one tail interval uses the last velocity, then zero.
        for ms in [408u64, 412, 416, 420, 440, 480] {
            r.tick_at(ms, &gyro_report(ms, [0, 0, 0]));
            let _ = sum_moves(&mut r);
            let st = r.engine.stats();
            if ms >= 412 {
                assert_eq!(st.gyro_speed, 0.0, "velocity must be zero at {ms} ms");
            }
        }
        let idle = run_yaw(&mut r, 0, 484, 600);
        assert_eq!(idle, (0, 0));
    }

    #[test]
    fn profile_gyro_override_activates_and_scales_aim_without_changing_global() {
        let mut r = Rig::new("desktop");
        r.cfg.base.gyro_enabled = true; // global default: hold L3, 12 px/deg
        let global_sens = r.cfg.base.gyro_sensitivity;
        let (dx, dy) = run_yaw(&mut r, yaw_raw(100.0), 4, 204);
        assert_eq!((dx, dy), (0, 0), "base hold-L3 must not aim without L3");

        let mut r2 = Rig::new("desktop");
        r2.cfg.base.gyro_enabled = true;
        r2.cfg.find_profile_mut("desktop").unwrap().gyro = Some(crate::model::GyroOverrides {
            gyro_activation: Some(GyroActivation::Always),
            gyro_sensitivity: Some(24.0),
            gyro_deadzone: Some(0.0),
            gyro_smooth_threshold: Some(0.0),
            gyro_accel_strength: Some(0.0),
            ..Default::default()
        });
        let (dx2, dy2) = run_yaw(&mut r2, yaw_raw(100.0), 4, 404);
        assert!((900..=980).contains(&dx2), "profile override dx={dx2}");
        assert_eq!(dy2, 0);
        assert_eq!(r2.cfg.base.gyro_sensitivity, global_sens, "global base is untouched");
        assert_eq!(r2.cfg.base.gyro_activation, GyroActivation::L3);
        let st = r2.engine.stats();
        assert!(st.gyro_gain > 23.0, "override sensitivity must reach the gain: {}", st.gyro_gain);
    }

    #[test]
    fn gyro_activation_button_gates_and_stops_immediately() {
        let mut r = Rig::new("desktop");
        enable_gyro(&mut r, |b| {
            b.gyro_activation = GyroActivation::L2;
            b.gyro_deadzone = 0.0;
            b.gyro_smooth_threshold = 0.0;
            b.gyro_accel_strength = 0.0;
            b.gyro_sensitivity = 12.0;
        });
        let raw = [0, yaw_raw(100.0), 0];
        let mut total = (0, 0);
        for ms in (4..=204).step_by(4) {
            r.tick_at(ms, &gyro_report(ms, raw));
            let (dx, dy) = sum_moves(&mut r);
            total.0 += dx;
            total.1 += dy;
        }
        assert_eq!(total, (0, 0), "gyro must wait for L2");
        assert!(!r.engine.stats().gyro_active);

        for ms in (208..=408).step_by(4) {
            let mut st = gyro_report(ms, raw);
            st.l2 = 130;
            r.tick_at(ms, &st);
            let (dx, dy) = sum_moves(&mut r);
            total.0 += dx;
            total.1 += dy;
        }
        assert!(total.0 > 200, "held L2 must aim: {total:?}");
        assert!(r.engine.stats().gyro_active);

        // Release L2: from that tick on no pixels are emitted (no glide).
        let mut st = gyro_report(412, raw);
        st.l2 = 0;
        r.tick_at(412, &st);
        assert_eq!(sum_moves(&mut r), (0, 0), "release must stop instantly");
        assert!(!r.engine.stats().gyro_active);
        for ms in (416..=600).step_by(4) {
            r.tick_at(ms, &gyro_report(ms, raw));
            assert_eq!(sum_moves(&mut r), (0, 0), "released L2 must stay silent at {ms}");
        }
    }

    #[test]
    fn gyro_activation_variants_map_to_the_right_controls() {
        let cfg = ConfigV2::default();
        let p = cfg.desktop_profile().clone();
        let mut st = neutral();
        assert!(gyro_activation_held(&st, GyroActivation::Always, &p));
        for (act, on) in [
            (GyroActivation::L2, (|s: &mut ControllerState| s.l2 = 130) as fn(&mut ControllerState)),
            (GyroActivation::R2, |s| s.r2 = 130),
            (GyroActivation::L1, |s| s.l1 = true),
            (GyroActivation::R1, |s| s.r1 = true),
            (GyroActivation::L3, |s| s.l3 = true),
            (GyroActivation::R3, |s| s.r3 = true),
            (GyroActivation::TouchpadClick, |s| s.touchpad_click = true),
        ] {
            assert!(!gyro_activation_held(&st, act, &p), "{act:?} must be off initially");
            on(&mut st);
            assert!(gyro_activation_held(&st, act, &p), "{act:?} must activate");
            st = neutral();
        }
        // Digital L2 flag also activates without an analog threshold.
        st.l2_digital = true;
        assert!(gyro_activation_held(&st, GyroActivation::L2, &p));
    }

    #[test]
    fn legacy_gamepad_bridge_lives_in_normal_mismatch_and_handoff_only() {
        // Regression: the bridge used to send neutral in Handoff, so any
        // fullscreen/Steam legacy game (auto Game profile → handoff) never
        // received virtual gamepad input. Handoff only disables mouse/keyboard
        // emulation; Paused/Passive/Doom/capture/tester still center the pad.
        let mut r = Rig::new("desktop");
        let mut st = neutral();
        st.cross = true;
        st.lx = 255;
        st.l2 = 200;
        st.l2_digital = true;
        let expected = crate::driver::gamepad_from_state(&st);
        for (ms, mode, live) in [
            (4u64, Mode::Normal, true),
            (8, Mode::Mismatch, true),
            (12, Mode::Handoff, true),
            (16, Mode::Paused, false),
            (20, Mode::Passive, false),
            (24, Mode::Doom, false),
        ] {
            r.sink.pads.clear();
            r.tick_mode(ms, &st, mode);
            let last = *r.sink.pads.last().expect("virtual_gamepad must be called every tick");
            assert!(last.0, "legacy_gamepad enabled flag lost in {mode:?}");
            if live {
                assert_eq!(last.1, Some(expected), "gamepad must stay live in {mode:?}");
            } else {
                assert_eq!(last.1, None, "gamepad must be neutral in {mode:?}");
            }
        }

        // Extension capture and tester-move suppress the bridge in Normal.
        for flags in [
            TickFlags { tester_move: false, capture_input: true },
            TickFlags { tester_move: true, capture_input: false },
        ] {
            r.sink.pads.clear();
            r.tick_flags(28, &st, flags);
            let last = *r.sink.pads.last().unwrap();
            assert!(last.0);
            assert_eq!(last.1, None, "bridge must be neutral for flags {flags:?}");
        }

        // Option disabled: neutral with enabled=false.
        let mut r2 = Rig::new("desktop");
        r2.cfg.app.legacy_gamepad = false;
        r2.sink.pads.clear();
        r2.tick_mode(4, &st, Mode::Normal);
        let last = *r2.sink.pads.last().unwrap();
        assert!(!last.0);
        assert_eq!(last.1, None);
    }

    #[test]
    fn mismatch_keeps_cursor_and_mouse_clicks_but_blocks_keys_launch_and_scroll() {
        // Regression: cursor used to freeze permanently when it left the
        // foreground window (Mode::Mismatch blocked the whole profile layer).
        let mut r = Rig::new("desktop");
        r.tick_mode(4, &neutral(), Mode::Mismatch);
        r.tick_mode(8, &neutral(), Mode::Mismatch);
        let _ = r.take();

        // Cursor stick still moves the pointer.
        let mut st = neutral();
        st.lx = 255;
        for ms in (12..=100).step_by(4) {
            r.tick_mode(ms, &st, Mode::Mismatch);
        }
        let ev = r.take();
        assert!(
            ev.iter().any(|e| matches!(e, Ev::Move(dx, _, _) if *dx > 0)),
            "cursor must move in Mismatch: {ev:?}"
        );

        // Mouse buttons still work (clicking activates the window under cursor).
        let mut st = neutral();
        st.cross = true;
        r.tick_mode(104, &st, Mode::Mismatch);
        let ev = r.take();
        assert!(
            ev.iter().any(|e| matches!(e, Ev::Mouse(MouseButtonName::Left, true))),
            "LMB press must work in Mismatch: {ev:?}"
        );
        st.cross = false;
        r.tick_mode(108, &st, Mode::Mismatch);
        let ev = r.take();
        assert!(
            ev.iter().any(|e| matches!(e, Ev::Mouse(MouseButtonName::Left, false))),
            "LMB release must work in Mismatch: {ev:?}"
        );

        // Keyboard (triangle = Esc), launcher (L2 = Telegram) are blocked.
        let mut st = neutral();
        st.triangle = true;
        st.l2 = 255;
        st.l2_digital = true;
        for ms in (112..=200).step_by(4) {
            r.tick_mode(ms, &st, Mode::Mismatch);
        }
        let ev = r.take();
        assert!(
            !ev.iter().any(|e| matches!(e, Ev::Key(_, _) | Ev::Launch(_))),
            "keyboard/launcher must stay blocked in Mismatch: {ev:?}"
        );

        // Scroll stick (desktop profile horizontal scroll) is also blocked.
        let mut st = neutral();
        st.rx = 255;
        for ms in (204..=320).step_by(4) {
            r.tick_mode(ms, &st, Mode::Mismatch);
        }
        let ev = r.take();
        assert!(
            !ev.iter().any(|e| matches!(e, Ev::Wheel(_, _) | Ev::WheelMod(_, _))),
            "scroll must stay blocked in Mismatch: {ev:?}"
        );

        // After the window is activated (Normal) keyboard bindings work again.
        let mut r2 = Rig::new("desktop");
        r2.tick_mode(4, &neutral(), Mode::Mismatch);
        r2.tick_mode(8, &neutral(), Mode::Mismatch);
        let _ = r2.take();
        r2.tick_mode(12, &neutral(), Mode::Normal);
        r2.tick_mode(16, &neutral(), Mode::Normal);
        let mut st = neutral();
        st.triangle = true;
        for ms in (20..=80).step_by(4) {
            r2.tick_mode(ms, &st, Mode::Normal);
        }
        let ev = r2.take();
        assert!(
            ev.iter().any(|e| matches!(e, Ev::Key(vk, _) if *vk == 0x1B)),
            "Esc binding must work again in Normal: {ev:?}"
        );
    }

    #[test]
    fn gyro_is_muted_in_capture_handoff_and_passive_modes() {
        let raw = [0, yaw_raw(100.0), 0];
        // Extension capture owns input: no built-in cursor motion at all.
        let mut r = Rig::new("desktop");
        enable_gyro(&mut r, |b| {
            b.gyro_deadzone = 0.0;
            b.gyro_smooth_threshold = 0.0;
            b.gyro_accel_strength = 0.0;
        });
        for ms in (4..=104).step_by(4) {
            r.tick_at(ms, &gyro_report(ms, raw));
        }
        assert!(r.engine.stats().gyro_active);
        let _ = r.take(); // drain normal aiming before entering capture
        let cap = TickFlags { tester_move: false, capture_input: true };
        for ms in (108..=300).step_by(4) {
            r.tick_flags(ms, &gyro_report(ms, raw), cap);
            assert_eq!(sum_moves(&mut r), (0, 0), "capture leaked gyro motion at {ms}");
        }
        assert!(!r.engine.stats().gyro_active);
        // After capture is released the profile re-latches and gyro works again.
        let mut resumed = 0;
        for ms in (304..=504).step_by(4) {
            r.tick_flags(ms, &gyro_report(ms, raw), TickFlags::default());
            resumed += sum_moves(&mut r).0;
        }
        assert!(resumed > 100, "gyro must resume after capture: {resumed}");

        for mode in [Mode::Handoff, Mode::Passive, Mode::Mismatch, Mode::Paused, Mode::Doom] {
            let mut r = Rig::new("desktop");
            enable_gyro(&mut r, |b| {
                b.gyro_deadzone = 0.0;
                b.gyro_smooth_threshold = 0.0;
                b.gyro_accel_strength = 0.0;
            });
            r.mode = mode;
            for ms in (4..=300).step_by(4) {
                r.tick_mode(ms, &gyro_report(ms, raw), mode);
                let ev = r.take();
                assert!(
                    !ev.iter().any(|e| matches!(e, Ev::Move(..))),
                    "gyro moved cursor in {mode:?} at {ms}: {ev:?}"
                );
            }
        }
    }

    #[test]
    fn gyro_stale_reports_and_timestamp_jumps_do_not_glide() {
        let mut r = Rig::new("desktop");
        enable_gyro(&mut r, |b| {
            b.gyro_deadzone = 0.0;
            b.gyro_smooth_threshold = 0.0;
            b.gyro_accel_strength = 0.0;
            b.gyro_sensitivity = 12.0;
        });
        let raw = [0, yaw_raw(100.0), 0];
        let mut total = 0;
        for ms in [4u64, 8] {
            r.tick_at(ms, &gyro_report(ms, raw));
            total += sum_moves(&mut r).0;
        }
        assert!((4..=6).contains(&total), "one 4 ms interval ≈ 4.8 px: {total}");
        // Same report repeated for ~100 ms: no integration, stale reset after 50 ms.
        let frozen = gyro_report(8, raw);
        for ms in (12..=100).step_by(4) {
            r.tick_at(ms, &frozen);
            total += sum_moves(&mut r).0;
        }
        assert_eq!(r.engine.stats().gyro_speed, 0.0, "stale motion must reset");
        assert!(!r.engine.stats().gyro_active);
        // Fresh report re-anchors: first report has dt=0, the next one +4 ms.
        r.tick_at(104, &gyro_report(104, raw));
        total += sum_moves(&mut r).0;
        assert!(r.engine.stats().gyro_active);
        r.tick_at(108, &gyro_report(108, raw));
        total += sum_moves(&mut r).0;
        assert!((9..=11).contains(&total), "only two 4 ms intervals may move: {total}");

        // Implausible timestamp jump (>50 ms) is re-anchored, not integrated.
        let mut r = Rig::new("desktop");
        enable_gyro(&mut r, |b| {
            b.gyro_deadzone = 0.0;
            b.gyro_smooth_threshold = 0.0;
            b.gyro_accel_strength = 0.0;
            b.gyro_sensitivity = 12.0;
        });
        let mut total = 0;
        for ms in [4u64, 8, 500, 504] {
            r.tick_at(ms, &gyro_report(ms, raw));
            total += sum_moves(&mut r).0;
        }
        // A 492 ms gap is also a stall (>40 ms), so dynamics reset and only
        // the two regular 4 ms intervals move (~4.8 px each).
        assert!((8..=12).contains(&total), "jump must not glide: {total}");
    }

    #[test]
    fn gyro_integrates_sensor_time_across_irregular_ticks_and_duplicates() {
        let mut r = Rig::new("desktop");
        enable_gyro(&mut r, |b| {
            b.gyro_deadzone = 0.0;
            b.gyro_smooth_threshold = 0.0;
            b.gyro_accel_strength = 0.0;
            b.gyro_sensitivity = 12.0;
        });
        let raw = [0, yaw_raw(100.0), 0];
        // Reports at 4, 8, 10 ms; the 12 ms tick repeats the 10 ms timestamp;
        // the next new report is at 14 ms. Total sensor time = 10 ms → ~12 px.
        let mut total = 0;
        for ms in [4u64, 8, 10, 14] {
            r.tick_at(ms, &gyro_report(ms, raw));
            total += sum_moves(&mut r).0;
        }
        r.tick_at(12, &gyro_report(10, raw)); // duplicate state: must not double-count
        total += sum_moves(&mut r).0;
        assert!((10..=13).contains(&total), "sensor-time total must be 10 ms (~12 px): {total}");
    }

    #[test]
    fn gyro_ignores_bt_simple_reports_and_handles_extremes_finitely() {
        // BT simple report (full = false) has no motion data at all.
        let mut r = Rig::new("desktop");
        enable_gyro(&mut r, |b| {
            b.gyro_deadzone = 0.0;
            b.gyro_smooth_threshold = 0.0;
            b.gyro_accel_strength = 0.0;
        });
        for ms in (4..=204).step_by(4) {
            let mut st = gyro_report(ms, [2000, -2000, 2000]);
            st.full = false;
            r.tick_at(ms, &st);
            assert_eq!(sum_moves(&mut r), (0, 0));
        }
        assert!(!r.engine.stats().gyro_active);

        // Extreme raw values at ±2000 °/s stay finite and saturate the cap.
        let mut r = Rig::new("desktop");
        enable_gyro(&mut r, |b| {
            b.gyro_deadzone = 0.0;
            b.gyro_smooth_threshold = 0.0;
        });
        for ms in (4..=404).step_by(4) {
            r.tick_at(ms, &gyro_report(ms, [32767, 32767, i16::MIN]));
        }
        let (dx, dy) = sum_moves(&mut r);
        assert!(dx < -1000 && dy < -1000, "raw +yaw/+pitch should aim left/up: {dx},{dy}");
        assert!(dx > -30000 && dy > -30000, "movement should stay bounded: {dx},{dy}");
        let st = r.engine.stats();
        assert!(st.gyro_speed.is_finite() && st.gyro_gain.is_finite());
        assert!(st.gyro_speed <= 2900.0, "speed={}", st.gyro_speed);
    }
}
