//! Optional per-extension settings at `<data_dir>\stt\config.json`.
//! Missing file / fields fall back to safe defaults (hold Ctrl+Alt+Pause,
//! Russian, 60 s cap); no settings are ever written by the extension.

use serde::{Deserialize, Serialize};
use std::path::Path;

pub const VK_PAUSE: u16 = 0x13;
pub const VK_SPACE: u16 = 0x20;
pub const VK_F9: u16 = 0x78;
pub const VK_F10: u16 = 0x79;
pub const MAX_RECORD_SECS: u32 = 60;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Config {
    /// Trigger virtual-key (default 0x13 = Pause). Modifiers are below.
    pub hotkey_vk: u16,
    pub hotkey_ctrl: bool,
    pub hotkey_alt: bool,
    pub hotkey_shift: bool,
    /// `ru`, `en` or `auto` (model may pick Russian or English).
    pub language: String,
    /// Toggle mode: first press starts, second press stops/inserts. Default:
    /// hold-to-talk (release stops, transcribes and inserts).
    pub toggle: bool,
    /// Hard recording cap in seconds (1..=60); the mic is closed at the cap.
    pub max_record_secs: u32,
    /// Also trigger recording with the gamepad Mute button (hold/toggle
    /// follows `toggle`), when the host supports `input.observe` (0.2.5+).
    pub mute_button: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            hotkey_vk: VK_PAUSE,
            hotkey_ctrl: true,
            hotkey_alt: true,
            hotkey_shift: false,
            language: "ru".into(),
            toggle: false,
            max_record_secs: MAX_RECORD_SECS,
            mute_button: true,
        }
    }
}

impl Config {
    pub fn clamped(&self) -> Self {
        let mut c = self.clone();
        if c.hotkey_vk == 0 {
            c.hotkey_vk = VK_PAUSE;
        }
        c.language = match c.language.trim().to_ascii_lowercase().as_str() {
            "en" => "en".into(),
            "auto" | "ru,en" | "en,ru" => "auto".into(),
            _ => "ru".into(),
        };
        c.max_record_secs = c.max_record_secs.clamp(1, MAX_RECORD_SECS);
        c
    }

    pub fn langs(&self) -> Vec<&'static str> {
        match self.language.as_str() {
            "en" => vec!["en"],
            "auto" => vec!["ru", "en"],
            _ => vec!["ru"],
        }
    }

    pub fn load(data_dir: &Path) -> Self {
        let path = data_dir.join("stt").join("config.json");
        let Ok(text) = std::fs::read_to_string(&path) else {
            return Self::default();
        };
        match serde_json::from_str::<Config>(&text) {
            Ok(c) => c.clamped(),
            Err(_) => Self::default(),
        }
    }
}

/// Pure trigger check (unit-tested): all configured modifiers must be down
/// and the trigger key must be down. When no modifiers are configured only
/// the trigger key is required.
pub fn hotkey_held(cfg: &Config, is_down: impl Fn(u16) -> bool) -> bool {
    if !is_down(cfg.hotkey_vk) {
        return false;
    }
    if cfg.hotkey_ctrl && !is_down(0x11) {
        return false;
    }
    if cfg.hotkey_alt && !is_down(0x12) {
        return false;
    }
    if cfg.hotkey_shift && !is_down(0x10) {
        return false;
    }
    true
}

/// Combined trigger: keyboard hotkey OR the gamepad Mute button (when enabled
/// and the host publishes an allowed observer frame). Unit-tested as a pure
/// policy; the hosted loop supplies the live booleans.
pub fn trigger_held(cfg: &Config, hotkey: bool, mute_button: bool) -> bool {
    hotkey || (cfg.mute_button && mute_button)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_hold_ctrl_alt_pause_russian_60s() {
        let c = Config::default();
        assert!(c.hotkey_ctrl && c.hotkey_alt && !c.hotkey_shift);
        assert_eq!(c.hotkey_vk, VK_PAUSE);
        assert_eq!(c.language, "ru");
        assert!(!c.toggle);
        assert_eq!(c.max_record_secs, 60);
        assert!(c.mute_button, "gamepad Mute trigger is enabled by default");
        assert_eq!(c.langs(), vec!["ru"]);
    }

    #[test]
    fn mute_button_combines_with_hotkey_and_can_be_disabled() {
        let c = Config::default();
        assert!(trigger_held(&c, true, false));
        assert!(trigger_held(&c, false, true));
        assert!(!trigger_held(&c, false, false));
        let off = Config { mute_button: false, ..Config::default() };
        assert!(trigger_held(&off, true, false));
        assert!(!trigger_held(&off, false, true), "disabled Mute must not trigger");
        // JSON configs without the new field default to Mute enabled.
        let parsed: Config = serde_json::from_str(r#"{"language":"en"}"#).unwrap();
        assert!(parsed.mute_button);
        assert_eq!(parsed.language, "en");
    }

    #[test]
    fn clamp_blocks_bad_values_and_accepts_languages() {
        let mut c = Config {
            hotkey_vk: 0,
            language: " EN ".into(),
            max_record_secs: 999,
            ..Config::default()
        };
        let k = c.clamped();
        assert_eq!(k.hotkey_vk, VK_PAUSE);
        assert_eq!(k.language, "en");
        assert_eq!(k.langs(), vec!["en"]);
        assert_eq!(k.max_record_secs, 60);
        c.language = "auto".into();
        c.max_record_secs = 0;
        let k = c.clamped();
        assert_eq!(k.language, "auto");
        assert_eq!(k.langs(), vec!["ru", "en"]);
        assert_eq!(k.max_record_secs, 1);
        c.language = "de".into();
        assert_eq!(c.clamped().language, "ru");
    }

    #[test]
    fn hotkey_requires_modifiers_and_trigger() {
        use std::cell::Cell;
        let c = Config::default();
        let ctrl = Cell::new(false);
        let alt = Cell::new(false);
        let pause = Cell::new(false);
        let held = |vk: u16| match vk {
            0x11 => ctrl.get(),
            0x12 => alt.get(),
            VK_PAUSE => pause.get(),
            _ => false,
        };
        assert!(!hotkey_held(&c, held));
        pause.set(true);
        assert!(!hotkey_held(&c, held), "Pause alone must not trigger");
        ctrl.set(true);
        assert!(!hotkey_held(&c, held), "Ctrl+Pause must not trigger");
        alt.set(true);
        assert!(hotkey_held(&c, held));
        alt.set(false);
        assert!(!hotkey_held(&c, held));
        // Bare trigger when modifiers are disabled.
        let bare = Config {
            hotkey_ctrl: false,
            hotkey_alt: false,
            ..Config::default()
        };
        assert!(hotkey_held(&bare, held));
    }
}
