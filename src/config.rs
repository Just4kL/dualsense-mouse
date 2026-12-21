//! Persistent application settings and config path resolution.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// How cursor motion is injected into Windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CursorMode {
    /// Compute an exact screen position and inject an absolute move. Our own
    /// acceleration curve stays authoritative and Windows pointer acceleration
    /// ("Enhance pointer precision") is bypassed.
    Absolute,
    /// Classic relative mouse movement. Windows pointer speed / acceleration
    /// applies on top of our curve.
    Relative,
}

impl Default for CursorMode {
    fn default() -> Self {
        Self::Absolute
    }
}

impl CursorMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Absolute => "Точный (абсолютный, без акселерации Windows)",
            Self::Relative => "Относительный (как обычная мышь)",
        }
    }
}

/// Action performed by Square + D-pad Down.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DownChordAction {
    /// Alt+F4 — closes the active window.
    Close,
    /// Win+Down — minimizes (or restores) the active window.
    Minimize,
}

impl Default for DownChordAction {
    fn default() -> Self {
        Self::Close
    }
}

impl DownChordAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::Close => "Закрыть окно (Alt+F4)",
            Self::Minimize => "Свернуть окно (Win+↓)",
        }
    }
}

/// All user-tunable parameters. Every edit is applied live and saved to disk.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    // ---- Left stick -> cursor ----
    /// Cursor speed in pixels/second at full stick deflection.
    pub stick_speed: f32,
    /// Radial dead zone in normalised units (0.0..1.0).
    pub stick_deadzone: f32,
    /// Response exponent: velocity = speed * normalised_magnitude^curve.
    pub stick_curve: f32,
    /// Velocity smoothing time constant, milliseconds (0 = off).
    pub stick_smoothing_ms: f32,

    // ---- Right stick -> wheel scroll ----
    /// Horizontal scroll speed in wheel notches/second at full deflection.
    pub scroll_h_speed: f32,
    /// Radial dead zone for the right stick.
    pub scroll_deadzone: f32,
    /// Response exponent for scroll speed.
    pub scroll_curve: f32,
    /// Invert horizontal scrolling direction.
    pub scroll_invert_h: bool,
    /// Also scroll vertically with right stick up/down. Off by default:
    /// the right stick is specified as horizontal-only scrolling.
    pub scroll_vertical: bool,
    /// Vertical scroll speed in notches/second at full deflection.
    pub scroll_v_speed: f32,
    /// Send fractional wheel chunks (40 units) instead of full notches (120).
    /// Browsers and most modern apps scroll smoother; legacy apps may ignore
    /// sub-120 deltas.
    pub scroll_smooth: bool,

    // ---- Touchpad -> accelerated precise cursor ----
    /// Base cursor pixels per raw touchpad unit at slow finger speed.
    pub tp_base_sensitivity: f32,
    /// Acceleration strength: gain = base * (1 + strength * (speed/ref)^exp).
    pub tp_accel_strength: f32,
    /// Maximum acceleration multiplier.
    pub tp_accel_max: f32,
    /// Finger speed (touchpad units/second) at which acceleration reaches
    /// `1 + tp_accel_strength`.
    pub tp_accel_ref: f32,
    /// Acceleration curve exponent.
    pub tp_accel_exp: f32,
    /// Finger-speed smoothing time constant, milliseconds.
    pub tp_smoothing_ms: f32,

    // ---- Input / system behaviour ----
    pub cursor_mode: CursorMode,
    pub down_chord_action: DownChordAction,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            stick_speed: 1400.0,
            stick_deadzone: 0.12,
            stick_curve: 1.8,
            stick_smoothing_ms: 15.0,

            scroll_h_speed: 12.0,
            scroll_deadzone: 0.15,
            scroll_curve: 1.6,
            scroll_invert_h: false,
            scroll_vertical: false,
            scroll_v_speed: 9.0,
            scroll_smooth: false,

            tp_base_sensitivity: 0.9,
            tp_accel_strength: 1.2,
            tp_accel_max: 3.5,
            tp_accel_ref: 2500.0,
            tp_accel_exp: 1.15,
            tp_smoothing_ms: 45.0,

            cursor_mode: CursorMode::Absolute,
            down_chord_action: DownChordAction::Close,
        }
    }
}

impl Settings {
    /// Clamp every numeric field into its supported range. Protects the engine
    /// from hand-edited or older config files.
    pub fn clamped(&self) -> Self {
        let mut s = self.clone();
        s.stick_speed = s.stick_speed.clamp(100.0, 6000.0);
        s.stick_deadzone = s.stick_deadzone.clamp(0.0, 0.60);
        s.stick_curve = s.stick_curve.clamp(0.5, 4.0);
        s.stick_smoothing_ms = s.stick_smoothing_ms.clamp(0.0, 150.0);

        s.scroll_h_speed = s.scroll_h_speed.clamp(1.0, 40.0);
        s.scroll_deadzone = s.scroll_deadzone.clamp(0.0, 0.75);
        s.scroll_curve = s.scroll_curve.clamp(0.5, 4.0);
        s.scroll_v_speed = s.scroll_v_speed.clamp(1.0, 40.0);

        s.tp_base_sensitivity = s.tp_base_sensitivity.clamp(0.1, 4.0);
        s.tp_accel_strength = s.tp_accel_strength.clamp(0.0, 6.0);
        s.tp_accel_max = s.tp_accel_max.clamp(1.0, 10.0);
        s.tp_accel_ref = s.tp_accel_ref.clamp(200.0, 12000.0);
        s.tp_accel_exp = s.tp_accel_exp.clamp(0.3, 3.0);
        s.tp_smoothing_ms = s.tp_smoothing_ms.clamp(5.0, 250.0);
        if s.tp_accel_max < 1.0 {
            s.tp_accel_max = 1.0;
        }
        s
    }
}

/// `%APPDATA%\DualSenseMouse`, or `DUALSENSE_MOUSE_DATA` if set, or the
/// directory of the executable as a last resort.
pub fn data_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("DUALSENSE_MOUSE_DATA") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir);
        }
    }
    if let Ok(appdata) = std::env::var("APPDATA") {
        if !appdata.trim().is_empty() {
            return PathBuf::from(appdata).join("DualSenseMouse");
        }
    }
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Config file path; `DUALSENSE_MOUSE_CONFIG` overrides the default location.
pub fn config_path() -> PathBuf {
    if let Ok(p) = std::env::var("DUALSENSE_MOUSE_CONFIG") {
        if !p.trim().is_empty() {
            return PathBuf::from(p);
        }
    }
    data_dir().join("config.json")
}

pub fn log_path() -> PathBuf {
    data_dir().join("app.log")
}

/// Load settings. Missing file -> defaults. Corrupt file -> defaults (kept on
/// disk, a `.bad` backup is written next to it) and a warning is returned.
pub fn load_settings(path: &Path) -> (Settings, Option<String>) {
    match std::fs::read_to_string(path) {
        Ok(text) => match serde_json::from_str::<Settings>(&text) {
            Ok(s) => (s.clamped(), None),
            Err(e) => {
                let backup = path.with_extension("json.bad");
                let _ = std::fs::copy(path, &backup);
                (
                    Settings::default(),
                    Some(format!(
                        "Файл настроек повреждён ({e}); используются значения по умолчанию. Копия: {}",
                        backup.display()
                    )),
                )
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Settings::default(), None),
        Err(e) => (
            Settings::default(),
            Some(format!(
                "Не удалось прочитать настройки ({e}); используются значения по умолчанию."
            )),
        ),
    }
}

/// Save settings atomically (write temp file, then rename).
pub fn save_settings(path: &Path, settings: &Settings) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(settings)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, json)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_in_clamped_range() {
        let d = Settings::default();
        assert_eq!(d, d.clamped());
        assert_eq!(d.cursor_mode, CursorMode::Absolute);
        assert_eq!(d.down_chord_action, DownChordAction::Close);
        assert!(!d.scroll_vertical);
    }

    #[test]
    fn missing_fields_fall_back_to_defaults() {
        let s: Settings = serde_json::from_str(r#"{"stick_speed": 2000.0}"#).unwrap();
        assert_eq!(s.stick_speed, 2000.0);
        assert_eq!(s.scroll_h_speed, Settings::default().scroll_h_speed);
        assert_eq!(s.tp_base_sensitivity, Settings::default().tp_base_sensitivity);
    }

    #[test]
    fn out_of_range_values_are_clamped() {
        let s: Settings = serde_json::from_str(r#"{"tp_accel_max": 0.1, "stick_speed": 999999.0}"#).unwrap();
        let c = s.clamped();
        assert_eq!(c.tp_accel_max, 1.0);
        assert_eq!(c.stick_speed, 6000.0);
    }

    #[test]
    fn save_load_roundtrip() {
        let dir = std::env::temp_dir().join(format!("dsm_cfg_test_{}", std::process::id()));
        let path = dir.join("config.json");
        let mut s = Settings::default();
        s.stick_speed = 2222.0;
        s.scroll_vertical = true;
        s.down_chord_action = DownChordAction::Minimize;
        save_settings(&path, &s).unwrap();
        let (loaded, warn) = load_settings(&path);
        assert!(warn.is_none());
        assert_eq!(loaded, s.clamped());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_file_falls_back_to_defaults() {
        let dir = std::env::temp_dir().join(format!("dsm_cfg_bad_{}", std::process::id()));
        let path = dir.join("config.json");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, "{ not json").unwrap();
        let (loaded, warn) = load_settings(&path);
        assert_eq!(loaded, Settings::default());
        assert!(warn.is_some());
        assert!(path.with_extension("json.bad").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
