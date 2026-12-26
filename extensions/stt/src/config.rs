//! Optional per-extension settings at `<data_dir>\stt\config.json`.
//! Missing file / fields fall back to safe defaults; no settings are ever
//! written by the extension itself (the host UI owns config.json edits).
//!
//! 0.2.0 adds the voice-operator fields additively: `voice_mode`, `wake_word`,
//! `dry_run`, `shell_enabled`, `volume_step`, `app_aliases` and
//! `custom_commands`. 0.2.4 adds `wake_word_required` (default false: commands
//! work without «Jarvis»). 0.2.5 adds `min_record_ms` (minimum listen window
//! before a short press/tap can stop recording; default 1500 ms).
//! 0.2.7 raises the hard recording cap ceiling to 300 s (default stays 60 s)
//! so the UI can offer a true press-on / press-off toggle mode for long
//! dictation; old configs load unchanged with safe defaults.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

pub const VK_PAUSE: u16 = 0x13;
pub const MAX_RECORD_SECS: u32 = 300;
/// Default hard recording cap (toggle mode raises it explicitly in the UI).
pub const DEFAULT_RECORD_SECS: u32 = 60;
pub const MAX_CUSTOM_COMMANDS: usize = 128;
pub const MAX_COMMAND_PHRASES: usize = 12;
pub const MAX_PHRASE_CHARS: usize = 160;
pub const MAX_TARGET_CHARS: usize = 4000;

/// A user-defined voice command (explicit, opt-in dictionary entry).
/// `kind`: `launch` (exe/lnk/uri target), `powershell` or `cmd` (script).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct CustomCommand {
    pub phrases: Vec<String>,
    #[serde(rename = "type")]
    pub kind: String,
    pub target: String,
    /// Voice confirmation override for `launch` (default `false`).
    /// `powershell`/`cmd` commands ALWAYS require confirmation: `false` is
    /// ignored for shell kinds as of STT 0.2.1 (security hardening).
    pub confirm: Option<bool>,
}

impl Default for CustomCommand {
    fn default() -> Self {
        Self {
            phrases: Vec::new(),
            kind: "launch".into(),
            target: String::new(),
            confirm: None,
        }
    }
}

impl CustomCommand {
    pub fn requires_confirm(&self) -> bool {
        match self.kind.as_str() {
            // Shell commands always need explicit voice confirmation; an
            // explicit `confirm: false` is ignored for shell kinds.
            "powershell" | "cmd" => true,
            _ => self.confirm.unwrap_or(false),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Config {
    /// Trigger virtual-key (default 0x13 = Pause). Modifiers are below.
    pub hotkey_vk: u16,
    pub hotkey_ctrl: bool,
    pub hotkey_alt: bool,
    pub hotkey_shift: bool,
    /// `auto` (system UI language: ru when Russian, English otherwise; the
    /// table is ready for future pairs such as Kaz/Eng, Esp/Rus), `ru`, `en`.
    pub language: String,
    /// Toggle mode (press ON / press OFF): first press starts, second press
    /// stops/inserts. Default: hold-to-talk (release stops, transcribes and
    /// inserts; a short tap uses the 1.5 s tap-latch window).
    pub toggle: bool,
    /// Hard recording cap in seconds (1..=300, default 60); the mic is closed
    /// at the cap. In toggle mode raise it in the UI for long dictation.
    pub max_record_secs: u32,
    /// Minimum command window in milliseconds (500..=5000, default 1500):
    /// releasing the trigger earlier does NOT drop the recording. Recording
    /// stays active until at least this long and then stops after a pause
    /// (tap-latch), or immediately on a second press. Prevents instant
    /// "too short" recordings when Mute or the hotkey is tapped briefly.
    pub min_record_ms: u32,
    /// Also trigger recording with the gamepad Mute button (hold/toggle
    /// follows `toggle`), when the host supports `input.observe` (0.2.5+).
    pub mute_button: bool,
    /// `auto` | `dictation` | `commands`.
    pub voice_mode: String,
    /// Command wake word (default `jarvis`); the built-in Russian and English
    /// forms `jarvis` / `джарвис` / `жарвис` are always accepted for Jarvis.
    pub wake_word: String,
    /// Require the wake word before commands (default **false** since 0.2.4:
    /// commands work without «Jarvis»; the wake word is still accepted when
    /// spoken). Set `true` to restore the strict "Jarvis, …" guard.
    pub wake_word_required: bool,
    /// Never perform side effects: only parse/route and show/print what would
    /// be done (used by QA and `--route-command`).
    pub dry_run: bool,
    /// Allow user-defined PowerShell/cmd `custom_commands` (explicit opt-in).
    pub shell_enabled: bool,
    /// Step for voice "louder / quieter" in percent (1..=50).
    pub volume_step: u8,
    /// Voice aliases for applications: `"танки" -> "tanki.exe"`.
    pub app_aliases: BTreeMap<String, String>,
    /// User-defined voice commands (adaptive dictionary, controlled shell).
    pub custom_commands: Vec<CustomCommand>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            hotkey_vk: VK_PAUSE,
            hotkey_ctrl: true,
            hotkey_alt: true,
            hotkey_shift: false,
            language: "auto".into(),
            toggle: false,
            max_record_secs: DEFAULT_RECORD_SECS,
            min_record_ms: 1500,
            mute_button: true,
            voice_mode: "auto".into(),
            wake_word: "jarvis".into(),
            wake_word_required: false,
            dry_run: false,
            shell_enabled: false,
            volume_step: 10,
            app_aliases: BTreeMap::new(),
            custom_commands: Vec::new(),
        }
    }
}

/// UI languages currently supported by the voice operator. `system_lang` is
/// a Win32 LANGID (`GetUserDefaultUILanguage`). Only RU/EN exist in 0.2.0;
/// unknown system languages fall back to English. Future pairs (Kaz/Eng,
/// Esp/Rus, …) plug into this single function.
pub fn resolve_language(language_setting: &str, system_lang: u16) -> &'static str {
    match language_setting.trim().to_ascii_lowercase().as_str() {
        "en" => "en",
        "ru" => "ru",
        _ => {
            let primary = system_lang & 0x03FF;
            if primary == 0x19 {
                "ru"
            } else {
                "en"
            }
        }
    }
}

pub fn system_ui_language() -> u16 {
    unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() }
}

impl Config {
    pub fn resolved_language(&self) -> &'static str {
        resolve_language(&self.language, system_ui_language())
    }

    /// Phrases for tinyasr context biasing: the wake word, built-in command
    /// phrases, application aliases and user-defined command phrases. STT
    /// 0.2.6 raises the cap to 128 short deduplicated phrases and adds common
    /// RU/EN command phrases so short commands survive noisy ASR output
    /// (tinyasr still filters common single words on its own).
    pub fn hotwords(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut push = |s: &str| {
            let t = s.trim();
            if t.is_empty() || t.chars().count() > 64 || out.len() >= 128 {
                return;
            }
            let low = t.to_lowercase();
            if !out.iter().any(|x| x.eq_ignore_ascii_case(&low)) {
                out.push(low);
            }
        };
        push(&self.wake_word);
        push("Jarvis");
        push("Джарвис");
        // Built-in command phrases (RU/EN) — biases short voice commands.
        for p in [
            "громче",
            "тише",
            "прибавь звук",
            "убавь звук",
            "включи звук",
            "выключи звук",
            "выключи микрофон",
            "сверни окно",
            "разверни окно",
            "закрой окно",
            "переключи окно",
            "следующее окно",
            "предыдущее окно",
            "сделай скриншот",
            "покажи рабочий стол",
            "открой диспетчер задач",
            "заблокируй компьютер",
            "будильник на",
            "поставь таймер",
            "отмени таймер",
            "volume up",
            "volume down",
            "mute sound",
            "unmute sound",
            "minimize window",
            "maximize window",
            "close window",
            "next window",
            "previous window",
            "take screenshot",
            "show desktop",
            "lock computer",
            "set timer",
            "cancel timer",
        ] {
            push(p);
        }
        for (k, v) in &self.app_aliases {
            push(k);
            let base = v
                .trim()
                .trim_end_matches(".exe")
                .rsplit(['\\', '/'])
                .next()
                .unwrap_or(v);
            push(base);
        }
        for cmd in &self.custom_commands {
            for p in &cmd.phrases {
                push(p);
            }
        }
        out
    }

    pub fn clamped(&self) -> Self {
        let mut c = self.clone();
        if c.hotkey_vk == 0 {
            c.hotkey_vk = VK_PAUSE;
        }
        c.language = match c.language.trim().to_ascii_lowercase().as_str() {
            "en" => "en".into(),
            "ru" => "ru".into(),
            _ => "auto".into(),
        };
        c.max_record_secs = c.max_record_secs.clamp(1, MAX_RECORD_SECS);
        c.min_record_ms = c.min_record_ms.clamp(500, 5000);
        c.voice_mode = match c.voice_mode.trim().to_ascii_lowercase().as_str() {
            "dictation" => "dictation".into(),
            "commands" => "commands".into(),
            _ => "auto".into(),
        };
        c.wake_word = c
            .wake_word
            .trim()
            .to_lowercase()
            .chars()
            .filter(|ch| ch.is_alphanumeric() || *ch == '-' || *ch == '_')
            .take(40)
            .collect::<String>();
        if c.wake_word.is_empty() {
            c.wake_word = "jarvis".into();
        }
        c.volume_step = c.volume_step.clamp(1, 50);
        c.app_aliases = c
            .app_aliases
            .into_iter()
            .filter_map(|(k, v)| {
                let k = k.trim().to_lowercase();
                let v = v.trim().to_string();
                if k.is_empty() || v.is_empty() || k.chars().count() > 80 || v.chars().count() > 260 {
                    None
                } else {
                    Some((k, v))
                }
            })
            .take(128)
            .collect();
        let mut cmds = Vec::new();
        for raw in &c.custom_commands {
            if cmds.len() >= MAX_CUSTOM_COMMANDS {
                break;
            }
            let kind = raw.kind.trim().to_ascii_lowercase();
            if !matches!(kind.as_str(), "launch" | "powershell" | "cmd") {
                continue;
            }
            let target: String = raw
                .target
                .trim()
                .chars()
                .take(MAX_TARGET_CHARS)
                .collect();
            if target.is_empty() {
                continue;
            }
            let mut phrases = Vec::new();
            for p in &raw.phrases {
                let p = p.trim();
                if p.is_empty() {
                    continue;
                }
                let p: String = p.chars().take(MAX_PHRASE_CHARS).collect();
                if !phrases.iter().any(|x| x == &p) {
                    phrases.push(p);
                }
                if phrases.len() >= MAX_COMMAND_PHRASES {
                    break;
                }
            }
            if phrases.is_empty() {
                continue;
            }
            cmds.push(CustomCommand {
                phrases,
                kind,
                target,
                confirm: raw.confirm,
            });
        }
        c.custom_commands = cmds;
        c
    }

    pub fn load(data_dir: &Path) -> Self {
        let path = data_dir.join("stt").join("config.json");
        let Ok(text) = std::fs::read_to_string(&path) else {
            return Self::default();
        };
        match serde_json::from_str::<Config>(text.trim_start_matches('\u{feff}')) {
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

/// Result of `--check-config` (STT 0.2.3): validation runs on the RAW parsed
/// JSON before clamping/sanitizing, so bad values are reported instead of
/// silently fixed. `effective` is the clamped view used for the JSON summary.
pub struct ConfigCheck {
    pub errors: Vec<String>,
    pub effective: Config,
}

/// Validate `<data_dir>/stt/config.json`. A missing file is valid (defaults).
pub fn check_config_file(data_dir: &Path) -> ConfigCheck {
    let path = data_dir.join("stt").join("config.json");
    match std::fs::read_to_string(&path) {
        Ok(text) => check_config_text(&text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => ConfigCheck {
            errors: Vec::new(),
            effective: Config::default(),
        },
        Err(e) => ConfigCheck {
            errors: vec![format!("config.json: файл не прочитан: {e}")],
            effective: Config::default(),
        },
    }
}

/// Pure validator for raw config.json text (unit-tested): rejects invalid
/// JSON, wrong field types, unknown enum values, out-of-range numbers and
/// duplicate/invalid custom commands.
pub fn check_config_text(text: &str) -> ConfigCheck {
    let trimmed = text.trim_start_matches('\u{feff}');
    let value: serde_json::Value = match serde_json::from_str(trimmed) {
        Ok(v) => v,
        Err(e) => {
            return ConfigCheck {
                errors: vec![format!("config.json: некорректный JSON: {e}")],
                effective: Config::default(),
            }
        }
    };
    if !value.is_object() {
        return ConfigCheck {
            errors: vec!["config.json: корень должен быть JSON-объектом".into()],
            effective: Config::default(),
        };
    }
    let raw: Config = match serde_json::from_str(trimmed) {
        Ok(c) => c,
        Err(e) => {
            return ConfigCheck {
                errors: vec![format!("config.json: неверный тип или значение поля: {e}")],
                effective: Config::default(),
            }
        }
    };
    let errors = validate(&raw);
    ConfigCheck {
        errors,
        effective: raw.clamped(),
    }
}

/// Static validator for `--check-config` (STT 0.2.2, raw-field checks in
/// 0.2.3). Returns human-readable errors for the RAW config; an empty list
/// means the config is valid and needs no clamping.
pub fn validate(cfg: &Config) -> Vec<String> {
    fn norm_phrase(s: &str) -> String {
        s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
    }
    let mut errors: Vec<String> = Vec::new();
    if cfg.hotkey_vk == 0 {
        errors.push("hotkey_vk: недопустимое значение 0 (ожидается код клавиши 1..65535)".into());
    }
    let lang = cfg.language.trim().to_ascii_lowercase();
    if !matches!(lang.as_str(), "auto" | "ru" | "en") {
        errors.push(format!(
            "language: недопустимое значение «{}» (ожидается auto, ru или en)",
            cfg.language
        ));
    }
    if cfg.max_record_secs == 0 || cfg.max_record_secs > MAX_RECORD_SECS {
        errors.push(format!(
            "max_record_secs: {} вне диапазона 1..={} (значение было бы зажато)",
            cfg.max_record_secs, MAX_RECORD_SECS
        ));
    }
    if !(500..=5000).contains(&cfg.min_record_ms) {
        errors.push(format!(
            "min_record_ms: {} вне диапазона 500..=5000 (значение было бы зажато)",
            cfg.min_record_ms
        ));
    }
    let mode = cfg.voice_mode.trim().to_ascii_lowercase();
    if !matches!(mode.as_str(), "auto" | "dictation" | "commands") {
        errors.push(format!(
            "voice_mode: недопустимое значение «{}» (ожидается auto, dictation или commands)",
            cfg.voice_mode
        ));
    }
    let wake_trim = cfg.wake_word.trim();
    if wake_trim.is_empty() {
        errors.push("wake_word пуст".into());
    } else {
        let filtered: String = wake_trim
            .to_lowercase()
            .chars()
            .filter(|ch| ch.is_alphanumeric() || *ch == '-' || *ch == '_')
            .collect();
        if filtered.is_empty() {
            errors.push(format!("wake_word: недопустимое значение «{}»", cfg.wake_word));
        } else if filtered.chars().count() > 40 {
            errors.push("wake_word: длиннее 40 символов".into());
        } else if filtered != wake_trim.to_lowercase() {
            errors.push(format!(
                "wake_word: недопустимые символы в «{}» (разрешены буквы, цифры, '-' и '_')",
                cfg.wake_word
            ));
        }
    }
    if cfg.volume_step == 0 || cfg.volume_step > 50 {
        errors.push(format!(
            "volume_step: {} вне диапазона 1..=50 (значение было бы зажато)",
            cfg.volume_step
        ));
    }
    if cfg.app_aliases.len() > 128 {
        errors.push(format!(
            "app_aliases: слишком много записей ({}, максимум 128)",
            cfg.app_aliases.len()
        ));
    }
    for (key, value) in &cfg.app_aliases {
        let k = key.trim();
        let v = value.trim();
        if k.is_empty() {
            errors.push(format!("app_aliases: пустой псевдоним для «{value}»"));
        } else if v.is_empty() {
            errors.push(format!("app_aliases[{k}]: пустой target"));
        } else if k.chars().count() > 80 {
            errors.push(format!("app_aliases[{k}]: псевдоним длиннее 80 символов"));
        } else if v.chars().count() > 260 {
            errors.push(format!("app_aliases[{k}]: target длиннее 260 символов"));
        }
    }
    if cfg.custom_commands.len() > MAX_CUSTOM_COMMANDS {
        errors.push(format!(
            "custom_commands: слишком много команд ({}, максимум {})",
            cfg.custom_commands.len(),
            MAX_CUSTOM_COMMANDS
        ));
    }
    let wake = norm_phrase(&cfg.wake_word);
    let builtin_wakes = ["jarvis", "джарвис", "жарвис"];
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    for (i, cmd) in cfg.custom_commands.iter().enumerate() {
        let kind = cmd.kind.trim().to_ascii_lowercase();
        if !matches!(kind.as_str(), "launch" | "powershell" | "cmd") {
            errors.push(format!(
                "custom_commands[{i}]: неизвестный type «{}» (ожидается launch, powershell или cmd)",
                cmd.kind
            ));
        }
        if cmd.target.trim().is_empty() {
            errors.push(format!("custom_commands[{i}]: пустой target"));
        } else if cmd.target.trim().chars().count() > MAX_TARGET_CHARS {
            errors.push(format!(
                "custom_commands[{i}]: target длиннее {MAX_TARGET_CHARS} символов"
            ));
        }
        if cmd.phrases.is_empty() {
            errors.push(format!("custom_commands[{i}]: нет ни одной фразы"));
        } else if cmd.phrases.len() > MAX_COMMAND_PHRASES {
            errors.push(format!(
                "custom_commands[{i}]: слишком много фраз ({}, максимум {MAX_COMMAND_PHRASES})",
                cmd.phrases.len()
            ));
        }
        for phrase in &cmd.phrases {
            let p = norm_phrase(phrase);
            if p.is_empty() {
                errors.push(format!("custom_commands[{i}]: пустая фраза"));
                continue;
            }
            if phrase.trim().chars().count() > MAX_PHRASE_CHARS {
                errors.push(format!(
                    "custom_commands[{i}]: фраза длиннее {MAX_PHRASE_CHARS} символов"
                ));
            }
            if let Some(prev) = seen.get(&p) {
                errors.push(format!(
                    "custom_commands[{i}]: фраза «{phrase}» дублирует команду №{}",
                    prev + 1
                ));
            } else {
                seen.insert(p.clone(), i);
            }
            if !wake.is_empty() && p.contains(&wake)
                || builtin_wakes.iter().any(|w| p.split(|c: char| !c.is_alphanumeric()).any(|t| t == *w))
            {
                errors.push(format!(
                    "custom_commands[{i}]: фраза «{phrase}» содержит кодовое слово"
                ));
            }
        }
        if matches!(kind.as_str(), "powershell" | "cmd") && !cfg.shell_enabled {
            errors.push(format!(
                "custom_commands[{i}]: shell-команда задана, но shell_enabled=false (она не сработает)"
            ));
        }
    }
    errors
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_hold_ctrl_alt_pause_auto_language_60s() {
        let c = Config::default();
        assert!(c.hotkey_ctrl && c.hotkey_alt && !c.hotkey_shift);
        assert_eq!(c.hotkey_vk, VK_PAUSE);
        assert_eq!(c.language, "auto");
        assert!(!c.toggle);
        assert_eq!(c.max_record_secs, 60);
        assert_eq!(c.min_record_ms, 1500, "1.5 s minimum command window by default");
        assert!(c.mute_button, "gamepad Mute trigger is enabled by default");
        assert_eq!(c.voice_mode, "auto");
        assert_eq!(c.wake_word, "jarvis");
        assert!(!c.dry_run);
        assert!(!c.shell_enabled, "shell commands must be opt-in");
        assert_eq!(c.volume_step, 10);
        assert!(c.app_aliases.is_empty());
        assert!(c.custom_commands.is_empty());
    }

    #[test]
    fn auto_language_uses_system_ui_language_and_unknown_falls_back_to_english() {
        assert_eq!(resolve_language("auto", 0x0419), "ru", "Russian system");
        assert_eq!(resolve_language("auto", 0x0409), "en", "English system");
        assert_eq!(resolve_language("auto", 0x0407), "en", "German system → en for now");
        assert_eq!(resolve_language("auto", 0x040D), "en", "Hebrew → en fallback");
        assert_eq!(resolve_language("ru", 0x0409), "ru", "explicit RU overrides system");
        assert_eq!(resolve_language("en", 0x0419), "en", "explicit EN overrides system");
        assert_eq!(resolve_language(" AUTO ", 0x0419), "ru");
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
        // Old 0.1.x fields still deserialize and gain safe operator defaults.
        assert_eq!(parsed.voice_mode, "auto");
        assert!(!parsed.shell_enabled);
        assert!(!parsed.dry_run);
        assert_eq!(parsed.volume_step, 10);
    }

    #[test]
    fn clamp_blocks_bad_values_and_accepts_voice_operator_fields() {
        let mut c = Config {
            hotkey_vk: 0,
            language: " EN ".into(),
            max_record_secs: 999,
            voice_mode: "COMMANDS".into(),
            wake_word: "  Jarvis! ".into(),
            volume_step: 0,
            ..Config::default()
        };
        let k = c.clamped();
        assert_eq!(k.hotkey_vk, VK_PAUSE);
        assert_eq!(k.language, "en");
        assert_eq!(k.max_record_secs, 300, "hard cap ceiling raised to 300 s in 0.2.7");
        assert_eq!(k.voice_mode, "commands");
        assert_eq!(k.wake_word, "jarvis");
        assert_eq!(k.volume_step, 1);
        c.language = "auto".into();
        c.voice_mode = "dictation".into();
        c.volume_step = 200;
        c.max_record_secs = 0;
        let k = c.clamped();
        assert_eq!(k.language, "auto");
        assert_eq!(k.voice_mode, "dictation");
        assert_eq!(k.volume_step, 50);
        assert_eq!(k.max_record_secs, 1);
        c.max_record_secs = 240;
        assert_eq!(c.clamped().max_record_secs, 240, "long toggle dictation accepted up to 300 s");
        c.min_record_ms = 10;
        assert_eq!(c.clamped().min_record_ms, 500);
        c.min_record_ms = 99_000;
        assert_eq!(c.clamped().min_record_ms, 5000);
        assert!(validate(&Config { min_record_ms: 100, ..Config::default() })
            .iter()
            .any(|e| e.contains("min_record_ms")));
        assert!(validate(&Config::default()).is_empty());
        c.language = "de".into();
        c.voice_mode = "hack".into();
        c.wake_word = "!!!".into();
        let k = c.clamped();
        assert_eq!(k.language, "auto");
        assert_eq!(k.voice_mode, "auto");
        assert_eq!(k.wake_word, "jarvis");
        assert_eq!(k.resolved_language(), resolve_language("auto", system_ui_language()));
    }

    #[test]
    fn custom_commands_and_aliases_are_sanitized() {
        let c = Config {
            app_aliases: BTreeMap::from([
                (" Танки ".to_string(), " tanki.exe ".to_string()),
                ("".to_string(), "x".to_string()),
                ("bad".to_string(), "".to_string()),
            ]),
            custom_commands: vec![
                CustomCommand {
                    phrases: vec!["  ебани-ка танки ".into(), "".into(), "запусти танки".into()],
                    kind: " LAUNCH ".into(),
                    target: " tanki.exe ".into(),
                    confirm: None,
                },
                CustomCommand { phrases: vec!["x".into()], kind: "format-disk".into(), target: "c:".into(), confirm: None },
                CustomCommand { phrases: vec![], kind: "cmd".into(), target: "echo hi".into(), confirm: None },
                CustomCommand {
                    phrases: vec!["почисти".into()],
                    kind: "PowerShell".into(),
                    target: "Remove-Item $env:TEMP\\x".into(),
                    confirm: None,
                },
            ],
            ..Config::default()
        }
        .clamped();
        assert_eq!(c.app_aliases.len(), 1);
        assert_eq!(c.app_aliases.get("танки").map(String::as_str), Some("tanki.exe"));
        assert_eq!(c.custom_commands.len(), 2);
        assert_eq!(c.custom_commands[0].kind, "launch");
        assert!(!c.custom_commands[0].requires_confirm());
        assert_eq!(c.custom_commands[0].phrases.len(), 2);
        assert_eq!(c.custom_commands[1].kind, "powershell");
        assert!(c.custom_commands[1].requires_confirm(), "shell commands confirm by default");
        let no_confirm = CustomCommand { confirm: Some(false), ..c.custom_commands[1].clone() };
        assert!(no_confirm.requires_confirm(), "shell confirmation cannot be disabled by confirm:false");
        let launch_confirm = CustomCommand { confirm: Some(true), ..c.custom_commands[0].clone() };
        assert!(launch_confirm.requires_confirm());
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

    #[test]
    fn config_validator_reports_conflicts_unknown_types_and_duplicates() {
        use crate::config::CustomCommand;
        let mut c = Config::default();
        assert!(validate(&c).is_empty(), "default config is valid");
        c.custom_commands.push(CustomCommand {
            phrases: vec!["открой блокнот".into()],
            kind: "launch".into(),
            target: "notepad.exe".into(),
            confirm: None,
        });
        assert!(validate(&c).is_empty(), "launch command without shell is valid");

        let mut bad = Config::default();
        bad.shell_enabled = true;
        bad.custom_commands = vec![
            CustomCommand { phrases: vec!["проверка".into(), "Проверка".into(), "джаРвис проверка".into()], kind: "powershell".into(), target: "echo ok".into(), confirm: Some(false) },
            CustomCommand { phrases: vec!["проверка".into()], kind: "powershell".into(), target: "echo dup".into(), confirm: None },
            CustomCommand { phrases: vec!["".into()], kind: "python".into(), target: "".into(), confirm: None },
        ];
        let errs = validate(&bad);
        let text = errs.join("\n");
        assert!(text.contains("дублирует"), "duplicate phrase: {text}");
        assert!(text.contains("содержит кодовое слово"), "wake word in phrase: {text}");
        assert!(text.contains("неизвестный type"), "unknown type: {text}");
        assert!(text.contains("пустой target"), "empty target: {text}");
        assert!(text.contains("пустая фраза"), "empty phrase: {text}");

        // Shell commands with shell_enabled=false are reported as not working.
        let mut off = Config::default();
        off.shell_enabled = false;
        off.custom_commands.push(CustomCommand { phrases: vec!["тест".into()], kind: "cmd".into(), target: "echo hi".into(), confirm: None });
        assert!(validate(&off).join("\n").contains("shell_enabled=false"));
        // "Jarvis" in a launch phrase is also rejected (built-in wake form).
        let mut w = Config::default();
        w.custom_commands.push(CustomCommand { phrases: vec!["Jarvis открой".into()], kind: "launch".into(), target: "notepad.exe".into(), confirm: None });
        assert!(validate(&w).join("\n").contains("содержит кодовое слово"));
    }

    #[test]
    fn check_config_text_reports_raw_errors_instead_of_clamped_ok() {
        // Valid raw config passes and keeps its effective values.
        let valid = r#"{
            "language": "en", "voice_mode": "commands", "max_record_secs": 30, "volume_step": 20,
            "wake_word": "Jarvis", "shell_enabled": true,
            "custom_commands": [
                {"phrases": ["почисти temp"], "type": "powershell", "target": "echo ok", "confirm": true},
                {"phrases": ["открой блокнот"], "type": "launch", "target": "notepad.exe"}
            ]
        }"#;
        let ok = check_config_text(valid);
        assert!(ok.errors.is_empty(), "valid config must pass: {:?}", ok.errors);
        assert_eq!(ok.effective.language, "en");
        assert_eq!(ok.effective.voice_mode, "commands");
        assert_eq!(ok.effective.custom_commands.len(), 2);
        assert_eq!(ok.effective.volume_step, 20);

        // Unknown type `python` must be reported, not silently clamped away.
        let r = check_config_text(r#"{"custom_commands":[{"phrases":["запусти скрипт"],"type":"python","target":"script.py"}]}"#);
        assert!(
            r.errors.iter().any(|e| e.contains("неизвестный type") && e.contains("python")),
            "{:?}",
            r.errors
        );
        assert!(r.effective.custom_commands.is_empty(), "clamped summary view drops invalid entries");

        // Empty target.
        let r = check_config_text(r#"{"custom_commands":[{"phrases":["открой"],"type":"launch","target":"   "}]}"#);
        assert!(r.errors.iter().any(|e| e.contains("пустой target")), "{:?}", r.errors);

        // Invalid JSON and non-object roots.
        let r = check_config_text("{not json");
        assert!(r.errors.iter().any(|e| e.contains("некорректный JSON")), "{:?}", r.errors);
        let r = check_config_text("[1,2,3]");
        assert!(r.errors.iter().any(|e| e.contains("JSON-объектом")), "{:?}", r.errors);

        // Wrong field types.
        let r = check_config_text(r#"{"max_record_secs": "sixty"}"#);
        assert!(r.errors.iter().any(|e| e.contains("неверный тип")), "{:?}", r.errors);
        let r = check_config_text(r#"{"custom_commands": "none"}"#);
        assert!(r.errors.iter().any(|e| e.contains("неверный тип")), "{:?}", r.errors);

        // Clamp-only bad values are flagged instead of silently accepted.
        let r = check_config_text(
            r#"{"hotkey_vk":0,"max_record_secs":999,"volume_step":0,"language":"de","voice_mode":"hack","wake_word":"!!!"}"#,
        );
        let joined = r.errors.join("\n");
        for needle in ["hotkey_vk", "max_record_secs", "volume_step", "language", "voice_mode", "wake_word"] {
            assert!(joined.contains(needle), "{needle} error missing: {joined}");
        }
        // Empty / oversized command fields.
        let r = check_config_text(r#"{"custom_commands":[{"phrases":[],"type":"launch","target":"x.exe"}]}"#);
        assert!(r.errors.iter().any(|e| e.contains("нет ни одной фразы")), "{:?}", r.errors);
        let r = check_config_text(r#"{"custom_commands":[{"phrases":["x"],"type":"launch","target":""}]}"#);
        assert!(r.errors.iter().any(|e| e.contains("empty") || e.contains("пустой target")), "{:?}", r.errors);
        let r = check_config_text(r#"{"custom_commands":[{"phrases":["ok"],"type":"launch","target":"x.exe"}],"app_aliases":{"":"a.exe"}}"#);
        assert!(r.errors.iter().any(|e| e.contains("app_aliases")), "{:?}", r.errors);

        // Duplicate phrases (case/whitespace normalized) and shell off.
        let r = check_config_text(
            r#"{"custom_commands":[
                {"phrases":["Проверка связи"],"type":"launch","target":"notepad.exe"},
                {"phrases":["проверка  связи"],"type":"cmd","target":"echo hi"}
            ]}"#,
        );
        let joined = r.errors.join("\n");
        assert!(joined.contains("дублирует"), "{joined}");
        assert!(joined.contains("shell_enabled=false"), "{joined}");

        // UTF-8 BOM is tolerated; case-insensitive enum/type spellings are valid.
        let r = check_config_text("\u{feff}{\"language\":\"RU\",\"voice_mode\":\"Dictation\",\"custom_commands\":[{\"phrases\":[\"x\"],\"type\":\"PowerShell\",\"target\":\"echo ok\"}],\"shell_enabled\":true}");
        assert!(r.errors.is_empty(), "{:?}", r.errors);
        assert_eq!(r.effective.language, "ru");
        assert_eq!(r.effective.voice_mode, "dictation");
    }

    #[test]
    fn check_config_file_handles_missing_valid_and_corrupt_files() {
        let dir = std::env::temp_dir().join(format!("dsm_stt_cfgcheck_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // Missing file → defaults are valid.
        let r = check_config_file(&dir);
        assert!(r.errors.is_empty(), "{:?}", r.errors);
        // Corrupt file → error (previously reported ok:true on defaults).
        std::fs::create_dir_all(dir.join("stt")).unwrap();
        std::fs::write(dir.join("stt").join("config.json"), b"{broken").unwrap();
        let r = check_config_file(&dir);
        assert!(r.errors.iter().any(|e| e.contains("некорректный JSON")), "{:?}", r.errors);
        // Bad raw config → error.
        std::fs::write(
            dir.join("stt").join("config.json"),
            br#"{"custom_commands":[{"phrases":["run"],"type":"python","target":""}]}"#,
        )
        .unwrap();
        let r = check_config_file(&dir);
        let joined = r.errors.join("\n");
        assert!(joined.contains("python") && joined.contains("пустой target"), "{joined}");
        // Valid config → no errors.
        std::fs::write(dir.join("stt").join("config.json"), br#"{"language":"en"}"#).unwrap();
        let r = check_config_file(&dir);
        assert!(r.errors.is_empty(), "{:?}", r.errors);
        assert_eq!(r.effective.language, "en");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hotwords_include_builtin_commands_and_cap_at_128() {
        let mut c = Config::default();
        for i in 0..200 {
            c.app_aliases.insert(format!("alias{i}"), format!("app{i}.exe"));
        }
        let h = c.hotwords();
        assert_eq!(h.len(), 128, "hotword cap must be 128 phrases");
        assert!(h.iter().any(|x| x == "громче"), "RU built-in command missing");
        assert!(h.iter().any(|x| x == "volume up"), "EN built-in command missing");
        assert!(h.iter().any(|x| x == "jarvis"));
        assert!(h.iter().any(|x| x == "alias0"));
        // Deduplicated and lower-cased.
        let mut c2 = Config::default();
        c2.app_aliases.insert("Jarvis".into(), "C:\\Tools\\Jarvis.exe".into());
        let h2 = c2.hotwords();
        assert_eq!(h2.iter().filter(|x| x.as_str() == "jarvis").count(), 1);
        assert!(h2.iter().any(|x| x == "jarvis.exe") || h2.iter().any(|x| x == "jarvis"));
    }
}
