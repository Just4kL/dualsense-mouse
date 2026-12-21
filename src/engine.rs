//! Controller -> mouse/keyboard translation engine.
//!
//! The engine is deterministic and side-effect free apart from the injected
//! [`InputSink`]: tests drive it with synthetic [`ControllerState`] snapshots
//! and an explicit clock. The real application runs it on a 500 Hz thread with
//! a Win32 `SendInput` sink.

use crate::config::{CursorMode, DownChordAction, Settings};
use crate::dualsense::{ControllerState, TouchPoint};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Analog trigger travel (0..=255) at which L2/R2 count as pressed.
pub const TRIGGER_THRESHOLD: u8 = 96;

// Virtual-key codes used by the shortcuts (Windows VK_* constants).
pub const VK_LCONTROL: u16 = 0xA2;
pub const VK_LMENU: u16 = 0xA4;
pub const VK_LWIN: u16 = 0x5B;
pub const VK_RETURN: u16 = 0x0D;
pub const VK_ESCAPE: u16 = 0x1B;
pub const VK_TAB: u16 = 0x09;
pub const VK_F4: u16 = 0x73;
pub const VK_DOWN: u16 = 0x28;
pub const VK_C: u16 = 0x43;
pub const VK_V: u16 = 0x56;

/// Every key the engine can inject. Reference list for diagnostics and a
/// safety net in [`Win32Sink::release_all`](crate::inject::Win32Sink).
pub const INJECTED_KEYS: &[u16] = &[
    VK_LCONTROL, VK_LMENU, VK_LWIN, VK_RETURN, VK_ESCAPE, VK_TAB, VK_F4, VK_DOWN, VK_C, VK_V,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WheelAxis {
    Horizontal,
    Vertical,
}

/// Destination for injected input. Implemented by the Win32 sink and by a
/// recording sink in tests / dry-run mode.
pub trait InputSink: Send {
    /// Move the cursor by `dx`,`dy` pixels (positive x = right, positive y = down).
    fn move_cursor(&mut self, dx: i32, dy: i32, mode: CursorMode);
    fn mouse_button(&mut self, button: MouseButton, down: bool);
    /// `delta` is in wheel units: +120 = one notch; positive horizontal = right,
    /// positive vertical = up. Smaller values are possible in smooth mode.
    fn wheel(&mut self, axis: WheelAxis, delta: i32);
    fn key(&mut self, vk: u16, down: bool);
    fn open_telegram(&mut self);
    /// Lift every mouse button and key the engine might have left pressed.
    fn release_all(&mut self);
}

/// Live diagnostics displayed in the settings window.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EngineStats {
    /// Smoothed stick cursor velocity, px/s.
    pub stick_vx: f32,
    pub stick_vy: f32,
    /// Smoothed finger speed on the touchpad, touchpad units/s.
    pub touch_speed: f32,
    /// Effective touchpad multiplier (px per touchpad unit) including acceleration.
    pub touch_gain: f32,
    /// Smoothed scroll rate, notches/s (signed).
    pub scroll_h_rate: f32,
    pub scroll_v_rate: f32,
}

// ---- Tuning constants (not user-facing) ----
const COMBO_MOD_DELAY_MS: u64 = 8;
const COMBO_HOLD_MS: u64 = 28;
const COMBO_RELEASE_GAP_MS: u64 = 8;
const TAP_HOLD_MS: u64 = 22;
const ENTER_REPEAT_DELAY_MS: u64 = 400;
const ENTER_REPEAT_INTERVAL_MS: u64 = 50;
const WHEEL_EMIT_INTERVAL_MS: u64 = 8;
const FULL_WHEEL_CHUNK: f64 = 120.0;
const SMOOTH_WHEEL_CHUNK: f64 = 40.0;
const WHEEL_ACC_CAP: f64 = 240.0;
const SCROLL_TAU_MS: f64 = 25.0;
const SCROLL_IDLE_RESET_S: f64 = 0.10;
/// Ticks longer than this are treated as a stall: velocities/anchors reset,
/// nothing is moved on that tick (prevents cursor teleport after sleep/lag).
const STALL_RESET_S: f64 = 0.040;
/// Integration step is clamped to this to avoid jumps on moderate delays.
const DT_MAX_S: f64 = 0.008;
/// Finger samples further apart than this are re-anchored without movement.
const TOUCH_GAP_S: f64 = 0.040;
/// Single-sample finger jump larger than this (touchpad units) is ignored.
const TOUCH_JUMP_UNITS: f64 = 300.0;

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
}

pub struct Engine {
    active: bool,
    synced: bool,
    last_tick: Option<Instant>,
    prev: ControllerState,

    // Cursor integration (shared by stick + touchpad), in pixels.
    fx: f64,
    fy: f64,
    stick_vx: f64,
    stick_vy: f64,

    // Touchpad.
    touch_anchor: Option<TouchAnchor>,
    touch_speed: f64,
    touch_gain: f64,

    // Scrolling.
    scroll_vx: f64,
    scroll_vy: f64,
    acc_h: f64,
    acc_v: f64,
    scroll_h_idle: f64,
    scroll_v_idle: f64,
    last_wheel_emit: Option<Instant>,

    // Buttons.
    lmb_down: bool,
    rmb_down: bool,
    square_held: bool,
    square_consumed: bool,
    l2_active: bool,
    r2_active: bool,
    r2_next_repeat: Option<Instant>,

    // Delayed key down/up events (modifier combos and taps).
    queue: VecDeque<PendingKey>,

    events: Vec<String>,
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
            active: false,
            synced: false,
            last_tick: None,
            prev: ControllerState::default(),
            fx: 0.0,
            fy: 0.0,
            stick_vx: 0.0,
            stick_vy: 0.0,
            touch_anchor: None,
            touch_speed: 0.0,
            touch_gain: 0.0,
            scroll_vx: 0.0,
            scroll_vy: 0.0,
            acc_h: 0.0,
            acc_v: 0.0,
            scroll_h_idle: 0.0,
            scroll_v_idle: 0.0,
            last_wheel_emit: None,
            lmb_down: false,
            rmb_down: false,
            square_held: false,
            square_consumed: false,
            l2_active: false,
            r2_active: false,
            r2_next_repeat: None,
            queue: VecDeque::new(),
            events: Vec::new(),
            stats: EngineStats::default(),
        }
    }

    pub fn stats(&self) -> &EngineStats {
        &self.stats
    }

    /// Human-readable action descriptions generated since the last call.
    pub fn drain_events(&mut self) -> Vec<String> {
        std::mem::take(&mut self.events)
    }

    fn emit(&mut self, text: impl Into<String>) {
        self.events.push(text.into());
    }

    /// One engine step.
    ///
    /// * `state = None` means "controller disconnected or driver paused":
    ///   everything is released and dynamic state is reset.
    /// * The first tick with `Some(state)` after activation only synchronises
    ///   the edge detectors and anchors the touchpad, so nothing fires and the
    ///   cursor does not jump.
    pub fn tick(
        &mut self,
        now: Instant,
        state: Option<&ControllerState>,
        settings: &Settings,
        sink: &mut dyn InputSink,
    ) {
        let Some(st) = state else {
            self.deactivate(sink);
            return;
        };

        if !self.synced {
            self.activate_sync(now, st, settings);
            return;
        }

        self.active = true;
        self.flush_queue(now, sink);

        let raw_dt = self
            .last_tick
            .map(|t| now.saturating_duration_since(t).as_secs_f64())
            .unwrap_or(0.0);
        self.last_tick = Some(now);

        let mut dt = raw_dt.clamp(0.0005, DT_MAX_S);
        if raw_dt > STALL_RESET_S {
            // Long gap between ticks (system sleep, debugger pause, heavy load):
            // drop all motion state, do not move on this tick and re-anchor the
            // touchpad below. Button edges are still processed normally.
            self.clear_dynamics(settings);
            dt = 0.0;
        }

        // Movement first so a click triggered on this tick happens at the new spot.
        self.process_stick(dt, st, settings);
        self.process_touchpad(now, dt, st, settings);
        self.flush_cursor(settings, sink);
        self.process_scroll(now, dt, st, settings, sink);
        self.process_buttons(now, st, settings, sink);
        self.process_triggers(now, st, sink);
        self.process_repeat(now);

        self.flush_queue(now, sink);
        self.prev = *st;
        self.publish_stats(settings);
    }

    /// Called when the application exits.
    pub fn shutdown(&mut self, sink: &mut dyn InputSink) {
        self.deactivate(sink);
    }

    // ------------------------------------------------------------------
    // Activation / reset
    // ------------------------------------------------------------------

    fn activate_sync(&mut self, now: Instant, st: &ControllerState, settings: &Settings) {
        self.synced = true;
        self.active = true;
        self.last_tick = Some(now);
        self.prev = *st;
        self.queue.clear();
        self.clear_dynamics(settings);

        // Anchor an already-touching finger so it does not produce a jump.
        if let Some((slot, x, y)) = primary_touch(&st.touch) {
            self.touch_anchor = Some(TouchAnchor {
                slot,
                x,
                y,
                time: now,
            });
        }

        // Mirror held buttons/triggers so nothing fires on activation.
        self.lmb_down = false;
        self.rmb_down = false;
        self.square_held = st.square;
        self.square_consumed = st.square;
        self.l2_active = st.l2_active(TRIGGER_THRESHOLD);
        self.r2_active = st.r2_active(TRIGGER_THRESHOLD);
        self.r2_next_repeat = None;
        self.publish_stats(settings);
    }

    fn deactivate(&mut self, sink: &mut dyn InputSink) {
        let was_live =
            self.active || self.synced || self.lmb_down || self.rmb_down || !self.queue.is_empty();
        if was_live {
            self.queue.clear();
            sink.release_all();
        }
        self.active = false;
        self.synced = false;
        self.last_tick = None;
        self.prev = ControllerState::default();
        self.lmb_down = false;
        self.rmb_down = false;
        self.square_held = false;
        self.square_consumed = false;
        self.l2_active = false;
        self.r2_active = false;
        self.r2_next_repeat = None;
        self.fx = 0.0;
        self.fy = 0.0;
        self.stick_vx = 0.0;
        self.stick_vy = 0.0;
        self.touch_anchor = None;
        self.touch_speed = 0.0;
        self.touch_gain = 0.0;
        self.scroll_vx = 0.0;
        self.scroll_vy = 0.0;
        self.acc_h = 0.0;
        self.acc_v = 0.0;
        self.scroll_h_idle = 0.0;
        self.scroll_v_idle = 0.0;
        self.last_wheel_emit = None;
        self.stats = EngineStats::default();
    }

    /// Reset velocities, accumulators and touch anchoring, keeping button state.
    fn clear_dynamics(&mut self, settings: &Settings) {
        self.fx = 0.0;
        self.fy = 0.0;
        self.stick_vx = 0.0;
        self.stick_vy = 0.0;
        self.touch_anchor = None;
        self.touch_speed = 0.0;
        self.touch_gain = settings.tp_base_sensitivity as f64;
        self.scroll_vx = 0.0;
        self.scroll_vy = 0.0;
        self.acc_h = 0.0;
        self.acc_v = 0.0;
        self.scroll_h_idle = 0.0;
        self.scroll_v_idle = 0.0;
        self.last_wheel_emit = None;
    }

    fn publish_stats(&mut self, settings: &Settings) {
        self.stats = EngineStats {
            stick_vx: self.stick_vx as f32,
            stick_vy: self.stick_vy as f32,
            touch_speed: self.touch_speed as f32,
            touch_gain: if self.touch_anchor.is_some() {
                self.touch_gain as f32
            } else {
                settings.tp_base_sensitivity
            },
            scroll_h_rate: self.scroll_vx as f32,
            scroll_v_rate: self.scroll_vy as f32,
        };
    }

    // ------------------------------------------------------------------
    // Delayed key queue
    // ------------------------------------------------------------------

    fn queue_key(&mut self, at: Instant, vk: u16, down: bool) {
        let at = match self.queue.back() {
            Some(back) if back.at > at => back.at,
            _ => at,
        };
        self.queue.push_back(PendingKey { at, vk, down });
    }

    fn queue_tap(&mut self, now: Instant, vk: u16) {
        self.queue_key(now, vk, true);
        self.queue_key(now + Duration::from_millis(TAP_HOLD_MS), vk, false);
    }

    /// Modifier-held combination: mod↓, key↓, key↑, mod↑ with small gaps so
    /// Windows/apps reliably see the modifier as held.
    fn queue_combo(&mut self, now: Instant, modifier: u16, key: u16) {
        let key_down = now + Duration::from_millis(COMBO_MOD_DELAY_MS);
        let key_up = key_down + Duration::from_millis(COMBO_HOLD_MS);
        let mod_up = key_up + Duration::from_millis(COMBO_RELEASE_GAP_MS);
        self.queue_key(now, modifier, true);
        self.queue_key(key_down, key, true);
        self.queue_key(key_up, key, false);
        self.queue_key(mod_up, modifier, false);
    }

    fn flush_queue(&mut self, now: Instant, sink: &mut dyn InputSink) {
        while let Some(front) = self.queue.front() {
            if front.at > now {
                break;
            }
            let ev = self.queue.pop_front().unwrap();
            sink.key(ev.vk, ev.down);
        }
    }

    // ------------------------------------------------------------------
    // Cursor movement: left stick
    // ------------------------------------------------------------------

    fn process_stick(&mut self, dt: f64, st: &ControllerState, s: &Settings) {
        let nx = normalize_axis(st.lx);
        let ny = normalize_axis(st.ly);
        let (tx, ty) = stick_target(nx, ny, s);

        let alpha = smoothing_alpha(dt, s.stick_smoothing_ms as f64);
        self.stick_vx += (tx - self.stick_vx) * alpha;
        self.stick_vy += (ty - self.stick_vy) * alpha;

        // Stop cleanly instead of crawling forever from exponential decay.
        if tx == 0.0 && ty == 0.0 && self.stick_vx.hypot(self.stick_vy) < 1.0 {
            self.stick_vx = 0.0;
            self.stick_vy = 0.0;
        }

        if dt > 0.0 {
            self.fx += self.stick_vx * dt;
            self.fy += self.stick_vy * dt;
        }
    }

    // ------------------------------------------------------------------
    // Cursor movement: touchpad with speed-based acceleration
    // ------------------------------------------------------------------

    fn process_touchpad(
        &mut self,
        now: Instant,
        dt: f64,
        st: &ControllerState,
        s: &Settings,
    ) {
        let base = s.tp_base_sensitivity.clamp(0.01, 20.0) as f64;
        let Some((slot, x, y)) = primary_touch(&st.touch) else {
            self.touch_anchor = None;
            self.touch_speed = 0.0;
            self.touch_gain = base;
            return;
        };

        let Some(anchor) = self.touch_anchor else {
            self.touch_anchor = Some(TouchAnchor { slot, x, y, time: now });
            self.touch_speed = 0.0;
            self.touch_gain = base;
            return;
        };

        // First finger lifted and the other slot took over: re-anchor silently.
        if anchor.slot != slot {
            self.touch_anchor = Some(TouchAnchor { slot, x, y, time: now });
            self.touch_speed = 0.0;
            self.touch_gain = base;
            return;
        }

        // No new position yet (reports arrive at ~250 Hz, engine ticks at 500 Hz).
        // Keep the anchor time (it measures finger movement time) but let the
        // smoothed finger speed decay so a later slow move is not accelerated
        // by stale speed from an earlier fast swipe.
        if anchor.x == x && anchor.y == y {
            let tau_ms = s.tp_smoothing_ms as f64;
            if tau_ms <= 0.05 {
                self.touch_speed = 0.0;
            } else if dt > 0.0 {
                self.touch_speed *= (-dt / (tau_ms / 1000.0)).exp();
            }
            let boost = accel_boost(
                self.touch_speed,
                s.tp_accel_ref as f64,
                s.tp_accel_strength as f64,
                s.tp_accel_max as f64,
                s.tp_accel_exp as f64,
            );
            self.touch_gain = base * boost;
            return;
        }

        let dt_s = now.saturating_duration_since(anchor.time).as_secs_f64();
        if dt_s > TOUCH_GAP_S {
            // Long pause or lift/re-touch: start a fresh anchor, no movement.
            self.touch_anchor = Some(TouchAnchor { slot, x, y, time: now });
            self.touch_speed = 0.0;
            self.touch_gain = base;
            return;
        }

        let dx = x as f64 - anchor.x as f64;
        let dy = y as f64 - anchor.y as f64;
        let dist = dx.hypot(dy);

        // Single-sample teleport (sensor glitch / second finger): ignore it.
        if dist > TOUCH_JUMP_UNITS {
            self.touch_anchor = Some(TouchAnchor { slot, x, y, time: now });
            return;
        }

        let dt_eff = dt_s.max(0.0005);
        let inst_speed = dist / dt_eff;
        let alpha = smoothing_alpha(dt_eff, s.tp_smoothing_ms as f64);
        self.touch_speed += (inst_speed - self.touch_speed) * alpha;

        let boost = accel_boost(
            self.touch_speed,
            s.tp_accel_ref as f64,
            s.tp_accel_strength as f64,
            s.tp_accel_max as f64,
            s.tp_accel_exp as f64,
        );
        let gain = base * boost;
        self.touch_gain = gain;

        self.fx += dx * gain;
        self.fy += dy * gain;
        self.touch_anchor = Some(TouchAnchor { slot, x, y, time: now });
    }

    /// Convert accumulated float pixel motion into integer SendInput steps.
    fn flush_cursor(&mut self, s: &Settings, sink: &mut dyn InputSink) {
        let dx = self.fx.trunc();
        let dy = self.fy.trunc();
        if dx != 0.0 || dy != 0.0 {
            self.fx -= dx;
            self.fy -= dy;
            sink.move_cursor(dx as i32, dy as i32, s.cursor_mode);
        }
    }

    // ------------------------------------------------------------------
    // Right stick -> horizontal (and optional vertical) wheel scrolling
    // ------------------------------------------------------------------

    fn process_scroll(
        &mut self,
        now: Instant,
        dt: f64,
        st: &ControllerState,
        s: &Settings,
        sink: &mut dyn InputSink,
    ) {
        let dz = s.scroll_deadzone as f64;
        let exp = s.scroll_curve as f64;
        let nx = normalize_axis(st.rx);
        let ny = normalize_axis(st.ry);

        let mut target_h = axis_shape(nx, dz, exp) * s.scroll_h_speed as f64;
        if s.scroll_invert_h {
            target_h = -target_h;
        }
        let target_v = if s.scroll_vertical {
            // Stick up (negative raw Y) scrolls the wheel up (positive delta).
            axis_shape(-ny, dz, exp) * s.scroll_v_speed as f64
        } else {
            0.0
        };

        // Stick reversed direction: drop the old-direction velocity and any
        // leftover accumulator immediately, so the scroll reacts at once
        // instead of finishing stale notches in the previous direction.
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

        // Kill tiny exponential tails when the stick is centred.
        if target_h == 0.0 && self.scroll_vx.abs() < 0.02 {
            self.scroll_vx = 0.0;
        }
        if target_v == 0.0 && self.scroll_vy.abs() < 0.02 {
            self.scroll_vy = 0.0;
        }

        if dt > 0.0 {
            if target_h != 0.0 {
                self.scroll_h_idle = 0.0;
            } else {
                self.scroll_h_idle += dt;
            }
            if target_v != 0.0 {
                self.scroll_v_idle = 0.0;
            } else {
                self.scroll_v_idle += dt;
            }
            if self.scroll_h_idle > SCROLL_IDLE_RESET_S {
                self.acc_h = 0.0;
            }
            if self.scroll_v_idle > SCROLL_IDLE_RESET_S {
                self.acc_v = 0.0;
            }

            self.acc_h = accumulate_wheel(self.acc_h, self.scroll_vx, dt);
            self.acc_v = accumulate_wheel(self.acc_v, self.scroll_vy, dt);
        }

        let can_emit = self
            .last_wheel_emit
            .map_or(true, |t| now.saturating_duration_since(t) >= Duration::from_millis(WHEEL_EMIT_INTERVAL_MS));
        if !can_emit {
            return;
        }

        let chunk = if s.scroll_smooth {
            SMOOTH_WHEEL_CHUNK
        } else {
            FULL_WHEEL_CHUNK
        };
        let mut emitted = false;
        if let Some(delta) = take_wheel_chunk(&mut self.acc_h, chunk) {
            sink.wheel(WheelAxis::Horizontal, delta);
            emitted = true;
        }
        if let Some(delta) = take_wheel_chunk(&mut self.acc_v, chunk) {
            sink.wheel(WheelAxis::Vertical, delta);
            emitted = true;
        }
        if emitted {
            self.last_wheel_emit = Some(now);
        }
    }

    // ------------------------------------------------------------------
    // Buttons
    // ------------------------------------------------------------------

    fn process_buttons(
        &mut self,
        now: Instant,
        st: &ControllerState,
        s: &Settings,
        sink: &mut dyn InputSink,
    ) {
        let prev = self.prev;

        // Cross (X): left mouse button. Press & hold drags, release drops.
        if st.cross && !prev.cross {
            self.lmb_down = true;
            sink.mouse_button(MouseButton::Left, true);
            self.emit("×  →  ЛКМ (клик; удержание — перетаскивание)");
        } else if !st.cross && prev.cross && self.lmb_down {
            self.lmb_down = false;
            sink.mouse_button(MouseButton::Left, false);
        }

        // Circle (O): right mouse button.
        if st.circle && !prev.circle {
            self.rmb_down = true;
            sink.mouse_button(MouseButton::Right, true);
            self.emit("○  →  ПКМ (контекстное меню)");
        } else if !st.circle && prev.circle && self.rmb_down {
            self.rmb_down = false;
            sink.mouse_button(MouseButton::Right, false);
        }

        // Triangle: Esc.
        if st.triangle && !prev.triangle {
            self.queue_tap(now, VK_ESCAPE);
            self.emit("△  →  Esc");
        }

        // L1: our choice — Alt+Tab window switcher.
        if st.l1 && !prev.l1 {
            self.queue_combo(now, VK_LMENU, VK_TAB);
            self.emit("L1  →  Alt+Tab (переключение окон)");
        }

        // Square: release = copy, unless a chord fires while it is held.
        if st.square && !prev.square {
            self.square_held = true;
            self.square_consumed = false;
        }
        if self.square_held && st.square && !self.square_consumed {
            if st.r1 {
                // Square + R1 -> paste.
                self.square_consumed = true;
                self.queue_combo(now, VK_LCONTROL, VK_V);
                self.emit("□ + R1  →  Ctrl+V (вставить)");
            } else if st.dpad_down {
                // Square + D-pad Down -> close (default) or minimize.
                self.square_consumed = true;
                match s.down_chord_action {
                    DownChordAction::Close => {
                        self.queue_combo(now, VK_LMENU, VK_F4);
                        self.emit("□ + D-pad ↓  →  Alt+F4 (закрыть окно)");
                    }
                    DownChordAction::Minimize => {
                        self.queue_combo(now, VK_LWIN, VK_DOWN);
                        self.emit("□ + D-pad ↓  →  Win+↓ (свернуть окно)");
                    }
                }
            } else if st.dpad_up {
                // Square + D-pad Up -> minimize.
                self.square_consumed = true;
                self.queue_combo(now, VK_LWIN, VK_DOWN);
                self.emit("□ + D-pad ↑  →  Win+↓ (свернуть окно)");
            }
        }
        if !st.square && prev.square {
            if self.square_held && !self.square_consumed {
                self.queue_combo(now, VK_LCONTROL, VK_C);
                self.emit("□  →  Ctrl+C (копировать)");
            }
            self.square_held = false;
            self.square_consumed = false;
        }
    }

    // ------------------------------------------------------------------
    // Triggers: L2 -> Telegram, R2 -> Enter (with key-repeat)
    // ------------------------------------------------------------------

    fn process_triggers(&mut self, now: Instant, st: &ControllerState, sink: &mut dyn InputSink) {
        let l2 = st.l2_active(TRIGGER_THRESHOLD);
        if l2 && !self.l2_active {
            self.l2_active = true;
            sink.open_telegram();
            self.emit("L2  →  Telegram");
        } else if !l2 && self.l2_active {
            self.l2_active = false;
        }

        let r2 = st.r2_active(TRIGGER_THRESHOLD);
        if r2 && !self.r2_active {
            self.r2_active = true;
            self.queue_tap(now, VK_RETURN);
            self.r2_next_repeat = Some(now + Duration::from_millis(ENTER_REPEAT_DELAY_MS));
            self.emit("R2  →  Enter (подтвердить; удержание — повтор)");
        } else if !r2 && self.r2_active {
            self.r2_active = false;
            self.r2_next_repeat = None;
        }
    }

    fn process_repeat(&mut self, now: Instant) {
        if !self.r2_active {
            return;
        }
        if let Some(next) = self.r2_next_repeat {
            if now >= next {
                self.queue_tap(now, VK_RETURN);
                self.r2_next_repeat = Some(now + Duration::from_millis(ENTER_REPEAT_INTERVAL_MS));
            }
        }
    }
}

// ----------------------------------------------------------------------
// Pure helper functions
// ----------------------------------------------------------------------

/// Map raw stick byte (0..=255, 128 neutral) to -1.0..=1.0.
pub fn normalize_axis(raw: u8) -> f64 {
    ((raw as f64 - 128.0) / 127.0).clamp(-1.0, 1.0)
}

/// Left stick -> cursor velocity target in px/s (radial dead zone + curve).
fn stick_target(nx: f64, ny: f64, s: &Settings) -> (f64, f64) {
    let dz = (s.stick_deadzone as f64).clamp(0.0, 0.95);
    let mag = nx.hypot(ny);
    if mag <= dz || mag <= 0.0 {
        return (0.0, 0.0);
    }
    let scaled = ((mag - dz) / (1.0 - dz)).clamp(0.0, 1.0);
    let speed = s.stick_speed.max(0.0) as f64 * scaled.powf(s.stick_curve.max(0.1) as f64);
    (nx / mag * speed, ny / mag * speed)
}

/// One axis of the right stick -> scroll rate in notches/s (signed).
fn axis_shape(n: f64, dz: f64, exp: f64) -> f64 {
    let a = n.abs();
    if a <= dz || dz >= 0.999 {
        return 0.0;
    }
    let scaled = ((a - dz) / (1.0 - dz)).clamp(0.0, 1.0);
    n.signum() * scaled.powf(exp.max(0.1))
}

/// Speed-dependent touchpad boost: 1 + strength * (speed/ref)^exp, capped.
pub fn accel_boost(speed: f64, ref_speed: f64, strength: f64, max_boost: f64, exp: f64) -> f64 {
    let cap = max_boost.max(1.0);
    if strength <= 0.0 || speed <= 0.0 {
        return 1.0;
    }
    let ratio = speed / ref_speed.max(1.0);
    (1.0 + strength * ratio.powf(exp.max(0.05))).clamp(1.0, cap)
}

/// Exponential smoothing factor for a time step `dt` (seconds) and time
/// constant `tau_ms` (milliseconds). `tau_ms <= 0.05` means no smoothing.
fn smoothing_alpha(dt: f64, tau_ms: f64) -> f64 {
    if tau_ms <= 0.05 {
        return 1.0;
    }
    let tau = tau_ms / 1000.0;
    if dt <= 0.0 {
        return 0.0;
    }
    1.0 - (-dt / tau).exp()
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

/// Add one tick of wheel motion (in 120-unit notches) to the accumulator.
/// Direction reversals and idle gaps discard stale opposite remainder so the
/// scroll reacts immediately instead of "unwinding" old units first.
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

/// Emit at most one chunk per call if enough units have accumulated.
fn take_wheel_chunk(acc: &mut f64, chunk: f64) -> Option<i32> {
    if acc.abs() + 1e-9 >= chunk {
        let sign = acc.signum();
        *acc -= sign * chunk;
        Some((sign * chunk).round() as i32)
    } else {
        None
    }
}

// ----------------------------------------------------------------------
// Tests
// ----------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{CursorMode, DownChordAction};
    use crate::dualsense::{ControllerState, TouchPoint, Transport};

    #[derive(Debug, Clone, PartialEq)]
    enum Ev {
        Move { dx: i32, dy: i32, mode: CursorMode },
        Button(MouseButton, bool),
        Wheel(WheelAxis, i32),
        Key(u16, bool),
        Telegram,
        ReleaseAll,
    }

    #[derive(Default)]
    struct MockSink {
        events: Vec<Ev>,
    }

    impl InputSink for MockSink {
        fn move_cursor(&mut self, dx: i32, dy: i32, mode: CursorMode) {
            self.events.push(Ev::Move { dx, dy, mode });
        }
        fn mouse_button(&mut self, button: MouseButton, down: bool) {
            self.events.push(Ev::Button(button, down));
        }
        fn wheel(&mut self, axis: WheelAxis, delta: i32) {
            self.events.push(Ev::Wheel(axis, delta));
        }
        fn key(&mut self, vk: u16, down: bool) {
            self.events.push(Ev::Key(vk, down));
        }
        fn open_telegram(&mut self) {
            self.events.push(Ev::Telegram);
        }
        fn release_all(&mut self) {
            self.events.push(Ev::ReleaseAll);
        }
    }

    impl MockSink {
        fn take(&mut self) -> Vec<Ev> {
            std::mem::take(&mut self.events)
        }
        fn moves(&mut self) -> Vec<(i32, i32)> {
            self.events
                .iter()
                .filter_map(|e| match e {
                    Ev::Move { dx, dy, .. } => Some((*dx, *dy)),
                    _ => None,
                })
                .collect()
        }
        fn keys(&mut self) -> Vec<(u16, bool)> {
            self.events
                .iter()
                .filter_map(|e| match e {
                    Ev::Key(vk, down) => Some((*vk, *down)),
                    _ => None,
                })
                .collect()
        }
    }

    fn neutral() -> ControllerState {
        ControllerState {
            lx: 128,
            ly: 128,
            rx: 128,
            ry: 128,
            transport: Transport::Usb,
            ..ControllerState::default()
        }
    }

    fn touch_xy(x: u16, y: u16) -> TouchPoint {
        TouchPoint { active: true, id: 1, x, y }
    }

    fn instant_settings() -> Settings {
        Settings {
            stick_smoothing_ms: 0.0,
            tp_smoothing_ms: 0.0,
            ..Settings::default()
        }
    }

    struct Rig {
        engine: Engine,
        sink: MockSink,
        t0: Instant,
    }

    impl Rig {
        fn new() -> Self {
            let mut r = Rig {
                engine: Engine::new(),
                sink: MockSink::default(),
                t0: Instant::now(),
            };
            // Activation/sync tick at t=0.
            r.tick(0, &neutral(), &instant_settings_raw());
            r.sink.take();
            r.engine.drain_events();
            r
        }

        fn tick(&mut self, ms: u64, st: &ControllerState, s: &Settings) {
            self.engine.tick(self.t0 + Duration::from_millis(ms), Some(st), s, &mut self.sink);
        }
    }

    fn instant_settings_raw() -> Settings {
        instant_settings()
    }

    fn run_until(rig: &mut Rig, from_ms: u64, to_ms: u64, step_ms: u64, st: &ControllerState, s: &Settings) {
        let mut t = from_ms;
        while t <= to_ms {
            rig.tick(t, st, s);
            t += step_ms;
        }
    }

    // ---- Stick cursor ----

    #[test]
    fn normalized_axis_maps_endpoints() {
        assert_eq!(normalize_axis(0), -1.0);
        assert_eq!(normalize_axis(128), 0.0);
        assert_eq!(normalize_axis(255), 1.0);
    }

    #[test]
    fn stick_moves_cursor_with_radial_deadzone() {
        let mut rig = Rig::new();
        let mut s = instant_settings();
        s.stick_speed = 1000.0;
        s.stick_deadzone = 0.1;
        s.stick_curve = 1.0;
        s.cursor_mode = CursorMode::Absolute;

        // Inside dead zone: raw 138 -> 0.0787 < 0.1, no movement.
        let mut st = neutral();
        st.lx = 138;
        run_until(&mut rig, 4, 40, 4, &st, &s);
        assert!(rig.sink.take().is_empty(), "dead zone must suppress motion");

        // Full right: 1000 px/s * 4 ms = 4 px per tick.
        let mut st = neutral();
        st.lx = 255;
        rig.tick(44, &st, &s);
        assert_eq!(rig.sink.take(), vec![Ev::Move { dx: 4, dy: 0, mode: CursorMode::Absolute }]);
        rig.tick(48, &st, &s);
        assert_eq!(rig.sink.take(), vec![Ev::Move { dx: 4, dy: 0, mode: CursorMode::Absolute }]);
    }

    #[test]
    fn stick_curve_applies_to_radial_magnitude() {
        let mut rig = Rig::new();
        let mut s = instant_settings();
        s.stick_speed = 1000.0;
        s.stick_deadzone = 0.1;
        s.stick_curve = 2.0;

        // nx = 198 -> 70/127 = 0.55118; scaled = (0.55118-0.1)/0.9 = 0.50131; ^2 = 0.2513.
        // speed = 251.3 px/s -> 4 ms = 1.005 px.
        let mut st = neutral();
        st.lx = 198;
        rig.tick(4, &st, &s);
        let moves = rig.sink.moves();
        assert_eq!(moves, vec![(1, 0)], "first tick truncates 1.005 px to 1, keeps 0.005");
        let stats = rig.engine.stats();
        assert!((stats.stick_vx - 251.3).abs() < 1.0, "vx={}", stats.stick_vx);

        // Fraction accumulates: over 100 ticks (400 ms) ≈ 100.5 px -> 100 or 101 px.
        let mut total = 1;
        for i in 0..99 {
            rig.tick(8 + i * 4, &st, &s);
        }
        total += rig.sink.take().iter().filter_map(|e| match e {
            Ev::Move { dx, .. } => Some(*dx),
            _ => None,
        }).sum::<i32>();
        assert!((99..=102).contains(&total), "total={total}");
    }

    #[test]
    fn subpixel_motion_accumulates_without_loss() {
        let mut rig = Rig::new();
        let mut s = instant_settings();
        s.stick_speed = 100.0; // 0.4 px per 4 ms tick
        s.stick_deadzone = 0.0;
        s.stick_curve = 1.0;
        let mut st = neutral();
        st.lx = 255;
        let mut total = 0;
        let mut t = 4;
        for _ in 0..25 {
            rig.tick(t, &st, &s);
            t += 4;
        }
        for e in rig.sink.take() {
            if let Ev::Move { dx, .. } = e {
                total += dx;
            }
        }
        // 25 ticks * 0.4 px = 10 px exactly.
        assert_eq!(total, 10);
    }

    #[test]
    fn diagonal_stick_uses_radial_not_square_shape() {
        let mut rig = Rig::new();
        let mut s = instant_settings();
        s.stick_speed = 1000.0;
        s.stick_deadzone = 0.5;
        s.stick_curve = 1.0;
        let mut st = neutral();
        st.lx = 128 + 54; // 54/127 = 0.4252
        st.ly = 128 + 54;
        // magnitude = 0.6013; scaled = 0.2026; speed = 202.6 px/s; direction 45°.
        rig.tick(4, &st, &s);
        let stats = rig.engine.stats();
        let speed = stats.stick_vx.hypot(stats.stick_vy) as f64;
        assert!((speed - 202.6).abs() < 2.0, "speed={speed}");
        assert!((stats.stick_vx - stats.stick_vy).abs() < 0.01);
    }

    #[test]
    fn stall_resets_and_does_not_teleport() {
        let mut rig = Rig::new();
        let mut s = instant_settings();
        s.stick_speed = 2000.0;
        s.stick_deadzone = 0.0;
        s.stick_curve = 1.0;
        let mut st = neutral();
        st.lx = 255;
        rig.tick(4, &st, &s);
        rig.sink.take();

        // 200 ms gap -> stall tick: no movement at all; the velocity is rebuilt
        // from zero instead of integrating 200 ms of motion.
        rig.tick(204, &st, &s);
        assert!(rig.sink.take().is_empty(), "stall tick must not move cursor");

        // Next normal tick moves at most the clamped 8 ms worth (16 px),
        // definitely not a 200 ms teleport (400 px).
        rig.tick(208, &st, &s);
        let moves = rig.sink.moves();
        let total: i32 = moves.iter().map(|(dx, _)| *dx).sum();
        assert!((1..=16).contains(&total), "post-stall move={total}");
    }

    #[test]
    fn moderate_delay_clamps_dt_to_8ms() {
        let mut rig = Rig::new();
        let mut s = instant_settings();
        s.stick_speed = 1000.0;
        s.stick_deadzone = 0.0;
        s.stick_curve = 1.0;
        let mut st = neutral();
        st.lx = 255;
        // 20 ms gap (< 40 ms stall threshold) -> dt clamped to 8 ms -> 8 px.
        rig.tick(24, &st, &s);
        assert_eq!(rig.sink.moves(), vec![(8, 0)]);
    }

    // ---- Touchpad ----

    #[test]
    fn touchpad_slow_and_fast_finger_acceleration() {
        // Slow finger: 5 units per 10 ms = 500 units/s.
        let mut rig = Rig::new();
        let mut s = instant_settings();
        s.tp_base_sensitivity = 1.0;
        s.tp_accel_strength = 1.0;
        s.tp_accel_ref = 1000.0;
        s.tp_accel_exp = 1.0;
        s.tp_accel_max = 4.0;

        let mut st = neutral();
        st.touch[0] = touch_xy(200, 500);
        rig.tick(10, &st, &s); // anchor only
        assert!(rig.sink.take().is_empty(), "first touch must not jump");
        st.touch[0] = touch_xy(205, 500);
        rig.tick(20, &st, &s);
        // speed 500 -> boost = 1 + 500/1000 = 1.5 -> 5 * 1.5 = 7.5 px -> 7 px + 0.5 remainder.
        assert_eq!(rig.sink.moves(), vec![(7, 0)]);
        let slow_stats = rig.engine.stats().clone();
        assert!((slow_stats.touch_speed - 500.0).abs() < 1.0, "speed={}", slow_stats.touch_speed);
        assert!((slow_stats.touch_gain - 1.5).abs() < 0.01, "gain={}", slow_stats.touch_gain);

        // Fast finger: lift, re-touch, then 20 units per 10 ms = 2000 units/s.
        st.touch[0].active = false;
        rig.tick(30, &st, &s);
        rig.sink.take();
        st.touch[0] = touch_xy(600, 500);
        rig.tick(40, &st, &s); // anchor only, no jump despite +395 units
        assert!(rig.sink.take().is_empty(), "re-touch must not jump");
        st.touch[0] = touch_xy(620, 500);
        rig.tick(50, &st, &s);
        // speed 2000 -> boost = 1 + 2 = 3 -> 20 * 3 = 60 px.
        let fast_moves = rig.sink.moves();
        let fast_dx: i32 = fast_moves.iter().map(|(dx, _)| *dx).sum();
        let fast_dy: i32 = fast_moves.iter().map(|(_, dy)| *dy).sum();
        assert_eq!((fast_dx, fast_dy), (60, 0));
        let fast_stats = rig.engine.stats().clone();
        assert!(fast_stats.touch_speed > slow_stats.touch_speed * 3.5);
        assert!(fast_stats.touch_gain > slow_stats.touch_gain * 1.8);
        // Same finger distance (5 units vs 20) moves disproportionately farther.
        assert!(fast_stats.touch_gain > slow_stats.touch_gain);
    }

    #[test]
    fn touchpad_acceleration_is_capped() {
        let mut rig = Rig::new();
        let mut s = instant_settings();
        s.tp_base_sensitivity = 1.0;
        s.tp_accel_strength = 5.0;
        s.tp_accel_ref = 100.0;
        s.tp_accel_exp = 1.0;
        s.tp_accel_max = 3.0;
        let mut st = neutral();
        st.touch[0] = touch_xy(1000, 500);
        rig.tick(4, &st, &s);
        st.touch[0] = touch_xy(1100, 500); // 100 units / 4 ms = 25000 u/s -> boost capped at 3
        rig.tick(8, &st, &s);
        let stats = rig.engine.stats().clone();
        assert!((stats.touch_gain - 3.0).abs() < 0.01, "gain={}", stats.touch_gain);
        // 100 px * 3 -> could be truncated to 300 in one Move.
        assert_eq!(rig.sink.moves(), vec![(300, 0)]);
    }

    #[test]
    fn touchpad_smoothing_ramps_gain_up() {
        let mut rig = Rig::new();
        let mut s = Settings {
            tp_base_sensitivity: 1.0,
            tp_accel_strength: 1.0,
            tp_accel_ref: 1000.0,
            tp_accel_exp: 1.0,
            tp_accel_max: 4.0,
            tp_smoothing_ms: 45.0,
            ..Settings::default()
        };
        s.stick_smoothing_ms = 0.0;
        let mut st = neutral();
        st.touch[0] = touch_xy(200, 500);
        rig.tick(4, &st, &s);
        let mut gains = Vec::new();
        let mut x = 200;
        for i in 0..12 {
            x += 20;
            st.touch[0] = touch_xy(x, 500);
            rig.tick(8 + i * 4, &st, &s);
            gains.push(rig.engine.stats().touch_gain);
        }
        // Fast finger (5000 u/s): smoothing starts below the eventual cap and rises.
        assert!(gains[0] < gains[5], "gains={gains:?}");
        assert!(gains[11] > gains[0] * 1.5, "gains={gains:?}");
        assert!(gains.iter().all(|g| *g <= 4.0 + 1e-4));
    }

    #[test]
    fn slow_finger_stays_near_base_sensitivity() {
        let mut rig = Rig::new();
        let mut s = instant_settings();
        s.tp_base_sensitivity = 0.9;
        s.tp_accel_strength = 1.2;
        s.tp_accel_ref = 2500.0;
        s.tp_accel_max = 3.5;
        s.tp_accel_exp = 1.15;
        let mut st = neutral();
        st.touch[0] = touch_xy(100, 100);
        rig.tick(4, &st, &s);
        // 1 unit per 8 ms = 125 units/s -> almost no accel.
        let mut t = 12;
        let mut x = 100;
        for _ in 0..20 {
            x += 1;
            st.touch[0] = touch_xy(x, 100);
            rig.tick(t, &st, &s);
            t += 8;
        }
        let gain = rig.engine.stats().touch_gain;
        assert!(gain >= 0.9 && gain < 1.0, "slow gain={gain}");
    }

    #[test]
    fn touchpad_jump_and_gap_are_ignored() {
        let mut rig = Rig::new();
        let mut s = instant_settings();
        s.tp_base_sensitivity = 1.0;
        s.tp_accel_strength = 0.0;
        let mut st = neutral();
        st.touch[0] = touch_xy(100, 100);
        rig.tick(4, &st, &s);
        // Implausible 800-unit jump in 4 ms: ignored, anchor moves to 900.
        st.touch[0] = touch_xy(900, 100);
        rig.tick(8, &st, &s);
        assert!(rig.sink.take().is_empty(), "800-unit jump must be ignored");
        // Normal movement after the re-anchor works.
        st.touch[0] = touch_xy(905, 100);
        rig.tick(12, &st, &s);
        assert_eq!(rig.sink.moves(), vec![(5, 0)]);
        rig.sink.take();

        // Pause longer than the touch gap (but below engine stall? 30 ms):
        // a 10-unit move over 30 ms is slow -> base gain only.
        st.touch[0] = touch_xy(915, 100);
        rig.tick(42, &st, &s);
        // 30 ms since anchor (12 -> 42), dt_s=30ms <= 40ms gap: processed slowly.
        assert_eq!(rig.sink.moves(), vec![(10, 0)]);
        rig.sink.take();

        // Gap > 40 ms (100 ms): tick is a stall, no movement; anchor resets.
        st.touch[0] = touch_xy(1115, 100);
        rig.tick(142, &st, &s);
        assert!(rig.sink.take().is_empty(), "gap tick must not move");
        st.touch[0] = touch_xy(1120, 100);
        rig.tick(146, &st, &s);
        assert_eq!(rig.sink.moves(), vec![(5, 0)]);
    }

    #[test]
    fn touchpad_slot_switch_reanchors_without_jump() {
        let mut rig = Rig::new();
        let mut s = instant_settings();
        s.tp_base_sensitivity = 1.0;
        s.tp_accel_strength = 0.0;
        let mut st = neutral();
        st.touch[0] = touch_xy(100, 100);
        rig.tick(4, &st, &s);
        st.touch[0] = touch_xy(104, 100);
        rig.tick(8, &st, &s);
        assert_eq!(rig.sink.moves(), vec![(4, 0)]);
        rig.sink.take();

        // Finger 1 lifts; finger 2 is already touching far away in slot 1.
        st.touch[0] = TouchPoint::default();
        st.touch[1] = touch_xy(1500, 800);
        rig.tick(12, &st, &s);
        assert!(rig.sink.take().is_empty(), "slot switch must not jump");
        st.touch[1] = touch_xy(1503, 800);
        rig.tick(16, &st, &s);
        assert_eq!(rig.sink.moves(), vec![(3, 0)]);
    }

    // ---- Right stick scrolling ----

    fn scroll_settings() -> Settings {
        let mut s = instant_settings();
        s.scroll_h_speed = 10.0;
        s.scroll_deadzone = 0.15;
        s.scroll_curve = 1.0;
        s.scroll_vertical = false;
        s.scroll_smooth = false;
        s.scroll_invert_h = false;
        s
    }

    #[test]
    fn right_stick_scrolls_horizontally_and_never_moves_cursor() {
        let mut rig = Rig::new();
        let s = scroll_settings();
        let mut st = neutral();
        st.rx = 255; // full right
        st.ry = 255; // full down: must NOT scroll vertically by default
        let mut wheels = Vec::new();
        let mut t = 4;
        for _ in 0..150 {
            // 600 ms
            rig.tick(t, &st, &s);
            t += 4;
        }
        assert!(rig.sink.moves().is_empty(), "right stick must not move the cursor");
        for e in rig.sink.take() {
            if let Ev::Wheel(axis, d) = e {
                wheels.push((axis, d));
            }
        }
        assert!(!wheels.is_empty(), "expected horizontal wheel events");
        assert!(wheels.iter().all(|(a, _)| *a == WheelAxis::Horizontal), "wheels={wheels:?}");
        assert!(wheels.iter().all(|(_, d)| *d == 120), "classic mode emits full 120 chunks: {wheels:?}");
        let total: i32 = wheels.iter().map(|(_, d)| *d).sum();
        // 10 notches/s * 0.6 s minus ~25 ms smoothing ramp ≈ 5.5 notches -> 4..6.
        assert!((480..=720).contains(&total), "total wheel units={total}");
        let stats = rig.engine.stats();
        assert!(stats.scroll_h_rate > 9.0);
        assert_eq!(stats.scroll_v_rate, 0.0);
    }

    #[test]
    fn right_stick_left_scrolls_left_and_invert_flips() {
        let mut rig = Rig::new();
        let mut s = scroll_settings();
        let mut st = neutral();
        st.rx = 0; // full left
        run_until(&mut rig, 4, 400, 4, &st, &s);
        let wheels: Vec<(WheelAxis, i32)> = rig.sink.take().into_iter().filter_map(|e| match e {
            Ev::Wheel(a, d) => Some((a, d)),
            _ => None,
        }).collect();
        assert!(!wheels.is_empty());
        assert!(wheels.iter().all(|(a, d)| *a == WheelAxis::Horizontal && *d == -120), "{wheels:?}");

        // Invert: full right now scrolls left.
        rig.tick(404, &neutral(), &s);
        rig.sink.take();
        s.scroll_invert_h = true;
        st.rx = 255;
        run_until(&mut rig, 408, 800, 4, &st, &s);
        let wheels: Vec<(WheelAxis, i32)> = rig.sink.take().into_iter().filter_map(|e| match e {
            Ev::Wheel(a, d) => Some((a, d)),
            _ => None,
        }).collect();
        assert!(!wheels.is_empty());
        assert!(wheels.iter().all(|(a, d)| *a == WheelAxis::Horizontal && *d == -120), "{wheels:?}");
    }

    #[test]
    fn vertical_scroll_is_optional_and_signed_correctly() {
        let mut rig = Rig::new();
        let mut s = scroll_settings();
        s.scroll_vertical = true;
        s.scroll_v_speed = 8.0;
        s.scroll_h_speed = 0.01; // essentially no horizontal (clamped by Settings::clamped only, engine uses raw)
        s.scroll_h_speed = 1.0;

        // Stick up -> wheel up (positive); 600 ms.
        let mut st = neutral();
        st.ry = 0;
        run_until(&mut rig, 4, 604, 4, &st, &s);
        let wheels: Vec<(WheelAxis, i32)> = rig.sink.take().into_iter().filter_map(|e| match e {
            Ev::Wheel(a, d) => Some((a, d)),
            _ => None,
        }).collect();
        assert!(!wheels.is_empty());
        assert!(wheels.iter().all(|(a, d)| *a == WheelAxis::Vertical && *d == 120), "{wheels:?}");
        assert!(rig.engine.stats().scroll_v_rate > 7.5);

        // Release, wait, then stick down -> wheel down (negative).
        let mut st_down = neutral();
        st_down.ry = 255;
        run_until(&mut rig, 608, 700, 4, &neutral(), &s);
        rig.sink.take();
        run_until(&mut rig, 704, 1304, 4, &st_down, &s);
        let wheels: Vec<(WheelAxis, i32)> = rig.sink.take().into_iter().filter_map(|e| match e {
            Ev::Wheel(a, d) => Some((a, d)),
            _ => None,
        }).collect();
        assert!(!wheels.is_empty());
        assert!(wheels.iter().all(|(a, d)| *a == WheelAxis::Vertical && *d == -120), "{wheels:?}");
    }

    #[test]
    fn smooth_scroll_emits_smaller_chunks() {
        let mut rig = Rig::new();
        let mut s = scroll_settings();
        s.scroll_smooth = true;
        s.scroll_h_speed = 8.0;
        let mut st = neutral();
        st.rx = 255;
        run_until(&mut rig, 4, 604, 4, &st, &s);
        let wheels: Vec<(WheelAxis, i32)> = rig.sink.take().into_iter().filter_map(|e| match e {
            Ev::Wheel(a, d) => Some((a, d)),
            _ => None,
        }).collect();
        assert!(wheels.len() >= 6, "smooth mode should emit many small chunks: {wheels:?}");
        assert!(wheels.iter().all(|(a, d)| *a == WheelAxis::Horizontal && *d == 40), "{wheels:?}");
    }

    #[test]
    fn scroll_deadzone_and_reversal_do_not_linger() {
        let mut rig = Rig::new();
        let s = scroll_settings();
        let mut st = neutral();
        st.rx = 135; // 7/127 = 0.055 < 0.15 dead zone
        run_until(&mut rig, 4, 200, 4, &st, &s);
        assert!(rig.sink.take().is_empty(), "scroll dead zone");
        assert_eq!(rig.engine.stats().scroll_h_rate, 0.0);

        // Full left for a while -> negative events; then immediately full right.
        st.rx = 0;
        run_until(&mut rig, 204, 504, 4, &st, &s);
        let left: i32 = rig.sink.take().iter().filter_map(|e| match e { Ev::Wheel(_, d) => Some(*d), _ => None }).sum();
        assert!(left < 0);
        st.rx = 255;
        run_until(&mut rig, 508, 808, 4, &st, &s);
        let right_events: Vec<i32> = rig.sink.take().iter().filter_map(|e| match e { Ev::Wheel(_, d) => Some(*d), _ => None }).collect();
        assert!(!right_events.is_empty());
        // No stale left remainder: once going right, events are all positive.
        assert!(right_events.iter().all(|d| *d > 0), "{right_events:?}");
    }

    // ---- Buttons & shortcuts ----

    #[test]
    fn cross_is_lmb_and_supports_drag_release() {
        let mut rig = Rig::new();
        let s = instant_settings();
        let mut st = neutral();
        st.cross = true;
        rig.tick(4, &st, &s);
        st.cross = false;
        rig.tick(80, &st, &s);
        rig.tick(84, &st, &s);
        assert_eq!(
            rig.sink.take(),
            vec![Ev::Button(MouseButton::Left, true), Ev::Button(MouseButton::Left, false)]
        );
    }

    #[test]
    fn circle_is_rmb() {
        let mut rig = Rig::new();
        let s = instant_settings();
        let mut st = neutral();
        st.circle = true;
        rig.tick(4, &st, &s);
        st.circle = false;
        rig.tick(40, &st, &s);
        assert_eq!(
            rig.sink.take(),
            vec![Ev::Button(MouseButton::Right, true), Ev::Button(MouseButton::Right, false)]
        );
    }

    #[test]
    fn triangle_sends_escape_tap() {
        let mut rig = Rig::new();
        let s = instant_settings();
        let mut st = neutral();
        st.triangle = true;
        rig.tick(4, &st, &s);
        // Key down is flushed in the same tick.
        assert_eq!(rig.sink.take(), vec![Ev::Key(VK_ESCAPE, true)]);
        st.triangle = false;
        run_until(&mut rig, 8, 40, 4, &st, &s);
        assert!(rig.sink.take().contains(&Ev::Key(VK_ESCAPE, false)));
    }

    #[test]
    fn l1_sends_alt_tab_sequence() {
        let mut rig = Rig::new();
        let s = instant_settings();
        let mut st = neutral();
        st.l1 = true;
        run_until(&mut rig, 4, 80, 4, &st, &s);
        let keys = rig.sink.keys();
        assert_eq!(
            keys,
            vec![
                (VK_LMENU, true),
                (VK_TAB, true),
                (VK_TAB, false),
                (VK_LMENU, false)
            ]
        );
    }

    fn keys_only(events: Vec<Ev>) -> Vec<(u16, bool)> {
        events
            .into_iter()
            .filter_map(|e| match e {
                Ev::Key(vk, down) => Some((vk, down)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn square_release_copies() {
        let mut rig = Rig::new();
        let s = instant_settings();
        let mut st = neutral();
        st.square = true;
        run_until(&mut rig, 4, 60, 4, &st, &s);
        assert!(rig.sink.take().is_empty(), "copy must wait for release to allow chords");

        st.square = false;
        run_until(&mut rig, 64, 140, 4, &st, &s);
        assert_eq!(
            keys_only(rig.sink.take()),
            vec![(VK_LCONTROL, true), (VK_C, true), (VK_C, false), (VK_LCONTROL, false)]
        );
        let events = rig.engine.drain_events();
        assert!(events.iter().any(|e| e.contains("Ctrl+C")), "{events:?}");
    }

    #[test]
    fn square_r1_pastes_without_copy() {
        let mut rig = Rig::new();
        let s = instant_settings();
        let mut st = neutral();
        // Square held first.
        st.square = true;
        run_until(&mut rig, 4, 60, 4, &st, &s);
        assert!(rig.sink.take().is_empty());
        // R1 joins while Square is held.
        st.r1 = true;
        run_until(&mut rig, 64, 140, 4, &st, &s);
        // Release both.
        st.square = false;
        st.r1 = false;
        run_until(&mut rig, 144, 220, 4, &st, &s);
        assert_eq!(
            keys_only(rig.sink.take()),
            vec![(VK_LCONTROL, true), (VK_V, true), (VK_V, false), (VK_LCONTROL, false)]
        );
        let events = rig.engine.drain_events();
        assert!(events.iter().any(|e| e.contains("Ctrl+V")), "{events:?}");
        assert!(!events.iter().any(|e| e.contains("Ctrl+C")), "{events:?}");
    }

    #[test]
    fn square_r1_is_order_independent_and_fires_once() {
        let mut rig = Rig::new();
        let s = instant_settings();
        let mut st = neutral();
        // R1 held first, then Square.
        st.r1 = true;
        run_until(&mut rig, 4, 20, 4, &st, &s);
        assert!(rig.sink.take().is_empty(), "R1 alone does nothing");
        st.square = true;
        run_until(&mut rig, 24, 140, 4, &st, &s);
        // Keep both held for a long time: only one paste.
        run_until(&mut rig, 144, 300, 4, &st, &s);
        st.square = false;
        st.r1 = false;
        run_until(&mut rig, 304, 380, 4, &st, &s);
        let keys = keys_only(rig.sink.take());
        assert_eq!(
            keys,
            vec![(VK_LCONTROL, true), (VK_V, true), (VK_V, false), (VK_LCONTROL, false)]
        );
    }

    #[test]
    fn square_dpad_down_closes_or_minimizes_per_setting() {
        // Default: Alt+F4.
        let mut rig = Rig::new();
        let s = instant_settings();
        let mut st = neutral();
        st.square = true;
        st.dpad_down = true;
        run_until(&mut rig, 4, 4, 4, &st, &s);
        st.square = false;
        st.dpad_down = false;
        run_until(&mut rig, 8, 80, 4, &st, &s);
        assert_eq!(
            keys_only(rig.sink.take()),
            vec![(VK_LMENU, true), (VK_F4, true), (VK_F4, false), (VK_LMENU, false)]
        );
        let events = rig.engine.drain_events();
        assert!(events.iter().any(|e| e.contains("Alt+F4")), "{events:?}");

        // Configured minimize: Win+Down; no copy on release.
        let mut rig = Rig::new();
        let s = Settings {
            down_chord_action: DownChordAction::Minimize,
            ..instant_settings()
        };
        let mut st = neutral();
        st.square = true;
        st.dpad_down = true;
        run_until(&mut rig, 4, 40, 4, &st, &s);
        st.dpad_down = false;
        run_until(&mut rig, 44, 80, 4, &st, &s);
        st.square = false;
        run_until(&mut rig, 84, 160, 4, &st, &s);
        assert_eq!(
            keys_only(rig.sink.take()),
            vec![(VK_LWIN, true), (VK_DOWN, true), (VK_DOWN, false), (VK_LWIN, false)]
        );
    }

    #[test]
    fn square_dpad_up_minimizes() {
        let mut rig = Rig::new();
        let s = instant_settings();
        let mut st = neutral();
        st.square = true;
        st.dpad_up = true;
        run_until(&mut rig, 4, 40, 4, &st, &s);
        st.dpad_up = false;
        st.square = false;
        run_until(&mut rig, 44, 120, 4, &st, &s);
        assert_eq!(
            keys_only(rig.sink.take()),
            vec![(VK_LWIN, true), (VK_DOWN, true), (VK_DOWN, false), (VK_LWIN, false)]
        );
    }

    #[test]
    fn square_chord_priority_paste_over_down() {
        let mut rig = Rig::new();
        let s = instant_settings();
        let mut st = neutral();
        st.square = true;
        st.r1 = true;
        st.dpad_down = true;
        run_until(&mut rig, 4, 60, 4, &st, &s);
        st.square = false;
        st.r1 = false;
        st.dpad_down = false;
        run_until(&mut rig, 64, 140, 4, &st, &s);
        let keys = keys_only(rig.sink.take());
        assert_eq!(
            keys,
            vec![(VK_LCONTROL, true), (VK_V, true), (VK_V, false), (VK_LCONTROL, false)]
        );
    }

    #[test]
    fn l2_opens_telegram_once_per_press() {
        let mut rig = Rig::new();
        let s = instant_settings();
        let mut st = neutral();
        st.l2 = 40; // below threshold
        run_until(&mut rig, 4, 40, 4, &st, &s);
        assert!(rig.sink.take().is_empty());
        st.l2 = 96;
        run_until(&mut rig, 44, 300, 4, &st, &s);
        assert_eq!(rig.sink.take(), vec![Ev::Telegram]);
        // Release, then press again.
        st.l2 = 0;
        run_until(&mut rig, 304, 340, 4, &st, &s);
        st.l2 = 200;
        run_until(&mut rig, 344, 400, 4, &st, &s);
        assert_eq!(rig.sink.take(), vec![Ev::Telegram]);
    }

    #[test]
    fn r2_sends_enter_with_repeat() {
        let mut rig = Rig::new();
        let s = instant_settings();
        let mut st = neutral();
        st.r2 = 200;
        rig.tick(4, &st, &s);
        // Enter down goes out immediately; up comes at +22 ms.
        assert_eq!(rig.sink.take(), vec![Ev::Key(VK_RETURN, true)]);
        run_until(&mut rig, 8, 300, 4, &st, &s);
        // Only the key-up follows: no repeat before 400 ms.
        assert_eq!(rig.sink.take(), vec![Ev::Key(VK_RETURN, false)]);

        // Hold past 400 ms: repeat kicks in (tap = down + up, every 50 ms).
        run_until(&mut rig, 304, 700, 4, &st, &s);
        let keys = keys_only(rig.sink.take());
        let downs = keys.iter().filter(|(vk, down)| *vk == VK_RETURN && *down).count();
        let ups = keys.iter().filter(|(vk, down)| *vk == VK_RETURN && !*down).count();
        assert!(downs >= 3, "expected repeats, downs={downs}, keys={keys:?}");
        assert_eq!(downs, ups, "every repeated Enter is released: {keys:?}");

        // Release stops repeats; next tick no new Enter downs.
        st.r2 = 0;
        run_until(&mut rig, 704, 760, 4, &st, &s);
        rig.sink.take();
        run_until(&mut rig, 764, 1000, 4, &st, &s);
        assert!(rig.sink.take().is_empty());
    }

    // ---- Pause / disconnect / resync ----

    #[test]
    fn deactivate_releases_buttons_and_resyncs_silently() {
        let mut rig = Rig::new();
        let s = instant_settings();
        let mut st = neutral();
        st.cross = true;
        rig.tick(4, &st, &s);
        assert_eq!(rig.sink.take(), vec![Ev::Button(MouseButton::Left, true)]);

        // Pause/disconnect (None): ReleaseAll; repeated None ticks are silent.
        rig.engine.tick(rig.t0 + Duration::from_millis(8), None, &s, &mut rig.sink);
        assert_eq!(rig.sink.take(), vec![Ev::ReleaseAll]);
        rig.engine.tick(rig.t0 + Duration::from_millis(12), None, &s, &mut rig.sink);
        assert!(rig.sink.take().is_empty());
        assert_eq!(rig.engine.stats(), &EngineStats::default());

        // Re-enable while Cross is still held: first tick only syncs.
        rig.tick(16, &st, &s);
        assert!(rig.sink.take().is_empty(), "held button must not click on re-enable");
        // Releasing Cross must not emit a stray LMB-up (it was never pressed after resync).
        st.cross = false;
        rig.tick(20, &st, &s);
        assert!(rig.sink.take().is_empty());
        // Fresh press works again.
        st.cross = true;
        rig.tick(24, &st, &s);
        assert_eq!(rig.sink.take(), vec![Ev::Button(MouseButton::Left, true)]);
    }

    #[test]
    fn deactivate_clears_pending_shortcut_and_releases() {
        let mut rig = Rig::new();
        let s = instant_settings();
        let mut st = neutral();
        st.triangle = true;
        rig.tick(4, &st, &s); // Esc down sent, Esc up queued at +22 ms
        assert_eq!(rig.sink.take(), vec![Ev::Key(VK_ESCAPE, true)]);
        rig.engine.tick(rig.t0 + Duration::from_millis(8), None, &s, &mut rig.sink);
        assert_eq!(rig.sink.take(), vec![Ev::ReleaseAll]);
        // Re-enable later; the old queued Esc-up must not appear.
        st.triangle = false;
        rig.tick(100, &st, &s);
        run_until(&mut rig, 104, 200, 4, &st, &s);
        assert!(rig.sink.take().is_empty());
    }

    #[test]
    fn resync_long_stall_between_ticks_keeps_button_edges() {
        let mut rig = Rig::new();
        let s = instant_settings();
        let mut st = neutral();
        st.triangle = true;
        // First event after a 1-second gap: stall reset, but button edge still fires.
        rig.tick(1000, &st, &s);
        assert_eq!(rig.sink.take(), vec![Ev::Key(VK_ESCAPE, true)]);
    }

    #[test]
    fn right_stick_scroll_and_cursor_are_independent() {
        let mut rig = Rig::new();
        let mut s = scroll_settings();
        s.stick_speed = 1000.0;
        s.stick_deadzone = 0.0;
        s.stick_curve = 1.0;
        s.scroll_h_speed = 10.0;
        let mut st = neutral();
        st.lx = 255; // cursor right 4 px/tick
        st.rx = 255; // scroll right
        run_until(&mut rig, 4, 204, 4, &st, &s);
        let events = rig.sink.take();
        let moves: Vec<(i32, i32)> = events.iter().filter_map(|e| match e { Ev::Move { dx, dy, .. } => Some((*dx, *dy)), _ => None }).collect();
        let wheels: Vec<(WheelAxis, i32)> = events.iter().filter_map(|e| match e { Ev::Wheel(a, d) => Some((*a, *d)), _ => None }).collect();
        // Ticks 4..=204 step 4 -> 51 ticks * 4 px = 204 px, all horizontal.
        assert_eq!(moves.iter().map(|(dx, _)| *dx).sum::<i32>(), 204);
        assert!(moves.iter().all(|(_, dy)| *dy == 0));
        assert!(!wheels.is_empty());
        assert!(wheels.iter().all(|(a, d)| *a == WheelAxis::Horizontal && *d > 0));
    }

    #[test]
    fn engine_events_describe_actions_for_log() {
        let mut rig = Rig::new();
        let s = instant_settings();
        let mut st = neutral();
        st.cross = true;
        rig.tick(4, &st, &s);
        st.cross = false;
        rig.tick(8, &st, &s);
        st.triangle = true;
        rig.tick(12, &st, &s);
        st.triangle = false;
        rig.tick(16, &st, &s);
        st.l2 = 255;
        rig.tick(20, &st, &s);
        let events = rig.engine.drain_events();
        assert_eq!(events.len(), 3, "{events:?}");
        assert!(events[0].contains("ЛКМ"));
        assert!(events[1].contains("Esc"));
        assert!(events[2].contains("Telegram"));
    }
}
