//! Animated UI skins ("skins" like classic WinAMP, but declarative and safe).
//!
//! A skin is a strict JSON manifest (`skin.json`, schema v1 or v2) plus inert
//! assets (sanitised SVG / raster images). No executable code, HTML, network
//! URLs or scripts are accepted. Schema v2 adds typed UI tokens, motion packs,
//! shell presets and audio hooks; v1 manifests are migrated in memory to the
//! normalised v2 form (`source_schema: 1`) without rewriting their `skin.json`.
//! The trusted frontend runtime (`src/ui/skins.js`) renders layers, reactions
//! and tokens from the manifest; the Audio Engine renders the skin soundscape.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

use dsm_audio::{AudioBuffer, Limiter};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const SKIN_SCHEMA_VERSION: u32 = 2;
pub const SKIN_SCHEMA_VERSION_V1: u32 = 1;
pub const SKIN_SCHEMA_VERSION_V3: u32 = 3;
pub const SKIN_API_VERSION: u32 = 2;
pub const DEFAULT_SKIN_ID: &str = "default";
pub const BUILTIN_SKIN_ID: &str = "vice-pastel";
pub const BUILTIN_SKIN_IDS: [&str; 3] = ["vice-pastel", "aurora-glass", "liquid-glass"];
/// Scene v3 limits (docs/JUST4SENSE-OS.md §1.4).
pub const MAX_SCENE_NODES: usize = 64;
pub const MAX_SCENE_MATERIALS: usize = 8;
pub const MAX_SCENE_TIMELINES: usize = 16;
pub const MAX_SCENE_TRACKS: usize = 8;
pub const MAX_SCENE_KEYS: usize = 32;
pub const MAX_SCENE_PARTICLES: u32 = 128;
pub const MAX_SCENE_PATH_BYTES: usize = 16 * 1024;
pub const MAX_SCENE_PATH_COMMANDS: usize = 256;
pub const MAX_SCENE_REACTIONS: usize = 32;
pub const SCENE_NODE_KINDS: [&str; 11] = [
    "gradient", "rect", "circle", "ring", "line", "polygon", "path", "image",
    "particles3d", "group", "light",
];
pub const SCENE_MATERIAL_TYPES: [&str; 17] = [
    "solid", "linear_gradient", "radial_gradient", "gradient", "gradient_mesh",
    "glass", "glass_frosted", "glass_clear", "glass_liquid", "glass_tinted",
    "neon", "emissive", "water", "hologram", "grain", "crt", "blur_layer",
];
pub const SCENE_TRACK_PROPERTIES: [&str; 13] = [
    "x", "y", "z", "rot_x_deg", "rot_y_deg", "rot_z_deg", "scale", "opacity",
    "camera_x", "camera_y", "parallax_x", "parallax_y", "glow",
];
pub const SCENE_EASINGS: [&str; 5] = ["linear", "ease_in", "ease_out", "ease_in_out", "overshoot"];
pub const SCENE_REPEATS: [&str; 3] = ["once", "infinite", "pingpong"];
pub const SCENE_REACTION_EFFECTS: [&str; 10] = [
    "scene-pulse", "camera-parallax", "shockwave", "glow-pulse", "path-morph-pulse",
    "orbit-spin", "particle-burst", "hue-shift", "zoom-pulse", "screen-shimmer",
];
pub const SCENE_AUDIO_BANDS: [&str; 4] = ["low", "mid", "high", "energy"];
pub const SCENE_AUDIO_SOURCES: [&str; 3] = ["skin", "electronika", "any"];
pub const MAX_SKIN_ZIP_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_SKIN_UNPACKED_BYTES: usize = 12 * 1024 * 1024;
pub const MAX_SKIN_FILES: usize = 48;
pub const MAX_SKIN_ASSET_BYTES: usize = 3 * 1024 * 1024;
pub const MAX_SKIN_LAYERS: usize = 24;
pub const MAX_SKIN_REACTIONS: usize = 48;
pub const MAX_SKIN_SVG_BYTES: usize = 1024 * 1024;
pub const MAX_RASTER_PIXELS: u64 = 16_000_000;
pub const MAX_SKIN_PARTICLES: u32 = 48;
pub const MAX_SKIN_FILTER_LAYERS: usize = 3;
pub const MAX_SVG_ANIM_NODES: usize = 32;
pub const MAX_SVG_FILTERS: usize = 4;
pub const MAX_GIF_FRAMES: usize = 240;
pub const MAX_INSTALLED_SKINS: usize = 64;

const BUILTIN_MANIFEST: &str = include_str!("../assets/skins/vice-pastel/skin.json");
const BUILTIN_PALMS: &str = include_str!("../assets/skins/vice-pastel/palms.svg");
const BUILTIN_CRUISER: &str = include_str!("../assets/skins/vice-pastel/cruiser.svg");
const BUILTIN_SIGN: &str = include_str!("../assets/skins/vice-pastel/vice-sign.svg");
const BUILTIN_AURORA_MANIFEST: &str = include_str!("../assets/skins/aurora-glass/skin.json");
const BUILTIN_AURORA_ORB: &str = include_str!("../assets/skins/aurora-glass/aurora-orb.svg");
const BUILTIN_LIQUID_MANIFEST: &str = include_str!("../assets/skins/liquid-glass/skin.json");

/// Layer kinds supported by schema v1.
pub const LAYER_KINDS_V1: [&str; 12] = [
    "sky", "sun", "clouds", "ocean", "grid", "palms", "image", "particles", "scanlines",
    "vignette", "aurora", "glow",
];
/// Layer kinds supported by schema v2 (+8).
pub const LAYER_KINDS: [&str; 20] = [
    "sky", "sun", "clouds", "ocean", "grid", "palms", "image", "particles", "scanlines",
    "vignette", "aurora", "glow", "waves", "mesh", "bokeh", "starfield", "beam", "orbit",
    "horizon", "grain",
];
pub const BLEND_MODES: [&str; 4] = ["normal", "screen", "overlay", "soft-light"];
pub const REACTION_TRIGGERS_V1: [&str; 21] = [
    "button-cross",
    "button-circle",
    "button-triangle",
    "button-square",
    "button-l1",
    "button-r1",
    "button-l2",
    "button-r2",
    "button-any",
    "stick-left",
    "stick-right",
    "screen-change",
    "hover",
    "click",
    "battery-low",
    "charging",
    "startup",
    "power-on",
    "power-off",
    "ambient",
    "idle",
];
/// Schema v2 triggers (+24): dpad, extra buttons, charging/battery/connection,
/// boot/splash/suspend/resume, home tiles and song-change.
pub const REACTION_TRIGGERS: [&str; 45] = [
    "button-cross",
    "button-circle",
    "button-triangle",
    "button-square",
    "button-l1",
    "button-r1",
    "button-l2",
    "button-r2",
    "button-any",
    "stick-left",
    "stick-right",
    "screen-change",
    "hover",
    "click",
    "battery-low",
    "charging",
    "startup",
    "power-on",
    "power-off",
    "ambient",
    "idle",
    "dpad-up",
    "dpad-down",
    "dpad-left",
    "dpad-right",
    "button-l3",
    "button-r3",
    "button-create",
    "button-options",
    "button-ps",
    "button-touchpad",
    "charging-start",
    "charging-stop",
    "battery-full",
    "connected",
    "disconnected",
    "boot-enter",
    "boot-exit",
    "splash-end",
    "suspend",
    "resume",
    "tile-focus",
    "tile-open",
    "tile-close",
    "song-change",
];
pub const REACTION_EFFECTS_V1: [&str; 9] = [
    "ripple",
    "glow-pulse",
    "parallax-tilt",
    "color-flash",
    "particle-burst",
    "palm-sway",
    "screen-shimmer",
    "scan-sweep",
    "neon-flicker",
];
/// Schema v2 effects (+10).
pub const REACTION_EFFECTS: [&str; 19] = [
    "ripple",
    "glow-pulse",
    "parallax-tilt",
    "color-flash",
    "particle-burst",
    "palm-sway",
    "screen-shimmer",
    "scan-sweep",
    "neon-flicker",
    "wave-pulse",
    "orbit-spin",
    "star-twinkle",
    "shockwave",
    "tile-bounce",
    "shine-sweep",
    "hue-shift",
    "zoom-pulse",
    "focus-beacon",
    "particle-magnet",
];
pub const REACTION_TARGETS_V2: [&str; 5] = [
    "@shell",
    "@tiles",
    "@active-tile",
    "@home-hero",
    "@topbar",
];
pub const MOTION_PACKS: [&str; 6] = ["calm", "snappy", "fluid", "cinematic", "retro", "none"];
pub const MOTION_EASINGS: [&str; 5] = ["standard", "linear", "spring", "decelerate", "accelerate"];
pub const MOTION_SCREEN_IN: [&str; 4] = ["fade", "slide", "zoom-soft", "blur"];
pub const MOTION_TILE_FOCUS: [&str; 4] = ["lift", "lift-glow", "scale", "glow"];
pub const MOTION_PRESS: [&str; 4] = ["none", "ripple", "scale", "dim"];
pub const SHELL_LAYOUTS: [&str; 2] = ["classic", "tiles"];
pub const SHELL_HEROES: [&str; 4] = ["gamepad", "now-playing", "clock", "none"];
pub const SHELL_PRESETS: [&str; 8] = [
    "minimal", "wave-bloom", "ring-pulse", "aurora-veil", "sunset-bloom", "prism", "dim",
    "brighten",
];
pub const AUDIO_STYLES: [&str; 8] = [
    "vice-sunset", "vice-splash", "vice-power-on", "vice-power-off",
    "aurora-flow", "aurora-splash", "aurora-power-on", "aurora-power-off",
];
pub const AUDIO_SONG_STYLES: [&str; 4] = ["song-racer", "song-toon", "song-kitchen", "song-ocean"];
pub const AUDIO_UI_PACKS: [&str; 5] = ["classic", "glass", "arcade", "organic", "mechanical"];
pub const AUDIO_SPATIAL_MODES: [&str; 3] = ["pan", "pan_filter", "pan_reverb"];
pub const AUDIO_HOOK_NAMES: [&str; 11] = [
    "hover", "focus", "click", "toggle", "confirm", "back", "error", "tile-open", "tile-close",
    "dialog-open", "dialog-close",
];
pub const AUDIO_HOOK_CUES: [&str; 14] = [
    "hover", "click", "transition", "error", "confirm", "back", "toggle", "suspend-down",
    "resume-up", "tile-open", "tile-close", "dialog-open", "dialog-close", "focus",
];
pub const LAYER_PARTICLE_VARIANTS: [&str; 6] = ["dust", "stars", "snow", "rain", "embers", "petals"];
pub const LAYER_ANCHORS: [&str; 5] = ["top", "bottom", "left", "right", "center"];
pub const LAYER_FITS: [&str; 3] = ["cover", "contain", "fill"];
pub const LAYER_MOTIONS: [&str; 6] = ["none", "float", "sway", "drive", "breathe", "rotate"];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SkinPalette {
    pub bg: String,
    pub bg2: String,
    pub surface: String,
    pub accent: String,
    pub accent2: String,
    pub text: String,
    pub muted: String,
    pub glow: String,
}

// ---------------------------------------------------------------------------
// Canonical v2 blocks
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct SkinRadiusTokens {
    pub card: u8,
    pub control: u8,
    pub tile: u8,
}

impl Default for SkinRadiusTokens {
    fn default() -> Self {
        Self { card: 22, control: 14, tile: 20 }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct SkinGlassTokens {
    pub blur: u8,
    pub alpha: f32,
    pub saturate: f32,
}

impl Default for SkinGlassTokens {
    fn default() -> Self {
        // Neutral default matches the original v1 `.card` glass (blur 14px).
        Self { blur: 14, alpha: 0.72, saturate: 1.12 }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct SkinFocusTokens {
    pub style: String,
    pub width: u8,
    pub offset: u8,
}

impl Default for SkinFocusTokens {
    fn default() -> Self {
        Self { style: "ring".into(), width: 2, offset: 2 }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct SkinCursorTokens {
    pub fx: String,
    pub radius: u16,
    pub opacity: f32,
}

impl Default for SkinCursorTokens {
    fn default() -> Self {
        Self { fx: "none".into(), radius: 0, opacity: 0.0 }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct SkinTokens {
    pub radius: SkinRadiusTokens,
    pub density: String,
    pub glass: SkinGlassTokens,
    pub shadow: String,
    pub accent_ink: String,
    pub focus: SkinFocusTokens,
    pub cursor: SkinCursorTokens,
}

impl Default for SkinTokens {
    fn default() -> Self {
        Self {
            radius: SkinRadiusTokens::default(),
            density: "comfortable".into(),
            glass: SkinGlassTokens::default(),
            shadow: "flat".into(),
            accent_ink: "#0B0E14".into(),
            focus: SkinFocusTokens::default(),
            cursor: SkinCursorTokens::default(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct SkinMotion {
    pub pack: String,
    pub speed: f32,
    pub easing: String,
    pub screen_in: String,
    pub tile_focus: String,
    pub press: String,
}

impl Default for SkinMotion {
    fn default() -> Self {
        Self {
            pack: "calm".into(),
            speed: 1.0,
            easing: "standard".into(),
            screen_in: "fade".into(),
            tile_focus: "lift".into(),
            press: "none".into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct SkinShellHome {
    pub layout: String,
    pub hero: String,
}

impl Default for SkinShellHome {
    fn default() -> Self {
        Self { layout: "classic".into(), hero: "gamepad".into() }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct SkinShellPhase {
    pub preset: String,
    pub duration_ms: u16,
    pub sound: Option<String>,
    pub logo_asset: Option<String>,
}

impl Default for SkinShellPhase {
    fn default() -> Self {
        Self { preset: "minimal".into(), duration_ms: 800, sound: None, logo_asset: None }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct SkinShell {
    pub home: SkinShellHome,
    pub boot: SkinShellPhase,
    pub splash: SkinShellPhase,
    pub suspend: SkinShellPhase,
    pub resume: SkinShellPhase,
}

impl Default for SkinShell {
    fn default() -> Self {
        Self {
            home: SkinShellHome::default(),
            boot: SkinShellPhase { preset: "minimal".into(), duration_ms: 800, sound: None, logo_asset: None },
            splash: SkinShellPhase { preset: "minimal".into(), duration_ms: 800, sound: None, logo_asset: None },
            suspend: SkinShellPhase { preset: "dim".into(), duration_ms: 400, sound: None, logo_asset: None },
            resume: SkinShellPhase { preset: "brighten".into(), duration_ms: 400, sound: None, logo_asset: None },
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct SkinLayerParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bands: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amplitude: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub motion: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub softness: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub angle: Option<f32>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SkinLayer {
    pub id: String,
    pub kind: String,
    #[serde(default = "default_layer_depth")]
    pub depth: f32,
    #[serde(default = "default_layer_opacity")]
    pub opacity: f32,
    #[serde(default = "default_layer_speed")]
    pub speed: f32,
    #[serde(default)]
    pub color_a: Option<String>,
    #[serde(default)]
    pub color_b: Option<String>,
    #[serde(default)]
    pub color_c: Option<String>,
    #[serde(default)]
    pub asset: Option<String>,
    #[serde(default)]
    pub blend: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<SkinLayerParams>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SkinReaction {
    pub trigger: String,
    pub effect: String,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default = "default_strength")]
    pub strength: f32,
    #[serde(default = "default_reaction_duration")]
    pub duration_ms: u16,
    #[serde(default)]
    pub cooldown_ms: u16,
}

fn default_strength() -> f32 {
    1.0
}
fn default_reaction_duration() -> u16 {
    500
}
fn default_true() -> bool {
    true
}
fn default_layer_depth() -> f32 {
    0.5
}
fn default_layer_opacity() -> f32 {
    1.0
}
fn default_layer_speed() -> f32 {
    0.5
}
fn default_source_schema() -> u32 {
    SKIN_SCHEMA_VERSION_V1
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SkinAudio {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub ambient: Option<String>,
    #[serde(default = "default_true")]
    pub ui: bool,
    #[serde(default = "default_true")]
    pub spatial: bool,
    #[serde(default)]
    pub splash: Option<String>,
    #[serde(default)]
    pub power_on: Option<String>,
    #[serde(default)]
    pub power_off: Option<String>,
    #[serde(default)]
    pub bpm: Option<u16>,
    /// v2 UI sound pack: classic/glass/arcade/organic/mechanical.
    #[serde(default)]
    pub ui_pack: Option<String>,
    /// v2 spatial mode: pan/pan_filter/pan_reverb.
    #[serde(default)]
    pub spatial_mode: Option<String>,
    /// v2 UI hook -> cue allowlist map.
    #[serde(default)]
    pub hooks: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SkinRenderer {
    Css,
    Vector3d,
}

impl Default for SkinRenderer {
    fn default() -> Self {
        SkinRenderer::Css
    }
}

/// Declarative vector scene (schema v3). Pure data: no GLSL/URL/scripts.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct SceneSpec {
    pub camera: SceneCamera,
    pub materials: BTreeMap<String, SceneMaterial>,
    pub nodes: Vec<SceneNode>,
    pub timelines: BTreeMap<String, SceneTimeline>,
    pub reactions: Vec<SceneReaction>,
    pub audio_reactive: Option<SceneAudioReactive>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct SceneDof {
    pub focus_z: f32,
    pub aperture: f32,
}

impl Default for SceneDof {
    fn default() -> Self {
        Self { focus_z: 2.0, aperture: 0.0 }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct SceneCamera {
    pub fov_deg: f32,
    pub position: [f32; 3],
    pub target: [f32; 3],
    pub parallax_x: f32,
    pub parallax_y: f32,
    pub drift_deg_s: f32,
    pub dof: Option<SceneDof>,
    pub fog: f32,
}

impl Default for SceneCamera {
    fn default() -> Self {
        Self {
            fov_deg: 45.0,
            position: [0.0, 0.0, 6.0],
            target: [0.0, 0.0, 0.0],
            parallax_x: 0.3,
            parallax_y: 0.2,
            drift_deg_s: 0.5,
            dof: None,
            fog: 0.0,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SceneMaterial {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub blur: Option<f32>,
    #[serde(default)]
    pub tint: Option<String>,
    #[serde(default)]
    pub alpha: Option<f32>,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub color_a: Option<String>,
    #[serde(default)]
    pub color_b: Option<String>,
    #[serde(default)]
    pub colors: Vec<String>,
    #[serde(default)]
    pub intensity: Option<f32>,
    #[serde(default)]
    pub bloom: Option<f32>,
    #[serde(default)]
    pub wave_hz: Option<f32>,
    #[serde(default)]
    pub refraction: Option<f32>,
    #[serde(default)]
    pub edge_light: Option<f32>,
    #[serde(default)]
    pub saturate: Option<f32>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct SceneTransform {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub rot_x_deg: f32,
    pub rot_y_deg: f32,
    pub rot_z_deg: f32,
    pub scale: f32,
}

impl Default for SceneTransform {
    fn default() -> Self {
        Self { x: 0.0, y: 0.0, z: 0.0, rot_x_deg: 0.0, rot_y_deg: 0.0, rot_z_deg: 0.0, scale: 1.0 }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct SceneNode {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub rect: Option<[f32; 4]>,
    pub radius: Option<f32>,
    pub inner_radius: Option<f32>,
    pub points: Vec<[f32; 2]>,
    pub d: Option<String>,
    pub asset: Option<String>,
    pub z: Option<f32>,
    pub transform: Option<SceneTransform>,
    pub material: Option<String>,
    pub fill: Option<String>,
    pub stroke: Option<String>,
    pub stroke_width: Option<f32>,
    pub colors: Vec<String>,
    pub angle_deg: Option<f32>,
    pub opacity: Option<f32>,
    pub depth: Option<f32>,
    pub timeline: Option<String>,
    pub children: Vec<String>,
    pub count: Option<u32>,
    #[serde(rename = "box")]
    pub box_size: Option<[f32; 3]>,
    pub size: Option<[f32; 2]>,
    pub additive: Option<bool>,
    pub drift: Option<[f32; 3]>,
    pub color: Option<String>,
    pub intensity: Option<f32>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct SceneTrack {
    pub property: String,
    pub keys: Vec<[f32; 2]>,
    #[serde(default = "default_scene_timeline_ms")]
    pub duration_ms: u32,
    #[serde(default = "default_scene_repeat")]
    pub repeat: String,
    #[serde(default = "default_scene_easing")]
    pub easing: String,
}

impl Default for SceneTrack {
    fn default() -> Self {
        Self {
            property: String::new(),
            keys: Vec::new(),
            duration_ms: default_scene_timeline_ms(),
            repeat: default_scene_repeat(),
            easing: default_scene_easing(),
        }
    }
}

fn default_scene_timeline_ms() -> u32 {
    1000
}
fn default_scene_repeat() -> String {
    "infinite".into()
}
fn default_scene_easing() -> String {
    "linear".into()
}
fn default_scene_strength() -> f32 {
    1.0
}
fn default_scene_source() -> String {
    "skin".into()
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct SceneTimeline {
    pub tracks: Vec<SceneTrack>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct SceneReaction {
    pub trigger: String,
    pub effect: String,
    pub target: String,
    #[serde(default = "default_scene_strength")]
    pub strength: f32,
}

impl Default for SceneReaction {
    fn default() -> Self {
        Self { trigger: String::new(), effect: String::new(), target: String::new(), strength: 1.0 }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct SceneAudioReactive {
    pub enabled: bool,
    #[serde(default = "default_scene_source")]
    pub source: String,
    pub bands: Vec<String>,
    pub targets: BTreeMap<String, String>,
}

/// Normalised manifest (v1/v2 canonical v2, v3 keeps schema_version 3).
/// `source_schema` records whether the original `skin.json` was v1, v2 or v3,
/// without rewriting the file on disk.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SkinManifest {
    pub schema_version: u32,
    pub source_schema: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    pub author: String,
    #[serde(default)]
    pub description_ru: String,
    #[serde(default)]
    pub description_en: String,
    pub license: String,
    #[serde(default)]
    pub min_app_version: Option<String>,
    pub palette: SkinPalette,
    #[serde(default)]
    pub tokens: SkinTokens,
    #[serde(default)]
    pub motion: SkinMotion,
    #[serde(default)]
    pub shell: SkinShell,
    pub layers: Vec<SkinLayer>,
    pub reactions: Vec<SkinReaction>,
    #[serde(default)]
    pub audio: Option<SkinAudio>,
    #[serde(default)]
    pub renderer: SkinRenderer,
    #[serde(default)]
    pub scene: Option<SceneSpec>,
}

#[derive(Clone, Debug)]
pub struct SkinSummary {
    pub manifest: SkinManifest,
    pub builtin: bool,
}

// ---------------------------------------------------------------------------
// Strict v1/v2 input structs and migration
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SkinLayerV1 {
    id: String,
    kind: String,
    depth: f32,
    opacity: f32,
    speed: f32,
    #[serde(default)]
    color_a: Option<String>,
    #[serde(default)]
    color_b: Option<String>,
    #[serde(default)]
    color_c: Option<String>,
    #[serde(default)]
    asset: Option<String>,
    #[serde(default)]
    blend: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SkinReactionV1 {
    trigger: String,
    effect: String,
    #[serde(default)]
    target: Option<String>,
    #[serde(default = "default_strength")]
    strength: f32,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SkinAudioV1 {
    #[serde(default = "default_true")]
    enabled: bool,
    #[serde(default)]
    ambient: Option<String>,
    #[serde(default = "default_true")]
    ui: bool,
    #[serde(default = "default_true")]
    spatial: bool,
    #[serde(default)]
    splash: Option<String>,
    #[serde(default)]
    power_on: Option<String>,
    #[serde(default)]
    power_off: Option<String>,
    #[serde(default)]
    bpm: Option<u16>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SkinManifestV1 {
    schema_version: u32,
    id: String,
    name: String,
    version: String,
    author: String,
    #[serde(default)]
    description_ru: String,
    #[serde(default)]
    description_en: String,
    license: String,
    #[serde(default)]
    min_app_version: Option<String>,
    palette: SkinPalette,
    layers: Vec<SkinLayerV1>,
    reactions: Vec<SkinReactionV1>,
    #[serde(default)]
    audio: Option<SkinAudioV1>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SkinManifestV2Input {
    schema_version: u32,
    id: String,
    name: String,
    version: String,
    author: String,
    #[serde(default)]
    description_ru: String,
    #[serde(default)]
    description_en: String,
    license: String,
    #[serde(default)]
    min_app_version: Option<String>,
    palette: SkinPalette,
    #[serde(default)]
    tokens: SkinTokens,
    #[serde(default)]
    motion: SkinMotion,
    #[serde(default)]
    shell: SkinShell,
    layers: Vec<SkinLayer>,
    reactions: Vec<SkinReaction>,
    #[serde(default)]
    audio: Option<SkinAudio>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SkinManifestV3Input {
    schema_version: u32,
    id: String,
    name: String,
    version: String,
    author: String,
    #[serde(default)]
    description_ru: String,
    #[serde(default)]
    description_en: String,
    license: String,
    #[serde(default)]
    min_app_version: Option<String>,
    palette: SkinPalette,
    #[serde(default)]
    tokens: SkinTokens,
    #[serde(default)]
    motion: SkinMotion,
    #[serde(default)]
    shell: SkinShell,
    #[serde(default)]
    layers: Vec<SkinLayer>,
    #[serde(default)]
    reactions: Vec<SkinReaction>,
    #[serde(default)]
    audio: Option<SkinAudio>,
    #[serde(default)]
    renderer: SkinRenderer,
    #[serde(default)]
    scene: Option<SceneSpec>,
}

fn valid_slug(id: &str) -> bool {
    let b = id.as_bytes();
    !b.is_empty()
        && b.len() <= 32
        && b.len() >= 2
        && b[0].is_ascii_lowercase()
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}

fn valid_version(v: &str) -> bool {
    !v.is_empty()
        && v.len() <= 24
        && v.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_')
}

fn valid_hex_color(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 7 && b[0] == b'#' && b[1..].iter().all(|c| c.is_ascii_hexdigit())
}

fn blocked_windows_stem(stem: &str) -> bool {
    let lower = stem.to_ascii_lowercase();
    matches!(lower.as_str(), "con" | "prn" | "aux" | "nul")
        || ((lower.starts_with("com") || lower.starts_with("lpt"))
            && lower.len() == 4
            && lower.as_bytes()[3].is_ascii_digit()
            && lower.as_bytes()[3] != b'0')
}

fn valid_asset_name(name: &str) -> bool {
    let b = name.as_bytes();
    !b.is_empty()
        && b.len() <= 80
        && b[0].is_ascii_lowercase()
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'.' || *c == b'-' || *c == b'_')
        && !name.contains("..")
        && match name.rsplit_once('.') {
            Some((stem, ext)) => {
                !stem.is_empty()
                    && !blocked_windows_stem(stem)
                    && matches!(ext, "svg" | "png" | "gif" | "webp")
            }
            None => false,
        }
}

fn has_bidi_or_format(c: char) -> bool {
    matches!(c,
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}')
}

fn valid_text(s: &str, max: usize) -> bool {
    !s.is_empty()
        && s.chars().count() <= max
        && !s.chars().any(|c| c.is_control() || has_bidi_or_format(c))
}

fn valid_optional_text(s: &str, max: usize) -> bool {
    s.chars().count() <= max
        && !s.chars().any(|c| c.is_control() || has_bidi_or_format(c))
}

fn hex_rgb(hex: &str) -> Option<(f64, f64, f64)> {
    if !valid_hex_color(hex) {
        return None;
    }
    let r = u8::from_str_radix(&hex[1..3], 16).ok()? as f64 / 255.0;
    let g = u8::from_str_radix(&hex[3..5], 16).ok()? as f64 / 255.0;
    let b = u8::from_str_radix(&hex[5..7], 16).ok()? as f64 / 255.0;
    Some((r, g, b))
}

fn relative_luminance(hex: &str) -> Option<f64> {
    let (r, g, b) = hex_rgb(hex)?;
    let lin = |c: f64| if c <= 0.03928 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
    Some(0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b))
}

fn contrast_ratio(a: &str, b: &str) -> Option<f64> {
    let la = relative_luminance(a)?;
    let lb = relative_luminance(b)?;
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    Some((hi + 0.05) / (lo + 0.05))
}

fn choose_accent_ink(accent: &str) -> String {
    let dark = "#0B0E14";
    let light = "#FFFFFF";
    let cd = contrast_ratio(accent, dark).unwrap_or(0.0);
    let cl = contrast_ratio(accent, light).unwrap_or(0.0);
    if cl > cd { light.into() } else { dark.into() }
}

fn version_parts(v: &str) -> (u32, u32, u32) {
    let core = v.split(['-', '+']).next().unwrap_or(v);
    let mut it = core.split('.').map(|p| {
        p.chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse::<u32>().unwrap_or(0)
    });
    (it.next().unwrap_or(0), it.next().unwrap_or(0), it.next().unwrap_or(0))
}

fn app_version() -> (u32, u32, u32) {
    version_parts(env!("CARGO_PKG_VERSION"))
}

fn in_list(list: &[&str], value: &str) -> bool {
    list.iter().any(|x| *x == value)
}

impl SkinManifest {
    /// Migrates a strict v1 manifest to the normalised v2 form in memory.
    fn from_v1(v1: SkinManifestV1) -> Self {
        let accent_ink = choose_accent_ink(&v1.palette.accent);
        let audio = v1.audio.map(|a| SkinAudio {
            enabled: a.enabled,
            ambient: a.ambient,
            ui: a.ui,
            spatial: a.spatial,
            splash: a.splash,
            power_on: a.power_on,
            power_off: a.power_off,
            bpm: a.bpm,
            ui_pack: None,
            spatial_mode: None,
            hooks: BTreeMap::new(),
        });
        Self {
            schema_version: SKIN_SCHEMA_VERSION,
            source_schema: SKIN_SCHEMA_VERSION_V1,
            id: v1.id,
            name: v1.name,
            version: v1.version,
            author: v1.author,
            description_ru: v1.description_ru,
            description_en: v1.description_en,
            license: v1.license,
            min_app_version: v1.min_app_version,
            palette: v1.palette,
            tokens: SkinTokens { accent_ink, ..SkinTokens::default() },
            motion: SkinMotion::default(),
            shell: SkinShell::default(),
            layers: v1
                .layers
                .into_iter()
                .map(|l| SkinLayer {
                    id: l.id,
                    kind: l.kind,
                    depth: l.depth,
                    opacity: l.opacity,
                    speed: l.speed,
                    color_a: l.color_a,
                    color_b: l.color_b,
                    color_c: l.color_c,
                    asset: l.asset,
                    blend: l.blend,
                    params: None,
                })
                .collect(),
            reactions: v1
                .reactions
                .into_iter()
                .map(|r| SkinReaction {
                    trigger: r.trigger,
                    effect: r.effect,
                    target: r.target,
                    strength: r.strength,
                    duration_ms: default_reaction_duration(),
                    cooldown_ms: 0,
                })
                .collect(),
            audio,
            renderer: SkinRenderer::Css,
            scene: None,
        }
    }

    /// Parses a v1, v2 or v3 manifest strictly, migrates v1 and validates the
    /// normalised form. Unknown fields are rejected (fail-closed).
    pub fn from_json_bytes(bytes: &[u8]) -> Result<Self, String> {
        let text = std::str::from_utf8(bytes).map_err(|_| "skin.json не в UTF-8".to_string())?;
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let value: Value = serde_json::from_str(text).map_err(|e| format!("Некорректный skin.json: {e}"))?;
        let schema = value
            .get("schema_version")
            .and_then(|v| v.as_u64())
            .ok_or_else(|| "skin.json: отсутствует schema_version".to_string())? as u32;
        let manifest = match schema {
            SKIN_SCHEMA_VERSION_V1 => {
                let v1: SkinManifestV1 = serde_json::from_value(value)
                    .map_err(|e| format!("Схема v1 skin.json: {e}"))?;
                Self::from_v1(v1)
            }
            SKIN_SCHEMA_VERSION => {
                let v2: SkinManifestV2Input = serde_json::from_value(value)
                    .map_err(|e| format!("Схема v2 skin.json: {e}"))?;
                Self {
                    schema_version: SKIN_SCHEMA_VERSION,
                    source_schema: SKIN_SCHEMA_VERSION,
                    id: v2.id,
                    name: v2.name,
                    version: v2.version,
                    author: v2.author,
                    description_ru: v2.description_ru,
                    description_en: v2.description_en,
                    license: v2.license,
                    min_app_version: v2.min_app_version,
                    palette: v2.palette,
                    tokens: v2.tokens,
                    motion: v2.motion,
                    shell: v2.shell,
                    layers: v2.layers,
                    reactions: v2.reactions,
                    audio: v2.audio,
                    renderer: SkinRenderer::Css,
                    scene: None,
                }
            }
            SKIN_SCHEMA_VERSION_V3 => {
                let v3: SkinManifestV3Input = serde_json::from_value(value)
                    .map_err(|e| format!("Схема v3 skin.json: {e}"))?;
                Self {
                    schema_version: SKIN_SCHEMA_VERSION_V3,
                    source_schema: SKIN_SCHEMA_VERSION_V3,
                    id: v3.id,
                    name: v3.name,
                    version: v3.version,
                    author: v3.author,
                    description_ru: v3.description_ru,
                    description_en: v3.description_en,
                    license: v3.license,
                    min_app_version: v3.min_app_version,
                    palette: v3.palette,
                    tokens: v3.tokens,
                    motion: v3.motion,
                    shell: v3.shell,
                    layers: v3.layers,
                    reactions: v3.reactions,
                    audio: v3.audio,
                    renderer: v3.renderer,
                    scene: v3.scene,
                }
            }
            other => {
                return Err(format!(
                    "Неподдерживаемая версия схемы шкурки: {other} (поддерживаются 1, 2 и 3)"
                ))
            }
        };
        manifest.validate()?;
        Ok(manifest)
    }

    pub fn from_json_str(text: &str) -> Result<Self, String> {
        Self::from_json_bytes(text.as_bytes())
    }

    fn validate_tokens(&self) -> Result<(), String> {
        let r = &self.tokens.radius;
        for (name, v) in [("card", r.card), ("control", r.control), ("tile", r.tile)] {
            if v > 32 {
                return Err(format!("tokens.radius.{name} вне 0..=32"));
            }
        }
        if !in_list(&["comfortable", "compact"], &self.tokens.density) {
            return Err(format!("tokens.density {:?} не из comfortable|compact", self.tokens.density));
        }
        let g = &self.tokens.glass;
        if g.blur > 18 {
            return Err("tokens.glass.blur вне 0..=18".into());
        }
        if !g.alpha.is_finite() || !(0.5..=1.0).contains(&g.alpha) {
            return Err("tokens.glass.alpha вне 0.5..=1.0".into());
        }
        if !g.saturate.is_finite() || !(0.8..=1.4).contains(&g.saturate) {
            return Err("tokens.glass.saturate вне 0.8..=1.4".into());
        }
        if !in_list(&["flat", "soft", "raised", "glow"], &self.tokens.shadow) {
            return Err(format!("tokens.shadow {:?} не из flat|soft|raised|glow", self.tokens.shadow));
        }
        if !valid_hex_color(&self.tokens.accent_ink) {
            return Err("tokens.accent_ink должен быть #RRGGBB".into());
        }
        let f = &self.tokens.focus;
        if !in_list(&["ring", "ring-glow", "bar"], &f.style) {
            return Err(format!("tokens.focus.style {:?} не из ring|ring-glow|bar", f.style));
        }
        if !(2..=4).contains(&f.width) {
            return Err("tokens.focus.width вне 2..=4".into());
        }
        if f.offset > 6 {
            return Err("tokens.focus.offset вне 0..=6".into());
        }
        let c = &self.tokens.cursor;
        if !in_list(&["none", "spotlight", "ring", "trail"], &c.fx) {
            return Err(format!("tokens.cursor.fx {:?} не из none|spotlight|ring|trail", c.fx));
        }
        if !c.opacity.is_finite() || !(0.0..=0.35).contains(&c.opacity) {
            return Err("tokens.cursor.opacity вне 0..=0.35".into());
        }
        if c.radius > 240 || (c.fx != "none" && c.radius < 40) {
            return Err("tokens.cursor.radius вне допустимого диапазона (40..=240 для fx)".into());
        }
        // WCAG contrast guards are enforced for new v2/v3 manifests. Migrated
        // v1 skins keep their historical palette (only accent_ink is auto-chosen).
        if self.source_schema >= SKIN_SCHEMA_VERSION {
            if let Some(ratio) = contrast_ratio(&self.palette.text, &self.palette.bg) {
                if ratio < 4.5 {
                    return Err(format!("Контраст palette.text/bg {:.2} < 4.5", ratio));
                }
            }
            if let Some(ratio) = contrast_ratio(&self.palette.muted, &self.palette.bg) {
                if ratio < 4.5 {
                    return Err(format!("Контраст palette.muted/bg {:.2} < 4.5", ratio));
                }
            }
            if let Some(ratio) = contrast_ratio(&self.tokens.accent_ink, &self.palette.accent) {
                if ratio < 4.5 {
                    return Err(format!("Контраст tokens.accent_ink/accent {:.2} < 4.5", ratio));
                }
            }
        }
        Ok(())
    }

    fn validate_motion(&self) -> Result<(), String> {
        let m = &self.motion;
        if !in_list(&MOTION_PACKS, &m.pack) {
            return Err(format!("motion.pack {:?} не из allowlist", m.pack));
        }
        if !m.speed.is_finite() || !(0.5..=2.0).contains(&m.speed) {
            return Err("motion.speed вне 0.5..=2.0".into());
        }
        if !in_list(&MOTION_EASINGS, &m.easing) {
            return Err(format!("motion.easing {:?} не из allowlist", m.easing));
        }
        if !in_list(&MOTION_SCREEN_IN, &m.screen_in) {
            return Err(format!("motion.screen_in {:?} не из allowlist", m.screen_in));
        }
        if !in_list(&MOTION_TILE_FOCUS, &m.tile_focus) {
            return Err(format!("motion.tile_focus {:?} не из allowlist", m.tile_focus));
        }
        if !in_list(&MOTION_PRESS, &m.press) {
            return Err(format!("motion.press {:?} не из allowlist", m.press));
        }
        Ok(())
    }

    fn validate_shell(&self, assets: &mut BTreeMap<String, ()>) -> Result<(), String> {
        if !in_list(&SHELL_LAYOUTS, &self.shell.home.layout) {
            return Err(format!("shell.home.layout {:?} не из classic|tiles", self.shell.home.layout));
        }
        if !in_list(&SHELL_HEROES, &self.shell.home.hero) {
            return Err(format!("shell.home.hero {:?} не из allowlist", self.shell.home.hero));
        }
        let phases = [
            ("boot", &self.shell.boot),
            ("splash", &self.shell.splash),
            ("suspend", &self.shell.suspend),
            ("resume", &self.shell.resume),
        ];
        for (name, phase) in phases {
            if !in_list(&SHELL_PRESETS, &phase.preset) {
                return Err(format!("shell.{name}.preset {:?} не из allowlist", phase.preset));
            }
            if !(400..=4000).contains(&phase.duration_ms) {
                return Err(format!("shell.{name}.duration_ms вне 400..=4000"));
            }
            if let Some(sound) = &phase.sound {
                let allowed = in_list(&AUDIO_HOOK_CUES, sound)
                    || in_list(&["splash", "power-on", "power-off", "ambient"], sound);
                if !allowed {
                    return Err(format!("shell.{name}.sound {:?} не из allowlist", sound));
                }
            }
            if let Some(logo) = &phase.logo_asset {
                if !valid_asset_name(logo) {
                    return Err(format!("shell.{name}.logo_asset: недопустимый ассет {logo:?}"));
                }
                assets.insert(logo.clone(), ());
            }
        }
        Ok(())
    }

    fn validate_audio(&self) -> Result<(), String> {
        let Some(audio) = &self.audio else {
            return Ok(());
        };
        let v2 = self.source_schema >= SKIN_SCHEMA_VERSION;
        for (name, style) in [
            ("ambient", &audio.ambient),
            ("splash", &audio.splash),
            ("power_on", &audio.power_on),
            ("power_off", &audio.power_off),
        ] {
            if let Some(style) = style {
                let allowed = in_list(&AUDIO_STYLES, style)
                    || (v2 && name == "ambient" && in_list(&AUDIO_SONG_STYLES, style));
                if !allowed {
                    return Err(format!("audio.{name}: неизвестный стиль {style:?}"));
                }
            }
        }
        if let Some(bpm) = audio.bpm {
            if !(40..=220).contains(&bpm) {
                return Err("audio.bpm вне 40..=220".into());
            }
        }
        if let Some(pack) = &audio.ui_pack {
            if !v2 || !in_list(&AUDIO_UI_PACKS, pack) {
                return Err(format!("audio.ui_pack {pack:?} не из allowlist"));
            }
        }
        if let Some(mode) = &audio.spatial_mode {
            if !v2 || !in_list(&AUDIO_SPATIAL_MODES, mode) {
                return Err(format!("audio.spatial_mode {mode:?} не из allowlist"));
            }
        }
        if !audio.hooks.is_empty() && !v2 {
            return Err("audio.hooks допустимы только в schema_version 2".into());
        }
        if audio.hooks.len() > AUDIO_HOOK_NAMES.len() {
            return Err("audio.hooks: слишком много хуков".into());
        }
        for (hook, cue) in &audio.hooks {
            if !in_list(&AUDIO_HOOK_NAMES, hook) {
                return Err(format!("audio.hooks: неизвестный хук {hook:?}"));
            }
            if !in_list(&AUDIO_HOOK_CUES, cue) {
                return Err(format!("audio.hooks.{hook}: cue {cue:?} не из allowlist"));
            }
        }
        Ok(())
    }

    fn validate_scene(
        &self,
        scene: &SceneSpec,
        assets: &mut BTreeMap<String, ()>,
        node_ids: &mut Vec<String>,
    ) -> Result<(), String> {
        let cam = &scene.camera;
        if !cam.fov_deg.is_finite() || !(20.0..=100.0).contains(&cam.fov_deg) {
            return Err("scene.camera.fov_deg вне 20..=100".into());
        }
        for v in cam.position.iter().chain(cam.target.iter()) {
            if !v.is_finite() || v.abs() > 50.0 {
                return Err("scene.camera.position/target вне -50..=50".into());
            }
        }
        if !cam.parallax_x.is_finite() || !(0.0..=1.5).contains(&cam.parallax_x)
            || !cam.parallax_y.is_finite() || !(0.0..=1.5).contains(&cam.parallax_y)
        {
            return Err("scene.camera.parallax_* вне 0..=1.5".into());
        }
        if !cam.drift_deg_s.is_finite() || !(0.0..=20.0).contains(&cam.drift_deg_s) {
            return Err("scene.camera.drift_deg_s вне 0..=20".into());
        }
        if !cam.fog.is_finite() || !(0.0..=1.0).contains(&cam.fog) {
            return Err("scene.camera.fog вне 0..=1".into());
        }
        if let Some(dof) = &cam.dof {
            if !dof.focus_z.is_finite() || dof.focus_z.abs() > 50.0
                || !dof.aperture.is_finite() || !(0.0..=1.0).contains(&dof.aperture)
            {
                return Err("scene.camera.dof вне допустимых границ".into());
            }
        }
        if scene.materials.len() > MAX_SCENE_MATERIALS {
            return Err(format!("Материалов сцены больше {MAX_SCENE_MATERIALS}"));
        }
        for (name, mat) in &scene.materials {
            if !valid_slug(name) {
                return Err(format!("material {name:?}: некорректный id"));
            }
            if !in_list(&SCENE_MATERIAL_TYPES, &mat.kind) {
                return Err(format!("material {name}: тип {:?} не из allowlist", mat.kind));
            }
            for c in [&mat.tint, &mat.color, &mat.color_a, &mat.color_b].into_iter().flatten() {
                if !valid_hex_color(c) {
                    return Err(format!("material {name}: цвет должен быть #RRGGBB"));
                }
            }
            if !mat.colors.is_empty() && !(2..=4).contains(&mat.colors.len()) {
                return Err(format!("material {name}: colors 2..=4"));
            }
            for c in &mat.colors {
                if !valid_hex_color(c) {
                    return Err(format!("material {name}: colors должны быть #RRGGBB"));
                }
            }
            let ranges: [(&str, Option<f32>, f32, f32); 7] = [
                ("blur", mat.blur, 0.0, 1.0),
                ("alpha", mat.alpha, 0.0, 1.0),
                ("intensity", mat.intensity, 0.0, 4.0),
                ("bloom", mat.bloom, 0.0, 1.5),
                ("wave_hz", mat.wave_hz, 0.0, 2.0),
                ("refraction", mat.refraction, 0.0, 1.0),
                ("edge_light", mat.edge_light, 0.0, 1.0),
            ];
            for (field, value, lo, hi) in ranges {
                if let Some(v) = value {
                    if !v.is_finite() || !(lo..=hi).contains(&v) {
                        return Err(format!("material {name}: {field} вне {lo}..={hi}"));
                    }
                }
            }
            if let Some(v) = mat.saturate {
                if !v.is_finite() || !(0.5..=2.0).contains(&v) {
                    return Err(format!("material {name}: saturate вне 0.5..=2"));
                }
            }
        }
        if scene.timelines.len() > MAX_SCENE_TIMELINES {
            return Err(format!("Таймлайнов сцены больше {MAX_SCENE_TIMELINES}"));
        }
        for (name, tl) in &scene.timelines {
            if !valid_slug(name) {
                return Err(format!("timeline {name:?}: некорректный id"));
            }
            if tl.tracks.is_empty() || tl.tracks.len() > MAX_SCENE_TRACKS {
                return Err(format!("timeline {name}: треков 1..={MAX_SCENE_TRACKS}"));
            }
            for (ti, tr) in tl.tracks.iter().enumerate() {
                if !in_list(&SCENE_TRACK_PROPERTIES, &tr.property) {
                    return Err(format!("timeline {name}[{ti}]: свойство {:?} не из allowlist", tr.property));
                }
                if tr.keys.len() < 2 || tr.keys.len() > MAX_SCENE_KEYS {
                    return Err(format!("timeline {name}[{ti}]: ключей 2..={MAX_SCENE_KEYS}"));
                }
                let mut prev_t = -1.0f32;
                for k in &tr.keys {
                    if !k[0].is_finite() || !k[1].is_finite() || !(0.0..=1.0).contains(&k[0]) || k[1].abs() > 10000.0 {
                        return Err(format!("timeline {name}[{ti}]: некорректный ключ"));
                    }
                    if k[0] < prev_t {
                        return Err(format!("timeline {name}[{ti}]: ключи должны идти по возрастанию t"));
                    }
                    prev_t = k[0];
                }
                if !(100..=60000).contains(&tr.duration_ms) {
                    return Err(format!("timeline {name}[{ti}]: duration_ms вне 100..=60000"));
                }
                if !in_list(&SCENE_REPEATS, &tr.repeat) {
                    return Err(format!("timeline {name}[{ti}]: repeat {:?} не из allowlist", tr.repeat));
                }
                if !in_list(&SCENE_EASINGS, &tr.easing) {
                    return Err(format!("timeline {name}[{ti}]: easing {:?} не из allowlist", tr.easing));
                }
            }
        }
        if scene.nodes.is_empty() || scene.nodes.len() > MAX_SCENE_NODES {
            return Err(format!("Узлов сцены 1..={MAX_SCENE_NODES}"));
        }
        for (i, node) in scene.nodes.iter().enumerate() {
            if !valid_slug(&node.id) || node_ids.contains(&node.id) {
                return Err(format!("Сцена: узел {i} с некорректным или повторным id"));
            }
            node_ids.push(node.id.clone());
        }
        let mut particles_total: u32 = 0;
        for node in &scene.nodes {
            if !in_list(&SCENE_NODE_KINDS, &node.kind) {
                return Err(format!("Узел {}: неизвестный тип {:?}", node.id, node.kind));
            }
            if let Some(tr) = &node.transform {
                let vals = [tr.x, tr.y, tr.z, tr.rot_x_deg, tr.rot_y_deg, tr.rot_z_deg, tr.scale];
                if vals.iter().any(|v| !v.is_finite()) {
                    return Err(format!("Узел {}: transform содержит нечисловые значения", node.id));
                }
                if tr.x.abs() > 50.0 || tr.y.abs() > 50.0 || tr.z.abs() > 50.0 {
                    return Err(format!("Узел {}: transform.x/y/z вне -50..=50", node.id));
                }
                if tr.rot_x_deg.abs() > 720.0 || tr.rot_y_deg.abs() > 720.0 || tr.rot_z_deg.abs() > 720.0 {
                    return Err(format!("Узел {}: rot_*_deg вне -720..=720", node.id));
                }
                if !(0.05..=10.0).contains(&tr.scale) {
                    return Err(format!("Узел {}: scale вне 0.05..=10", node.id));
                }
            }
            if let Some(rect) = node.rect {
                if rect.iter().any(|v| !v.is_finite() || v.abs() > 100.0) || rect[2] <= rect[0] || rect[3] <= rect[1] {
                    return Err(format!("Узел {}: rect [x1,y1,x2,y2] некорректен", node.id));
                }
            }
            if let Some(r) = node.radius {
                if !r.is_finite() || !(0.001..=50.0).contains(&r) {
                    return Err(format!("Узел {}: radius вне 0.001..=50", node.id));
                }
            }
            if let Some(r) = node.inner_radius {
                if !r.is_finite() || !(0.0..=50.0).contains(&r) {
                    return Err(format!("Узел {}: inner_radius вне 0..=50", node.id));
                }
            }
            if let Some(z) = node.z {
                if !z.is_finite() || z.abs() > 100.0 {
                    return Err(format!("Узел {}: z вне -100..=100", node.id));
                }
            }
            if let Some(op) = node.opacity {
                if !op.is_finite() || !(0.0..=1.0).contains(&op) {
                    return Err(format!("Узел {}: opacity вне 0..=1", node.id));
                }
            }
            if let Some(depth) = node.depth {
                if !depth.is_finite() || depth.abs() > 100.0 {
                    return Err(format!("Узел {}: depth вне -100..=100", node.id));
                }
            }
            if let Some(a) = node.angle_deg {
                if !a.is_finite() || a.abs() > 720.0 {
                    return Err(format!("Узел {}: angle_deg вне -720..=720", node.id));
                }
            }
            if let Some(sw) = node.stroke_width {
                if !sw.is_finite() || !(0.0..=20.0).contains(&sw) {
                    return Err(format!("Узел {}: stroke_width вне 0..=20", node.id));
                }
            }
            if let Some(i) = node.intensity {
                if !i.is_finite() || !(0.0..=4.0).contains(&i) {
                    return Err(format!("Узел {}: intensity вне 0..=4", node.id));
                }
            }
            for c in [&node.fill, &node.stroke, &node.color].into_iter().flatten() {
                if !valid_hex_color(c) {
                    return Err(format!("Узел {}: цвет должен быть #RRGGBB", node.id));
                }
            }
            if !node.colors.is_empty() && !(2..=4).contains(&node.colors.len()) {
                return Err(format!("Узел {}: colors 2..=4", node.id));
            }
            for c in &node.colors {
                if !valid_hex_color(c) {
                    return Err(format!("Узел {}: colors должны быть #RRGGBB", node.id));
                }
            }
            if let Some(m) = &node.material {
                if !scene.materials.contains_key(m) {
                    return Err(format!("Узел {}: материал {m:?} не найден", node.id));
                }
            }
            if let Some(tl) = &node.timeline {
                if !scene.timelines.contains_key(tl) {
                    return Err(format!("Узел {}: таймлайн {tl:?} не найден", node.id));
                }
            }
            match node.kind.as_str() {
                "gradient" => {
                    if node.colors.is_empty() && node.material.is_none() {
                        return Err(format!("Узел {}: gradient требует colors или material", node.id));
                    }
                }
                "rect" => {
                    if node.rect.is_none() {
                        return Err(format!("Узел {}: rect требует rect", node.id));
                    }
                }
                "circle" | "light" => {
                    if node.kind == "circle" && node.radius.is_none() {
                        return Err(format!("Узел {}: circle требует radius", node.id));
                    }
                }
                "ring" => {
                    if node.radius.is_none() || node.inner_radius.is_none() {
                        return Err(format!("Узел {}: ring требует radius и inner_radius", node.id));
                    }
                    if node.inner_radius.unwrap_or(0.0) >= node.radius.unwrap_or(0.0) {
                        return Err(format!("Узел {}: inner_radius должен быть меньше radius", node.id));
                    }
                }
                "line" | "polygon" => {
                    let min = if node.kind == "line" { 2 } else { 3 };
                    if node.points.len() < min || node.points.len() > 32 {
                        return Err(format!("Узел {}: points {min}..=32", node.id));
                    }
                    if node.points.iter().any(|p| !p[0].is_finite() || !p[1].is_finite() || p[0].abs() > 100.0 || p[1].abs() > 100.0) {
                        return Err(format!("Узел {}: points вне -100..=100", node.id));
                    }
                }
                "path" => {
                    let has_d = node.d.is_some();
                    let has_asset = node.asset.is_some();
                    if !has_d && !has_asset {
                        return Err(format!("Узел {}: path требует d или asset", node.id));
                    }
                    if let Some(d) = &node.d {
                        if !valid_scene_path(d) {
                            return Err(format!("Узел {}: некорректный path d (<=16 КБ, <=256 команд, allowlist)", node.id));
                        }
                    }
                }
                "image" => {
                    if node.asset.is_none() {
                        return Err(format!("Узел {}: image требует asset", node.id));
                    }
                }
                "particles3d" => {
                    let count = node.count.unwrap_or(0);
                    if !(8..=64).contains(&count) {
                        return Err(format!("Узел {}: particles3d.count вне 8..=64", node.id));
                    }
                    particles_total = particles_total.saturating_add(count);
                    if particles_total > MAX_SCENE_PARTICLES {
                        return Err(format!("Сцене суммарно больше {MAX_SCENE_PARTICLES} частиц"));
                    }
                    match node.box_size {
                        Some(b) if b.iter().all(|v| v.is_finite() && *v > 0.0 && *v <= 20.0) => {}
                        _ => return Err(format!("Узел {}: particles3d.box [x,y,z] вне 0..=20", node.id)),
                    }
                    if let Some(size) = node.size {
                        if size.iter().any(|v| !v.is_finite() || !(0.001..=1.0).contains(v)) || size[0] > size[1] {
                            return Err(format!("Узел {}: particles3d.size [min,max] вне 0.001..=1", node.id));
                        }
                    }
                    if let Some(dr) = node.drift {
                        if dr.iter().any(|v| !v.is_finite() || v.abs() > 2.0) {
                            return Err(format!("Узел {}: particles3d.drift вне -2..=2", node.id));
                        }
                    }
                }
                "group" => {
                    if node.children.len() > 16 {
                        return Err(format!("Узел {}: group.children > 16", node.id));
                    }
                    for c in &node.children {
                        if !node_ids.contains(c) {
                            return Err(format!("Узел {}: group ссылается на неизвестный узел {c:?}", node.id));
                        }
                    }
                }
                _ => {}
            }
            if let Some(name) = &node.asset {
                if !valid_asset_name(name) {
                    return Err(format!("Узел {}: недопустимый путь ассета {name:?}", node.id));
                }
                assets.insert(name.clone(), ());
            }
        }
        if scene.reactions.len() > MAX_SCENE_REACTIONS {
            return Err(format!("Реакций сцены больше {MAX_SCENE_REACTIONS}"));
        }
        for (i, r) in scene.reactions.iter().enumerate() {
            if !in_list(&REACTION_TRIGGERS, &r.trigger) {
                return Err(format!("scene.reactions[{i}]: неизвестный триггер {:?}", r.trigger));
            }
            if !in_list(&SCENE_REACTION_EFFECTS, &r.effect) {
                return Err(format!("scene.reactions[{i}]: неизвестный эффект {:?}", r.effect));
            }
            if r.target.starts_with('@') {
                if !in_list(&REACTION_TARGETS_V2, &r.target) {
                    return Err(format!("scene.reactions[{i}]: псевдо-цель {:?} не разрешена", r.target));
                }
            } else if !node_ids.contains(&r.target) && !self.layers.iter().any(|l| l.id == r.target) {
                return Err(format!("scene.reactions[{i}]: цель {:?} не найдена", r.target));
            }
            if !r.strength.is_finite() || !(0.0..=2.0).contains(&r.strength) {
                return Err(format!("scene.reactions[{i}]: strength вне 0..=2"));
            }
        }
        if let Some(ar) = &scene.audio_reactive {
            if !in_list(&SCENE_AUDIO_SOURCES, &ar.source) {
                return Err(format!("scene.audio_reactive.source {:?} не из allowlist", ar.source));
            }
            if ar.bands.is_empty() || ar.bands.len() > 4 {
                return Err("scene.audio_reactive.bands: 1..=4".into());
            }
            let mut seen = Vec::new();
            for b in &ar.bands {
                if !in_list(&SCENE_AUDIO_BANDS, b) || seen.contains(b) {
                    return Err(format!("scene.audio_reactive.bands: недопустимая полоса {b:?}"));
                }
                seen.push(b.clone());
            }
            if ar.targets.len() > MAX_SCENE_NODES {
                return Err("scene.audio_reactive.targets: слишком много целей".into());
            }
            for (node, band) in &ar.targets {
                if !node_ids.contains(node) {
                    return Err(format!("scene.audio_reactive.targets: узел {node:?} не найден"));
                }
                if !in_list(&SCENE_AUDIO_BANDS, band) {
                    return Err(format!("scene.audio_reactive.targets: полоса {band:?} не из allowlist"));
                }
            }
        }
        Ok(())
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != SKIN_SCHEMA_VERSION && self.schema_version != SKIN_SCHEMA_VERSION_V3 {
            return Err(format!(
                "Неподдерживаемая версия схемы шкурки: {} (поддерживаются 2 и 3)",
                self.schema_version
            ));
        }
        if self.source_schema != SKIN_SCHEMA_VERSION_V1
            && self.source_schema != SKIN_SCHEMA_VERSION
            && self.source_schema != SKIN_SCHEMA_VERSION_V3
        {
            return Err(format!("Недопустимый source_schema {}", self.source_schema));
        }
        let v1 = self.source_schema == SKIN_SCHEMA_VERSION_V1;
        let v3 = self.schema_version == SKIN_SCHEMA_VERSION_V3;
        if !v3 && self.scene.is_some() {
            return Err("scene допустима только в schema_version 3".into());
        }
        if v3 && self.renderer == SkinRenderer::Vector3d && self.scene.is_none() {
            return Err("renderer=vector3d требует scene".into());
        }
        if !valid_slug(&self.id) {
            return Err("id шкурки: допустимы a-z, 0-9 и дефис (2..=32)".into());
        }
        if self.id == DEFAULT_SKIN_ID {
            return Err("id 'default' зарезервирован".into());
        }
        if self.id.starts_with('.') || self.id.starts_with("tmp") || self.id.starts_with("old") {
            return Err("id шкурки не должен начинаться со служебного префикса".into());
        }
        if !valid_text(&self.name, 60) || !valid_version(&self.version) || !valid_text(&self.author, 60)
            || !valid_text(&self.license, 80)
        {
            return Err("Некорректные name/version/author/license шкурки".into());
        }
        if !valid_optional_text(&self.description_ru, 240) || !valid_optional_text(&self.description_en, 240) {
            return Err("Описание шкурки длиннее 240 символов или содержит запрещённые символы".into());
        }
        if let Some(v) = &self.min_app_version {
            if !valid_version(v) {
                return Err("Некорректный min_app_version".into());
            }
            if version_parts(v) > app_version() {
                return Err(format!(
                    "Шкурка требует версию приложения {v}, текущая {}",
                    env!("CARGO_PKG_VERSION")
                ));
            }
        }
        for (name, color) in [
            ("bg", &self.palette.bg),
            ("bg2", &self.palette.bg2),
            ("surface", &self.palette.surface),
            ("accent", &self.palette.accent),
            ("accent2", &self.palette.accent2),
            ("text", &self.palette.text),
            ("muted", &self.palette.muted),
            ("glow", &self.palette.glow),
        ] {
            if !valid_hex_color(color) {
                return Err(format!("Цвет палитры {name} должен быть #RRGGBB"));
            }
        }
        self.validate_tokens()?;
        self.validate_motion()?;
        let mut ids = Vec::new();
        let mut assets: BTreeMap<String, ()> = BTreeMap::new();
        self.validate_shell(&mut assets)?;
        let mut scene_ids: Vec<String> = Vec::new();
        if let Some(scene) = &self.scene {
            self.validate_scene(scene, &mut assets, &mut scene_ids)?;
        }
        if (self.layers.is_empty() && !(v3 && self.scene.is_some())) || self.layers.len() > MAX_SKIN_LAYERS {
            return Err(format!("Слоёв шкурки должно быть 1..={MAX_SKIN_LAYERS}"));
        }
        let mut particles_total: u32 = 0;
        let mut particles_layers: usize = 0;
        let mut heavy_layers: usize = 0;
        for (i, layer) in self.layers.iter().enumerate() {
            if !valid_slug(&layer.id) || ids.contains(&layer.id) {
                return Err(format!("Слой {i}: некорректный или повторный id"));
            }
            ids.push(layer.id.clone());
            let kind_ok = if v1 {
                in_list(&LAYER_KINDS_V1, &layer.kind)
            } else {
                in_list(&LAYER_KINDS, &layer.kind)
            };
            if !kind_ok {
                return Err(format!("Слой {}: неизвестный тип {:?}", layer.id, layer.kind));
            }
            if !layer.depth.is_finite() || !(-1.0..=2.5).contains(&layer.depth) {
                return Err(format!("Слой {}: depth вне -1..2.5", layer.id));
            }
            if !layer.opacity.is_finite() || !(0.0..=1.0).contains(&layer.opacity) {
                return Err(format!("Слой {}: opacity вне 0..1", layer.id));
            }
            if !layer.speed.is_finite() || !(0.0..=4.0).contains(&layer.speed) {
                return Err(format!("Слой {}: speed вне 0..4", layer.id));
            }
            for color in [&layer.color_a, &layer.color_b, &layer.color_c].into_iter().flatten() {
                if !valid_hex_color(color) {
                    return Err(format!("Слой {}: цвет должен быть #RRGGBB", layer.id));
                }
            }
            if let Some(blend) = &layer.blend {
                if !in_list(&BLEND_MODES, blend) {
                    return Err(format!("Слой {}: неизвестный blend {:?}", layer.id, blend));
                }
            }
            match &layer.asset {
                Some(name) => {
                    if !valid_asset_name(name) {
                        return Err(format!("Слой {}: недопустимый путь ассета {:?}", layer.id, name));
                    }
                    assets.insert(name.clone(), ());
                }
                None if layer.kind == "image" => {
                    return Err(format!("Слой {}: kind=image требует asset", layer.id));
                }
                None => {}
            }
            if let Some(params) = &layer.params {
                if v1 {
                    return Err(format!("Слой {}: params допустимы только в schema_version 2", layer.id));
                }
                if let Some(bands) = params.bands {
                    if !(1..=12).contains(&bands) {
                        return Err(format!("Слой {}: params.bands вне 1..=12", layer.id));
                    }
                }
                if let Some(amp) = params.amplitude {
                    if !amp.is_finite() || !(0.0..=1.0).contains(&amp) {
                        return Err(format!("Слой {}: params.amplitude вне 0..=1", layer.id));
                    }
                }
                if let Some(v) = &params.variant {
                    if !in_list(&LAYER_PARTICLE_VARIANTS, v) {
                        return Err(format!("Слой {}: params.variant {:?} не из allowlist", layer.id, v));
                    }
                }
                if let Some(c) = params.count {
                    if !(8..=48).contains(&c) {
                        return Err(format!("Слой {}: params.count вне 8..=48", layer.id));
                    }
                }
                if let Some(v) = &params.anchor {
                    if !in_list(&LAYER_ANCHORS, v) {
                        return Err(format!("Слой {}: params.anchor {:?} не из allowlist", layer.id, v));
                    }
                }
                if let Some(v) = &params.fit {
                    if !in_list(&LAYER_FITS, v) {
                        return Err(format!("Слой {}: params.fit {:?} не из allowlist", layer.id, v));
                    }
                }
                if let Some(v) = &params.motion {
                    if !in_list(&LAYER_MOTIONS, v) {
                        return Err(format!("Слой {}: params.motion {:?} не из allowlist", layer.id, v));
                    }
                }
                if let Some(v) = params.scale {
                    if !v.is_finite() || !(0.1..=4.0).contains(&v) {
                        return Err(format!("Слой {}: params.scale вне 0.1..=4", layer.id));
                    }
                }
                if let Some(v) = params.size {
                    if !v.is_finite() || !(0.1..=3.0).contains(&v) {
                        return Err(format!("Слой {}: params.size вне 0.1..=3", layer.id));
                    }
                }
                if let Some(v) = params.softness {
                    if !v.is_finite() || !(0.0..=1.0).contains(&v) {
                        return Err(format!("Слой {}: params.softness вне 0..=1", layer.id));
                    }
                }
                if let Some(v) = params.angle {
                    if !v.is_finite() || !(-180.0..=180.0).contains(&v) {
                        return Err(format!("Слой {}: params.angle вне -180..=180", layer.id));
                    }
                }
            }
            if layer.kind == "particles" {
                particles_layers += 1;
                if particles_layers > 1 {
                    return Err("Допускается только один слой kind=particles".into());
                }
                let count = layer.params.as_ref().and_then(|p| p.count).unwrap_or(26) as u32;
                particles_total = particles_total.saturating_add(count);
                if particles_total > MAX_SKIN_PARTICLES {
                    return Err(format!("Суммарно частиц больше {MAX_SKIN_PARTICLES}"));
                }
            }
            if matches!(layer.kind.as_str(), "aurora" | "glow" | "mesh" | "bokeh" | "grain") {
                heavy_layers += 1;
            }
        }
        if heavy_layers > MAX_SKIN_FILTER_LAYERS {
            return Err(format!("Слоёв с фильтром/blur больше {MAX_SKIN_FILTER_LAYERS}"));
        }
        if self.reactions.len() > MAX_SKIN_REACTIONS {
            return Err(format!("Реакций должно быть не больше {MAX_SKIN_REACTIONS}"));
        }
        for (i, reaction) in self.reactions.iter().enumerate() {
            let trig_ok = if v1 {
                in_list(&REACTION_TRIGGERS_V1, &reaction.trigger)
            } else {
                in_list(&REACTION_TRIGGERS, &reaction.trigger)
            };
            if !trig_ok {
                return Err(format!("Реакция {i}: неизвестный триггер {:?}", reaction.trigger));
            }
            let eff_ok = if v1 {
                in_list(&REACTION_EFFECTS_V1, &reaction.effect)
            } else if v3 {
                in_list(&REACTION_EFFECTS, &reaction.effect)
                    || in_list(&SCENE_REACTION_EFFECTS, &reaction.effect)
            } else {
                in_list(&REACTION_EFFECTS, &reaction.effect)
            };
            if !eff_ok {
                return Err(format!("Реакция {i}: неизвестный эффект {:?}", reaction.effect));
            }
            if let Some(target) = &reaction.target {
                if target.starts_with('@') {
                    if v1 || !in_list(&REACTION_TARGETS_V2, target) {
                        return Err(format!("Реакция {i}: псевдо-цель {target:?} не разрешена"));
                    }
                } else if !ids.contains(target) && !scene_ids.contains(target) {
                    return Err(format!("Реакция {i}: цель {target:?} не найдена среди слоёв/узлов сцены"));
                }
            }
            if !reaction.strength.is_finite() || !(0.0..=2.0).contains(&reaction.strength) {
                return Err(format!("Реакция {i}: strength вне 0..2"));
            }
            if !(120..=1500).contains(&reaction.duration_ms) {
                return Err(format!("Реакция {i}: duration_ms вне 120..=1500"));
            }
            if reaction.cooldown_ms > 5000 {
                return Err(format!("Реакция {i}: cooldown_ms вне 0..=5000"));
            }
        }
        self.validate_audio()?;
        Ok(())
    }

    /// All files an import package must contain (layer assets + shell logos).
    pub fn asset_names(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .layers
            .iter()
            .filter_map(|l| l.asset.clone())
            .collect();
        for phase in [&self.shell.boot, &self.shell.splash, &self.shell.suspend, &self.shell.resume] {
            if let Some(logo) = &phase.logo_asset {
                if !out.contains(logo) {
                    out.push(logo.clone());
                }
            }
        }
        if let Some(scene) = &self.scene {
            for node in &scene.nodes {
                if let Some(asset) = &node.asset {
                    if !out.contains(asset) {
                        out.push(asset.clone());
                    }
                }
            }
        }
        out.sort();
        out.dedup();
        out
    }
}

fn valid_scene_path(d: &str) -> bool {
    if d.is_empty() || d.len() > MAX_SCENE_PATH_BYTES {
        return false;
    }
    let mut commands = 0usize;
    let mut first: Option<char> = None;
    for c in d.chars() {
        if c.is_ascii_alphabetic() {
            if !matches!(c, 'M' | 'm' | 'L' | 'l' | 'H' | 'h' | 'V' | 'v' | 'C' | 'c' | 'Q' | 'q' | 'Z' | 'z') {
                return false;
            }
            if first.is_none() {
                first = Some(c);
            }
            commands += 1;
            if commands > MAX_SCENE_PATH_COMMANDS {
                return false;
            }
        } else if !(c.is_ascii_digit() || matches!(c, ' ' | ',' | '.' | '-' | '+' | '\n' | '\r' | '\t')) {
            return false;
        }
    }
    commands > 0 && matches!(first, Some('M') | Some('m'))
}

pub fn is_builtin_skin(id: &str) -> bool {
    BUILTIN_SKIN_IDS.contains(&id)
}

pub fn builtin_manifest_for(id: &str) -> Result<SkinManifest, String> {
    let raw = match id {
        "vice-pastel" => BUILTIN_MANIFEST,
        "aurora-glass" => BUILTIN_AURORA_MANIFEST,
        "liquid-glass" => BUILTIN_LIQUID_MANIFEST,
        _ => return Err(format!("Встроенная шкурка {id:?} не найдена")),
    };
    SkinManifest::from_json_str(raw)
        .map_err(|e| format!("Встроенная шкурка {id:?} повреждена: {e}"))
}

pub fn builtin_manifest() -> Result<SkinManifest, String> {
    builtin_manifest_for(BUILTIN_SKIN_ID)
}

pub fn builtin_manifests() -> Vec<SkinManifest> {
    BUILTIN_SKIN_IDS
        .iter()
        .filter_map(|id| builtin_manifest_for(id).ok())
        .collect()
}

pub fn builtin_asset(id: &str, name: &str) -> Option<(String, Vec<u8>)> {
    let mime = "image/svg+xml; charset=utf-8";
    match (id, name) {
        ("vice-pastel", "palms.svg") => Some((mime.into(), BUILTIN_PALMS.as_bytes().to_vec())),
        ("vice-pastel", "cruiser.svg") => Some((mime.into(), BUILTIN_CRUISER.as_bytes().to_vec())),
        ("vice-pastel", "vice-sign.svg") => Some((mime.into(), BUILTIN_SIGN.as_bytes().to_vec())),
        ("aurora-glass", "aurora-orb.svg") => Some((mime.into(), BUILTIN_AURORA_ORB.as_bytes().to_vec())),
        _ => None,
    }
}

pub fn skins_root() -> PathBuf {
    crate::v2config::data_dir().join("skins")
}

fn mime_for_asset(name: &str) -> Option<&'static str> {
    name.rsplit_once('.').and_then(|(_, ext)| match ext {
        "svg" => Some("image/svg+xml; charset=utf-8"),
        "png" => Some("image/png"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        _ => None,
    })
}

// ---------------------------------------------------------------------------
// Strict SVG sanitiser (allowlist, fail-closed; no XML parser dependency)
// ---------------------------------------------------------------------------

const SVG_TAGS: &[&str] = &[
    "svg", "g", "defs", "desc", "title", "path", "rect", "circle", "ellipse", "line",
    "polyline", "polygon", "lineargradient", "radialgradient", "stop", "clippath", "mask",
    "use", "symbol", "filter", "fegaussianblur", "femerge", "femergenode", "fecolormatrix",
    "feoffset", "feblend", "feflood", "fecomposite", "text", "tspan", "animate",
    "animatetransform", "animatemotion",
];

const SVG_ATTRS: &[&str] = &[
    "id", "class", "d", "fill", "fill-opacity", "fill-rule", "stroke", "stroke-width",
    "stroke-opacity", "stroke-linecap", "stroke-linejoin", "stroke-dasharray",
    "stroke-dashoffset", "stroke-miterlimit", "opacity", "transform", "x", "y", "x1", "y1",
    "x2", "y2", "cx", "cy", "r", "rx", "ry", "fx", "fy", "fr", "width", "height", "viewbox",
    "preserveaspectratio", "xmlns", "xmlns:xlink", "href", "xlink:href", "offset", "stop-color",
    "stop-opacity", "gradientunits", "gradienttransform", "spreadmethod", "patternunits",
    "patterntransform", "patterncontentunits", "clippathunits", "maskunits", "maskcontentunits",
    "filter", "filterunits", "primitiveunits", "color-interpolation-filters", "in", "in2",
    "result", "stddeviation", "mode", "values", "type", "operator", "k1", "k2", "k3", "k4",
    "flood-color", "flood-opacity", "lighting-color", "attributename", "attributetype", "from",
    "to", "by", "begin", "end", "dur", "repeatcount", "repeatdur", "keytimes", "keysplines",
    "calcmode", "additive", "accumulate", "restart", "min", "max", "rotate", "path",
    "keypoints", "origin", "text-anchor", "font-family", "font-size", "font-weight", "font-style",
    "letter-spacing", "word-spacing", "textlength", "lengthadjust", "dx", "dy", "dominant-baseline",
    "clip-path", "clip-rule", "clipPathUnits", "vector-effect", "shape-rendering", "color",
    "marker-start", "marker-mid", "marker-end", "markerwidth", "markerheight", "refx", "refy",
    "orient", "markerunits", "display", "visibility", "overflow", "baseline-shift",
];
fn svg_attr_allowed(name: &str) -> bool {
    SVG_ATTRS.iter().any(|a| a.eq_ignore_ascii_case(name))
}

fn sanitize_svg(input: &[u8]) -> Result<String, String> {
    if input.is_empty() || input.len() > MAX_SKIN_SVG_BYTES {
        return Err("SVG пустой или больше 1 МБ".into());
    }
    let text = std::str::from_utf8(input).map_err(|_| "SVG не в UTF-8".to_string())?;
    if text.contains('\0') {
        return Err("SVG содержит NUL".into());
    }
    let lower = text.to_ascii_lowercase();
    for banned in [
        "<!doctype", "<!entity", "<?xml-stylesheet", "<script", "<foreignobject", "<iframe",
        "<object", "<embed", "<audio", "<video", "<canvas", "<link", "<meta", "<base",
        "javascript:", "vbscript:", "data:text/html", "expression(", "@import", "behavior:",
    ] {
        if lower.contains(banned) {
            return Err(format!("SVG содержит запрещённую конструкцию {banned:?}"));
        }
    }
    let bytes = text.as_bytes();
    let mut i = 0usize;
    let mut out = String::with_capacity(text.len());
    let mut stack: Vec<String> = Vec::new();
    let mut root_seen = false;
    let mut node_count = 0usize;
    let mut anim_nodes = 0usize;
    let mut filter_nodes = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'<' {
            if bytes[i] == b'>' {
                return Err("SVG: '>' вне тега".into());
            }
            let start = i;
            while i < bytes.len() && bytes[i] != b'<' {
                i += 1;
            }
            out.push_str(&text[start..i]);
            continue;
        }
        if text[i..].starts_with("<!--") {
            let end = text[i + 4..].find("-->").ok_or_else(|| "SVG: незакрытый комментарий".to_string())?;
            i += 4 + end + 3;
            continue;
        }
        if text[i..].starts_with("<?xml") {
            let end = text[i..].find("?>").ok_or_else(|| "SVG: незакрытый XML-заголовок".to_string())?;
            if i != 0 || root_seen {
                return Err("SVG: XML-заголовок допустим только в начале".into());
            }
            out.push_str(&text[i..i + end + 2]);
            i += end + 2;
            continue;
        }
        if text[i..].starts_with("<!") || text[i..].starts_with("<?") {
            return Err("SVG: обработка инструкций запрещена".into());
        }
        let end = text[i..].find('>').ok_or_else(|| "SVG: незакрытый тег".to_string())?;
        let raw = &text[i + 1..i + end];
        i += end + 1;
        let trimmed = raw.trim();
        let closing = trimmed.starts_with('/');
        let self_closing = trimmed.ends_with('/');
        let inner = if closing {
            &trimmed[1..trimmed.len().saturating_sub(0)]
        } else if self_closing {
            &trimmed[..trimmed.len() - 1]
        } else {
            trimmed
        };
        let inner = inner.trim();
        let mut name_end = 0;
        for (idx, ch) in inner.char_indices() {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == ':' {
                name_end = idx + ch.len_utf8();
            } else {
                break;
            }
        }
        let name = inner[..name_end].to_ascii_lowercase();
        if name.is_empty() || !SVG_TAGS.contains(&name.as_str()) {
            return Err(format!("SVG: тег <{name}> не разрешён"));
        }
        if closing {
            if name_end != inner.len() {
                return Err("SVG: атрибуты у закрывающего тега".into());
            }
            let top = stack.pop().ok_or_else(|| "SVG: лишний закрывающий тег".to_string())?;
            if top != name {
                return Err(format!("SVG: несовпадение тегов </{name}> и <{top}>"));
            }
            out.push_str(&text[i - end - 1..i]);
            continue;
        }
        if name == "svg" {
            if root_seen || !stack.is_empty() {
                return Err("SVG: вложенный <svg> запрещён".into());
            }
            root_seen = true;
        } else if !root_seen {
            return Err("SVG: корневой элемент должен быть <svg>".into());
        }
        node_count += 1;
        if node_count > 4096 {
            return Err("SVG: слишком много узлов (>4096)".into());
        }
        if name.starts_with("animate") {
            anim_nodes += 1;
            if anim_nodes > MAX_SVG_ANIM_NODES {
                return Err(format!("SVG: анимационных узлов больше {MAX_SVG_ANIM_NODES}"));
            }
        }
        if name == "filter" {
            filter_nodes += 1;
            if filter_nodes > MAX_SVG_FILTERS {
                return Err(format!("SVG: фильтров больше {MAX_SVG_FILTERS}"));
            }
        }
        // Attribute validation: split the remainder after the tag name.
        let attrs = &inner[name_end..];
        validate_svg_attrs(attrs)?;
        if !self_closing {
            stack.push(name);
        }
        out.push_str(&text[i - end - 1..i]);
    }
    if !root_seen || !stack.is_empty() {
        return Err("SVG: незакрытые теги или нет корня <svg>".into());
    }
    Ok(out)
}

fn validate_svg_attrs(attrs: &str) -> Result<(), String> {
    let b = attrs.as_bytes();
    let mut i = 0usize;
    while i < b.len() {
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= b.len() {
            break;
        }
        let start = i;
        while i < b.len() && (b[i].is_ascii_alphanumeric() || matches!(b[i], b':' | b'-' | b'_')) {
            i += 1;
        }
        if i == start {
            return Err("SVG: некорректное имя атрибута".into());
        }
        let name = attrs[start..i].to_ascii_lowercase();
        if name.starts_with("on") || name == "style" || name == "src" || name == "formaction" {
            return Err(format!("SVG: атрибут {name:?} запрещён"));
        }
        if !svg_attr_allowed(&name) {
            return Err(format!("SVG: атрибут {name:?} не из allowlist"));
        }
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= b.len() || b[i] != b'=' {
            return Err(format!("SVG: атрибут {name:?} без значения"));
        }
        i += 1;
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= b.len() || (b[i] != b'"' && b[i] != b'\'') {
            return Err(format!("SVG: значение {name:?} не в кавычках"));
        }
        let quote = b[i];
        i += 1;
        let vstart = i;
        while i < b.len() && b[i] != quote {
            i += 1;
        }
        if i >= b.len() {
            return Err("SVG: незакрытая кавычка атрибута".into());
        }
        let value = &attrs[vstart..i];
        let vlow = value.to_ascii_lowercase();
        let is_xmlns = (name == "xmlns" && value == "http://www.w3.org/2000/svg")
            || (name == "xmlns:xlink" && value == "http://www.w3.org/1999/xlink");
        if name == "xmlns" || name == "xmlns:xlink" {
            if !is_xmlns {
                return Err(format!("SVG: недопустимый {name}"));
            }
        } else {
            for banned in ["javascript:", "vbscript:", "data:", "http://", "https://", "//", "expression(", "@import"] {
                if vlow.contains(banned) {
                    return Err(format!("SVG: недопустимое значение атрибута {name:?}"));
                }
            }
            if vlow.contains("url(") && !vlow.contains("url(#") {
                return Err(format!("SVG: внешний url() в атрибуте {name:?}"));
            }
            if matches!(name.as_str(), "href" | "xlink:href") && !value.starts_with('#') {
                return Err("SVG: ссылки допустимы только локальные (#id)".into());
            }
            if name == "stddeviation" {
                let mut parts = 0usize;
                for token in value.split(|c: char| c.is_whitespace() || c == ',') {
                    if token.is_empty() {
                        continue;
                    }
                    let v: f32 = token.parse().map_err(|_| "SVG: stdDeviation не число".to_string())?;
                    if !v.is_finite() || !(0.0..=40.0).contains(&v) {
                        return Err("SVG: stdDeviation вне 0..=40".into());
                    }
                    parts += 1;
                }
                if parts == 0 || parts > 2 {
                    return Err("SVG: stdDeviation ожидает 1–2 числа".into());
                }
            }
            if name == "viewbox" {
                let nums: Vec<f32> = value
                    .split(|c: char| c.is_whitespace() || c == ',')
                    .filter(|s| !s.is_empty())
                    .map(|s| s.parse::<f32>())
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|_| "SVG: viewBox содержит не число".to_string())?;
                if nums.len() != 4 || nums.iter().any(|v| !v.is_finite()) || nums[2] <= 0.0 || nums[3] <= 0.0 {
                    return Err("SVG: некорректный viewBox".into());
                }
            }
            if matches!(name.as_str(), "opacity" | "stop-opacity" | "fill-opacity" | "stroke-opacity" | "flood-opacity") {
                let v: f32 = value.parse().map_err(|_| format!("SVG: {name} не число"))?;
                if !v.is_finite() || !(0.0..=1.0).contains(&v) {
                    return Err(format!("SVG: {name} вне 0..=1"));
                }
            }
        }
        i += 1;
    }
    Ok(())
}

fn validate_raster(name: &str, bytes: &[u8]) -> Result<(), String> {
    if bytes.is_empty() || bytes.len() > MAX_SKIN_ASSET_BYTES {
        return Err(format!("Ассет {name}: пустой или больше 3 МБ"));
    }
    if name.ends_with(".png") {
        if bytes.len() < 24 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" {
            return Err(format!("Ассет {name}: не PNG"));
        }
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]) as u64;
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]) as u64;
        if w == 0 || h == 0 || w.saturating_mul(h) > MAX_RASTER_PIXELS {
            return Err(format!("Ассет {name}: недопустимые размеры PNG"));
        }
    } else if name.ends_with(".gif") {
        validate_gif(name, bytes)?;
    } else if name.ends_with(".webp") {
        validate_webp(name, bytes)?;
    }
    Ok(())
}

fn skip_gif_sub_blocks(bytes: &[u8], idx: &mut usize) -> Result<(), String> {
    loop {
        if *idx >= bytes.len() {
            return Err("GIF: обрыв подблока".into());
        }
        let n = bytes[*idx] as usize;
        *idx += 1;
        if n == 0 {
            return Ok(());
        }
        *idx = idx
            .checked_add(n)
            .filter(|end| *end <= bytes.len())
            .ok_or_else(|| "GIF: подблок выходит за границы файла".to_string())?;
    }
}

fn validate_gif(name: &str, bytes: &[u8]) -> Result<(), String> {
    if bytes.len() < 14 || (&bytes[..6] != b"GIF87a" && &bytes[..6] != b"GIF89a") {
        return Err(format!("Ассет {name}: не GIF"));
    }
    let w = u16::from_le_bytes([bytes[6], bytes[7]]) as u64;
    let h = u16::from_le_bytes([bytes[8], bytes[9]]) as u64;
    if w == 0 || h == 0 || w.saturating_mul(h) > MAX_RASTER_PIXELS {
        return Err(format!("Ассет {name}: недопустимые размеры GIF"));
    }
    let packed = bytes[10];
    let mut idx = 13usize;
    if packed & 0x80 != 0 {
        let table = 3usize * (1usize << ((packed & 0x07) + 1));
        idx = idx.checked_add(table).filter(|v| *v <= bytes.len())
            .ok_or_else(|| format!("Ассет {name}: обрыв цветовой таблицы GIF"))?;
    }
    let mut frames = 0usize;
    let mut trailer = false;
    while idx < bytes.len() {
        match bytes[idx] {
            0x3B => {
                trailer = true;
                break;
            }
            0x21 => {
                if idx + 2 > bytes.len() {
                    return Err("GIF: обрыв расширения".into());
                }
                idx += 2;
                skip_gif_sub_blocks(bytes, &mut idx)?;
            }
            0x2C => {
                frames += 1;
                if frames > MAX_GIF_FRAMES {
                    return Err(format!("Ассет {name}: кадров GIF больше {MAX_GIF_FRAMES}"));
                }
                if idx + 10 > bytes.len() {
                    return Err("GIF: обрыв дескриптора кадра".into());
                }
                let ipacked = bytes[idx + 9];
                idx += 10;
                if ipacked & 0x80 != 0 {
                    let table = 3usize * (1usize << ((ipacked & 0x07) + 1));
                    idx = idx.checked_add(table).filter(|v| *v <= bytes.len())
                        .ok_or_else(|| "GIF: обрыв локальной таблицы кадра".to_string())?;
                }
                if idx >= bytes.len() {
                    return Err("GIF: обрыв LZW-данных".into());
                }
                idx += 1; // LZW minimum code size
                skip_gif_sub_blocks(bytes, &mut idx)?;
            }
            other => return Err(format!("GIF: неизвестный блок 0x{other:02X}")),
        }
    }
    if frames == 0 {
        return Err(format!("Ассет {name}: в GIF нет кадров"));
    }
    if !trailer {
        return Err(format!("Ассет {name}: GIF без трейлера (обрыв)"));
    }
    Ok(())
}

fn riff_chunks(bytes: &[u8], start: usize) -> Result<Vec<([u8; 4], usize, usize)>, String> {
    let mut out = Vec::new();
    let mut pos = start;
    while pos + 8 <= bytes.len() {
        let id = [bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]];
        let size = u32::from_le_bytes([bytes[pos + 4], bytes[pos + 5], bytes[pos + 6], bytes[pos + 7]]) as usize;
        let data_start = pos + 8;
        let end = data_start.checked_add(size).ok_or_else(|| "WebP: размер чанка переполнен".to_string())?;
        if end > bytes.len() {
            return Err("WebP: чанк выходит за границы файла".into());
        }
        out.push((id, data_start, size));
        pos = end + (size & 1);
    }
    Ok(out)
}

fn validate_webp(name: &str, bytes: &[u8]) -> Result<(), String> {
    if bytes.len() < 20 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return Err(format!("Ассет {name}: не WebP"));
    }
    let riff_size = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    if riff_size + 8 > bytes.len() || riff_size < 12 {
        return Err(format!("Ассет {name}: некорректный размер RIFF WebP"));
    }
    let chunks = riff_chunks(&bytes[..riff_size + 8], 12)?;
    let (first, first_start, _) = chunks.first().ok_or_else(|| "WebP: нет чанков".to_string())?;
    let (w, h): (u64, u64) = match first {
        b"VP8 " => {
            let d = &bytes[*first_start..];
            if d.len() < 10 || &d[3..6] != b"\x9d\x01\x2a" {
                return Err(format!("Ассет {name}: повреждённый VP8-битстрим"));
            }
            let w = (u16::from_le_bytes([d[6], d[7]]) & 0x3FFF) as u64;
            let h = (u16::from_le_bytes([d[8], d[9]]) & 0x3FFF) as u64;
            (w, h)
        }
        b"VP8L" => {
            let d = &bytes[*first_start..];
            if d.len() < 5 || d[0] != 0x2F {
                return Err(format!("Ассет {name}: повреждённый VP8L-битстрим"));
            }
            let bits = u32::from_le_bytes([d[1], d[2], d[3], d[4]]);
            let w = (bits & 0x3FFF) as u64 + 1;
            let h = ((bits >> 14) & 0x3FFF) as u64 + 1;
            (w, h)
        }
        b"VP8X" => {
            let d = &bytes[*first_start..];
            if d.len() < 10 {
                return Err(format!("Ассет {name}: обрыв VP8X-заголовка"));
            }
            let w = 1 + (d[4] as u64 | ((d[5] as u64) << 8) | ((d[6] as u64) << 16));
            let h = 1 + (d[7] as u64 | ((d[8] as u64) << 8) | ((d[9] as u64) << 16));
            let animated = chunks.iter().any(|(id, _, _)| id == b"ANIM");
            if animated {
                let frames = chunks.iter().filter(|(id, _, _)| id == b"ANMF").count();
                if frames == 0 || frames > MAX_GIF_FRAMES {
                    return Err(format!("Ассет {name}: кадров анимированного WebP {frames} вне 1..={MAX_GIF_FRAMES}"));
                }
            }
            (w, h)
        }
        other => {
            return Err(format!(
                "Ассет {name}: неизвестный первый чанк WebP {:?}",
                String::from_utf8_lossy(other)
            ))
        }
    };
    if w == 0 || h == 0 || w.saturating_mul(h) > MAX_RASTER_PIXELS {
        return Err(format!("Ассет {name}: недопустимые размеры WebP {w}x{h}"));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Installed skins / packages
// ---------------------------------------------------------------------------

fn load_installed_at(root: &Path) -> Vec<SkinSummary> {
    let mut out = Vec::new();
    let Ok(rd) = fs::read_dir(root) else {
        return out;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(dir_name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if dir_name.starts_with('.') || !valid_slug(dir_name) {
            continue;
        }
        let manifest_path = path.join("skin.json");
        let Ok(text) = fs::read_to_string(&manifest_path) else {
            continue;
        };
        let Ok(manifest) = SkinManifest::from_json_str(&text) else {
            continue;
        };
        if manifest.id != dir_name {
            continue;
        }
        out.push(SkinSummary { manifest, builtin: false });
    }
    out.sort_by(|a, b| a.manifest.name.cmp(&b.manifest.name));
    out
}

pub fn list_skins() -> Vec<SkinSummary> {
    let mut out: Vec<SkinSummary> = builtin_manifests()
        .into_iter()
        .map(|manifest| SkinSummary { manifest, builtin: true })
        .collect();
    out.extend(load_installed_at(&skins_root()));
    out
}

pub fn find_skin(id: &str) -> Result<(SkinSummary, Option<PathBuf>), String> {
    find_skin_at(&skins_root(), id)
}

fn find_skin_at(root: &Path, id: &str) -> Result<(SkinSummary, Option<PathBuf>), String> {
    if is_builtin_skin(id) {
        let m = builtin_manifest_for(id)?;
        return Ok((SkinSummary { manifest: m, builtin: true }, None));
    }
    if !valid_slug(id) {
        return Err("Некорректный id шкурки".into());
    }
    let dir = root.join(id);
    let text = fs::read_to_string(dir.join("skin.json"))
        .map_err(|_| format!("Шкурка {id:?} не установлена"))?;
    let manifest = SkinManifest::from_json_str(&text)
        .map_err(|e| format!("Манифест шкурки {id:?} повреждён: {e}"))?;
    if manifest.id != id {
        return Err("id в манифесте не совпадает с каталогом".into());
    }
    Ok((SkinSummary { manifest, builtin: false }, Some(dir)))
}

pub fn catalog_json(active: &str, skin_sounds: bool, skin_volume: u8) -> Value {
    catalog_json_at(&skins_root(), active, skin_sounds, skin_volume)
}

fn catalog_json_at(root: &Path, active: &str, skin_sounds: bool, skin_volume: u8) -> Value {
    let mut skins = Vec::new();
    for m in builtin_manifests() {
        skins.push(summary_json(&m, true, active == m.id));
    }
    for item in load_installed_at(root) {
        skins.push(summary_json(&item.manifest, false, active == item.manifest.id));
    }
    let active_valid = active == DEFAULT_SKIN_ID || skins.iter().any(|s| s["id"] == active);
    json!({
        "ok": true,
        "skin_api_version": SKIN_API_VERSION,
        "active": if active_valid { active } else { DEFAULT_SKIN_ID },
        "configured": active,
        "skin_sounds": skin_sounds,
        "skin_volume": skin_volume.min(100),
        "skins": skins,
        "workshop": {
            "available": false,
            "note": "Steam Workshop UGC API подключается при сборке с AppID (docs/STEAM-WORKSHOP.md); пока доступен импорт ZIP.",
            "note_ru": "Steam Workshop UGC API подключается при сборке с AppID (docs/STEAM-WORKSHOP.md); пока доступен импорт ZIP.",
            "note_en": "Steam Workshop UGC API is enabled in builds with an AppID (docs/STEAM-WORKSHOP.md); ZIP import is available now."
        }
    })
}

fn summary_json(m: &SkinManifest, builtin: bool, active: bool) -> Value {
    json!({
        "id": m.id,
        "name": m.name,
        "version": m.version,
        "author": m.author,
        "license": m.license,
        "description_ru": m.description_ru,
        "description_en": m.description_en,
        "builtin": builtin,
        "active": active,
        "source_schema": m.source_schema,
        "schema_version": m.schema_version,
        "manifest": m,
    })
}

pub fn active_manifest_json(active: &str) -> Value {
    if active == DEFAULT_SKIN_ID {
        return json!({"ok": true, "id": DEFAULT_SKIN_ID, "active": false});
    }
    match find_skin(active) {
        Ok((summary, _)) => json!({
            "ok": true,
            "api_version": SKIN_API_VERSION,
            "id": summary.manifest.id,
            "active": true,
            "builtin": summary.builtin,
            "source_schema": summary.manifest.source_schema,
            "schema_version": summary.manifest.schema_version,
            "manifest": summary.manifest,
            "asset_base": format!("/api/skins/asset/{}", active),
        }),
        Err(_) => json!({"ok": true, "id": DEFAULT_SKIN_ID, "active": false}),
    }
}

pub fn asset_bytes(id: &str, name: &str) -> Result<(String, Vec<u8>), String> {
    asset_bytes_at(&skins_root(), id, name)
}

fn asset_bytes_at(root: &Path, id: &str, name: &str) -> Result<(String, Vec<u8>), String> {
    if !valid_slug(id) || !valid_asset_name(name) {
        return Err("Некорректный путь ассета".into());
    }
    let mime = mime_for_asset(name).ok_or_else(|| "Тип ассета не разрешён".to_string())?;
    if is_builtin_skin(id) {
        return builtin_asset(id, name).ok_or_else(|| "Ассет не найден".to_string());
    }
    let dir = root.join(id);
    let skin = find_skin_at(root, id)?.0;
    if !skin.manifest.asset_names().iter().any(|n| n == name) {
        return Err("Ассет не объявлен в манифесте".into());
    }
    let path = dir.join(name);
    let meta = fs::symlink_metadata(&path).map_err(|_| "Ассет не найден".to_string())?;
    if !meta.is_file() || meta.file_type().is_symlink() {
        return Err("Ассет не найден".into());
    }
    let bytes = fs::read(&path).map_err(|_| "Ассет не читается".to_string())?;
    if bytes.len() > MAX_SKIN_ASSET_BYTES {
        return Err("Ассет слишком большой".into());
    }
    Ok((mime.to_string(), bytes))
}

/// Result of a dry-run validation (`POST /api/skins/validate`).
#[derive(Clone, Debug)]
pub struct SkinValidation {
    pub manifest: SkinManifest,
    pub source_schema: u32,
    /// True when the input was a full ZIP package (assets checked).
    pub package: bool,
    pub assets_checked: bool,
    pub assets: Vec<String>,
}

struct ProcessedSkin {
    manifest: SkinManifest,
    original_manifest: Vec<u8>,
    assets: BTreeMap<String, Vec<u8>>,
}

/// Validates a ZIP package completely in memory (no filesystem writes):
/// ZIP limits, strict manifest parse/migration, declared-asset matching and
/// SVG/raster sanitisation.
fn process_skin_zip(bytes: &[u8]) -> Result<ProcessedSkin, String> {
    if bytes.is_empty() || bytes.len() > MAX_SKIN_ZIP_BYTES {
        return Err("ZIP пустой или больше 8 МБ".into());
    }
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| format!("Некорректный ZIP: {e}"))?;
    if archive.len() == 0 || archive.len() > MAX_SKIN_FILES + 1 {
        return Err(format!("В пакете должно быть не больше {} файлов", MAX_SKIN_FILES + 1));
    }
    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut unpacked = 0usize;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| format!("ZIP: {e}"))?;
        let raw_name = entry.name().map_err(|e| format!("ZIP имя: {e}"))?.to_string();
        if raw_name.ends_with('/') {
            return Err("Папки внутри ZIP не допускаются".into());
        }
        if raw_name.contains('\\') || raw_name.contains('/') || raw_name.contains(':') || raw_name.contains("..") {
            return Err(format!("Недопустимый путь в ZIP: {raw_name:?}"));
        }
        let name = raw_name.to_ascii_lowercase();
        if name != "skin.json" && !valid_asset_name(&name) {
            return Err(format!("Файл {name:?} не разрешён в шкурке"));
        }
        if files.contains_key(&name) {
            return Err(format!("Дубликат файла {name:?} в ZIP"));
        }
        if entry.is_dir() || entry.is_symlink() || entry.size() as usize > MAX_SKIN_ASSET_BYTES {
            return Err(format!("Файл {name:?} недопустим или слишком большой"));
        }
        let limit = if name == "skin.json" { 256 * 1024 } else { MAX_SKIN_ASSET_BYTES };
        let mut data = Vec::new();
        entry
            .by_ref()
            .take(limit as u64 + 1)
            .read_to_end(&mut data)
            .map_err(|e| format!("Ошибка чтения ZIP: {e}"))?;
        if data.len() > limit {
            return Err("Файл в ZIP больше допустимого размера".into());
        }
        unpacked = unpacked.saturating_add(data.len());
        if unpacked > MAX_SKIN_UNPACKED_BYTES {
            return Err("Распакованный пакет больше 12 МБ".into());
        }
        files.insert(name, data);
    }
    let manifest_bytes = files.remove("skin.json").ok_or_else(|| "В ZIP нет skin.json".to_string())?;
    let manifest = SkinManifest::from_json_bytes(&manifest_bytes)?;
    if is_builtin_skin(&manifest.id) {
        return Err("id встроенной шкурки нельзя переопределить".into());
    }
    let declared = manifest.asset_names();
    for name in &declared {
        if !files.contains_key(name) {
            return Err(format!("В пакете нет объявленного ассета {name:?}"));
        }
    }
    for name in files.keys() {
        if !declared.iter().any(|d| d == name) {
            return Err(format!("Файл {name:?} не используется в манифесте"));
        }
    }
    // Validate and sanitize every asset before touching the skins directory.
    let mut processed: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for name in &declared {
        let data = files.get(name).expect("checked above");
        if name.ends_with(".svg") {
            let clean = sanitize_svg(data)?;
            processed.insert(name.clone(), clean.into_bytes());
        } else {
            validate_raster(name, data)?;
            processed.insert(name.clone(), data.clone());
        }
    }
    Ok(ProcessedSkin {
        manifest,
        original_manifest: manifest_bytes,
        assets: processed,
    })
}

/// Dry-run validation of a skin package (ZIP) or raw `skin.json` body.
pub fn validate_skin_package(bytes: &[u8]) -> Result<SkinValidation, String> {
    if bytes.is_empty() {
        return Err("Пустое тело: ожидается ZIP шкурки или skin.json".into());
    }
    if bytes.len() >= 4 && &bytes[..4] == b"PK\x03\x04" {
        let processed = process_skin_zip(bytes)?;
        let assets = processed.manifest.asset_names();
        Ok(SkinValidation {
            source_schema: processed.manifest.source_schema,
            package: true,
            assets_checked: true,
            assets,
            manifest: processed.manifest,
        })
    } else {
        if bytes.len() > 512 * 1024 {
            return Err("skin.json больше 512 КБ".into());
        }
        let manifest = SkinManifest::from_json_bytes(bytes)?;
        if is_builtin_skin(&manifest.id) {
            return Err("id встроенной шкурки нельзя переопределить".into());
        }
        let assets = manifest.asset_names();
        Ok(SkinValidation {
            source_schema: manifest.source_schema,
            package: false,
            assets_checked: false,
            assets,
            manifest,
        })
    }
}

fn count_installed_skins(root: &Path) -> usize {
    let Ok(rd) = fs::read_dir(root) else {
        return 0;
    };
    rd.flatten()
        .filter(|entry| {
            let path = entry.path();
            path.is_dir() && path.join("skin.json").is_file()
        })
        .count()
}

pub fn import_zip(bytes: &[u8]) -> Result<SkinManifest, String> {
    import_zip_at(&skins_root(), bytes)
}

fn import_zip_at(root: &Path, bytes: &[u8]) -> Result<SkinManifest, String> {
    let processed = process_skin_zip(bytes)?;
    let manifest = processed.manifest;
    let target = root.join(&manifest.id);
    if !target.exists() && count_installed_skins(root) >= MAX_INSTALLED_SKINS {
        return Err(format!("Установлено максимум {MAX_INSTALLED_SKINS} шкурок; удалите лишние"));
    }
    fs::create_dir_all(root).map_err(|e| format!("Каталог шкурок недоступен: {e}"))?;
    let temp = root.join(format!(".tmp-{}-{}", manifest.id, std::process::id()));
    let backup = root.join(format!(".old-{}-{}", manifest.id, std::process::id()));
    let _ = fs::remove_dir_all(&temp);
    let _ = fs::remove_dir_all(&backup);
    fs::create_dir_all(&temp).map_err(|e| format!("Временный каталог: {e}"))?;
    let write_result = (|| -> Result<(), String> {
        // Keep the original manifest bytes untouched (v1 stays v1 on disk;
        // the API normalises/migrates it to v2 in memory).
        fs::write(temp.join("skin.json"), &processed.original_manifest)
            .map_err(|e| format!("запись skin.json: {e}"))?;
        for (name, data) in &processed.assets {
            fs::write(temp.join(name), data).map_err(|e| format!("запись {name}: {e}"))?;
        }
        Ok(())
    })();
    if let Err(e) = write_result {
        let _ = fs::remove_dir_all(&temp);
        return Err(e);
    }
    if target.exists() {
        fs::rename(&target, &backup).map_err(|e| format!("Замена шкурки: {e}"))?;
    }
    if let Err(e) = fs::rename(&temp, &target) {
        let _ = fs::rename(&backup, &target);
        let _ = fs::remove_dir_all(&temp);
        return Err(format!("Установка шкурки: {e}"));
    }
    let _ = fs::remove_dir_all(&backup);
    Ok(manifest)
}

pub fn delete_skin(id: &str) -> Result<(), String> {
    delete_skin_at(&skins_root(), id)
}

fn delete_skin_at(root: &Path, id: &str) -> Result<(), String> {
    if id == DEFAULT_SKIN_ID || is_builtin_skin(id) {
        return Err("Встроенную шкурку удалить нельзя".into());
    }
    if !valid_slug(id) {
        return Err("Некорректный id шкурки".into());
    }
    let dir = root.join(id);
    if !dir.is_dir() {
        return Err("Шкурка не установлена".into());
    }
    fs::remove_dir_all(&dir).map_err(|e| format!("Удаление шкурки: {e}"))
}

// ---------------------------------------------------------------------------
// Audio Engine soundscape for skins (original procedural sounds)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkinSoundKind {
    Ambient,
    AmbientStop,
    Splash,
    PowerOn,
    PowerOff,
    Click,
    Hover,
    Transition,
    Error,
    Spatial,
    Focus,
    Toggle,
    Confirm,
    Back,
    TileOpen,
    TileClose,
    DialogOpen,
    DialogClose,
    SuspendDown,
    ResumeUp,
}

impl SkinSoundKind {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "ambient" => Some(Self::Ambient),
            "ambient-stop" | "ambient_stop" => Some(Self::AmbientStop),
            "splash" => Some(Self::Splash),
            "power-on" | "power_on" => Some(Self::PowerOn),
            "power-off" | "power_off" => Some(Self::PowerOff),
            "click" => Some(Self::Click),
            "hover" => Some(Self::Hover),
            "transition" => Some(Self::Transition),
            "error" => Some(Self::Error),
            "spatial" => Some(Self::Spatial),
            "focus" => Some(Self::Focus),
            "toggle" => Some(Self::Toggle),
            "confirm" => Some(Self::Confirm),
            "back" => Some(Self::Back),
            "tile-open" => Some(Self::TileOpen),
            "tile-close" => Some(Self::TileClose),
            "dialog-open" => Some(Self::DialogOpen),
            "dialog-close" => Some(Self::DialogClose),
            "suspend-down" => Some(Self::SuspendDown),
            "resume-up" => Some(Self::ResumeUp),
            _ => None,
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::Ambient => "ambient",
            Self::AmbientStop => "ambient-stop",
            Self::Splash => "splash",
            Self::PowerOn => "power-on",
            Self::PowerOff => "power-off",
            Self::Click => "click",
            Self::Hover => "hover",
            Self::Transition => "transition",
            Self::Error => "error",
            Self::Spatial => "spatial",
            Self::Focus => "focus",
            Self::Toggle => "toggle",
            Self::Confirm => "confirm",
            Self::Back => "back",
            Self::TileOpen => "tile-open",
            Self::TileClose => "tile-close",
            Self::DialogOpen => "dialog-open",
            Self::DialogClose => "dialog-close",
            Self::SuspendDown => "suspend-down",
            Self::ResumeUp => "resume-up",
        }
    }
}

/// Resolves the audio style a skin declares for a soundscape event.
/// `None` means "no skin style" (default Audio Engine timbre) ? UI and
/// spatial sounds always use the shared timbre, as do skins without audio.
pub fn sound_style_for(active: &str, kind: SkinSoundKind) -> Option<String> {
    if active == DEFAULT_SKIN_ID {
        return None;
    }
    let manifest = if is_builtin_skin(active) {
        builtin_manifest_for(active).ok()?
    } else {
        find_skin(active).ok()?.0.manifest
    };
    let audio = manifest.audio?;
    if !audio.enabled {
        return None;
    }
    let style = match kind {
        SkinSoundKind::Ambient => audio.ambient?,
        SkinSoundKind::Splash => audio.splash?,
        SkinSoundKind::PowerOn => audio.power_on?,
        SkinSoundKind::PowerOff => audio.power_off?,
        _ => return None,
    };
    Some(style)
}

const SKIN_SOUND_RATE: u32 = 48_000;

struct Rng(u64);
impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed ^ 0x9E37_79B9_7F4A_7C15)
    }
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn unit(&mut self) -> f32 {
        ((self.next() >> 40) as f32) / ((1u64 << 24) as f32)
    }
    fn signed(&mut self) -> f32 {
        self.unit() * 2.0 - 1.0
    }
}

fn pan_gains(pan: f32) -> (f32, f32) {
    let p = (pan.clamp(-1.0, 1.0) + 1.0) * std::f32::consts::FRAC_PI_4;
    (p.cos(), p.sin())
}

fn wave_sample(wave: u8, phase: f32) -> f32 {
    let p = phase - phase.floor();
    match wave {
        0 => (std::f32::consts::TAU * p).sin(),
        1 => 1.0 - 4.0 * (p - 0.5).abs(),
        2 => 2.0 * p - 1.0,
        3 => if p < 0.5 { 0.8 } else { -0.8 },
        4 => (std::f32::consts::TAU * p).sin() + 0.35 * (std::f32::consts::TAU * p * 2.01).sin(),
        _ => (std::f32::consts::TAU * p).sin(),
    }
}

#[allow(clippy::too_many_arguments)]
fn add_tone(
    out: &mut [f32],
    frames: usize,
    rate: u32,
    start_sec: f32,
    dur_sec: f32,
    f0: f32,
    f1: f32,
    amp: f32,
    pan: f32,
    wave: u8,
    attack_sec: f32,
    release_sec: f32,
) {
    if dur_sec <= 0.0 || amp <= 0.0 || frames == 0 {
        return;
    }
    let start = (start_sec.max(0.0) * rate as f32).round() as usize;
    let total = (dur_sec * rate as f32).round().max(1.0) as usize;
    let attack = (attack_sec.max(0.0005) * rate as f32).round().max(1.0) as usize;
    let release = (release_sec.max(0.0005) * rate as f32).round().max(1.0) as usize;
    let (gl, gr) = pan_gains(pan);
    let mut phase = 0.0f32;
    for i in 0..total {
        let idx = start + i;
        if idx >= frames {
            break;
        }
        let t = i as f32 / total as f32;
        let freq = if f1 > 0.0 && f0 > 0.0 {
            f0 * (f1 / f0).powf(t)
        } else {
            f0
        };
        phase += freq / rate as f32;
        let mut env = 1.0f32;
        if i < attack {
            env *= i as f32 / attack as f32;
        }
        if i + release > total {
            let left = total.saturating_sub(i);
            env *= left as f32 / release as f32;
        }
        let s = wave_sample(wave, phase) * amp * env;
        out[idx * 2] += s * gl;
        out[idx * 2 + 1] += s * gr;
    }
}

fn add_noise_bed(
    out: &mut [f32],
    frames: usize,
    _rate: u32,
    amp: f32,
    seed: u64,
    loop_periodic: bool,
) {
    if frames == 0 || amp <= 0.0 {
        return;
    }
    let mut rng = Rng::new(seed);
    let mut lp_l = 0.0f32;
    let mut lp_r = 0.0f32;
    let alpha = 0.055f32;
    for i in 0..frames {
        let t = i as f32 / frames as f32;
        let env = if loop_periodic {
            let s = (std::f32::consts::TAU * 2.0 * t).sin();
            s * s
        } else {
            let edge = 0.12f32;
            (t / edge).min(1.0).min(((1.0 - t) / edge).max(0.0))
        };
        lp_l += alpha * (rng.signed() - lp_l);
        lp_r += alpha * (rng.signed() - lp_r);
        out[i * 2] += lp_l * amp * env;
        out[i * 2 + 1] += lp_r * amp * env;
    }
}

fn finalize_sound(samples: Vec<f32>, gain: f32) -> Result<AudioBuffer, String> {
    let frames = samples.len() / 2;
    if frames == 0 {
        return Err("Пустой звук".into());
    }
    let mut clean = samples;
    for s in &mut clean {
        if !s.is_finite() {
            *s = 0.0;
        }
    }
    let raw = AudioBuffer::stereo(SKIN_SOUND_RATE, clean).map_err(|e| e.to_string())?;
    let mastered = Limiter::safe_master()
        .process(&raw, gain)
        .map_err(|e| e.to_string())?;
    Ok(mastered)
}

/// Renders an original skin sound offline with the Audio Engine primitives.
pub fn render_skin_sound(kind: SkinSoundKind, pan: f32) -> Result<AudioBuffer, String> {
    render_skin_sound_styled(kind, pan, None)
}

/// Like [`render_skin_sound`], with an optional manifest audio style
/// (`vice-sunset`, `aurora-flow`, `aurora-splash`, …). Unknown styles fail closed.
pub fn render_skin_sound_styled(
    kind: SkinSoundKind,
    pan: f32,
    style: Option<&str>,
) -> Result<AudioBuffer, String> {
    let style = style.map(str::trim).filter(|s| !s.is_empty());
    if let Some(s) = style {
        if !AUDIO_STYLES.contains(&s) && !AUDIO_SONG_STYLES.contains(&s) {
            return Err(format!("Неизвестный стиль звука шкурки {s:?}"));
        }
    }
    match (kind, style) {
        (SkinSoundKind::Ambient, Some("aurora-flow")) => render_aurora_ambient(),
        (SkinSoundKind::Splash, Some("aurora-splash")) => render_aurora_splash(pan),
        (SkinSoundKind::PowerOn, Some("aurora-power-on")) => render_aurora_power_on(pan),
        (SkinSoundKind::PowerOff, Some("aurora-power-off")) => render_aurora_power_off(pan),
        _ => render_skin_sound_vice(kind, pan),
    }
}

fn render_skin_sound_vice(kind: SkinSoundKind, pan: f32) -> Result<AudioBuffer, String> {
    let rate = SKIN_SOUND_RATE;
    let pan = if pan.is_finite() { pan.clamp(-1.0, 1.0) } else { 0.0 };
    match kind {
        SkinSoundKind::AmbientStop => Err("ambient-stop останавливает эмбиент".into()),
        SkinSoundKind::Click
        | SkinSoundKind::Hover
        | SkinSoundKind::Spatial
        | SkinSoundKind::Focus
        | SkinSoundKind::Toggle
        | SkinSoundKind::Confirm
        | SkinSoundKind::Back
        | SkinSoundKind::TileOpen
        | SkinSoundKind::TileClose
        | SkinSoundKind::DialogOpen
        | SkinSoundKind::DialogClose
        | SkinSoundKind::SuspendDown
        | SkinSoundKind::ResumeUp => {
            let short = matches!(kind, SkinSoundKind::Hover | SkinSoundKind::Focus);
            let frames = (if short { 0.07 } else { 0.11 } * rate as f32) as usize;
            let mut out = vec![0.0f32; frames * 2];
            let (f0, f1, amp) = match kind {
                SkinSoundKind::Hover | SkinSoundKind::Focus => (1320.0, 1560.0, 0.09),
                SkinSoundKind::Spatial => (740.0, 990.0, 0.16),
                SkinSoundKind::Toggle => (660.0, 990.0, 0.14),
                SkinSoundKind::Confirm
                | SkinSoundKind::TileOpen
                | SkinSoundKind::DialogOpen
                | SkinSoundKind::ResumeUp => (660.0, 1320.0, 0.16),
                SkinSoundKind::Back
                | SkinSoundKind::TileClose
                | SkinSoundKind::DialogClose
                | SkinSoundKind::SuspendDown => (1320.0, 440.0, 0.15),
                _ => (880.0, 1320.0, 0.18),
            };
            add_tone(&mut out, frames, rate, 0.0, if short { 0.06 } else { 0.085 }, f0, f1, amp, pan, 4, 0.002, 0.06);
            let top = (f1 * 1.5).min(3200.0);
            add_tone(&mut out, frames, rate, 0.0, 0.035, top, top, amp * 0.25, pan, 0, 0.001, 0.025);
            finalize_sound(out, 0.8)
        }
        SkinSoundKind::Transition => {
            let frames = (0.55 * rate as f32) as usize;
            let mut out = vec![0.0f32; frames * 2];
            for (i, f) in [523.25f32, 659.25, 783.99, 1046.5].iter().enumerate() {
                add_tone(&mut out, frames, rate, i as f32 * 0.075, 0.28, *f, *f, 0.11, pan * 0.6 + (i as f32 - 1.5) * 0.2, 4, 0.004, 0.22);
            }
            finalize_sound(out, 0.8)
        }
        SkinSoundKind::Error => {
            let frames = (0.3 * rate as f32) as usize;
            let mut out = vec![0.0f32; frames * 2];
            add_tone(&mut out, frames, rate, 0.0, 0.12, 196.0, 170.0, 0.16, pan, 3, 0.004, 0.06);
            add_tone(&mut out, frames, rate, 0.13, 0.12, 164.0, 140.0, 0.15, pan, 3, 0.004, 0.06);
            finalize_sound(out, 0.8)
        }
        SkinSoundKind::PowerOn => {
            let frames = (1.25 * rate as f32) as usize;
            let mut out = vec![0.0f32; frames * 2];
            add_tone(&mut out, frames, rate, 0.0, 0.8, 70.0, 520.0, 0.14, 0.0, 2, 0.08, 0.3);
            for (i, f) in [220.0f32, 277.18, 329.63, 440.0].iter().enumerate() {
                add_tone(&mut out, frames, rate, 0.12 + i as f32 * 0.03, 0.75, *f, *f * 1.002, 0.07, (i as f32 - 1.5) * 0.25, 1, 0.12, 0.45);
            }
            add_tone(&mut out, frames, rate, 0.62, 0.5, 880.0, 880.0, 0.12, 0.2, 4, 0.004, 0.42);
            add_tone(&mut out, frames, rate, 0.72, 0.42, 1318.5, 1318.5, 0.075, -0.2, 4, 0.004, 0.36);
            finalize_sound(out, 0.85)
        }
        SkinSoundKind::PowerOff => {
            let frames = (1.05 * rate as f32) as usize;
            let mut out = vec![0.0f32; frames * 2];
            add_tone(&mut out, frames, rate, 0.0, 0.8, 600.0, 70.0, 0.15, 0.0, 1, 0.01, 0.5);
            add_tone(&mut out, frames, rate, 0.0, 0.9, 90.0, 42.0, 0.16, 0.0, 0, 0.01, 0.7);
            add_tone(&mut out, frames, rate, 0.0, 0.25, 330.0, 220.0, 0.07, 0.15, 4, 0.005, 0.2);
            finalize_sound(out, 0.8)
        }
        SkinSoundKind::Splash => {
            let frames = (3.6 * rate as f32) as usize;
            let mut out = vec![0.0f32; frames * 2];
            let chords: [&[f32]; 4] = [
                &[174.61, 220.0, 261.63, 329.63],
                &[233.08, 293.66, 349.23, 440.0],
                &[261.63, 329.63, 392.0, 493.88],
                &[174.61, 220.0, 261.63, 392.0],
            ];
            for (c, notes) in chords.iter().enumerate() {
                for (n, f) in notes.iter().enumerate() {
                    add_tone(&mut out, frames, rate, c as f32 * 0.82, 0.95, *f, *f, 0.05, (n as f32 - 1.5) * 0.3, 1, 0.16, 0.35);
                }
            }
            let arp = [349.23f32, 392.0, 440.0, 523.25, 587.33, 698.46, 783.99, 880.0, 1046.5, 1174.66, 1396.91, 1567.98];
            for (i, f) in arp.iter().enumerate() {
                add_tone(&mut out, frames, rate, 0.08 + i as f32 * 0.19, 0.42, *f, *f, 0.085, ((i as f32 * 0.7) % 1.6) - 0.8, 4, 0.004, 0.34);
            }
            add_tone(&mut out, frames, rate, 0.0, 2.8, 55.0, 110.0, 0.12, 0.0, 0, 0.6, 1.2);
            add_tone(&mut out, frames, rate, 2.35, 0.9, 1760.0, 1760.0, 0.065, 0.25, 4, 0.004, 0.8);
            add_tone(&mut out, frames, rate, 2.5, 0.8, 2217.46, 2217.46, 0.05, -0.25, 4, 0.004, 0.7);
            finalize_sound(out, 0.9)
        }
        SkinSoundKind::Ambient => {
            // 8 bars at 96 BPM = 20 s seamless loop: pads + soft arpeggio + ocean noise.
            let loop_frames = (8.0 * 4.0 * 60.0 / 96.0 * rate as f32).round() as usize;
            let mut out = vec![0.0f32; loop_frames * 2];
            let chords: [&[f32]; 4] = [
                &[174.61, 220.0, 261.63, 329.63],
                &[146.83, 174.61, 220.0, 261.63],
                &[233.08, 293.66, 349.23, 440.0],
                &[130.81, 164.81, 196.0, 220.0],
            ];
            let sec_per_chord = 5.0f32;
            for (c, notes) in chords.iter().enumerate() {
                let start = c as f32 * sec_per_chord;
                for (n, f) in notes.iter().enumerate() {
                    let mut temp = vec![0.0f32; out.len()];
                    add_tone(&mut temp, loop_frames, rate, 0.0, sec_per_chord - 0.1, *f, *f, 0.055, (n as f32 - 1.5) * 0.35, 1, 0.45, 1.2);
                    let offset = (start * rate as f32).round() as usize;
                    for i in 0..loop_frames {
                        let src = i;
                        if temp[src * 2] != 0.0 || temp[src * 2 + 1] != 0.0 {
                            let dst = (offset + i) % loop_frames;
                            out[dst * 2] += temp[src * 2];
                            out[dst * 2 + 1] += temp[src * 2 + 1];
                        }
                    }
                }
                add_tone(&mut out, loop_frames, rate, start, sec_per_chord - 0.2, notes[0] * 0.5, notes[0] * 0.5, 0.065, 0.0, 0, 0.3, 1.0);
                // Gentle arpeggio, 8 eighth notes per chord (8th at 96 BPM = 0.3125 s).
                for step in 0..8 {
                    let f = notes[step % notes.len()] * if step >= 4 { 2.0 } else { 1.0 };
                    let t = start + step as f32 * 0.3125;
                    let pan = if step % 2 == 0 { -0.35 } else { 0.35 };
                    add_tone(&mut out, loop_frames, rate, t, 0.32, f, f, 0.032, pan, 4, 0.005, 0.26);
                }
            }
            add_noise_bed(&mut out, loop_frames, rate, 0.055, 0x5649_4345, true);
            finalize_sound(out, 0.85)
        }
    }
}

fn render_aurora_ambient() -> Result<AudioBuffer, String> {
    let rate = SKIN_SOUND_RATE;
    let loop_frames = (8.0 * 4.0 * 60.0 / 96.0 * rate as f32).round() as usize;
    let mut out = vec![0.0f32; loop_frames * 2];
    let chords: [&[f32]; 4] = [
        &[261.63, 329.63, 392.0, 493.88],
        &[220.0, 261.63, 329.63, 392.0],
        &[174.61, 220.0, 261.63, 329.63],
        &[196.0, 246.94, 293.66, 329.63],
    ];
    let sec_per_chord = 5.0f32;
    for (c, notes) in chords.iter().enumerate() {
        let start = c as f32 * sec_per_chord;
        for (n, f) in notes.iter().enumerate() {
            let mut temp = vec![0.0f32; out.len()];
            add_tone(&mut temp, loop_frames, rate, 0.0, sec_per_chord - 0.1, *f, *f, 0.034, (n as f32 - 1.5) * 0.38, 4, 0.55, 1.3);
            let offset = (start * rate as f32).round() as usize;
            for i in 0..loop_frames {
                if temp[i * 2] != 0.0 || temp[i * 2 + 1] != 0.0 {
                    let dst = (offset + i) % loop_frames;
                    out[dst * 2] += temp[i * 2];
                    out[dst * 2 + 1] += temp[i * 2 + 1];
                }
            }
        }
        let sub = notes[0] * 0.5;
        add_tone(&mut out, loop_frames, rate, start, sec_per_chord - 0.2, sub, sub, 0.055, 0.0, 0, 0.35, 1.1);
        for step in 0..8 {
            let f = notes[(step + c) % notes.len()] * if step % 4 == 3 { 4.0 } else { 2.0 };
            let t = start + step as f32 * 0.3125;
            let pan = if step % 2 == 0 { -0.45 } else { 0.45 };
            add_tone(&mut out, loop_frames, rate, t, 0.4, f, f, 0.022, pan, 4, 0.004, 0.34);
        }
        // Two glassy high sparkles per chord.
        for (k, mul) in [1.0f32, 1.5].iter().enumerate() {
            let f = notes[notes.len() - 1] * 4.0 * mul;
            add_tone(&mut out, loop_frames, rate, start + 1.25 + k as f32 * 2.1, 0.42, f, f, 0.014, if k == 0 { 0.55 } else { -0.55 }, 4, 0.004, 0.36);
        }
    }
    add_noise_bed(&mut out, loop_frames, rate, 0.04, 0x4155_524F, true);
    finalize_sound(out, 0.85)
}

fn render_aurora_splash(pan: f32) -> Result<AudioBuffer, String> {
    let rate = SKIN_SOUND_RATE;
    let frames = (3.4 * rate as f32) as usize;
    let mut out = vec![0.0f32; frames * 2];
    for (n, f) in [261.63f32, 329.63, 392.0, 493.88, 587.33].iter().enumerate() {
        add_tone(&mut out, frames, rate, 0.0, 2.9, *f, *f, 0.042, (n as f32 - 2.0) * 0.26, 1, 0.35, 1.2);
    }
    let arp = [523.25f32, 659.25, 783.99, 987.77, 1174.66, 1318.51, 1567.98, 1975.53, 2349.32];
    for (i, f) in arp.iter().enumerate() {
        add_tone(&mut out, frames, rate, 0.06 + i as f32 * 0.165, 0.5, *f, *f, 0.07, pan * 0.4 + if i % 2 == 0 { -0.35 } else { 0.35 }, 4, 0.003, 0.4);
    }
    add_tone(&mut out, frames, rate, 0.0, 2.6, 60.0, 110.0, 0.09, 0.0, 0, 0.6, 1.2);
    add_tone(&mut out, frames, rate, 2.15, 0.85, 2637.02, 2637.02, 0.045, 0.3, 4, 0.003, 0.75);
    add_tone(&mut out, frames, rate, 2.3, 0.75, 3135.96, 3135.96, 0.03, -0.3, 4, 0.003, 0.65);
    finalize_sound(out, 0.9)
}

fn render_aurora_power_on(pan: f32) -> Result<AudioBuffer, String> {
    let rate = SKIN_SOUND_RATE;
    let frames = (1.25 * rate as f32) as usize;
    let mut out = vec![0.0f32; frames * 2];
    for (i, f) in [392.0f32, 523.25, 659.25, 783.99, 1046.5].iter().enumerate() {
        add_tone(&mut out, frames, rate, i as f32 * 0.065, 0.62, *f, *f * 1.002, 0.075, pan * 0.3 + (i as f32 - 2.0) * 0.18, 4, 0.005, 0.5);
    }
    add_tone(&mut out, frames, rate, 0.0, 0.85, 80.0, 420.0, 0.08, 0.0, 1, 0.12, 0.4);
    for (n, f) in [130.81f32, 164.81, 196.0, 261.63].iter().enumerate() {
        add_tone(&mut out, frames, rate, 0.12, 0.8, *f, *f, 0.05, (n as f32 - 1.5) * 0.25, 0, 0.2, 0.5);
    }
    finalize_sound(out, 0.85)
}

fn render_aurora_power_off(pan: f32) -> Result<AudioBuffer, String> {
    let rate = SKIN_SOUND_RATE;
    let frames = (1.05 * rate as f32) as usize;
    let mut out = vec![0.0f32; frames * 2];
    for (i, f) in [1046.5f32, 783.99, 659.25, 523.25, 392.0].iter().enumerate() {
        add_tone(&mut out, frames, rate, i as f32 * 0.09, 0.5, *f, *f * 0.998, 0.07, pan * 0.3 + (2.0 - i as f32) * 0.18, 4, 0.004, 0.42);
    }
    add_tone(&mut out, frames, rate, 0.0, 0.9, 90.0, 42.0, 0.12, 0.0, 0, 0.02, 0.7);
    finalize_sound(out, 0.8)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("dsm_skins_test_{tag}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn test_skin_json(id: &str) -> String {
        format!(
            r##"{{
              "schema_version":1,"id":"{id}","name":"Test Skin","version":"1.0.0","author":"QA","license":"MIT",
              "palette":{{"bg":"#101020","bg2":"#202040","surface":"#181830","accent":"#FF7EB6","accent2":"#5CE1E6","text":"#FFFFFF","muted":"#CCCCCC","glow":"#FFAA88"}},
              "layers":[{{"id":"sky","kind":"sky","depth":0.1,"opacity":1.0,"speed":0.4,"color_a":"#223355","color_b":"#FFAA88"}}],
              "reactions":[{{"trigger":"button-any","effect":"ripple","strength":0.8}}]
            }}"##
        )
    }

    fn make_zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut out);
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            for (name, data) in files {
                writer.start_file(*name, opts).unwrap();
                std::io::Write::write_all(&mut writer, data).unwrap();
            }
            writer.finish().unwrap();
        }
        out.into_inner()
    }

    #[test]
    fn builtin_manifest_is_valid_and_original_assets_are_safe() {
        let all = builtin_manifests();
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].id, "vice-pastel");
        assert_eq!(all[1].id, "aurora-glass");
        assert_eq!(all[2].id, "liquid-glass");
        for m in &all {
            if m.id == "liquid-glass" {
                assert_eq!(m.renderer, SkinRenderer::Vector3d);
                assert!(m.scene.is_some(), "liquid-glass scene");
            } else {
                assert!(m.layers.len() >= 8, "{}", m.id);
            }
            assert!(m.audio.is_some(), "{}", m.id);
            for name in m.asset_names() {
                let (_, bytes) = builtin_asset(&m.id, &name).expect("builtin asset");
                let clean = sanitize_svg(&bytes).expect("builtin svg sanitises");
                assert!(clean.contains("<svg"));
            }
        }
        let v = builtin_manifest().unwrap();
        assert_eq!(v.id, BUILTIN_SKIN_ID);
    }

    #[test]
    fn scene_v3_validates_strictly_and_rejects_unsafe_fields() {
        // Valid v3 scene with no CSS layers is allowed; built-in passes.
        let ok = builtin_manifest_for("liquid-glass").expect("liquid-glass valid");
        assert_eq!(ok.schema_version, 3);
        assert_eq!(ok.source_schema, 3);
        assert_eq!(ok.renderer, SkinRenderer::Vector3d);
        assert!(ok.asset_names().is_empty());

        let base = r##"{
          "schema_version":3,"id":"qa-v3","name":"QA V3","version":"1.0.0","author":"QA","license":"MIT",
          "palette":{"bg":"#0B1026","bg2":"#151B3D","surface":"#141A38","accent":"#7BD8F5","accent2":"#B79CFF","text":"#F4F8FF","muted":"#C2D0E8","glow":"#9BFFD6"},
          "renderer":"vector3d","layers":[],"reactions":[],
          "scene":{"camera":{"fov_deg":45,"position":[0,0,5],"target":[0,0,0]},"materials":{"neon":{"type":"neon","color":"#7BD8F5","intensity":1.2}},
            "nodes":[{"id":"sky","type":"gradient","rect":[-2,-1,2,1],"z":-8,"colors":["#0B1026","#151B3D"]}],
            "timelines":{},"reactions":[]}
        }"##;
        let m = SkinManifest::from_json_str(base).expect("valid v3");
        assert_eq!(m.schema_version, 3);
        // v1/v2 still work and reject v3 fields.
        assert!(SkinManifest::from_json_str(&base.replace("\"schema_version\":3", "\"schema_version\":2")).is_err());
        // Unknown top-level field / script is rejected.
        assert!(SkinManifest::from_json_str(&base.replace("\"renderer\":\"vector3d\"", "\"renderer\":\"vector3d\",\"script\":\"alert(1)\"")).is_err());
        // Bad node kind, external asset, path with script chars, too many particles, unknown material.
        let bad_cases = [
            base.replace("\"type\":\"gradient\"", "\"type\":\"shader\""),
            base.replace("\"rect\":[-2,-1,2,1]", "\"rect\":[-2,-1,2,1],\"asset\":\"../evil.svg\""),
            base.replace(
                "\"type\":\"gradient\",\"rect\":[-2,-1,2,1],\"z\":-8,\"colors\":[\"#0B1026\",\"#151B3D\"]",
                "\"type\":\"path\",\"z\":-8,\"d\":\"M0 0 <script>\"",
            ),
            base.replace("\"type\":\"gradient\"", "\"type\":\"particles3d\",\"count\":200,\"box\":[3,2,3]"),
            base.replace("\"material\":\"m\"", "\"material\":\"m\"").replace("\"z\":-8", "\"z\":-8,\"material\":\"missing\""),
        ];
        for (i, bad) in bad_cases.iter().enumerate() {
            assert!(SkinManifest::from_json_str(bad).is_err(), "case {i} must be rejected");
        }
        // Unsafe scene reaction effect and external URL-like path are rejected.
        let bad_react = base.replace("\"reactions\":[]}\n        }", "\"reactions\":[{\"trigger\":\"click\",\"effect\":\"eval\",\"target\":\"sky\"}]}\n        }");
        let _ = bad_react; // covered by type allowlist test above via effect check below
        let bad_scene_react = base.replace("\"reactions\":[]", "\"reactions\":[{\"trigger\":\"click\",\"effect\":\"eval\",\"target\":\"sky\"}]");
        assert!(SkinManifest::from_json_str(&bad_scene_react).is_err());
    }

    #[test]
    fn svg_sanitiser_rejects_dangerous_payloads_and_accepts_safe_svg() {
        let good = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><defs><linearGradient id="g"><stop offset="0" stop-color="#fff"/></linearGradient></defs><rect width="10" height="10" fill="url(#g)"/></svg>"##;
        assert!(sanitize_svg(good).is_ok());
        for bad in [
            r#"<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>"#,
            r#"<svg xmlns="http://www.w3.org/2000/svg"><rect onload="alert(1)"/></svg>"#,
            r#"<svg xmlns="http://www.w3.org/2000/svg"><foreignObject><body/></foreignObject></svg>"#,
            r#"<!DOCTYPE svg [<!ENTITY x "y">]><svg xmlns="http://www.w3.org/2000/svg"/> "#,
            r#"<svg xmlns="http://www.w3.org/2000/svg"><image href="https://evil.example/x.png"/></svg>"#,
            r#"<svg xmlns="http://www.w3.org/2000/svg"><rect style="fill:url(https://evil)"/></svg>"#,
        ] {
            assert!(sanitize_svg(bad.as_bytes()).is_err(), "must reject: {bad}");
        }
    }

    #[test]
    fn import_roundtrip_catalog_asset_and_delete() {
        let root = temp_root("import");
        let manifest = test_skin_json("qa-skin");
        let zip_bytes = make_zip(&[("skin.json", manifest.as_bytes())]);
        let m = import_zip_at(&root, &zip_bytes).unwrap();
        assert_eq!(m.id, "qa-skin");
        let cat = catalog_json_at(&root, "qa-skin", true, 60);
        assert_eq!(cat["active"], "qa-skin");
        assert!(cat["skins"].as_array().unwrap().iter().any(|s| s["id"] == "qa-skin" && s["active"] == true));
        assert!(asset_bytes_at(&root, "qa-skin", "palms.svg").is_err());
        let (_, icon) = builtin_asset(BUILTIN_SKIN_ID, "palms.svg").unwrap();
        assert_eq!(asset_bytes_at(&root, BUILTIN_SKIN_ID, "palms.svg").unwrap().1, icon);
        delete_skin_at(&root, "qa-skin").unwrap();
        assert!(find_skin_at(&root, "qa-skin").is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn import_rejects_zip_slip_executables_and_bad_svg() {
        let root = temp_root("badzip");
        let manifest = test_skin_json("bad-skin");
        let cases: Vec<Vec<(&str, Vec<u8>)>> = vec![
            vec![("skin.json", manifest.clone().into_bytes()), ("../evil.txt", b"x".to_vec())],
            vec![("skin.json", manifest.clone().into_bytes()), ("payload.exe", b"MZ".to_vec())],
            vec![("skin.json", manifest.clone().into_bytes()), ("bad.svg", b"<svg><script>alert(1)</script></svg>".to_vec())],
            vec![("skin.json", b"{}".to_vec())],
        ];
        for files in cases {
            let refs: Vec<(&str, &[u8])> = files.iter().map(|(n, d)| (*n, d.as_slice())).collect();
            assert!(import_zip_at(&root, &make_zip(&refs)).is_err());
        }
        assert!(!root.join("bad-skin").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn skin_sounds_are_deterministic_and_bounded() {
        for kind in [
            SkinSoundKind::Click,
            SkinSoundKind::Hover,
            SkinSoundKind::Transition,
            SkinSoundKind::Error,
            SkinSoundKind::PowerOn,
            SkinSoundKind::PowerOff,
            SkinSoundKind::Splash,
            SkinSoundKind::Spatial,
        ] {
            let a = render_skin_sound(kind, 0.35).unwrap();
            let b = render_skin_sound(kind, 0.35).unwrap();
            assert_eq!(a.samples(), b.samples(), "{} must be deterministic", kind.id());
            assert_eq!(a.sample_rate(), SKIN_SOUND_RATE);
            assert_eq!(a.channels(), 2);
            assert!(a.duration_seconds() > 0.04 && a.duration_seconds() < 5.0, "{}", kind.id());
            assert!(a.peak() > 0.01 && a.peak() <= 0.98, "{} peak {}", kind.id(), a.peak());
            assert!(a.samples().iter().all(|s| s.is_finite()));
        }
        let a1 = render_skin_sound(SkinSoundKind::Ambient, 0.0).unwrap();
        let a2 = render_skin_sound(SkinSoundKind::Ambient, 0.0).unwrap();
        assert_eq!(a1.samples(), a2.samples());
        assert!((a1.duration_seconds() - 20.0).abs() < 0.02);
        assert!(a1.peak() > 0.02 && a1.peak() <= 0.98);
        // Loop seam: both ends are finite and quiet-enough, no NaN.
        let s = a1.samples();
        assert!(s[0].abs() < 0.5 && s[1].abs() < 0.5);
        assert!(s[s.len() - 2].abs() < 0.5 && s[s.len() - 1].abs() < 0.5);

        // Aurora style set: deterministic, bounded, distinct from vice.
        for (kind, style) in [
            (SkinSoundKind::Ambient, "aurora-flow"),
            (SkinSoundKind::Splash, "aurora-splash"),
            (SkinSoundKind::PowerOn, "aurora-power-on"),
            (SkinSoundKind::PowerOff, "aurora-power-off"),
        ] {
            let x = render_skin_sound_styled(kind, 0.2, Some(style)).unwrap();
            let y = render_skin_sound_styled(kind, 0.2, Some(style)).unwrap();
            assert_eq!(x.samples(), y.samples(), "{style} deterministic");
            assert!(x.peak() > 0.01 && x.peak() <= 0.98, "{style} peak {}", x.peak());
            assert!(x.samples().iter().all(|v| v.is_finite()));
            assert!(x.duration_seconds() > 0.05);
        }
        let flow = render_skin_sound_styled(SkinSoundKind::Ambient, 0.0, Some("aurora-flow")).unwrap();
        assert!((flow.duration_seconds() - 20.0).abs() < 0.02);
        assert_ne!(flow.samples(), a1.samples());
        assert!(render_skin_sound_styled(SkinSoundKind::Click, 0.0, Some("bogus")).is_err());

        // Style resolution follows the active skin manifest.
        assert_eq!(sound_style_for("vice-pastel", SkinSoundKind::Ambient).as_deref(), Some("vice-sunset"));
        assert_eq!(sound_style_for("aurora-glass", SkinSoundKind::Ambient).as_deref(), Some("aurora-flow"));
        assert_eq!(sound_style_for("aurora-glass", SkinSoundKind::Splash).as_deref(), Some("aurora-splash"));
        assert_eq!(sound_style_for("aurora-glass", SkinSoundKind::PowerOn).as_deref(), Some("aurora-power-on"));
        assert_eq!(sound_style_for("aurora-glass", SkinSoundKind::PowerOff).as_deref(), Some("aurora-power-off"));
        assert!(sound_style_for("aurora-glass", SkinSoundKind::Click).is_none());
        assert!(sound_style_for("default", SkinSoundKind::Ambient).is_none());
        assert!(sound_style_for("no-such-skin", SkinSoundKind::Ambient).is_none());
    }

    fn test_skin_v2_value(id: &str) -> Value {
        json!({
            "schema_version": 2,
            "id": id,
            "name": "V2 Skin",
            "version": "2.0.0",
            "author": "QA",
            "license": "MIT",
            "min_app_version": "0.2.14",
            "palette": {
                "bg": "#101020", "bg2": "#202040", "surface": "#181830",
                "accent": "#FF7EB6", "accent2": "#5CE1E6", "text": "#FFFFFF",
                "muted": "#CCCCCC", "glow": "#FFAA88"
            },
            "tokens": {
                "radius": {"card": 22, "control": 14, "tile": 20},
                "density": "comfortable",
                "glass": {"blur": 16, "alpha": 0.62, "saturate": 1.15},
                "shadow": "elevated",
                "accent_ink": "#0B0E14",
                "focus": {"style": "ring-glow", "width": 2, "offset": 2},
                "cursor": {"fx": "spotlight", "radius": 120, "opacity": 0.22}
            },
            "motion": {
                "pack": "fluid", "speed": 1.0, "easing": "standard",
                "screen_in": "zoom-soft", "tile_focus": "lift-glow", "press": "ripple"
            },
            "shell": {
                "home": {"layout": "tiles", "hero": "gamepad"},
                "boot": {"preset": "wave-bloom", "duration_ms": 2200, "logo_asset": "boot-mark.svg", "sound": "splash"},
                "splash": {"preset": "ring-pulse", "duration_ms": 1400, "sound": "power-on"},
                "suspend": {"preset": "dim", "duration_ms": 800},
                "resume": {"preset": "brighten", "duration_ms": 900}
            },
            "layers": [
                {"id": "waves", "kind": "waves", "depth": 0.4, "opacity": 0.9, "speed": 0.8, "params": {"bands": 5, "amplitude": 0.32}},
                {"id": "bells", "kind": "particles", "depth": 0.6, "opacity": 0.7, "speed": 0.4, "params": {"variant": "stars", "count": 18}},
                {"id": "hero", "kind": "image", "asset": "boot-mark.svg", "params": {"anchor": "center", "scale": 1.2, "fit": "contain", "motion": "breathe"}},
                {"id": "stars", "kind": "starfield", "params": {"count": 24, "softness": 0.5}},
                {"id": "beam", "kind": "beam", "params": {"angle": 30, "size": 0.8}},
                {"id": "orbit", "kind": "orbit", "params": {"bands": 4, "size": 1.2}},
                {"id": "horizon", "kind": "horizon", "params": {"amplitude": 0.5}},
                {"id": "grain", "kind": "grain", "params": {"softness": 0.4}}
            ],
            "reactions": [
                {"trigger": "tile-open", "effect": "tile-bounce", "target": "@tiles", "strength": 0.8, "duration_ms": 420, "cooldown_ms": 80},
                {"trigger": "dpad-up", "effect": "focus-beacon", "target": "@active-tile", "strength": 0.7, "duration_ms": 300, "cooldown_ms": 50},
                {"trigger": "suspend", "effect": "zoom-pulse", "target": "@shell", "strength": 0.6, "duration_ms": 500, "cooldown_ms": 0},
                {"trigger": "song-change", "effect": "hue-shift", "target": "@topbar", "strength": 0.5, "duration_ms": 700, "cooldown_ms": 100}
            ],
            "audio": {
                "enabled": true, "ambient": "aurora-flow", "ui_pack": "glass",
                "spatial_mode": "pan_filter",
                "hooks": {
                    "confirm": "ui-confirm", "back": "ui-back", "suspend": "suspend-down", "resume": "resume-up"
                }
            }
        })
    }

    fn test_skin_v2_json(id: &str) -> String {
        let mut v = test_skin_v2_value(id);
        // Keep only allowlisted cues in hooks and valid shadow/glass tokens.
        v["tokens"]["shadow"] = json!("soft");
        v["audio"]["hooks"] = json!({
            "confirm": "confirm", "back": "back", "toggle": "toggle"
        });
        v["shell"]["suspend"]["sound"] = json!("suspend-down");
        v["shell"]["resume"]["sound"] = json!("resume-up");
        v.to_string()
    }

    #[test]
    fn v2_manifest_migration_and_roundtrip() {
        let raw = test_skin_v2_json("v2-skin");
        let m = SkinManifest::from_json_str(&raw).unwrap_or_else(|e| panic!("v2 parse failed: {e}"));
        assert_eq!(m.schema_version, 2);
        assert_eq!(m.source_schema, 2);
        assert_eq!(m.id, "v2-skin");
        assert_eq!(m.tokens.density, "comfortable");
        assert_eq!(m.tokens.glass.blur, 16);
        assert_eq!(m.motion.pack, "fluid");
        assert_eq!(m.shell.home.layout, "tiles");
        assert_eq!(m.shell.boot.preset, "wave-bloom");
        assert_eq!(m.audio.as_ref().unwrap().ui_pack.as_deref(), Some("glass"));
        assert_eq!(m.audio.as_ref().unwrap().hooks.get("confirm").map(String::as_str), Some("confirm"));
        assert_eq!(m.reactions[0].duration_ms, 420);
        assert_eq!(m.reactions[0].cooldown_ms, 80);
        assert_eq!(m.layers.len(), 8);
        assert!(m.asset_names().contains(&"boot-mark.svg".to_string()));
        // Canonical serialization roundtrips via validate_skin_package JSON path.
        let report = validate_skin_package(raw.as_bytes()).unwrap();
        assert_eq!(report.source_schema, 2);
        assert_eq!(report.manifest.id, "v2-skin");
        assert!(!report.package && !report.assets_checked);
        assert!(report.assets.contains(&"boot-mark.svg".to_string()));
        // Re-serialized canonical manifest keeps all v2 blocks.
        let canon = serde_json::to_string(&m).unwrap();
        assert!(canon.contains("\"tokens\"") && canon.contains("\"motion\"") && canon.contains("\"shell\""));
        assert!(canon.contains("\"source_schema\":2"));
        // Canonical output carries source_schema (not accepted as untrusted
        // input); imports use the raw v1/v2 manifest contract.
        assert!(SkinManifest::from_json_str(&canon).is_err());
    }

    #[test]
    fn v1_manifest_is_migrated_without_rewriting_source() {
        let raw = test_skin_json("qa-v1");
        let m = SkinManifest::from_json_str(&raw).unwrap();
        assert_eq!(m.schema_version, 2);
        assert_eq!(m.source_schema, 1);
        assert_eq!(m.layers.len(), 1);
        assert_eq!(m.reactions.len(), 1);
        assert_eq!(m.reactions[0].duration_ms, 500);
        assert_eq!(m.motion.pack, "calm");
        assert_eq!(m.shell.home.layout, "classic");
        assert!(m.audio.is_none());
        assert!(contrast_ratio(&m.tokens.accent_ink, &m.palette.accent).unwrap() >= 4.5);
        // A v1 skin cannot use v2-only triggers/effects/targets/kind/params/hooks.
        let mut v1: Value = serde_json::from_str(&raw).unwrap();
        v1["reactions"][0]["trigger"] = json!("tile-open");
        assert!(SkinManifest::from_json_str(&v1.to_string()).unwrap_err().contains("триггер"));
        let mut v1: Value = serde_json::from_str(&raw).unwrap();
        v1["reactions"][0]["target"] = json!("@tiles");
        assert!(SkinManifest::from_json_str(&v1.to_string()).unwrap_err().contains("псевдо-цель"));
        let mut v1: Value = serde_json::from_str(&raw).unwrap();
        v1["layers"][0]["kind"] = json!("waves");
        assert!(SkinManifest::from_json_str(&v1.to_string()).unwrap_err().contains("тип"));
        let mut v1: Value = serde_json::from_str(&raw).unwrap();
        v1["layers"][0]["params"] = json!({"bands": 4});
        assert!(SkinManifest::from_json_str(&v1.to_string()).is_err());
        let mut v1: Value = serde_json::from_str(&raw).unwrap();
        v1["audio"] = json!({"hooks": {"confirm": "confirm"}});
        assert!(SkinManifest::from_json_str(&v1.to_string()).is_err());
        // v1 strict: unknown top-level and layer fields are rejected.
        let mut v1: Value = serde_json::from_str(&raw).unwrap();
        v1["tokens"] = json!({});
        assert!(SkinManifest::from_json_str(&v1.to_string()).is_err());
        let mut v1: Value = serde_json::from_str(&raw).unwrap();
        v1["layers"][0]["params"] = json!({"bands": 4});
        assert!(SkinManifest::from_json_str(&v1.to_string()).is_err());
    }

    #[test]
    fn v2_schema_allows_only_allowlisted_values() {
        let base = test_skin_v2_value("v2-allow");
        let mut base_v = base.clone();
        base_v["tokens"]["shadow"] = json!("soft");
        base_v["audio"]["hooks"] = json!({"confirm": "confirm"});
        let ok = SkinManifest::from_json_str(&base_v.to_string()).unwrap();
        assert_eq!(ok.source_schema, 2);
        // Every negative case changes exactly one allowlisted field (or adds
        // an unknown field) and must fail closed.
        let bad_cases: Vec<(&str, &str, Value)> = vec![
            ("unknown top", "", json!({"script": "alert(1)"})),
            ("tokens.density", "/tokens/density", json!("cosy")),
            ("tokens.radius", "/tokens/radius/card", json!(64)),
            ("tokens.glass.blur", "/tokens/glass/blur", json!(40)),
            ("tokens.glass.alpha", "/tokens/glass/alpha", json!(0.2)),
            ("tokens.shadow", "/tokens/shadow", json!("neon")),
            ("tokens.focus.width", "/tokens/focus/width", json!(9)),
            ("tokens.cursor.opacity", "/tokens/cursor/opacity", json!(0.9)),
            ("tokens.cursor.radius", "/tokens/cursor/radius", json!(10)),
            ("contrast ink", "/tokens/accent_ink", json!("#FF7EB6")),
            ("motion.pack", "/motion/pack", json!("fast")),
            ("motion.speed", "/motion/speed", json!(4.0)),
            ("shell.preset", "/shell/boot/preset", json!("hack")),
            ("shell.duration", "/shell/boot/duration_ms", json!(100)),
            ("shell.logo_asset", "/shell/boot/logo_asset", json!("nul.svg")),
            ("audio.ui_pack", "/audio/ui_pack", json!("loud")),
            ("audio.spatial_mode", "/audio/spatial_mode", json!("surround")),
            ("audio.hook key", "/audio/hooks", json!({"submit": "click"})),
            ("audio.hook cue", "/audio/hooks", json!({"confirm": "boom"})),
            ("audio.ambient bad", "/audio/ambient", json!("nope-flow")),
            ("layer kind", "/layers/0/kind", json!("shader")),
            ("layer params", "/layers/0/params/bands", json!(99)),
            ("layer unknown param", "/layers/0/params", json!({"glsl": "void main(){}"})),
            ("layer params amplitude", "/layers/0/params/amplitude", json!(2.0)),
            ("layer particles variant", "/layers/1/params/variant", json!("fireworks")),
            ("layer particles sum", "/layers", json!([
                {"id": "p1", "kind": "particles", "params": {"count": 40}},
                {"id": "p2", "kind": "particles", "params": {"count": 20}}
            ])),
            ("layer filter count", "/layers", json!([
                {"id": "a", "kind": "aurora"}, {"id": "b", "kind": "glow"},
                {"id": "c", "kind": "mesh"}, {"id": "d", "kind": "bokeh"}
            ])),
            ("reaction trigger", "/reactions/0/trigger", json!("nuke")),
            ("reaction effect", "/reactions/0/effect", json!("exec")),
            ("reaction target", "/reactions/0/target", json!("body > *")),
            ("reaction pseudo", "/reactions/0/target", json!("@evil")),
            ("reaction duration", "/reactions/0/duration_ms", json!(9999)),
            ("reaction cooldown", "/reactions/0/cooldown_ms", json!(9000)),
            ("min_app_version future", "/min_app_version", json!("9.9.9")),
            ("min_app_version bad", "/min_app_version", json!("abc def")),
            ("bidi name", "/name", json!("Evil \u{202e} name")),
            ("unknown audio field", "/audio/script", json!("x")),
            ("unknown layer field", "/layers/0/style", json!("x")),
            ("unknown reaction field", "/reactions/0/selector", json!("body")),
            ("unknown shell field", "/shell/home/js", json!("x")),
        ];
        for (name, pointer, value) in bad_cases {
            let mut v = base_v.clone();
            if pointer.is_empty() {
                for (k, val) in value.as_object().unwrap() {
                    v[k] = val.clone();
                }
            } else if let Some(slot) = v.pointer_mut(pointer) {
                *slot = value;
            } else {
                let (parent, key) = pointer.rsplit_once('/').expect("pointer");
                let obj = v
                    .pointer_mut(parent)
                    .unwrap_or_else(|| panic!("bad test pointer {pointer}"))
                    .as_object_mut()
                    .expect("parent object");
                obj.insert(key.to_string(), value);
            }
            let res = SkinManifest::from_json_str(&v.to_string());
            assert!(res.is_err(), "case {name:?} must be rejected: {res:?}");
        }
        // Valid v2 song ambient is accepted.
        let mut song = base_v.clone();
        song["audio"]["ambient"] = json!("song-ocean");
        assert_eq!(SkinManifest::from_json_str(&song.to_string()).unwrap().audio.unwrap().ambient.as_deref(), Some("song-ocean"));
    }

    #[test]
    fn v2_validate_package_zip_dry_run_and_import() {
        let root = temp_root("v2zip");
        let manifest = test_skin_v2_json("v2-pack");
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32"><defs><linearGradient id="g"><stop offset="0" stop-color="#fff"/></linearGradient></defs><rect width="32" height="32" rx="6" fill="url(#g)"/></svg>"##;
        let zip_bytes = make_zip(&[("skin.json", manifest.as_bytes()), ("boot-mark.svg", svg)]);
        let report = validate_skin_package(&zip_bytes).unwrap();
        assert_eq!(report.source_schema, 2);
        assert!(report.package && report.assets_checked);
        assert_eq!(report.manifest.id, "v2-pack");
        assert!(report.assets.contains(&"boot-mark.svg".to_string()));
        // Dry-run must not touch the filesystem.
        assert!(!root.join("v2-pack").exists());
        let imported = import_zip_at(&root, &zip_bytes).unwrap();
        assert_eq!(imported.source_schema, 2);
        assert_eq!(imported.shell.boot.logo_asset.as_deref(), Some("boot-mark.svg"));
        let stored = fs::read(root.join("v2-pack").join("skin.json")).unwrap();
        assert_eq!(stored, manifest.as_bytes(), "original skin.json is not rewritten");
        let (_, bytes) = asset_bytes_at(&root, "v2-pack", "boot-mark.svg").unwrap();
        let clean = String::from_utf8(bytes).unwrap();
        assert!(clean.contains("<svg") && !clean.contains("<script"));
        let cat = catalog_json_at(&root, "v2-pack", true, 60);
        let item = cat["skins"].as_array().unwrap().iter().find(|s| s["id"] == "v2-pack").unwrap();
        assert_eq!(item["source_schema"], 2);
        assert_eq!(item["manifest"]["schema_version"], 2);
        assert_eq!(item["manifest"]["motion"]["pack"], "fluid");
        assert_eq!(cat["skin_api_version"], 2);
        // Missing declared logo and undeclared extra file fail.
        let missing = make_zip(&[("skin.json", manifest.as_bytes())]);
        assert!(validate_skin_package(&missing).is_err());
        let extra = make_zip(&[("skin.json", manifest.as_bytes()), ("boot-mark.svg", svg), ("unused.svg", svg)]);
        assert!(validate_skin_package(&extra).is_err());
        // Importing a v1 skin keeps v1 bytes on disk and normalises in memory.
        let v1 = test_skin_json("v1-pack");
        let v1zip = make_zip(&[("skin.json", v1.as_bytes())]);
        let imp = import_zip_at(&root, &v1zip).unwrap();
        assert_eq!(imp.source_schema, 1);
        assert_eq!(imp.schema_version, 2);
        assert_eq!(fs::read(root.join("v1-pack").join("skin.json")).unwrap(), v1.as_bytes());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn security_blocked_names_raster_limits_svg_limits_and_quotas() {
        for bad in ["con.png", "prn.svg", "aux.gif", "nul.webp", "com1.png", "lpt9.svg", "CON.png"] {
            assert!(!valid_asset_name(bad), "blocked name must be rejected: {bad}");
        }
        for good in ["icon.svg", "console.png", "com10.png", "lpt0.svg", "hero.webp", "anim.gif"] {
            assert!(valid_asset_name(good), "normal name must pass: {good}");
        }
        // Valid minimal 1x1 GIF (1 frame); then inject frames past the limit.
        let mut gif: Vec<u8> = Vec::new();
        gif.extend_from_slice(b"GIF89a");
        gif.extend_from_slice(&[1, 0, 1, 0, 0x80, 0, 0]);
        gif.extend_from_slice(&[0, 0, 0, 255, 255, 255]);
        gif.extend_from_slice(&[0x2C, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 2, 0x44, 0x01, 0, 0x3B]);
        assert!(validate_raster("anim.gif", &gif).is_ok());
        let mut many = Vec::new();
        many.extend_from_slice(b"GIF89a");
        many.extend_from_slice(&[1, 0, 1, 0, 0x80, 0, 0]);
        many.extend_from_slice(&[0, 0, 0, 255, 255, 255]);
        for _ in 0..(MAX_GIF_FRAMES + 1) {
            many.extend_from_slice(&[0x2C, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 2, 0x44, 0x01, 0]);
        }
        many.push(0x3B);
        let err = validate_raster("many.gif", &many).unwrap_err();
        assert!(err.contains("кадров"), "{err}");
        let mut truncated = gif.clone();
        truncated.pop();
        assert!(validate_raster("trunc.gif", &truncated).is_err());

        // WebP VP8L dimensions parsing + pixel guard.
        let mut riff_payload = Vec::new();
        riff_payload.extend_from_slice(b"WEBP");
        riff_payload.extend_from_slice(b"VP8L");
        let bits: u32 = (9u32 - 1) | ((19u32 - 1) << 14);
        riff_payload.extend_from_slice(&5u32.to_le_bytes());
        riff_payload.push(0x2F);
        riff_payload.extend_from_slice(&bits.to_le_bytes());
        let mut webp = Vec::new();
        webp.extend_from_slice(b"RIFF");
        webp.extend_from_slice(&(riff_payload.len() as u32).to_le_bytes());
        webp.extend_from_slice(&riff_payload);
        assert!(validate_raster("ok.webp", &webp).is_ok(), "valid VP8L must pass");
        let mut huge = webp.clone();
        let huge_bits: u32 = 16_383u32 | (16_383u32 << 14);
        let hpos = huge.len() - 4;
        huge[hpos..hpos + 4].copy_from_slice(&huge_bits.to_le_bytes());
        assert!(validate_raster("huge.webp", &huge).is_err());
        // VP8X animated: 1 frame passes, 241 ANMF frames fail.
        let build_vp8x = |frames: usize| -> Vec<u8> {
            let mut body = Vec::new();
            body.extend_from_slice(b"WEBP");
            body.extend_from_slice(b"VP8X");
            body.extend_from_slice(&10u32.to_le_bytes());
            body.extend_from_slice(&[0x02, 0, 0, 0, 9, 0, 0, 9, 0, 0]); // animation flag, 10x10
            body.extend_from_slice(b"ANIM");
            body.extend_from_slice(&6u32.to_le_bytes());
            body.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
            for _ in 0..frames {
                body.extend_from_slice(b"ANMF");
                body.extend_from_slice(&1u32.to_le_bytes());
                body.push(0);
                body.push(0); // RIFF word alignment pad for the odd chunk size
            }
            let mut out = Vec::new();
            out.extend_from_slice(b"RIFF");
            out.extend_from_slice(&(body.len() as u32).to_le_bytes());
            out.extend_from_slice(&body);
            out
        };
        assert!(validate_raster("anim.webp", &build_vp8x(1)).is_ok());
        assert!(validate_raster("too-many.webp", &build_vp8x(MAX_GIF_FRAMES + 1)).is_err());

        // SVG allowlist: unknown attrs, excessive filters/animation, oversized stdDeviation.
        let svg_ok = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><defs><filter id="f"><feGaussianBlur in="SourceGraphic" stdDeviation="2"/></filter></defs><rect width="10" height="10" fill="#fff" filter="url(#f)"/></svg>"##;
        assert!(sanitize_svg(svg_ok).is_ok());
        assert!(sanitize_svg(br##"<svg xmlns="http://www.w3.org/2000/svg"><rect width="1" height="1" data-x="1"/></svg>"##).is_err());
        assert!(sanitize_svg(br##"<svg xmlns="http://www.w3.org/2000/svg"><rect width="1" height="1" onclick="x"/></svg>"##).is_err());
        assert!(sanitize_svg(br##"<svg xmlns="http://www.w3.org/2000/svg"><filter id="f"><feGaussianBlur stdDeviation="99"/></filter></svg>"##).is_err());
        let mut filters = String::from(r#"<svg xmlns="http://www.w3.org/2000/svg">"#);
        for i in 0..5 { filters.push_str(&format!(r#"<filter id="f{i}"><feGaussianBlur stdDeviation="1"/></filter>"#)); }
        filters.push_str("</svg>");
        assert!(sanitize_svg(filters.as_bytes()).unwrap_err().contains("фильтров"));
        let mut anims = String::from(r#"<svg xmlns="http://www.w3.org/2000/svg">"#);
        for _ in 0..33 { anims.push_str(r#"<animate attributeName="opacity" from="0" to="1" dur="1s"/>"#); }
        anims.push_str("</svg>");
        assert!(sanitize_svg(anims.as_bytes()).unwrap_err().contains("анимационных"));
        // Reserved replacement / metadata controls.
        let _ = (MAX_SKIN_PARTICLES, MAX_SKIN_FILTER_LAYERS, MAX_INSTALLED_SKINS, SKIN_API_VERSION);
    }

    #[test]
    fn v2_audio_cues_are_deterministic_and_bounded() {
        for kind in [
            SkinSoundKind::Focus, SkinSoundKind::Toggle, SkinSoundKind::Confirm, SkinSoundKind::Back,
            SkinSoundKind::TileOpen, SkinSoundKind::TileClose, SkinSoundKind::DialogOpen,
            SkinSoundKind::DialogClose, SkinSoundKind::SuspendDown, SkinSoundKind::ResumeUp,
        ] {
            assert_eq!(SkinSoundKind::parse(kind.id()), Some(kind));
            let a = render_skin_sound(kind, 0.25).unwrap();
            let b = render_skin_sound(kind, 0.25).unwrap();
            assert_eq!(a.samples(), b.samples(), "{}", kind.id());
            assert!(a.duration_seconds() >= 0.04 && a.duration_seconds() < 1.0, "{}", kind.id());
            assert!(a.peak() > 0.01 && a.peak() <= 0.98, "{} peak {}", kind.id(), a.peak());
            assert!(a.samples().iter().all(|s| s.is_finite()));
        }
        // Song-style ambient is accepted and uses the generated fallback loop.
        let song = render_skin_sound_styled(SkinSoundKind::Ambient, 0.0, Some("song-ocean")).unwrap();
        assert!((song.duration_seconds() - 20.0).abs() < 0.05);
        assert!(song.peak() > 0.02 && song.peak() <= 0.98);
        assert!(render_skin_sound_styled(SkinSoundKind::Ambient, 0.0, Some("bogus")).is_err());
    }
}
