//! Configuration model v2: base tuning, profiles (>= 20 presets), full bindings,
//! overlay and application settings.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const SCHEMA_VERSION: u32 = 11;

/// Hard limits for recorded macros (a macro is keyboard-only; mouse clicks
/// and cursor motion stay ordinary profile actions).
pub const MAX_MACRO_STEPS: usize = 64;
pub const MACRO_HOLD_MAX_MS: u16 = 2000;
pub const MACRO_PAUSE_MAX_MS: u16 = 5000;
pub const MACRO_TOTAL_MAX_MS: u32 = 30_000;

/// One step of a recorded macro: a key combo plus an optional hold and a pause
/// after the step. `hold_ms == 0` is a regular short tap.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct MacroStep {
    pub vk: u16,
    pub mods: Vec<String>,
    pub hold_ms: u16,
    pub pause_ms: u16,
}

impl MacroStep {
    #[allow(dead_code)]
    pub fn new(vk: u16, mods: &[&str], hold_ms: u16, pause_ms: u16) -> Self {
        Self {
            vk,
            mods: mods.iter().map(|s| s.to_string()).collect(),
            hold_ms,
            pause_ms,
        }
    }

    fn clamped(&self) -> Option<Self> {
        let vk = self.vk;
        if vk == 0 || vk > 254 {
            return None;
        }
        let mut mods: Vec<String> = Vec::new();
        for m in self.mods.iter().take(4) {
            let low = m.to_ascii_lowercase();
            if matches!(low.as_str(), "ctrl" | "shift" | "alt" | "win") && !mods.contains(&low) {
                mods.push(low);
            }
        }
        Some(Self {
            vk,
            mods,
            hold_ms: self.hold_ms.min(MACRO_HOLD_MAX_MS),
            pause_ms: self.pause_ms.min(MACRO_PAUSE_MAX_MS),
        })
    }

    /// Conservative duration estimate used for the total-length clamp.
    fn cost_ms(&self) -> u32 {
        let hold = if self.hold_ms == 0 { 28 } else { self.hold_ms as u32 };
        hold + self.pause_ms as u32 + self.mods.len() as u32 * 24 + 10
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CursorModeV2 {
    Absolute,
    Relative,
}

impl Default for CursorModeV2 {
    fn default() -> Self {
        Self::Absolute
    }
}

/// When gyro aiming is allowed to move the cursor. `Always` keeps it active
/// whenever gyro aiming is enabled; the other variants hold-to-aim with a
/// button, like ADS in shooters. The default is `L3` (hold-to-aim): L3 is not
/// bound by any bundled profile or preset, so enabling gyro never moves the
/// cursor by accident and never presses another action while aiming.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum GyroActivation {
    Always,
    L2,
    R2,
    L1,
    R1,
    L3,
    R3,
    TouchpadClick,
}

impl Default for GyroActivation {
    fn default() -> Self {
        Self::L3
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct BaseSettings {
    pub stick_speed: f32,
    pub stick_deadzone: f32,
    pub stick_curve: f32,
    pub stick_smoothing_ms: f32,
    /// Stick cursor boost: fine control near the centre and faster motion at
    /// full deflection (`speed *= (1 + strength * scaled^exp).min(max)`).
    /// `stick_boost_strength = 0` disables the boost (old behaviour).
    pub stick_boost_strength: f32,
    pub stick_boost_max: f32,
    pub stick_boost_exp: f32,
    pub tp_base_sensitivity: f32,
    pub tp_accel_strength: f32,
    pub tp_accel_max: f32,
    pub tp_accel_ref: f32,
    pub tp_accel_exp: f32,
    pub tp_smoothing_ms: f32,
    pub cursor_mode: CursorModeV2,
    /// Gyro aiming is opt-in: when false the gyro/accel telemetry is still
    /// published in `/api/live`, but cursor motion is untouched.
    pub gyro_enabled: bool,
    pub gyro_activation: GyroActivation,
    /// Cursor pixels per degree of controller rotation at base speed.
    pub gyro_sensitivity: f32,
    /// Radial deadzone in degrees/second (drift/noise gating).
    pub gyro_deadzone: f32,
    /// Low-pass time constant for slow aiming, milliseconds.
    pub gyro_smoothing_ms: f32,
    /// Speed below which gyro smoothing is fully applied; above it the raw
    /// (fast) motion passes through with no latency. 0 disables smoothing.
    pub gyro_smooth_threshold: f32,
    pub gyro_accel_strength: f32,
    pub gyro_accel_max: f32,
    /// Reference angular speed (degrees/second) for the dynamic boost curve.
    pub gyro_accel_ref: f32,
    pub gyro_accel_exp: f32,
    pub gyro_invert_x: bool,
    pub gyro_invert_y: bool,
}

impl Default for BaseSettings {
    fn default() -> Self {
        Self {
            stick_speed: 1400.0,
            stick_deadzone: 0.12,
            stick_curve: 1.8,
            stick_smoothing_ms: 15.0,
            stick_boost_strength: 0.5,
            stick_boost_max: 2.0,
            stick_boost_exp: 1.6,
            tp_base_sensitivity: 0.9,
            tp_accel_strength: 1.2,
            tp_accel_max: 3.5,
            tp_accel_ref: 2500.0,
            tp_accel_exp: 1.15,
            tp_smoothing_ms: 45.0,
            cursor_mode: CursorModeV2::Absolute,
            gyro_enabled: false,
            gyro_activation: GyroActivation::L3,
            gyro_sensitivity: 12.0,
            gyro_deadzone: 0.4,
            gyro_smoothing_ms: 25.0,
            gyro_smooth_threshold: 8.0,
            gyro_accel_strength: 0.5,
            gyro_accel_max: 2.0,
            gyro_accel_ref: 80.0,
            gyro_accel_exp: 1.3,
            gyro_invert_x: false,
            gyro_invert_y: false,
        }
    }
}

impl BaseSettings {
    pub fn clamped(&self) -> Self {
        let mut s = self.clone();
        s.stick_speed = s.stick_speed.clamp(100.0, 6000.0);
        s.stick_deadzone = s.stick_deadzone.clamp(0.0, 0.60);
        s.stick_curve = s.stick_curve.clamp(0.5, 4.0);
        s.stick_smoothing_ms = s.stick_smoothing_ms.clamp(0.0, 150.0);
        s.stick_boost_strength = s.stick_boost_strength.clamp(0.0, 3.0);
        s.stick_boost_max = s.stick_boost_max.clamp(1.0, 4.0);
        s.stick_boost_exp = s.stick_boost_exp.clamp(0.3, 4.0);
        s.tp_base_sensitivity = s.tp_base_sensitivity.clamp(0.1, 4.0);
        s.tp_accel_strength = s.tp_accel_strength.clamp(0.0, 6.0);
        s.tp_accel_max = s.tp_accel_max.clamp(1.0, 10.0);
        s.tp_accel_ref = s.tp_accel_ref.clamp(200.0, 12000.0);
        s.tp_accel_exp = s.tp_accel_exp.clamp(0.3, 3.0);
        s.tp_smoothing_ms = s.tp_smoothing_ms.clamp(5.0, 250.0);
        s.gyro_sensitivity = s.gyro_sensitivity.clamp(1.0, 200.0);
        s.gyro_deadzone = s.gyro_deadzone.clamp(0.0, 10.0);
        s.gyro_smoothing_ms = s.gyro_smoothing_ms.clamp(0.0, 250.0);
        s.gyro_smooth_threshold = s.gyro_smooth_threshold.clamp(0.0, 100.0);
        s.gyro_accel_strength = s.gyro_accel_strength.clamp(0.0, 6.0);
        s.gyro_accel_max = s.gyro_accel_max.clamp(1.0, 8.0);
        s.gyro_accel_ref = s.gyro_accel_ref.clamp(10.0, 600.0);
        s.gyro_accel_exp = s.gyro_accel_exp.clamp(0.3, 3.0);
        s
    }
}

fn clamp_override(v: Option<f32>, min: f32, max: f32) -> Option<f32> {
    v.and_then(|x| if x.is_finite() { Some(x.clamp(min, max)) } else { None })
}

/// Optional per-profile gyro aiming overrides. `None` fields inherit the global
/// `base` gyro settings, so profiles only store what the user explicitly
/// overrode (UI sends the full effective set while the override is enabled).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct GyroOverrides {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gyro_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gyro_activation: Option<GyroActivation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gyro_sensitivity: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gyro_deadzone: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gyro_smoothing_ms: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gyro_smooth_threshold: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gyro_accel_strength: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gyro_accel_max: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gyro_accel_ref: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gyro_accel_exp: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gyro_invert_x: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gyro_invert_y: Option<bool>,
}

impl GyroOverrides {
    pub fn clamped(&self) -> Self {
        Self {
            gyro_enabled: self.gyro_enabled,
            gyro_activation: self.gyro_activation,
            gyro_sensitivity: clamp_override(self.gyro_sensitivity, 1.0, 200.0),
            gyro_deadzone: clamp_override(self.gyro_deadzone, 0.0, 10.0),
            gyro_smoothing_ms: clamp_override(self.gyro_smoothing_ms, 0.0, 250.0),
            gyro_smooth_threshold: clamp_override(self.gyro_smooth_threshold, 0.0, 100.0),
            gyro_accel_strength: clamp_override(self.gyro_accel_strength, 0.0, 6.0),
            gyro_accel_max: clamp_override(self.gyro_accel_max, 1.0, 8.0),
            gyro_accel_ref: clamp_override(self.gyro_accel_ref, 10.0, 600.0),
            gyro_accel_exp: clamp_override(self.gyro_accel_exp, 0.3, 3.0),
            gyro_invert_x: self.gyro_invert_x,
            gyro_invert_y: self.gyro_invert_y,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.gyro_enabled.is_none()
            && self.gyro_activation.is_none()
            && self.gyro_sensitivity.is_none()
            && self.gyro_deadzone.is_none()
            && self.gyro_smoothing_ms.is_none()
            && self.gyro_smooth_threshold.is_none()
            && self.gyro_accel_strength.is_none()
            && self.gyro_accel_max.is_none()
            && self.gyro_accel_ref.is_none()
            && self.gyro_accel_exp.is_none()
            && self.gyro_invert_x.is_none()
            && self.gyro_invert_y.is_none()
    }

    /// Merge the overrides over the global base settings.
    pub fn apply(&self, base: &BaseSettings) -> BaseSettings {
        let mut b = base.clone();
        if let Some(v) = self.gyro_enabled {
            b.gyro_enabled = v;
        }
        if let Some(v) = self.gyro_activation {
            b.gyro_activation = v;
        }
        if let Some(v) = self.gyro_sensitivity {
            b.gyro_sensitivity = v;
        }
        if let Some(v) = self.gyro_deadzone {
            b.gyro_deadzone = v;
        }
        if let Some(v) = self.gyro_smoothing_ms {
            b.gyro_smoothing_ms = v;
        }
        if let Some(v) = self.gyro_smooth_threshold {
            b.gyro_smooth_threshold = v;
        }
        if let Some(v) = self.gyro_accel_strength {
            b.gyro_accel_strength = v;
        }
        if let Some(v) = self.gyro_accel_max {
            b.gyro_accel_max = v;
        }
        if let Some(v) = self.gyro_accel_ref {
            b.gyro_accel_ref = v;
        }
        if let Some(v) = self.gyro_accel_exp {
            b.gyro_accel_exp = v;
        }
        if let Some(v) = self.gyro_invert_x {
            b.gyro_invert_x = v;
        }
        if let Some(v) = self.gyro_invert_y {
            b.gyro_invert_y = v;
        }
        b.clamped()
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ScrollMode {
    Horizontal,
    Vertical,
    Both,
}

impl Default for ScrollMode {
    fn default() -> Self {
        Self::Horizontal
    }
}

/// How horizontal scrolling is delivered to Windows:
/// * `native` — `WM_MOUSEHWHEEL` (HWHEEL), the default; works in browsers, Explorer, Excel;
/// * `ctrl_wheel` — `Ctrl + wheel up/down` (user-mode emulation for apps that
///   only understand a normal wheel; note that many apps use Ctrl+wheel for zoom);
/// * `shift_wheel` — `Shift + wheel up/down` (horizontal scroll in browsers/Excel).
/// Vertical scrolling always uses the plain wheel, and with `ScrollMode::Both`
/// a diagonal stick emits both axes simultaneously.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HWheelMode {
    Native,
    CtrlWheel,
    ShiftWheel,
}

impl Default for HWheelMode {
    fn default() -> Self {
        Self::Native
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ScrollSettings {
    pub mode: ScrollMode,
    pub h_speed: f32,
    pub v_speed: f32,
    pub deadzone: f32,
    pub curve: f32,
    pub invert_h: bool,
    pub smooth: bool,
    /// Horizontal wheel transport (native HWHEEL / Ctrl+wheel / Shift+wheel).
    pub h_mode: HWheelMode,
}

impl Default for ScrollSettings {
    fn default() -> Self {
        Self {
            mode: ScrollMode::Horizontal,
            h_speed: 12.0,
            v_speed: 9.0,
            deadzone: 0.15,
            curve: 1.6,
            invert_h: false,
            smooth: false,
            h_mode: HWheelMode::Native,
        }
    }
}

impl ScrollSettings {
    pub fn clamped(&self) -> Self {
        let mut s = self.clone();
        s.h_speed = s.h_speed.clamp(1.0, 40.0);
        s.v_speed = s.v_speed.clamp(1.0, 40.0);
        s.deadzone = s.deadzone.clamp(0.0, 0.75);
        s.curve = s.curve.clamp(0.5, 4.0);
        s
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProfileKind {
    Normal,
    Browser,
    Game,
}

impl Default for ProfileKind {
    fn default() -> Self {
        Self::Normal
    }
}

impl ProfileKind {
    #[allow(dead_code)]
    pub fn label(self) -> &'static str {
        match self {
            Self::Normal => "Обычный",
            Self::Browser => "Браузер",
            Self::Game => "Игра (handoff)",
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MouseButtonName {
    Left,
    Right,
    Middle,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MouseMode {
    Hold,
    Tap,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Action {
    Disabled,
    Key {
        vk: u16,
        #[serde(default)]
        mods: Vec<String>,
        #[serde(default)]
        repeat: bool,
    },
    Mouse {
        button: MouseButtonName,
        mode: MouseMode,
    },
    Launch {
        target: String,
    },
    System {
        name: String,
    },
    /// Recorded keyboard sequence: each step presses a key (with optional
    /// modifiers) for `hold_ms` and then waits `pause_ms`. Playback is
    /// non-blocking (scheduled in the engine queue); `repeat` restarts the
    /// macro while the source button stays held, `cancel_on_release` stops it
    /// when the source button (or its □ chord) is released.
    Macro {
        #[serde(default)]
        steps: Vec<MacroStep>,
        #[serde(default)]
        repeat: bool,
        #[serde(default)]
        cancel_on_release: bool,
    },
}

impl Action {
    pub fn key(vk: u16, mods: &[&str]) -> Self {
        Action::Key {
            vk,
            mods: mods.iter().map(|s| s.to_string()).collect(),
            repeat: false,
        }
    }

    pub fn key_repeat(vk: u16, mods: &[&str]) -> Self {
        Action::Key {
            vk,
            mods: mods.iter().map(|s| s.to_string()).collect(),
            repeat: true,
        }
    }

    pub fn mouse(button: MouseButtonName, mode: MouseMode) -> Self {
        Action::Mouse { button, mode }
    }

    pub fn system(name: &str) -> Self {
        Action::System {
            name: name.to_string(),
        }
    }

    pub fn launch(target: &str) -> Self {
        Action::Launch {
            target: target.to_string(),
        }
    }

    #[allow(dead_code)]
    pub fn macro_steps(steps: Vec<MacroStep>, repeat: bool, cancel_on_release: bool) -> Self {
        Action::Macro {
            steps,
            repeat,
            cancel_on_release,
        }
    }

    pub fn clamped(&self) -> Self {
        match self {
            Action::Disabled => Action::Disabled,
            Action::Key { vk, mods, repeat } => {
                let vk = if *vk == 0 || *vk > 254 { 0 } else { *vk };
                if vk == 0 {
                    return Action::Disabled;
                }
                let mut clean: Vec<String> = Vec::new();
                for m in mods.iter().take(4) {
                    let low = m.to_ascii_lowercase();
                    if matches!(low.as_str(), "ctrl" | "shift" | "alt" | "win") && !clean.contains(&low) {
                        clean.push(low);
                    }
                }
                Action::Key {
                    vk,
                    mods: clean,
                    repeat: *repeat,
                }
            }
            Action::Mouse { button, mode } => Action::Mouse {
                button: *button,
                mode: *mode,
            },
            Action::Launch { target } => Action::Launch {
                target: target.trim().chars().take(1024).collect(),
            },
            Action::System { name } => {
                let n = name.trim().to_ascii_lowercase();
                if SYSTEM_NAMES.iter().any(|(id, _)| *id == n) {
                    Action::System { name: n }
                } else {
                    Action::Disabled
                }
            }
            Action::Macro { steps, repeat, cancel_on_release } => {
                let mut out: Vec<MacroStep> = Vec::new();
                let mut total = 0u32;
                for raw in steps.iter().take(MAX_MACRO_STEPS) {
                    let Some(step) = raw.clamped() else { continue };
                    let cost = step.cost_ms();
                    if !out.is_empty() && total + cost > MACRO_TOTAL_MAX_MS {
                        break;
                    }
                    total = total.saturating_add(cost);
                    out.push(step);
                }
                if out.is_empty() {
                    Action::Disabled
                } else {
                    Action::Macro {
                        steps: out,
                        repeat: *repeat,
                        cancel_on_release: *cancel_on_release,
                    }
                }
            }
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub kind: ProfileKind,
    pub enabled: bool,
    pub rules: Vec<String>,
    pub bindings: BTreeMap<String, Action>,
    pub l2_threshold: u8,
    pub r2_threshold: u8,
    pub scroll: ScrollSettings,
    /// Optional gyro aiming overrides for this profile; absent = use global.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gyro: Option<GyroOverrides>,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            id: "profile".into(),
            name: "Профиль".into(),
            kind: ProfileKind::Normal,
            enabled: true,
            rules: Vec::new(),
            bindings: BTreeMap::new(),
            l2_threshold: 96,
            r2_threshold: 96,
            scroll: ScrollSettings::default(),
            gyro: None,
        }
    }
}

impl Profile {
    pub fn binding(&self, source: &str) -> Action {
        self.bindings
            .get(source)
            .cloned()
            .unwrap_or(Action::Disabled)
            .clamped()
    }

    pub fn clamped(&self) -> Self {
        let mut p = self.clone();
        p.id = sanitize_id(&p.id);
        p.name = p.name.trim().chars().take(60).collect::<String>();
        if p.name.is_empty() {
            p.name = "Профиль".into();
        }
        p.rules = p
            .rules
            .iter()
            .map(|r| normalize_rule(r))
            .filter(|r| !r.is_empty())
            .take(64)
            .collect();
        p.l2_threshold = p.l2_threshold.clamp(8, 250);
        p.r2_threshold = p.r2_threshold.clamp(8, 250);
        p.scroll = p.scroll.clamped();
        p.gyro = p.gyro.as_ref().map(|g| g.clamped()).filter(|g| !g.is_empty());
        let mut bindings = BTreeMap::new();
        for (k, v) in &p.bindings {
            if k.len() <= 40 {
                bindings.insert(k.clone(), v.clamped());
            }
        }
        p.bindings = bindings;
        // Game profiles are handoff-only and × (Cross) belongs to the game:
        // never hold/tap the left mouse button from a game profile. This also
        // cleans existing configs where "games" still had × = LMB hold.
        if p.kind == ProfileKind::Game {
            p.bindings.insert("cross".into(), Action::Disabled);
        }
        p
    }

    /// Effective gyro settings for this profile: global base overridden by the
    /// profile's optional gyro block, then clamped.
    pub fn effective_gyro(&self, base: &BaseSettings) -> BaseSettings {
        match &self.gyro {
            Some(g) => g.apply(base),
            None => base.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    Auto,
    Dark,
    Light,
}

impl Default for ThemeMode {
    fn default() -> Self {
        Self::Auto
    }
}

/// Decorative effects layer on top of the UI: `auto` = seasonal (snow in
/// winter: Dec–Feb), `on` = always, `off` = never. Additive field (schema v11).
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiEffectsMode {
    Auto,
    On,
    Off,
}

impl Default for UiEffectsMode {
    fn default() -> Self {
        Self::Auto
    }
}

/// Seasonal effect theme on the top canvas layer (0.2.10-beta-rc4). `auto`
/// picks by month: snow (Dec–Feb), rain (Mar–May), pollen (Jun–Aug), leaves
/// (Sep–Nov). Additive field (schema v11, no migration).
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiEffectTheme {
    Auto,
    Snow,
    Rain,
    Leaves,
    Pollen,
}

impl Default for UiEffectTheme {
    fn default() -> Self {
        Self::Auto
    }
}

/// Palette of the digital 7-segment clock block (header chip + Home card).
/// `auto` resolves by the active UI theme: silver in the dark (night) theme
/// and green phosphor in the light (day) theme. All palettes share the unified
/// lean phosphor style; `violet` is the extra 0.2.11 variant. Additive field
/// (schema v11, no migration).
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ClockPalette {
    Auto,
    Silver,
    Green,
    Amber,
    Ice,
    Red,
    Neon,
    Violet,
    Sunset,
    Aurora,
}

impl Default for ClockPalette {
    fn default() -> Self {
        Self::Auto
    }
}

impl ClockPalette {
    #[allow(dead_code)] // used by tests / future server-side strings
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Silver => "silver",
            Self::Green => "green",
            Self::Amber => "amber",
            Self::Ice => "ice",
            Self::Red => "red",
            Self::Neon => "neon",
            Self::Violet => "violet",
            Self::Sunset => "sunset",
            Self::Aurora => "aurora",
        }
    }
}

/// Per-part custom colours of the 7-segment clock (0.2.11). Each value is
/// either an empty string (use the active palette colour) or `#rrggbb`.
/// Additive field of `AppSettings`; all defaults are empty.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ClockColors {
    pub d0: String,
    pub d1: String,
    pub d2: String,
    pub d3: String,
    pub d4: String,
    pub d5: String,
    pub separators: String,
    pub day: String,
    pub date: String,
}

fn normalize_clock_color(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.len() == 7
        && trimmed.starts_with('#')
        && trimmed.as_bytes()[1..].iter().all(|b| b.is_ascii_hexdigit())
    {
        trimmed.to_ascii_lowercase()
    } else {
        String::new()
    }
}

impl ClockColors {
    pub fn clamped(&self) -> Self {
        Self {
            d0: normalize_clock_color(&self.d0),
            d1: normalize_clock_color(&self.d1),
            d2: normalize_clock_color(&self.d2),
            d3: normalize_clock_color(&self.d3),
            d4: normalize_clock_color(&self.d4),
            d5: normalize_clock_color(&self.d5),
            separators: normalize_clock_color(&self.separators),
            day: normalize_clock_color(&self.day),
            date: normalize_clock_color(&self.date),
        }
    }

}

/// Presentation mode of the web UI. Existing configs are migrated to
/// `Advanced` (the full set of screens), brand-new configs start in `Simple`.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiMode {
    Simple,
    Advanced,
}

impl Default for UiMode {
    fn default() -> Self {
        Self::Simple
    }
}

/// Interface language (`app.ui_lang`). Russian stays the default so existing
/// configs and screenshots are unchanged; English is an opt-in localization
/// applied by `src/ui/i18n.js` (runtime DOM/attribute dictionary) and the
/// `<html lang>` / language switch in the top bar.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiLang {
    Ru,
    En,
}

impl Default for UiLang {
    fn default() -> Self {
        Self::Ru
    }
}

impl UiLang {
    #[allow(dead_code)] // used by tests / future server-side locale strings
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ru => "ru",
            Self::En => "en",
        }
    }
}

/// Top-level UI shell variant (`app.ui_variant`, Step 7). `classic` is the
/// original lightweight/fast shell and stays the default; `playstation` is the
/// optional PS-OS-like shell with home tiles, widgets and shell boot scenes.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiVariant {
    Classic,
    Playstation,
}

impl Default for UiVariant {
    fn default() -> Self {
        Self::Classic
    }
}

impl UiVariant {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Classic => "classic",
            Self::Playstation => "playstation",
        }
    }
}

/// Background music engine mode (`app.music_mode`, Step 5).
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MusicMode {
    Off,
    Electronika,
    Adaptive,
    TempoLock,
}

impl Default for MusicMode {
    fn default() -> Self {
        Self::Off
    }
}

impl MusicMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Electronika => "electronika",
            Self::Adaptive => "adaptive",
            Self::TempoLock => "tempo_lock",
        }
    }
}

/// Preferred music source for the `MusicDirector` (`app.music_source`).
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MusicSourceMode {
    Auto,
    Layer,
    Adaptive,
    External,
}

impl Default for MusicSourceMode {
    fn default() -> Self {
        Self::Auto
    }
}

impl MusicSourceMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Layer => "layer",
            Self::Adaptive => "adaptive",
            Self::External => "external",
        }
    }
}

/// What happens when an anti-cheat is detected. `Passive` is the default
/// safety switch (input pause); `SendInput` keeps normal input running through
/// SendInput while the optional mouse driver stays disabled.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AntiCheatAction {
    Passive,
    #[serde(rename = "sendinput")]
    SendInput,
}

impl Default for AntiCheatAction {
    fn default() -> Self {
        Self::Passive
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct OverlaySettings {
    pub visible: bool,
    pub width: u16,
    pub opacity: u8,
    pub color_percent: u8,
    pub color: String,
    pub theme: ThemeMode,
    pub breathing: bool,
    pub x: Option<i32>,
    pub y: Option<i32>,
    pub monitor: Option<String>,
    pub hide_in_games: bool,
}

impl Default for OverlaySettings {
    fn default() -> Self {
        Self {
            visible: true,
            width: 36,
            opacity: 90,
            color_percent: 85,
            color: "#60A5FA".into(),
            theme: ThemeMode::Auto,
            breathing: true,
            x: None,
            y: None,
            monitor: None,
            hide_in_games: false,
        }
    }
}

impl OverlaySettings {
    pub fn clamped(&self) -> Self {
        let mut o = self.clone();
        // 10 px is the minimum thickness that still fits a readable vertical
        // percentage; 100 px is the maximum column thickness.
        o.width = o.width.clamp(10, 100);
        o.opacity = o.opacity.clamp(5, 100);
        o.color_percent = o.color_percent.clamp(1, 100);
        if parse_hex_color(&o.color).is_none() {
            o.color = "#60A5FA".into();
        }
        o.monitor = o
            .monitor
            .take()
            .map(|s| s.trim().chars().take(80).collect::<String>());
        o.x = o.x.map(|v| v.clamp(-100_000, 100_000));
        o.y = o.y.map(|v| v.clamp(-100_000, 100_000));
        o
    }
}

/// Native always-on-top "input tester" window: lists recent button/chord
/// presses (newest on top, each row fades out after 2.5 s). Position is saved
/// when the window is dropped after a move session.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct InputTesterSettings {
    pub visible: bool,
    /// Window opacity in percent (default 80).
    pub opacity: u8,
    pub x: Option<i32>,
    pub y: Option<i32>,
}

impl Default for InputTesterSettings {
    fn default() -> Self {
        Self {
            visible: false,
            opacity: 80,
            x: None,
            y: None,
        }
    }
}

impl InputTesterSettings {
    pub fn clamped(&self) -> Self {
        let mut t = self.clone();
        t.opacity = t.opacity.clamp(20, 100);
        t.x = t.x.map(|v| v.clamp(-100_000, 100_000));
        t.y = t.y.map(|v| v.clamp(-100_000, 100_000));
        t
    }
}

pub fn parse_hex_color(s: &str) -> Option<(u8, u8, u8)> {
    let h = s.trim().trim_start_matches('#');
    if h.len() != 6 || !h.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    Some((
        u8::from_str_radix(&h[0..2], 16).ok()?,
        u8::from_str_radix(&h[2..4], 16).ok()?,
        u8::from_str_radix(&h[4..6], 16).ok()?,
    ))
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SelectionSource {
    Cursor,
    Foreground,
}

impl Default for SelectionSource {
    fn default() -> Self {
        Self::Cursor
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PadShape {
    Neutral,
    Dualsense,
    Xbox,
}

impl Default for PadShape {
    fn default() -> Self {
        Self::Neutral
    }
}

/// Which analog stick moves the mouse cursor. The other stick keeps the
/// profile's scroll mapping (horizontal/vertical/both). Left by default; the
/// right-stick layout is the alternative for users who prefer it.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MouseStick {
    Left,
    Right,
}

impl Default for MouseStick {
    fn default() -> Self {
        Self::Left
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OnboardingStage {
    NotStarted,
    Step1,
    Step2,
    Done,
    Dismissed,
}

impl Default for OnboardingStage {
    fn default() -> Self {
        Self::NotStarted
    }
}

/// Channel used by the modular updater when selecting a GitHub release.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UpdateChannel {
    /// Only stable (non-prerelease) releases.
    Stable,
    /// Stable releases plus alpha/beta/prerelease builds.
    Prerelease,
}

impl Default for UpdateChannel {
    fn default() -> Self {
        // Direct keeps the prerelease channel; Free/Shareware default to
        // stable and the Steam edition is updated by the client (see edition.rs).
        match crate::edition::current().default_channel() {
            "stable" | "steam" => Self::Stable,
            _ => Self::Prerelease,
        }
    }
}

/// Gamepad lightbar/rumble/trigger feedback policy.
/// * `Auto` (default): USB gets rich effects; Bluetooth uses a battery-saving
///   mode (no periodic writes, lightbar/player LEDs off) — real battery saving.
/// * `Full`: rich effects on both USB and Bluetooth (event-only on BT).
/// * `Off`: no effects at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GamepadFeedbackMode {
    Off,
    Auto,
    Full,
}

impl Default for GamepadFeedbackMode {
    fn default() -> Self {
        Self::Auto
    }
}

pub const DEFAULT_GAME_HAPTICS_PORT: u16 = 5300;

/// Forza Horizon (5/6) Data Out telemetry → rumble/trigger feedback. Disabled
/// by default because the game may provide its own haptics; enabling it is an
/// explicit opt-in. The UDP listener binds only while `enabled`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct GameHapticsSettings {
    pub enabled: bool,
    pub port: u16,
    /// Motor rumble from gear shifts, RPM, rumble strips, slip and impacts.
    pub rumble: bool,
    /// Adaptive trigger resistance for throttle (R2) and brake (L2), DualSense
    /// over USB only.
    pub triggers: bool,
    /// Short gear-shift pulse. Part of rumble; separate so a user can keep
    /// engine/road rumble without shift kicks.
    pub gear_pulse: bool,
}

impl Default for GameHapticsSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            port: DEFAULT_GAME_HAPTICS_PORT,
            rumble: true,
            triggers: true,
            gear_pulse: true,
        }
    }
}

impl GameHapticsSettings {
    pub fn clamped(&self) -> Self {
        let mut s = self.clone();
        if s.port < 1024 {
            s.port = DEFAULT_GAME_HAPTICS_PORT;
        }
        s
    }
}

/// Virtual legacy gamepad layout exposed by the HID driver (ABI 3+):
/// * `Rumblepad2` (default): Logitech RumblePad 2 compatible device
///   (VID 046D / PID C218, 12 buttons, 4 axes, hat, HID PID force feedback);
/// * `Generic`: the original generic HID gamepad (16 buttons, 6 axes, no FFB).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LegacyGamepadEmulation {
    Generic,
    Rumblepad2,
}

impl Default for LegacyGamepadEmulation {
    fn default() -> Self {
        Self::Rumblepad2
    }
}

impl LegacyGamepadEmulation {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Generic => "generic",
            Self::Rumblepad2 => "rumblepad2",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AppSettings {
    pub selection_source: SelectionSource,
    pub log_level: String,
    /// Kept for config compatibility; USB is always preferred when a cable is
    /// present, Bluetooth is used only as a fallback.
    pub prefer_bt: bool,
    pub keepalive_bt: bool,
    pub ui_theme: ThemeMode,
    /// Decorative effects layer: `auto` (seasonal), `on`, `off`.
    pub ui_effects: UiEffectsMode,
    /// Seasonal effect theme: `auto` by month, or explicit snow/rain/leaves/pollen.
    pub ui_effect_theme: UiEffectTheme,
    /// Animated skin id (`default` = no skin, or an installed/builtin skin).
    pub ui_skin: String,
    /// Skin soundscape (ambient, UI sounds, spatial reactions) enabled.
    pub ui_skin_sounds: bool,
    /// Skin soundscape volume in percent (0..100, default 60 = nominal).
    pub ui_skin_volume: u8,
    /// Opt-in local Steam wallpaper in the lower layer: top games of the last
    /// 2 weeks from local Steam files only (no network). Default off.
    pub ui_steam_wallpaper: bool,
    /// 0.2.11: show the user's own GIF/SVG/JPEG/PNG picture as wallpaper.
    /// The picture itself lives in `<data>/wallpaper/custom.<ext>`; this flag
    /// only remembers whether it is currently shown.
    pub ui_custom_wallpaper: bool,
    /// Steam wallpaper blur radius in px (0..30; RC9.8 default 8).
    pub ui_wallpaper_blur: u8,
    /// Steam wallpaper brightness in percent (15..100; lower dims picture).
    pub ui_wallpaper_brightness: u8,
    /// Stretch wallpaper under the whole app incl. topbar/sidebar scrims.
    pub ui_wallpaper_fullscreen: bool,
    /// Digital clock palette (header chip + Home card): `auto` = silver in
    /// the dark theme, green phosphor in the light theme.
    pub clock_palette: ClockPalette,
    /// 0.2.11: unified phosphor-clock lean (true = slightly slanted cells,
    /// false = straight). Additive field; defaults to true.
    pub clock_lean: bool,
    /// 0.2.11: optional per-digit/label colour overrides for the clock.
    pub clock_colors: ClockColors,
    pub pad_shape: PadShape,
    /// RC9.8: auto-follow physical HID kind; when false pad_shape is manual.
    pub pad_auto_mode: bool,
    /// RC9.8: persist manual choice across restarts; false = session-only.
    pub pad_remember_choice: bool,
    pub onboarding: OnboardingStage,
    /// Cursor stick: left (default) or right.
    pub mouse_stick: MouseStick,
    /// Browser profiles: hold Square + move the cursor stick to draw
    /// Yandex-Browser-style mouse gestures.
    pub browser_gestures: bool,
    /// Web UI presentation mode (`Simple` for brand-new configs; migrated
    /// configs are switched to `Advanced` by the v7 migration).
    pub ui_mode: UiMode,
    /// Interface language: Russian (default) or English (`i18n.js`).
    pub ui_lang: UiLang,
    /// UI shell variant: `classic` (default lightweight shell) or
    /// `playstation` (PS-OS-like shell with home tiles/widgets/boot scenes).
    /// Additive field (Step 7); old configs default to `classic`.
    pub ui_variant: UiVariant,
    /// Background music engine mode: `off` (default), `electronika`,
    /// `adaptive` or `tempo_lock`. Additive field (Step 5).
    pub music_mode: MusicMode,
    /// Music volume percent (`0..=100`, default 80).
    pub music_volume: u8,
    /// Tempo-locked / adaptive layer gain (`0.0..=1.0`, default 0.75).
    pub music_layer_gain: f32,
    /// Follow external tempo changes (`TempoLockMode::Follow`).
    pub music_follow_tempo: bool,
    /// Automatic beat-synced transitions in the MusicDirector.
    pub music_auto_transitions: bool,
    /// Preferred music source (`auto`/`layer`/`adaptive`/`external`).
    pub music_source: MusicSourceMode,
    /// Use the optional DSM virtual mouse driver (when installed and allowed)
    /// instead of SendInput for cursor movement, buttons and wheel.
    pub mouse_driver: bool,
    /// Forward the physical controller to the driver's HID Game Pad collection
    /// (Report ID 2, driver 1.1.x / ABI 2+) so legacy DirectInput/joyGetPosEx
    /// games see a standard gamepad. The driver is opened when either this or
    /// `mouse_driver` is enabled; safely ignored when only a mouse-only ABI 1
    /// driver is installed. Default: on.
    pub legacy_gamepad: bool,
    /// Legacy gamepad emulation layout (ABI 3+): `rumblepad2` (default,
    /// Logitech RumblePad 2 with force feedback) or `generic` (6 axes/16
    /// buttons). On an older ABI 2 driver the generic layout is used.
    pub legacy_gamepad_emulation: LegacyGamepadEmulation,
    /// Reaction to a detected anti-cheat: `Passive` (default, pause all
    /// input) or `SendInput` (keep working through SendInput, driver off).
    pub anticheat_action: AntiCheatAction,
    /// Explicit opt-in: automatically check GitHub Releases at startup and
    /// every few hours and install verified updates of already installed
    /// modules (each install still asks for the update PIN when
    /// `update_pin_required` is enabled). Default: off.
    pub auto_update: bool,
    /// Ask for the update PIN (signed `dsm-security.exe` helper, 4 Telegram-style
    /// digit boxes) before any update is downloaded. Off by default since 0.2.9
    /// (user's choice): the signed manifest, SHA-256 and Defender checks still
    /// apply without it. A Windows Hello (Windows PIN) mode is planned; see
    /// docs/TRUST.md.
    pub update_pin_required: bool,
    /// Which GitHub releases are offered by the updater.
    pub update_channel: UpdateChannel,
    /// Opt-in: hide the native PIN prompt from screen capture/recording
    /// (WDA_EXCLUDEFROMCAPTURE). Off by default: an invisible topmost window
    /// blocks remote support/streaming and cannot be captured in bug reports.
    /// Remote sessions always ignore this flag.
    pub hide_pin_from_capture: bool,
    pub energy_saver: bool,
    /// Gamepad lightbar/rumble/adaptive-trigger effects. `Auto` = rich on USB,
    /// battery-saving (LEDs off, no periodic reports) on Bluetooth.
    pub gamepad_feedback: GamepadFeedbackMode,
    /// Optional Forza Data Out telemetry-driven rumble/trigger feedback.
    pub game_haptics: GameHapticsSettings,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            selection_source: SelectionSource::Cursor,
            log_level: "info".into(),
            keepalive_bt: true,
            prefer_bt: false,
            ui_theme: ThemeMode::Auto,
            ui_effects: UiEffectsMode::Auto,
            ui_effect_theme: UiEffectTheme::Auto,
            ui_skin: "default".into(),
            ui_skin_sounds: true,
            ui_skin_volume: 60,
            ui_steam_wallpaper: false,
            ui_custom_wallpaper: false,
            ui_wallpaper_blur: 8,
            ui_wallpaper_brightness: 65,
            ui_wallpaper_fullscreen: true,
            clock_palette: ClockPalette::Auto,
            clock_lean: true,
            clock_colors: ClockColors::default(),
            pad_shape: PadShape::Neutral,
            pad_auto_mode: true,
            pad_remember_choice: true,
            onboarding: OnboardingStage::NotStarted,
            mouse_stick: MouseStick::Left,
            browser_gestures: true,
            ui_mode: UiMode::Simple,
            ui_lang: UiLang::Ru,
            ui_variant: UiVariant::Classic,
            music_mode: MusicMode::Off,
            music_volume: 80,
            music_layer_gain: 0.75,
            music_follow_tempo: true,
            music_auto_transitions: true,
            music_source: MusicSourceMode::Auto,
            mouse_driver: true,
            legacy_gamepad: true,
            legacy_gamepad_emulation: LegacyGamepadEmulation::Rumblepad2,
            anticheat_action: AntiCheatAction::Passive,
            auto_update: false,
            update_pin_required: false,
            update_channel: UpdateChannel::Prerelease,
            hide_pin_from_capture: false,
            energy_saver: true,
            gamepad_feedback: GamepadFeedbackMode::Auto,
            game_haptics: GameHapticsSettings::default(),
        }
    }
}

impl AppSettings {
    pub fn clamped(&self) -> Self {
        let mut a = self.clone();
        if !matches!(a.log_level.as_str(), "error" | "warn" | "info" | "debug") {
            a.log_level = "info".into();
        }
        a.game_haptics = a.game_haptics.clamped();
        a.ui_wallpaper_blur = a.ui_wallpaper_blur.min(30);
        a.ui_wallpaper_brightness = a.ui_wallpaper_brightness.clamp(15, 100);
        a.clock_colors = a.clock_colors.clamped();
        let skin_id: String = a
            .ui_skin
            .trim()
            .to_ascii_lowercase()
            .chars()
            .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '-')
            .take(32)
            .collect();
        a.ui_skin = if skin_id.is_empty() { "default".into() } else { skin_id };
        a.ui_skin_volume = a.ui_skin_volume.min(100);
        a.music_volume = a.music_volume.min(100);
        a.music_layer_gain = if a.music_layer_gain.is_finite() {
            a.music_layer_gain.clamp(0.0, 1.0)
        } else {
            0.75
        };
        a
    }
}

/// Controls shown in the DOOM mapping editor: (id, label, group).
pub const DOOM_CONTROLS: &[(&str, &str, &str)] = &[
    ("ls_up", "Левый стик ↑", "Левый стик"),
    ("ls_down", "Левый стик ↓", "Левый стик"),
    ("ls_left", "Левый стик ←", "Левый стик"),
    ("ls_right", "Левый стик →", "Левый стик"),
    ("rs_up", "Правый стик ↑", "Правый стик"),
    ("rs_down", "Правый стик ↓", "Правый стик"),
    ("rs_left", "Правый стик ←", "Правый стик"),
    ("rs_right", "Правый стик →", "Правый стик"),
    ("dpad_up", "D-pad ↑", "D-pad"),
    ("dpad_down", "D-pad ↓", "D-pad"),
    ("dpad_left", "D-pad ←", "D-pad"),
    ("dpad_right", "D-pad →", "D-pad"),
    ("cross", "× Крест", "Лицевые кнопки"),
    ("circle", "○ Круг", "Лицевые кнопки"),
    ("triangle", "△ Треугольник", "Лицевые кнопки"),
    ("square", "□ Квадрат", "Лицевые кнопки"),
    ("l1", "L1", "Плечи и курки"),
    ("r1", "R1", "Плечи и курки"),
    ("l2", "L2", "Плечи и курки"),
    ("r2", "R2", "Плечи и курки"),
    ("l3", "L3", "Стики"),
    ("r3", "R3", "Стики"),
    ("create", "Create", "Служебные"),
    ("options", "Options", "Служебные"),
    ("touch_click", "Клик тачпада", "Служебные"),
    ("ps", "PS (удержание)", "Служебные"),
];

/// DOOM actions a gamepad control can be mapped to: (id, label).
pub const DOOM_ACTIONS: &[(&str, &str)] = &[
    ("none", "Ничего"),
    ("forward", "Идти вперёд"),
    ("backward", "Идти назад"),
    ("turn_left", "Повернуть влево"),
    ("turn_right", "Повернуть вправо"),
    ("strafe_left", "Стрейф влево"),
    ("strafe_right", "Стрейф вправо"),
    ("jump", "Прыжок"),
    ("fire", "Огонь (удержание)"),
    ("use", "Использовать / открыть"),
    ("run", "Бег"),
    ("prev_weapon", "Предыдущее оружие"),
    ("next_weapon", "Следующее оружие"),
    ("map", "Карта (Tab)"),
    ("confirm", "Подтвердить (Enter + Y)"),
    ("cancel", "Отмена / меню (Esc)"),
    ("accept_fire", "Огонь + подтвердить (×)"),
    ("close", "Закрыть DOOM (удержание 1 с)"),
];

/// DOOM settings: gamepad → DOOM bridge mapping and native mouse.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct DoomSettings {
    /// "classic" (RC8 standard layout) | "custom".
    pub layout: String,
    /// Physical mouse works in DOOM (native Raw Input in doom.exe).
    pub mouse_enabled: bool,
    /// Mouse turn multiplier (1.0 = DOOM's standard sensitivity 5).
    pub mouse_sensitivity: f32,
    /// Invert vertical mouse movement (forward/backward in DOOM).
    pub mouse_invert_y: bool,
    /// Set once the easy-to-miss Konami sequence has launched DOOM, so the
    /// System screen may reveal the DOOM card from then on. The secret
    /// stays hidden (only a vague hint is shown) until discovered.
    pub discovered: bool,
    /// Control id → action id (see DOOM_CONTROLS / DOOM_ACTIONS).
    pub bindings: BTreeMap<String, String>,
}

impl Default for DoomSettings {
    fn default() -> Self {
        Self {
            layout: "classic".into(),
            mouse_enabled: true,
            mouse_sensitivity: 1.0,
            mouse_invert_y: false,
            discovered: false,
            bindings: doom_bindings_classic(),
        }
    }
}

/// RC8 standard DOOM layout: left stick moves and strafes, right stick turns,
/// □ fires, × jumps, L1/R1 cycle weapons, L2 uses, R2 fires, L3 runs.
pub fn doom_bindings_classic() -> BTreeMap<String, String> {
    let pairs = [
        ("ls_up", "forward"),
        ("ls_down", "backward"),
        ("ls_left", "strafe_left"),
        ("ls_right", "strafe_right"),
        ("rs_up", "none"),
        ("rs_down", "none"),
        ("rs_left", "turn_left"),
        ("rs_right", "turn_right"),
        ("dpad_up", "forward"),
        ("dpad_down", "backward"),
        ("dpad_left", "strafe_left"),
        ("dpad_right", "strafe_right"),
        ("cross", "jump"),
        ("circle", "cancel"),
        ("triangle", "map"),
        ("square", "fire"),
        ("l1", "prev_weapon"),
        ("r1", "next_weapon"),
        ("l2", "use"),
        ("r2", "fire"),
        ("l3", "run"),
        ("r3", "none"),
        ("create", "confirm"),
        ("options", "cancel"),
        ("touch_click", "none"),
        ("ps", "close"),
    ];
    pairs.into_iter().map(|(c, a)| (c.to_string(), a.to_string())).collect()
}

fn clean_doom_bindings(src: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (id, _, _) in DOOM_CONTROLS {
        let raw = src.get(*id).map(|s| s.as_str()).unwrap_or("none");
        let action = if DOOM_ACTIONS.iter().any(|(a, _)| *a == raw) { raw } else { "none" };
        out.insert((*id).to_string(), action.to_string());
    }
    out
}

impl DoomSettings {
    pub fn clamped(&self) -> Self {
        // Old saved "modern"/"classic" presets both resolve to the RC8
        // standard layout; only explicit "custom" bindings are preserved.
        let layout = match self.layout.as_str() {
            "custom" => "custom",
            _ => "classic",
        };
        let bindings = match layout {
            "classic" => doom_bindings_classic(),
            _ => clean_doom_bindings(&self.bindings),
        };
        Self {
            layout: layout.to_string(),
            mouse_enabled: self.mouse_enabled,
            mouse_sensitivity: if self.mouse_sensitivity.is_finite() {
                self.mouse_sensitivity.clamp(0.25, 3.0)
            } else {
                1.0
            },
            mouse_invert_y: self.mouse_invert_y,
            discovered: self.discovered,
            bindings,
        }
    }

    pub fn action_for(&self, control: &str) -> &str {
        self.bindings.get(control).map(|s| s.as_str()).unwrap_or("none")
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ConfigV2 {
    pub schema_version: u32,
    pub base: BaseSettings,
    pub profiles: Vec<Profile>,
    pub overlay: OverlaySettings,
    pub app: AppSettings,
    pub input_tester: InputTesterSettings,
    pub doom: DoomSettings,
}

impl Default for ConfigV2 {
    fn default() -> Self {
        let mut cfg = Self {
            schema_version: SCHEMA_VERSION,
            base: BaseSettings::default(),
            profiles: default_profiles(),
            overlay: OverlaySettings::default(),
            app: AppSettings::default(),
            input_tester: InputTesterSettings::default(),
            doom: DoomSettings::default(),
        };
        cfg.schema_version = SCHEMA_VERSION;
        cfg
    }
}

#[allow(dead_code)]
pub const MIN_PROFILES: usize = 20;
pub const MAX_PROFILES: usize = 50;

impl ConfigV2 {
    pub fn clamped(&self) -> Self {
        let mut cfg = self.clone();
        cfg.schema_version = SCHEMA_VERSION;
        cfg.base = cfg.base.clamped();
        let mut seen = std::collections::BTreeSet::new();
        let mut profiles: Vec<Profile> = Vec::new();
        for p in cfg.profiles.into_iter().take(MAX_PROFILES) {
            let mut p = p.clamped();
            if p.id.is_empty() || !seen.insert(p.id.clone()) {
                p.id = unique_id(&seen, "profile");
                seen.insert(p.id.clone());
            }
            profiles.push(p);
        }
        if profiles.is_empty() {
            profiles = default_profiles();
        }
        cfg.profiles = profiles;
        cfg.overlay = cfg.overlay.clamped();
        cfg.app = cfg.app.clamped();
        cfg.input_tester = cfg.input_tester.clamped();
        cfg.doom = cfg.doom.clamped();
        cfg
    }

    pub fn find_profile(&self, id: &str) -> Option<&Profile> {
        self.profiles.iter().find(|p| p.id == id)
    }

    pub fn find_profile_mut(&mut self, id: &str) -> Option<&mut Profile> {
        self.profiles.iter_mut().find(|p| p.id == id)
    }

    pub fn desktop_profile(&self) -> &Profile {
        self.profiles
            .iter()
            .find(|p| p.id == "desktop")
            .or_else(|| self.profiles.first())
            .expect("at least one profile")
    }

    pub fn games_profile(&self) -> Option<&Profile> {
        self.profiles
            .iter()
            .find(|p| p.enabled && p.kind == ProfileKind::Game)
    }
}

pub fn sanitize_id(s: &str) -> String {
    let mut out = String::new();
    for ch in s.trim().chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            out.push(ch.to_ascii_lowercase());
        } else if (ch.is_alphabetic() || ch.is_numeric()) && out.len() < 40 {
            // Transliterate-free fallback: skip non-ASCII in ids, names keep Cyrillic.
        }
        if out.len() >= 40 {
            break;
        }
    }
    out
}

pub fn unique_id(existing: &std::collections::BTreeSet<String>, prefix: &str) -> String {
    for i in 2..10_000u32 {
        let id = format!("{prefix}-{i}");
        if !existing.contains(&id) {
            return id;
        }
    }
    format!("{prefix}-{}", crate::win::now_hms().replace(':', ""))
}

pub fn normalize_rule(s: &str) -> String {
    let mut r = s.trim().replace('/', "\\");
    while r.starts_with("\\\\?\\") {
        r = r[4..].to_string();
    }
    r.chars().take(300).collect::<String>().to_ascii_lowercase()
}

/// Preset profiles. At least 20 profiles are always present (new requirement).
pub fn default_profiles() -> Vec<Profile> {
    let base_bindings = desktop_bindings();
    let base_scroll = ScrollSettings::default();
    let telegram_scroll = ScrollSettings {
        mode: ScrollMode::Vertical,
        v_speed: 12.0,
        ..ScrollSettings::default()
    };
    let game_scroll = ScrollSettings {
        mode: ScrollMode::Vertical,
        ..ScrollSettings::default()
    };

    let browser_names = [
        ("chrome", "Google Chrome", vec!["chrome.exe"]),
        ("edge", "Microsoft Edge", vec!["msedge.exe"]),
        ("firefox", "Firefox", vec!["firefox.exe"]),
        ("opera", "Opera", vec!["opera.exe"]),
        ("yandex", "Яндекс Браузер", vec!["browser.exe", "yandex.exe"]),
        ("brave", "Brave", vec!["brave.exe"]),
        ("vivaldi", "Vivaldi", vec!["vivaldi.exe"]),
    ];

    let mut profiles = vec![
        Profile {
            id: "desktop".into(),
            name: "Рабочий стол".into(),
            kind: ProfileKind::Normal,
            rules: vec!["@desktop".into()],
            bindings: desktop_bindings_v6(),
            scroll: base_scroll.clone(),
            ..Profile::default()
        },
        Profile {
            id: "browser".into(),
            name: "Браузер".into(),
            kind: ProfileKind::Browser,
            rules: vec![
                "chrome.exe".into(),
                "msedge.exe".into(),
                "firefox.exe".into(),
                "opera.exe".into(),
                "browser.exe".into(),
                "yandex.exe".into(),
                "brave.exe".into(),
                "vivaldi.exe".into(),
            ],
            bindings: base_bindings.clone(),
            scroll: base_scroll.clone(),
            ..Profile::default()
        },
    ];
    for (id, name, rules) in browser_names {
        profiles.push(Profile {
            id: id.into(),
            name: name.into(),
            kind: ProfileKind::Browser,
            rules: rules.into_iter().map(String::from).collect(),
            bindings: base_bindings.clone(),
            scroll: base_scroll.clone(),
            ..Profile::default()
        });
    }
    profiles.push(Profile {
        id: "telegram".into(),
        name: "Telegram".into(),
        kind: ProfileKind::Normal,
        rules: vec!["telegram.exe".into()],
        bindings: base_bindings.clone(),
        scroll: telegram_scroll,
        ..Profile::default()
    });
    profiles.push(Profile {
        id: "games".into(),
        name: "Игры / Steam".into(),
        kind: ProfileKind::Game,
        rules: vec![],
        bindings: base_bindings.clone(),
        scroll: game_scroll,
        ..Profile::default()
    });
    for (id, name, rules) in [
        ("discord", "Discord", vec!["discord.exe"]),
        ("explorer", "Проводник", vec!["explorer.exe"]),
        ("word", "Microsoft Word", vec!["winword.exe"]),
        ("excel", "Microsoft Excel", vec!["excel.exe"]),
        ("powerpoint", "PowerPoint", vec!["powerpnt.exe"]),
        ("notepad", "Блокнот", vec!["notepad.exe"]),
        ("vscode", "VS Code", vec!["code.exe"]),
        ("zoom", "Zoom", vec!["zoom.exe"]),
        ("vlc", "VLC", vec!["vlc.exe"]),
        ("media", "Проигрыватель", vec!["wmplayer.exe", "music.ui.exe"]),
        ("steam", "Steam: лаунчер и Big Picture", vec!["steam.exe", "steamwebhelper.exe"]),
    ] {
        profiles.push(Profile {
            id: id.into(),
            name: name.into(),
            kind: ProfileKind::Normal,
            rules: rules.into_iter().map(String::from).collect(),
            bindings: base_bindings.clone(),
            scroll: base_scroll.clone(),
            ..Profile::default()
        });
    }
    // Layer the ready-made per-program presets on top of the common desktop
    // layer (fresh configs get them immediately; existing configs can apply
    // the same preset from the Recommendations card).
    for p in profiles.iter_mut() {
        if let Some(preset) = crate::presets::preset_for(&p.id) {
            for (k, a) in preset.bindings {
                p.bindings.insert(k, a);
            }
            p.scroll.mode = preset.scroll;
        }
    }
    // Game profiles are handoff-only: × (Cross) belongs to the game and is
    // never bound to a mouse hold/tap (also enforced for loaded configs in
    // Profile::clamped).
    for p in profiles.iter_mut().filter(|p| p.kind == ProfileKind::Game) {
        p.bindings.insert("cross".into(), Action::Disabled);
    }
    profiles
}

/// Pre-v4 common desktop bindings (schema v3 and older). Kept as the exact
/// "untouched slot" reference for the migrations, so changing the current
/// defaults never rewrites user-customized bindings.
pub fn desktop_bindings_v3() -> BTreeMap<String, Action> {
    let mut b = BTreeMap::new();
    b.insert("cross".into(), Action::mouse(MouseButtonName::Left, MouseMode::Hold));
    b.insert("circle".into(), Action::mouse(MouseButtonName::Right, MouseMode::Hold));
    b.insert("triangle".into(), Action::key(0x1B, &[]));
    b.insert("square".into(), Action::key(0x43, &["ctrl"]));
    b.insert("l1".into(), Action::key(0x09, &["alt"]));
    b.insert("l2".into(), Action::launch("telegram"));
    b.insert("r2".into(), Action::key_repeat(0x0D, &[]));
    b.insert("square+r1".into(), Action::key(0x56, &["ctrl"]));
    b.insert("square+dpad_down".into(), Action::system("minimize_window"));
    b.insert("square+dpad_up".into(), Action::system("minimize_window"));
    b
}

/// Common layer for browser/app profiles (schema v4/v5):
/// × = accept (LMB hold), ○ = cancel (Esc), △ = context menu (RMB hold),
/// □ = function key (modifier only: chords + browser gestures), no bare tap.
pub fn desktop_bindings() -> BTreeMap<String, Action> {
    let mut b = BTreeMap::new();
    b.insert("cross".into(), Action::mouse(MouseButtonName::Left, MouseMode::Hold));
    b.insert("circle".into(), Action::key(0x1B, &[]));
    b.insert("triangle".into(), Action::mouse(MouseButtonName::Right, MouseMode::Hold));
    b.insert("square".into(), Action::Disabled);
    b.insert("l1".into(), Action::key(0x09, &["alt"]));
    b.insert("l2".into(), Action::launch("telegram"));
    b.insert("r2".into(), Action::key_repeat(0x0D, &[]));
    b.insert("square+l1".into(), Action::key(0x43, &["ctrl"]));
    b.insert("square+r1".into(), Action::key(0x56, &["ctrl"]));
    b.insert("square+dpad_down".into(), Action::system("minimize_window"));
    b.insert("square+dpad_up".into(), Action::system("minimize_window"));
    b
}

/// Schema v6 binding of the "Рабочий стол" profile: × = LMB, ○ = RMB
/// (hold), △ = Esc — the classic desktop mouse layout requested for the
/// desktop profile. Other profiles keep the common layer above.
pub fn desktop_bindings_v6() -> BTreeMap<String, Action> {
    let mut b = desktop_bindings();
    b.insert("cross".into(), Action::mouse(MouseButtonName::Left, MouseMode::Hold));
    b.insert("circle".into(), Action::mouse(MouseButtonName::Right, MouseMode::Hold));
    b.insert("triangle".into(), Action::key(0x1B, &[]));
    b
}

/// All controls that can form a □ layer chord (□ itself is the modifier).
#[allow(dead_code)]
pub const SQUARE_PARTNERS: &[&str] = &[
    "cross", "circle", "triangle", "l1", "r1", "l2", "r2", "l3", "r3",
    "dpad_up", "dpad_down", "dpad_left", "dpad_right",
    "create", "options", "ps", "mute", "touch_click",
];

/// Catalog of editable sources: (id, label, group, kind).
pub const SOURCE_CATALOG: &[(&str, &str, &str, &str)] = &[
    ("cross", "× Крест", "Лицевые кнопки", "button"),
    ("circle", "○ Круг", "Лицевые кнопки", "button"),
    ("triangle", "△ Треугольник", "Лицевые кнопки", "button"),
    ("square", "□ Квадрат (функция)", "Лицевые кнопки", "button"),
    ("l1", "L1", "Плечи и курки", "button"),
    ("r1", "R1", "Плечи и курки", "button"),
    ("l2", "L2 (курок)", "Плечи и курки", "trigger"),
    ("r2", "R2 (курок)", "Плечи и курки", "trigger"),
    ("l3", "L3 (нажатие левого стика)", "Стики", "button"),
    ("r3", "R3 (нажатие правого стика)", "Стики", "button"),
    ("dpad_up", "D-pad ↑", "D-pad", "button"),
    ("dpad_down", "D-pad ↓", "D-pad", "button"),
    ("dpad_left", "D-pad ←", "D-pad", "button"),
    ("dpad_right", "D-pad →", "D-pad", "button"),
    ("create", "Create", "Служебные", "button"),
    ("options", "Options", "Служебные", "button"),
    ("ps", "PS", "Служебные", "button"),
    ("mute", "Mute", "Служебные", "button"),
    ("touch_click", "Клик тачпада", "Тачпад", "touch"),
    ("square+cross", "□ + ×", "Слой □", "chord"),
    ("square+circle", "□ + ○", "Слой □", "chord"),
    ("square+triangle", "□ + △", "Слой □", "chord"),
    ("square+l1", "□ + L1", "Слой □", "chord"),
    ("square+r1", "□ + R1", "Слой □", "chord"),
    ("square+l2", "□ + L2", "Слой □", "chord"),
    ("square+r2", "□ + R2", "Слой □", "chord"),
    ("square+l3", "□ + L3", "Слой □", "chord"),
    ("square+r3", "□ + R3", "Слой □", "chord"),
    ("square+dpad_up", "□ + D-pad ↑", "Слой □", "chord"),
    ("square+dpad_down", "□ + D-pad ↓", "Слой □", "chord"),
    ("square+dpad_left", "□ + D-pad ←", "Слой □", "chord"),
    ("square+dpad_right", "□ + D-pad →", "Слой □", "chord"),
    ("square+create", "□ + Create", "Слой □", "chord"),
    ("square+options", "□ + Options", "Слой □", "chord"),
    ("square+ps", "□ + PS", "Слой □", "chord"),
    ("square+mute", "□ + Mute", "Слой □", "chord"),
    ("square+touch_click", "□ + клик тачпада", "Слой □", "chord"),
];

pub const SYSTEM_NAMES: &[(&str, &str)] = &[
    ("minimize_all", "Свернуть все окна (Win+D)"),
    ("restore_all", "Развернуть все окна"),
    ("close_window", "Закрыть окно (Alt+F4)"),
    ("minimize_window", "Свернуть окно (Win+↓)"),
    ("task_view", "Обзор задач (Win+Tab)"),
    ("screenshot", "Снимок области (Win+Shift+S)"),
    ("volume_up", "Громкость +"),
    ("volume_down", "Громкость −"),
    ("volume_mute", "Выключить звук"),
    ("media_prev", "Предыдущий трек"),
    ("media_next", "Следующий трек"),
    ("media_play_pause", "Воспроизведение / пауза"),
    ("desktop_prev", "Предыдущий рабочий стол"),
    ("desktop_next", "Следующий рабочий стол"),
    ("alt_enter", "Alt+Enter (оконный/полноэкранный)"),
];

pub fn system_label(name: &str) -> &'static str {
    SYSTEM_NAMES
        .iter()
        .find(|(id, _)| *id == name)
        .map(|(_, label)| *label)
        .unwrap_or("Системное действие")
}

#[allow(dead_code)]
pub fn source_label(id: &str) -> &'static str {
    SOURCE_CATALOG
        .iter()
        .find(|(sid, _, _, _)| *sid == id)
        .map(|(_, label, _, _)| *label)
        .unwrap_or("Кнопка")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_has_at_least_20_profiles() {
        let cfg = ConfigV2::default();
        assert!(cfg.profiles.len() >= MIN_PROFILES, "profiles={}", cfg.profiles.len());
        let mut ids: Vec<_> = cfg.profiles.iter().map(|p| p.id.as_str()).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), cfg.profiles.len());
        assert!(cfg.find_profile("telegram").is_some());
        assert!(cfg.find_profile("chrome").is_some());
    }

    #[test]
    fn clamping_keeps_limits() {
        let mut cfg = ConfigV2::default();
        cfg.overlay.width = 500;
        cfg.overlay.opacity = 1;
        cfg.overlay.color_percent = 0;
        cfg.overlay.color = "bad".into();
        cfg.base.stick_speed = 1.0;
        let mut p = Profile::default();
        p.id = "My Profile!!".into();
        p.l2_threshold = 255;
        p.r2_threshold = 0;
        p.bindings.insert("cross".into(), Action::Key { vk: 300, mods: vec![], repeat: false });
        p.bindings.insert("circle".into(), Action::System { name: "rm -rf".into() });
        cfg.profiles = vec![p];
        let c = cfg.clamped();
        assert_eq!(c.overlay.width, 100);
        assert_eq!(c.overlay.opacity, 5);
        assert_eq!(c.overlay.color_percent, 1);
        assert_eq!(c.overlay.color, "#60A5FA");
        assert_eq!(c.base.stick_speed, 100.0);
        assert_eq!(c.profiles.len(), 1);
        assert_eq!(c.profiles[0].id, "myprofile");
        assert_eq!(c.profiles[0].l2_threshold, 250);
        assert_eq!(c.profiles[0].r2_threshold, 8);
        assert_eq!(c.profiles[0].bindings["cross"], Action::Disabled);
        assert_eq!(c.profiles[0].bindings["circle"], Action::Disabled);
    }

    #[test]
    fn empty_profiles_fall_back_to_defaults() {
        let mut cfg = ConfigV2::default();
        cfg.profiles.clear();
        let c = cfg.clamped();
        assert!(c.profiles.len() >= MIN_PROFILES);
    }

    #[test]
    fn action_roundtrip_json() {
        let a = Action::key(0x43, &["ctrl"]);
        let j = serde_json::to_string(&a).unwrap();
        assert!(j.contains("\"type\":\"key\""), "{j}");
        assert_eq!(serde_json::from_str::<Action>(&j).unwrap(), a);
        let m = Action::mouse(MouseButtonName::Right, MouseMode::Hold);
        let j = serde_json::to_string(&m).unwrap();
        assert_eq!(j, r#"{"type":"mouse","button":"right","mode":"hold"}"#);
    }

    #[test]
    fn app_ui_fields_are_backward_compatible() {
        let cfg: ConfigV2 = serde_json::from_str(r#"{"schema_version":2,"app":{"ui_theme":"dark"}}"#).unwrap();
        assert_eq!(cfg.app.pad_shape, PadShape::Neutral);
        assert_eq!(cfg.app.onboarding, OnboardingStage::NotStarted);
        // Auto-update and PIN confirmation are explicit opt-ins since 0.2.9
        // (schema v11); configs that do not mention them default to off.
        assert!(!cfg.app.auto_update);
        assert!(!cfg.app.hide_pin_from_capture);
        assert!(!cfg.app.update_pin_required, "PIN confirmation is off by default since 0.2.9");
        assert_eq!(cfg.app.update_channel, UpdateChannel::Prerelease);
        // RC9.1 additive fields (schema v11, optional): RU UI + legacy gamepad
        // bridge on by default.
        assert_eq!(cfg.app.ui_lang, UiLang::Ru);
        assert_eq!(cfg.app.ui_lang.as_str(), "ru");
        assert!(cfg.app.legacy_gamepad);
        let en: ConfigV2 = serde_json::from_str(
            r#"{"schema_version":11,"app":{"ui_lang":"en","legacy_gamepad":false}}"#,
        )
        .unwrap();
        assert_eq!(en.app.ui_lang, UiLang::En);
        assert_eq!(en.app.ui_lang.as_str(), "en");
        assert!(!en.app.legacy_gamepad);
        assert_eq!(serde_json::to_string(&UiLang::En).unwrap(), "\"en\"");
        let enabled: ConfigV2 = serde_json::from_str(r#"{"schema_version":11,"app":{"auto_update":true,"hide_pin_from_capture":true,"update_pin_required":true}}"#).unwrap();
        assert!(enabled.app.auto_update);
        assert!(enabled.app.hide_pin_from_capture);
        assert!(enabled.app.update_pin_required);
        let stable: ConfigV2 = serde_json::from_str(r#"{"schema_version":7,"app":{"auto_update":false,"update_channel":"stable"}}"#).unwrap();
        assert!(!stable.app.auto_update);
        assert_eq!(stable.app.update_channel, UpdateChannel::Stable);
        assert_eq!(serde_json::to_string(&UpdateChannel::Stable).unwrap(), "\"stable\"");

        let mut cfg = ConfigV2::default();
        cfg.app.pad_shape = PadShape::Xbox;
        cfg.app.onboarding = OnboardingStage::Dismissed;
        let j = serde_json::to_string(&cfg).unwrap();
        assert!(j.contains("\"pad_shape\":\"xbox\""), "{j}");
        assert!(j.contains("\"onboarding\":\"dismissed\""), "{j}");
        let back: ConfigV2 = serde_json::from_str(&j).unwrap();
        assert_eq!(back.app.pad_shape, PadShape::Xbox);
        assert_eq!(back.app.onboarding, OnboardingStage::Dismissed);
    }

    #[test]
    fn app_ui_variant_is_additive_and_defaults_to_classic() {
        let old: ConfigV2 = serde_json::from_str(r#"{"schema_version":2,"app":{"ui_theme":"dark"}}"#).unwrap();
        assert_eq!(old.app.ui_variant, UiVariant::Classic);
        assert_eq!(old.app.ui_variant.as_str(), "classic");
        let ps: ConfigV2 = serde_json::from_str(r#"{"schema_version":11,"app":{"ui_variant":"playstation"}}"#).unwrap();
        assert_eq!(ps.app.ui_variant, UiVariant::Playstation);
        assert_eq!(ps.clamped().app.ui_variant, UiVariant::Playstation);
        assert_eq!(serde_json::to_string(&UiVariant::Playstation).unwrap(), "\"playstation\"");
        let bad: Result<ConfigV2, _> = serde_json::from_str(r#"{"schema_version":11,"app":{"ui_variant":"xbox"}}"#);
        assert!(bad.is_err(), "unknown ui_variant must fail closed");
        let json = serde_json::to_string(&ps).unwrap();
        let back: ConfigV2 = serde_json::from_str(&json).unwrap();
        assert_eq!(back.app.ui_variant, UiVariant::Playstation);
    }

    #[test]
    fn app_music_fields_are_additive_and_clamped() {
        // Old config without music_* defaults to off and does not disturb existing fields.
        let old: ConfigV2 = serde_json::from_str(r#"{"schema_version":2,"app":{"ui_theme":"dark"}}"#).unwrap();
        assert_eq!(old.app.music_mode, MusicMode::Off);
        assert_eq!(old.app.music_volume, 80);
        assert!((old.app.music_layer_gain - 0.75).abs() < 1e-6);
        assert!(old.app.music_follow_tempo);
        assert!(old.app.music_auto_transitions);
        assert_eq!(old.app.music_source, MusicSourceMode::Auto);
        assert_eq!(serde_json::to_string(&MusicMode::TempoLock).unwrap(), "\"tempo_lock\"");
        assert_eq!(serde_json::to_string(&MusicSourceMode::External).unwrap(), "\"external\"");

        let custom: ConfigV2 = serde_json::from_str(
            r#"{"schema_version":11,"app":{"music_mode":"adaptive","music_volume":140,"music_layer_gain":3.5,"music_follow_tempo":false,"music_auto_transitions":false,"music_source":"external"}}"#,
        )
        .unwrap();
        assert_eq!(custom.app.music_mode, MusicMode::Adaptive);
        assert_eq!(custom.app.music_volume, 140);
        assert_eq!(custom.app.music_source, MusicSourceMode::External);
        assert!(!custom.app.music_follow_tempo);
        assert!(!custom.app.music_auto_transitions);
        let clamped = custom.clamped();
        assert_eq!(clamped.app.music_volume, 100);
        assert!((clamped.app.music_layer_gain - 1.0).abs() < 1e-6);
        assert_eq!(clamped.app.music_mode, MusicMode::Adaptive);
        let mut bad = ConfigV2::default();
        bad.app.music_layer_gain = f32::NAN;
        assert!((bad.clamped().app.music_layer_gain - 0.75).abs() < 1e-6);
        // JSON roundtrip preserves all music fields.
        let json = serde_json::to_string(&clamped).unwrap();
        let back: ConfigV2 = serde_json::from_str(&json).unwrap();
        assert_eq!(back.app.music_mode, MusicMode::Adaptive);
        assert_eq!(back.app.music_source, MusicSourceMode::External);
    }

    #[test]
    fn max_profiles_is_50_and_extra_entries_are_clamped() {
        assert_eq!(MAX_PROFILES, 50);
        let mut cfg = ConfigV2::default();
        for i in 0..70 {
            let mut p = Profile::default();
            p.id = format!("extra-{i}");
            p.name = format!("Профиль {i}");
            cfg.profiles.push(p);
        }
        let c = cfg.clamped();
        assert_eq!(c.profiles.len(), 50);
        assert_eq!(c.profiles[49].id, "extra-27");
        assert!(c.profiles.len() <= MAX_PROFILES);
    }

    #[test]
    fn game_profiles_never_bind_cross_to_the_mouse() {
        let cfg = ConfigV2::default();
        let games = cfg.find_profile("games").unwrap();
        assert_eq!(games.kind, ProfileKind::Game);
        assert_eq!(games.binding("cross"), Action::Disabled);
        // Existing configs with × = LMB hold in a Game profile are cleaned by clamped().
        let mut old = Profile {
            id: "my-game".into(),
            name: "My game".into(),
            kind: ProfileKind::Game,
            ..Profile::default()
        };
        old.bindings.insert("cross".into(), Action::mouse(MouseButtonName::Left, MouseMode::Hold));
        old.bindings.insert("circle".into(), Action::mouse(MouseButtonName::Right, MouseMode::Tap));
        let clean = old.clamped();
        assert_eq!(clean.binding("cross"), Action::Disabled);
        // Other buttons in the profile are untouched.
        assert_eq!(clean.binding("circle"), Action::mouse(MouseButtonName::Right, MouseMode::Tap));
    }

    #[test]
    fn desktop_profile_v6_has_rmb_circle_and_escape_triangle() {
        let cfg = ConfigV2::default();
        let d = cfg.desktop_profile();
        assert_eq!(d.binding("cross"), Action::mouse(MouseButtonName::Left, MouseMode::Hold));
        assert_eq!(d.binding("circle"), Action::mouse(MouseButtonName::Right, MouseMode::Hold));
        assert_eq!(d.binding("triangle"), Action::key(0x1B, &[]));
        assert_eq!(d.binding("square"), Action::Disabled);
        // Other profiles keep the v4 common layer.
        let b = cfg.find_profile("browser").unwrap();
        assert_eq!(b.binding("circle"), Action::key(0x1B, &[]));
        assert_eq!(b.binding("triangle"), Action::mouse(MouseButtonName::Right, MouseMode::Hold));
        // Browser tab switching lives on □ + D-pad ←/→, bare arrows are free.
        assert_eq!(b.binding("dpad_left"), Action::Disabled);
        assert_eq!(b.binding("dpad_right"), Action::Disabled);
        assert_eq!(b.binding("square+dpad_left"), Action::key(0x09, &["ctrl", "shift"]));
        assert_eq!(b.binding("square+dpad_right"), Action::key(0x09, &["ctrl"]));
        // All 18 □-layer chords are in the catalog.
        let chords: Vec<_> = SOURCE_CATALOG.iter().filter(|(_, _, g, _)| *g == "Слой □").collect();
        assert_eq!(chords.len(), 18);
        for partner in SQUARE_PARTNERS {
            let id = format!("square+{partner}");
            assert!(SOURCE_CATALOG.iter().any(|(sid, _, _, _)| *sid == id), "missing {id}");
        }
    }

    #[test]
    fn macro_action_serde_and_clamping() {
        let a = Action::macro_steps(
            vec![
                MacroStep::new(0x43, &["ctrl"], 0, 120),
                MacroStep::new(0x56, &["ctrl", "bogus", "ctrl"], 5000, 9999),
                MacroStep::new(0, &[], 0, 0), // invalid vk → dropped
            ],
            true,
            true,
        );
        let j = serde_json::to_string(&a).unwrap();
        assert!(j.contains("\"type\":\"macro\""), "{j}");
        assert!(j.contains("\"steps\""), "{j}");
        let back: Action = serde_json::from_str(&j).unwrap();
        let c = back.clamped();
        match c {
            Action::Macro { steps, repeat, cancel_on_release } => {
                assert!(repeat && cancel_on_release);
                assert_eq!(steps.len(), 2);
                assert_eq!(steps[0], MacroStep::new(0x43, &["ctrl"], 0, 120));
                assert_eq!(steps[1].mods, vec!["ctrl".to_string()]);
                assert_eq!(steps[1].hold_ms, MACRO_HOLD_MAX_MS);
                assert_eq!(steps[1].pause_ms, MACRO_PAUSE_MAX_MS);
            }
            other => panic!("unexpected {other:?}"),
        }
        // Empty/invalid macro becomes Disabled.
        let empty = Action::Macro {
            steps: vec![MacroStep::new(0, &[], 0, 0)],
            repeat: false,
            cancel_on_release: false,
        };
        assert_eq!(empty.clamped(), Action::Disabled);
        // Too many steps are cut to MAX_MACRO_STEPS (and the total cap).
        let many: Vec<MacroStep> = (0..90).map(|_| MacroStep::new(0x41, &[], 0, 0)).collect();
        let clamped = Action::macro_steps(many, false, false).clamped();
        match clamped {
            Action::Macro { steps, .. } => assert!(steps.len() <= MAX_MACRO_STEPS && !steps.is_empty()),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn doom_settings_presets_and_clamping() {
        let d = DoomSettings::default();
        assert_eq!(d.layout, "classic");
        assert_eq!(d.action_for("ls_up"), "forward");
        assert_eq!(d.action_for("ls_left"), "strafe_left");
        assert_eq!(d.action_for("rs_left"), "turn_left");
        assert_eq!(d.action_for("square"), "fire");
        assert_eq!(d.action_for("cross"), "jump");
        assert_eq!(d.action_for("l1"), "prev_weapon");
        assert_eq!(d.action_for("r1"), "next_weapon");
        assert_eq!(d.action_for("l2"), "use");
        assert_eq!(d.action_for("r2"), "fire");
        assert_eq!(d.action_for("dpad_left"), "strafe_left");
        assert_eq!(d.action_for("circle"), "cancel");
        assert!(!d.discovered);
        // Legacy "modern" preset from older configs resolves to the same RC8
        // standard layout (never keeps the old strafe/turn swap).
        let mut m = DoomSettings::default();
        m.layout = "modern".into();
        m.bindings.insert("ls_left".into(), "turn_left".into());
        let m = m.clamped();
        assert_eq!(m.layout, "classic");
        assert_eq!(m.action_for("ls_left"), "strafe_left");
        assert_eq!(m.action_for("rs_left"), "turn_left");
        assert_eq!(m.action_for("cross"), "jump");
        // Unknown legacy action ids are still cleaned for custom layouts.
        assert_eq!(clean_doom_bindings(&d.bindings).len(), DOOM_CONTROLS.len());
        // Custom: unknown actions resolve to none, missing controls are filled,
        // sensitivity is clamped and NaN falls back to 1.0.
        let mut c = DoomSettings::default();
        c.layout = "custom".into();
        c.mouse_sensitivity = 99.0;
        c.bindings.insert("cross".into(), "fire".into());
        c.bindings.insert("circle".into(), "nonsense".into());
        c.bindings.remove("r1");
        let mut c = c.clamped();
        assert_eq!(c.action_for("cross"), "fire");
        assert_eq!(c.action_for("circle"), "none");
        assert_eq!(c.action_for("r1"), "none");
        assert_eq!(c.mouse_sensitivity, 3.0);
        assert_eq!(c.bindings.len(), DOOM_CONTROLS.len());
        c.mouse_sensitivity = f32::NAN;
        assert_eq!(c.clamped().mouse_sensitivity, 1.0);
        // Unknown layout falls back to classic bindings.
        let mut u = DoomSettings::default();
        u.layout = "weird".into();
        assert_eq!(u.clamped().layout, "classic");
    }

    #[test]
    fn profile_gyro_overrides_merge_clamp_and_serialize_sparsely() {
        let base = BaseSettings::default();
        let mut p = Profile::default();
        assert_eq!(p.effective_gyro(&base), base);
        let parsed: GyroOverrides = serde_json::from_str(
            r#"{"gyro_sensitivity":24.0,"gyro_activation":"always"}"#,
        )
        .unwrap();
        p.gyro = Some(parsed.clone());
        let eff = p.effective_gyro(&base);
        assert!(!eff.gyro_enabled, "unspecified fields inherit global base");
        assert_eq!(eff.gyro_activation, GyroActivation::Always);
        assert_eq!(eff.gyro_sensitivity, 24.0);
        assert_eq!(eff.gyro_deadzone, base.gyro_deadzone);

        let bad: GyroOverrides = serde_json::from_str(
            r#"{"gyro_sensitivity":999.0,"gyro_deadzone":-5.0,"gyro_accel_strength":99.0}"#,
        )
        .unwrap();
        let g = Profile { gyro: Some(bad), ..Profile::default() }.clamped().gyro.unwrap();
        assert_eq!(g.gyro_sensitivity, Some(200.0));
        assert_eq!(g.gyro_deadzone, Some(0.0));
        assert_eq!(g.gyro_accel_strength, Some(6.0));
        let nan = GyroOverrides { gyro_sensitivity: Some(f32::NAN), ..Default::default() }.clamped();
        assert!(nan.gyro_sensitivity.is_none(), "non-finite overrides are dropped");
        let none: GyroOverrides = serde_json::from_str("{}").unwrap();
        assert!(Profile { gyro: Some(none), ..Profile::default() }.clamped().gyro.is_none());

        let mut p3 = Profile::default();
        p3.gyro = Some(parsed);
        let v = serde_json::to_value(&p3).unwrap();
        assert_eq!(v["gyro"]["gyro_sensitivity"], 24.0);
        assert!(v["gyro"].get("gyro_deadzone").is_none());
        let v0 = serde_json::to_value(Profile::default()).unwrap();
        assert!(v0.get("gyro").is_none(), "default profiles without overrides stay compact");

        let mut cfg = ConfigV2::default();
        cfg.profiles[0].gyro = Some(GyroOverrides {
            gyro_enabled: Some(true),
            gyro_sensitivity: Some(30.0),
            ..Default::default()
        });
        let back: ConfigV2 = serde_json::from_str(&serde_json::to_string(&cfg).unwrap()).unwrap();
        assert_eq!(back.profiles[0].gyro, cfg.profiles[0].gyro);
    }

    #[test]
    fn energy_saver_and_game_haptics_defaults_clamp_and_roundtrip() {
        let cfg = ConfigV2::default();
        assert!(cfg.app.energy_saver, "energy saver is on by default");
        assert!(!cfg.app.game_haptics.enabled, "Forza haptics are opt-in");
        assert_eq!(cfg.app.game_haptics.port, DEFAULT_GAME_HAPTICS_PORT);
        assert!(cfg.app.game_haptics.rumble);
        assert!(cfg.app.game_haptics.triggers);
        assert!(cfg.app.game_haptics.gear_pulse);

        // Old configs without the new additive fields keep safe defaults.
        let mut v = serde_json::to_value(&cfg).unwrap();
        v["app"].as_object_mut().unwrap().remove("energy_saver");
        v["app"].as_object_mut().unwrap().remove("game_haptics");
        let legacy: ConfigV2 = serde_json::from_value(v).unwrap();
        assert!(legacy.app.energy_saver);
        assert_eq!(legacy.app.game_haptics, GameHapticsSettings::default());

        // Round-trip and clamp: privileged UDP ports fall back to 5300.
        let mut custom = cfg.clone();
        custom.app.energy_saver = false;
        custom.app.game_haptics = GameHapticsSettings {
            enabled: true,
            port: 80,
            rumble: false,
            triggers: true,
            gear_pulse: false,
        };
        let clamped = custom.clamped();
        assert!(!clamped.app.energy_saver);
        assert_eq!(clamped.app.game_haptics.port, DEFAULT_GAME_HAPTICS_PORT);
        assert!(clamped.app.game_haptics.enabled);
        assert!(!clamped.app.game_haptics.rumble);
        assert!(clamped.app.game_haptics.triggers);
        assert!(!clamped.app.game_haptics.gear_pulse);
        let back: ConfigV2 = serde_json::from_str(&serde_json::to_string(&clamped).unwrap()).unwrap();
        assert!(!back.app.energy_saver);
        assert_eq!(back.app.game_haptics, clamped.app.game_haptics);
        let mut high = clamped.clone();
        high.app.game_haptics.port = 60000;
        assert_eq!(high.clamped().app.game_haptics.port, 60000);
    }

    #[test]
    fn hex_color_parsing() {
        assert_eq!(parse_hex_color("#60A5FA"), Some((0x60, 0xA5, 0xFA)));
        assert_eq!(parse_hex_color("34d399"), Some((0x34, 0xD3, 0x99)));
        assert_eq!(parse_hex_color("#12345"), None);
        assert_eq!(parse_hex_color("zzzzzz"), None);
    }

    #[test]
    fn wallpaper_tuning_defaults_clamp_and_roundtrip() {
        let d = AppSettings::default();
        assert_eq!(d.ui_wallpaper_blur, 8);
        assert_eq!(d.ui_wallpaper_brightness, 65);
        assert!(d.ui_wallpaper_fullscreen);
        let old: AppSettings = serde_json::from_str(r#"{"ui_steam_wallpaper":true}"#).unwrap();
        assert_eq!(old.ui_wallpaper_blur, 8);
        assert!(old.ui_wallpaper_fullscreen);
        let mut a = d;
        a.ui_wallpaper_blur = 99; a.ui_wallpaper_brightness = 2; a.ui_wallpaper_fullscreen = false;
        let c = a.clamped();
        assert_eq!(c.ui_wallpaper_blur, 30);
        assert_eq!(c.ui_wallpaper_brightness, 15);
        assert!(!c.ui_wallpaper_fullscreen);
        let j = serde_json::to_string(&c).unwrap();
        let b: AppSettings = serde_json::from_str(&j).unwrap();
        assert_eq!(b.ui_wallpaper_blur, 30);
    }

    #[test]
    fn pad_auto_and_remember_defaults_additive() {
        let d = AppSettings::default();
        assert!(d.pad_auto_mode && d.pad_remember_choice);
        let old: AppSettings = serde_json::from_str(r#"{"pad_shape":"xbox"}"#).unwrap();
        assert_eq!(old.pad_shape, PadShape::Xbox);
        assert!(old.pad_auto_mode && old.pad_remember_choice);
        let mut c = ConfigV2::default();
        c.app.pad_auto_mode = false;
        c.app.pad_remember_choice = false;
        c.app.pad_shape = PadShape::Xbox;
        let j = serde_json::to_string(&c).unwrap();
        let back: ConfigV2 = serde_json::from_str(&j).unwrap();
        assert!(!back.app.pad_auto_mode && !back.app.pad_remember_choice);
        assert_eq!(back.app.pad_shape, PadShape::Xbox);
    }

    #[test]
    fn legacy_gamepad_emulation_defaults_to_rumblepad2_and_roundtrips() {
        let cfg = ConfigV2::default();
        assert_eq!(cfg.app.legacy_gamepad_emulation, LegacyGamepadEmulation::Rumblepad2);
        assert_eq!(LegacyGamepadEmulation::Rumblepad2.as_str(), "rumblepad2");
        assert_eq!(LegacyGamepadEmulation::Generic.as_str(), "generic");
        // Old configs without the key get the new default (no schema bump).
        let old: ConfigV2 = serde_json::from_str(r#"{"schema_version":11,"app":{"legacy_gamepad":true}}"#).unwrap();
        assert_eq!(old.app.legacy_gamepad_emulation, LegacyGamepadEmulation::Rumblepad2);
        let generic: ConfigV2 = serde_json::from_str(r#"{"schema_version":11,"app":{"legacy_gamepad_emulation":"generic"}}"#).unwrap();
        assert_eq!(generic.app.legacy_gamepad_emulation, LegacyGamepadEmulation::Generic);
        let json = serde_json::to_string(&generic).unwrap();
        assert!(json.contains("\"legacy_gamepad_emulation\":\"generic\""));
        assert!(serde_json::from_str::<ConfigV2>(r#"{"app":{"legacy_gamepad_emulation":"bogus"}}"#).is_err());
    }
}
