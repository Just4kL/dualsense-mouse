//! Optional per-extension settings at `<data_dir>\swipe\config.json` and the
//! persisted decoder adaptation at `<data_dir>\swipe\adaptation.json`.
//!
//! The host owns `config.json` (the extension only reads it at startup; the
//! host restarts the extension to apply changes). Parsing is deliberately
//! tolerant: a missing file means "defaults = legacy 0.3.0 behaviour", unknown
//! keys are ignored and every bad/out-of-range value falls back to its
//! default instead of preventing the keyboard from starting.
//!
//! `config.json` (all keys optional, schema 1):
//! ```json
//! {
//!   "schema": 1,
//!   "opacity": 65,            // overlay opacity %, 10..100 (default 65 = legacy 35 % transparency);
//!                             // a 0..1 fraction is also accepted (0.65 -> 65)
//!   "language": "auto",       // "auto" | "ru" | "en" (UI strings; auto = Windows UI language, RU fallback)
//!   "auto_cap": true,         // sentence-start auto-capitalization (default true; manual Shift always works)
//!   "quick_replies": ["Ок"],  // optional custom quick-reply list; empty/absent = model defaults
//!   "reset_adaptation": false // true (or non-zero counter): clear decoder adaptation on startup
//! }
//! ```

use crate::decoder::Adaptation;
use crate::ui::UiLang;
use serde_json::Value;
use std::path::{Path, PathBuf};

pub const CONFIG_SCHEMA: u32 = 1;
/// Overlay opacity percent: 65 % opaque == the legacy 35 % transparency.
pub const DEFAULT_OPACITY_PERCENT: u8 = 65;
pub const MIN_OPACITY_PERCENT: u8 = 10;
pub const MAX_OPACITY_PERCENT: u8 = 100;
pub const MAX_QUICK_REPLIES: usize = 32;
pub const MAX_QUICK_REPLY_CHARS: usize = 120;
pub const ADAPTATION_FILE_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LanguageSetting {
    Auto,
    Ru,
    En,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    /// Overlay opacity in percent (`MIN_OPACITY_PERCENT..=MAX_OPACITY_PERCENT`).
    pub opacity: u8,
    /// UI language selector; `Auto` resolves from the OS UI language.
    pub language: LanguageSetting,
    /// Automatic sentence-start capitalization (manual Shift is unaffected).
    pub auto_cap: bool,
    /// Sanitized custom quick replies; `None` keeps the model defaults
    /// (language-specific defaults and contextual `after` replies).
    pub quick_replies: Option<Vec<String>>,
    /// Startup command: reset the decoder's online adaptation (and the
    /// persisted `adaptation.json`).
    pub reset_adaptation: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            opacity: DEFAULT_OPACITY_PERCENT,
            language: LanguageSetting::Auto,
            auto_cap: true,
            quick_replies: None,
            reset_adaptation: false,
        }
    }
}

impl Config {
    /// Legacy `transparency_percent` for the GDI overlay: 65 % opacity → 35.
    pub fn transparency_percent(&self) -> u8 {
        100u8.saturating_sub(self.opacity)
    }

    pub fn resolve_language(&self, os_langid: Option<u16>) -> UiLang {
        resolve_language(self.language, os_langid)
    }
}

/// Resolve the UI language from the config selector and the OS LANGID.
/// Explicit `ru`/`en` win; `auto` uses the OS (RU only for Russian, EN for any
/// other known UI language, RU fallback when detection is unavailable).
pub fn resolve_language(setting: LanguageSetting, os_langid: Option<u16>) -> UiLang {
    match setting {
        LanguageSetting::Ru => UiLang::Ru,
        LanguageSetting::En => UiLang::En,
        LanguageSetting::Auto => match os_langid {
            Some(id) => UiLang::from_langid(id),
            None => UiLang::Ru,
        },
    }
}

pub fn config_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("swipe")
}

pub fn config_path(data_dir: &Path) -> PathBuf {
    config_dir(data_dir).join("config.json")
}

pub fn adaptation_path(data_dir: &Path) -> PathBuf {
    config_dir(data_dir).join("adaptation.json")
}

fn parse_opacity(value: &Value) -> Option<u8> {
    let raw = match value {
        Value::Number(n) => n.as_f64()?,
        Value::String(s) => s.trim().trim_end_matches('%').trim().parse::<f64>().ok()?,
        _ => return None,
    };
    if !raw.is_finite() || raw <= 0.0 {
        return None;
    }
    // 0..1 = fraction of full opacity (CSS-like), >1 = percent.
    let pct = if raw <= 1.0 { raw * 100.0 } else { raw };
    Some(pct.round().clamp(MIN_OPACITY_PERCENT as f64, MAX_OPACITY_PERCENT as f64) as u8)
}

fn parse_language(value: &Value) -> Option<LanguageSetting> {
    let s = value.as_str()?.trim().to_ascii_lowercase();
    match s.as_str() {
        "auto" | "" => Some(LanguageSetting::Auto),
        "ru" | "ru-ru" | "russian" | "русский" => Some(LanguageSetting::Ru),
        "en" | "en-us" | "en-gb" | "english" => Some(LanguageSetting::En),
        _ => None,
    }
}

fn parse_bool(value: &Value) -> Option<bool> {
    match value {
        Value::Bool(b) => Some(*b),
        Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "on" => Some(true),
            "false" | "0" | "no" | "off" => Some(false),
            _ => None,
        },
        Value::Number(n) => match n.as_f64() {
            Some(v) if v == 0.0 => Some(false),
            Some(v) if v == 1.0 => Some(true),
            _ => None,
        },
        _ => None,
    }
}

/// `reset_adaptation` is a command: `true`, a non-zero integer/counter or a
/// non-empty command token all request a reset; `false`/`0`/`"false"` do not.
fn parse_command(value: &Value) -> bool {
    match value {
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|v| v != 0.0 && v.is_finite()).unwrap_or(false),
        Value::String(s) => {
            let v = s.trim().to_ascii_lowercase();
            !(v.is_empty() || matches!(v.as_str(), "false" | "0" | "no" | "off"))
        }
        _ => false,
    }
}

fn parse_quick_replies(value: &Value) -> Option<Vec<String>> {
    let arr = value.as_array()?;
    let mut out: Vec<String> = Vec::new();
    for item in arr {
        let Some(s) = item.as_str() else { continue };
        let cleaned: String = s.trim().chars().take(MAX_QUICK_REPLY_CHARS).collect();
        let cleaned = cleaned.trim().to_string();
        if cleaned.is_empty() || out.iter().any(|x| x == &cleaned) {
            continue;
        }
        out.push(cleaned);
        if out.len() >= MAX_QUICK_REPLIES {
            break;
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Tolerant pure parser. Invalid JSON, a non-object root or bad individual
/// values fall back to `Config::default()` (legacy behaviour).
pub fn parse_config(text: &str) -> Config {
    let mut cfg = Config::default();
    let Ok(value) = serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')) else {
        return cfg;
    };
    let Some(obj) = value.as_object() else {
        return cfg;
    };
    if let Some(v) = obj.get("opacity") {
        if let Some(o) = parse_opacity(v) {
            cfg.opacity = o;
        }
    }
    if let Some(v) = obj.get("language") {
        if let Some(l) = parse_language(v) {
            cfg.language = l;
        }
    }
    if let Some(v) = obj.get("auto_cap") {
        if let Some(b) = parse_bool(v) {
            cfg.auto_cap = b;
        }
    }
    if let Some(v) = obj.get("quick_replies") {
        cfg.quick_replies = parse_quick_replies(v);
    }
    if let Some(v) = obj.get("reset_adaptation") {
        cfg.reset_adaptation = parse_command(v);
    }
    cfg
}

/// Load `<data_dir>\swipe\config.json`. A missing file is not a warning;
/// a malformed/unreadable one yields defaults plus a human-readable warning.
pub fn load_config(data_dir: &Path) -> (Config, Option<String>) {
    let path = config_path(data_dir);
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            let trimmed = text.trim_start_matches('\u{feff}');
            match serde_json::from_str::<Value>(trimmed) {
                Ok(Value::Object(_)) => (parse_config(trimmed), None),
                Ok(_) => (
                    Config::default(),
                    Some(format!("{}: JSON root is not an object; defaults used", path.display())),
                ),
                Err(e) => (
                    Config::default(),
                    Some(format!("{}: invalid JSON ({e}); defaults used", path.display())),
                ),
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Config::default(), None),
        Err(e) => (
            Config::default(),
            Some(format!("{}: unreadable ({e}); defaults used", path.display())),
        ),
    }
}

// ---------------------------------------------------------------------------
// Persisted decoder adaptation
// ---------------------------------------------------------------------------

/// Parse `adaptation.json`. Missing/garbled parts fall back to neutral
/// adaptation; offsets are clamped to the same bounds `Decoder::adapt` uses.
pub fn parse_adaptation(text: &str) -> Option<(Adaptation, Adaptation)> {
    let value = serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')).ok()?;
    let obj = value.as_object()?;
    if obj.get("version").and_then(Value::as_u64) != Some(ADAPTATION_FILE_VERSION as u64) {
        return None;
    }
    let part = |key: &str| -> Adaptation {
        let mut a = Adaptation::new();
        let Some(o) = obj.get(key).and_then(Value::as_object) else {
            return a;
        };
        let num = |k: &str| o.get(k).and_then(Value::as_f64).filter(|v| v.is_finite());
        a.dx = num("dx").unwrap_or(0.0).clamp(-0.45, 0.45) as f32;
        a.dy = num("dy").unwrap_or(0.0).clamp(-0.35, 0.35) as f32;
        a.accepted = o
            .get("accepted")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .min(u32::MAX as u64) as u32;
        a
    };
    Some((part("ru"), part("en")))
}

/// Load `<data_dir>\swipe\adaptation.json`; `None` means "start neutral".
pub fn load_adaptation(path: &Path) -> Option<(Adaptation, Adaptation)> {
    let text = std::fs::read_to_string(path).ok()?;
    parse_adaptation(&text)
}

/// Persist the current adaptation. `sx_scale`/`sy_scale` are not trained by
/// `Decoder::adapt` (always 1.0) and are not stored.
pub fn save_adaptation(path: &Path, ru: &Adaptation, en: &Adaptation) -> std::io::Result<()> {
    let part = |a: &Adaptation| {
        serde_json::json!({ "dx": a.dx, "dy": a.dy, "accepted": a.accepted })
    };
    let doc = serde_json::json!({
        "version": ADAPTATION_FILE_VERSION,
        "ru": part(ru),
        "en": part(en),
    });
    let mut text = serde_json::to_string_pretty(&doc).unwrap_or_else(|_| "{}".into());
    text.push('\n');
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_legacy_behavior() {
        let c = Config::default();
        assert_eq!(c.opacity, 65);
        assert_eq!(c.transparency_percent(), 35);
        assert_eq!(c.language, LanguageSetting::Auto);
        assert!(c.auto_cap);
        assert_eq!(c.quick_replies, None);
        assert!(!c.reset_adaptation);
        // Missing file, empty text, garbage and non-object roots → defaults.
        assert_eq!(parse_config("{}"), c);
        assert_eq!(parse_config(""), c);
        assert_eq!(parse_config("not json at all"), c);
        assert_eq!(parse_config("[1,2,3]"), c);
        assert_eq!(parse_config("\"string\""), c);
        // Unknown keys are ignored.
        assert_eq!(parse_config(r#"{"future_option": 42}"#), c);
        // BOM + full valid document.
        let full = parse_config(
            "\u{feff}{\"schema\":1,\"opacity\":80,\"language\":\"en\",\"auto_cap\":false,\"quick_replies\":[\"Да\",\"Нет\"],\"reset_adaptation\":true}",
        );
        assert_eq!(full.opacity, 80);
        assert_eq!(full.transparency_percent(), 20);
        assert_eq!(full.language, LanguageSetting::En);
        assert!(!full.auto_cap);
        assert_eq!(full.quick_replies, Some(vec!["Да".into(), "Нет".into()]));
        assert!(full.reset_adaptation);
    }

    #[test]
    fn opacity_accepts_percent_fraction_and_strings_and_clamps() {
        assert_eq!(parse_config(r#"{"opacity": 65}"#).opacity, 65);
        assert_eq!(parse_config(r#"{"opacity": 100}"#).opacity, 100);
        assert_eq!(parse_config(r#"{"opacity": 10}"#).opacity, 10);
        // 0..1 fractions (CSS-like).
        assert_eq!(parse_config(r#"{"opacity": 0.65}"#).opacity, 65);
        assert_eq!(parse_config(r#"{"opacity": 0.9}"#).opacity, 90);
        assert_eq!(parse_config(r#"{"opacity": 1.0}"#).opacity, 100);
        // Strings, including a trailing percent sign.
        assert_eq!(parse_config(r#"{"opacity": "75"}"#).opacity, 75);
        assert_eq!(parse_config(r#"{"opacity": "75%"}"#).opacity, 75);
        // Out-of-range values clamp into 10..=100.
        assert_eq!(parse_config(r#"{"opacity": 5}"#).opacity, 10);
        assert_eq!(parse_config(r#"{"opacity": 999}"#).opacity, 100);
        assert_eq!(parse_config(r#"{"opacity": 0.01}"#).opacity, 10);
        // Bad types/values fall back to the 65 % default.
        for bad in ["\"bright\"", "true", "null", "[]", "{}", "0", "-5", "\"NaN\""] {
            let c = parse_config(&format!(r#"{{"opacity": {bad}}}"#));
            assert_eq!(c.opacity, 65, "opacity={bad}");
        }
    }

    #[test]
    fn language_auto_cap_and_reset_parse_tolerantly() {
        assert_eq!(parse_config(r#"{"language":"ru"}"#).language, LanguageSetting::Ru);
        assert_eq!(parse_config(r#"{"language":"RU"}"#).language, LanguageSetting::Ru);
        assert_eq!(parse_config(r#"{"language":"en-US"}"#).language, LanguageSetting::En);
        assert_eq!(parse_config(r#"{"language":"auto"}"#).language, LanguageSetting::Auto);
        assert_eq!(parse_config(r#"{"language":"klingon"}"#).language, LanguageSetting::Auto);
        assert_eq!(parse_config(r#"{"language":42}"#).language, LanguageSetting::Auto);

        assert!(!parse_config(r#"{"auto_cap": false}"#).auto_cap);
        assert!(parse_config(r#"{"auto_cap": "false"}"#).auto_cap == false);
        assert!(parse_config(r#"{"auto_cap": 0}"#).auto_cap == false);
        assert!(parse_config(r#"{"auto_cap": true}"#).auto_cap);
        // Bad values fall back to the enabled default.
        assert!(parse_config(r#"{"auto_cap": "maybe"}"#).auto_cap);
        assert!(parse_config(r#"{"auto_cap": 7}"#).auto_cap);
        assert!(parse_config(r#"{"auto_cap": null}"#).auto_cap);

        assert!(parse_config(r#"{"reset_adaptation": true}"#).reset_adaptation);
        assert!(parse_config(r#"{"reset_adaptation": 3}"#).reset_adaptation);
        assert!(parse_config(r#"{"reset_adaptation": "2026-12-25T10:00:00Z"}"#).reset_adaptation);
        assert!(!parse_config(r#"{"reset_adaptation": false}"#).reset_adaptation);
        assert!(!parse_config(r#"{"reset_adaptation": 0}"#).reset_adaptation);
        assert!(!parse_config(r#"{"reset_adaptation": "false"}"#).reset_adaptation);
        assert!(!parse_config(r#"{"reset_adaptation": null}"#).reset_adaptation);
    }

    #[test]
    fn quick_replies_are_sanitized_and_bad_values_keep_defaults() {
        let c = parse_config(r#"{"quick_replies": ["  Да  ", "", "Нет", "Да", 5, null, "  "]}"#);
        assert_eq!(c.quick_replies, Some(vec!["Да".into(), "Нет".into()]));
        // Not an array / empty / only garbage / too short strings → defaults.
        assert_eq!(parse_config(r#"{"quick_replies": "Да"}"#).quick_replies, None);
        assert_eq!(parse_config(r#"{"quick_replies": []}"#).quick_replies, None);
        assert_eq!(parse_config(r#"{"quick_replies": [1, 2, 3]}"#).quick_replies, None);
        assert_eq!(parse_config(r#"{"quick_replies": ["", "   "]}"#).quick_replies, None);
        assert_eq!(parse_config(r#"{"quick_replies": null}"#).quick_replies, None);
        // Long entries are truncated to MAX_QUICK_REPLY_CHARS (Unicode-safe).
        let long = "я".repeat(MAX_QUICK_REPLY_CHARS + 50);
        let c = parse_config(&format!(r#"{{"quick_replies": ["{long}"]}}"#));
        let list = c.quick_replies.expect("truncated list");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].chars().count(), MAX_QUICK_REPLY_CHARS);
        // Count is capped.
        let items: Vec<String> = (0..MAX_QUICK_REPLIES + 10).map(|i| format!("\"r{i}\"")).collect();
        let c = parse_config(&format!(r#"{{"quick_replies": [{}]}}"#, items.join(",")));
        assert_eq!(c.quick_replies.unwrap().len(), MAX_QUICK_REPLIES);
    }

    #[test]
    fn adaptation_roundtrip_clamps_and_rejects_bad_files() {
        let mut ru = Adaptation::new();
        ru.dx = 0.12;
        ru.dy = -0.07;
        ru.accepted = 9;
        let mut en = Adaptation::new();
        en.dx = -0.2;
        en.dy = 0.05;
        en.accepted = 4;
        let dir = std::env::temp_dir().join(format!("dsm-swipe-cfg-test-{}", std::process::id()));
        let path = adaptation_path(&dir);
        save_adaptation(&path, &ru, &en).expect("save adaptation");
        let (r, e) = load_adaptation(&path).expect("load adaptation");
        assert!((r.dx - 0.12).abs() < 1e-5 && (r.dy + 0.07).abs() < 1e-5 && r.accepted == 9);
        assert!((e.dx + 0.2).abs() < 1e-5 && (e.dy - 0.05).abs() < 1e-5 && e.accepted == 4);
        assert_eq!((r.sx_scale, r.sy_scale), (1.0, 1.0));
        let _ = std::fs::remove_dir_all(&dir);

        // Missing file / bad version / garbage → neutral (None).
        assert!(load_adaptation(Path::new("Z:\\definitely\\missing\\adaptation.json")).is_none());
        assert!(parse_adaptation("nope").is_none());
        assert!(parse_adaptation(r#"{"version": 2, "ru": {"dx": 0.3}}"#).is_none());
        assert!(parse_adaptation(r#"{"ru": {"dx": 0.3}}"#).is_none());
        // Out-of-bounds offsets are clamped; missing language parts are neutral.
        let (r, e) = parse_adaptation(r#"{"version":1,"ru":{"dx":9.0,"dy":-9.0,"accepted":-3}}"#).unwrap();
        assert_eq!(r.dx, 0.45);
        assert_eq!(r.dy, -0.35);
        assert_eq!(r.accepted, 0);
        assert_eq!((e.dx, e.dy, e.accepted), (0.0, 0.0, 0));
    }
}
