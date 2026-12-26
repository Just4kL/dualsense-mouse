//! Host-side read/write of the STT extension settings (`<data_dir>/stt/config.json`).
//!
//! The STT extension itself never writes config (it only reads at startup).
//! The web UI edits a small, validated subset of fields through
//! `/api/stt/config`: language (auto/ru/en), voice_mode
//! (auto/dictation/commands), wake_word, wake_word_required, dry_run,
//! shell_enabled, mute_button, toggle (press-ON / press-OFF recording),
//! max_record_secs (1..=300, default 60) and volume_step. All other fields
//! (hotkeys, aliases, PowerShell/cmd `custom_commands`) are preserved untouched.

use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

pub const UI_KEYS: &[&str] = &[
    "language",
    "voice_mode",
    "wake_word",
    "wake_word_required",
    "dry_run",
    "shell_enabled",
    "mute_button",
    "toggle",
    "max_record_secs",
    "volume_step",
];

pub fn config_path() -> PathBuf {
    crate::v2config::data_dir().join("stt").join("config.json")
}

fn defaults() -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("language".into(), json!("auto"));
    m.insert("voice_mode".into(), json!("auto"));
    m.insert("wake_word".into(), json!("jarvis"));
    m.insert("wake_word_required".into(), json!(false));
    m.insert("dry_run".into(), json!(false));
    m.insert("shell_enabled".into(), json!(false));
    m.insert("mute_button".into(), json!(true));
    m.insert("toggle".into(), json!(false));
    m.insert("max_record_secs".into(), json!(60));
    m.insert("volume_step".into(), json!(10));
    m
}

/// Read the JSON object and, when the file exists but is corrupt, keep a
/// timestamped backup (`config.json.corrupt-<unix>`) so custom commands,
/// aliases and hotkeys are never silently lost on the next save.
fn read_object_with_warning(path: &Path) -> (Map<String, Value>, Option<String>) {
    let Ok(text) = std::fs::read_to_string(path) else {
        return (Map::new(), None);
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(m)) => (m, None),
        _ => {
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let name = format!("config.json.corrupt-{stamp}");
            let backup = path.with_file_name(&name);
            let warning = match std::fs::copy(path, &backup) {
                Ok(_) => format!(
                    "Файл настроек STT повреждён; исходник сохранён как {name}, загружены значения по умолчанию."
                ),
                Err(e) => format!(
                    "Файл настроек STT повреждён и не читается; резервная копия не создана ({e}), загружены значения по умолчанию."
                ),
            };
            (Map::new(), Some(warning))
        }
    }
}

fn read_object(path: &Path) -> Map<String, Value> {
    read_object_with_warning(path).0
}

fn sanitize_field(key: &str, value: &Value) -> Option<Value> {
    match key {
        "language" => {
            let v = value.as_str().unwrap_or("auto").trim().to_ascii_lowercase();
            Some(json!(match v.as_str() {
                "ru" => "ru",
                "en" => "en",
                _ => "auto",
            }))
        }
        "voice_mode" => {
            let v = value.as_str().unwrap_or("auto").trim().to_ascii_lowercase();
            Some(json!(match v.as_str() {
                "dictation" => "dictation",
                "commands" => "commands",
                _ => "auto",
            }))
        }
        "wake_word" => {
            let raw = value.as_str().unwrap_or("jarvis").trim().to_lowercase();
            let cleaned: String = raw
                .chars()
                .filter(|c| c.is_alphanumeric() || *c == '-' || *c == '_')
                .take(40)
                .collect();
            Some(json!(if cleaned.is_empty() { "jarvis".to_string() } else { cleaned }))
        }
        "dry_run" | "shell_enabled" | "mute_button" | "wake_word_required" | "toggle" => {
            Some(json!(value.as_bool().unwrap_or_else(|| defaults().get(key).and_then(Value::as_bool).unwrap_or(false))))
        }
        // STT 0.2.7: 1..=300 s (default 60); the toggle mode uses the longer
        // values for press-ON / press-OFF dictation.
        "max_record_secs" => {
            let n = value.as_u64().or_else(|| value.as_str().and_then(|s| s.trim().parse::<u64>().ok()));
            Some(json!(n.unwrap_or(60).clamp(1, 300)))
        }
        "volume_step" => {
            let n = value.as_u64().or_else(|| value.as_str().and_then(|s| s.trim().parse::<u64>().ok()));
            Some(json!(n.unwrap_or(10).clamp(1, 50)))
        }
        _ => None,
    }
}

fn with_defaults(fields: &mut Map<String, Value>) {
    for (k, v) in defaults() {
        fields.entry(k).or_insert(v);
    }
    // Normalize the UI fields even when present in an older/hand-edited file.
    for &k in UI_KEYS {
        if let Some(v) = fields.get(k).cloned() {
            if let Some(clean) = sanitize_field(k, &v) {
                fields.insert(k.to_string(), clean);
            }
        }
    }
}

fn public_view(fields: &Map<String, Value>, warning: Option<&str>) -> Value {
    let mut out = Map::new();
    for &k in UI_KEYS {
        if let Some(v) = fields.get(k) {
            out.insert(k.to_string(), v.clone());
        }
    }
    let custom_count = fields
        .get("custom_commands")
        .and_then(Value::as_array)
        .map(|a| a.len())
        .unwrap_or(0);
    let aliases_count = fields
        .get("app_aliases")
        .and_then(Value::as_object)
        .map(|o| o.len())
        .unwrap_or(0);
    out.insert("custom_commands_count".into(), json!(custom_count));
    out.insert("app_aliases_count".into(), json!(aliases_count));
    if let Some(w) = warning {
        out.insert("config_warning".into(), json!(w));
    }
    Value::Object(out)
}

pub fn load_public_at(path: &Path) -> Value {
    let (mut fields, warning) = read_object_with_warning(path);
    with_defaults(&mut fields);
    public_view(&fields, warning.as_deref())
}

pub fn load_public() -> Value {
    load_public_at(&config_path())
}

/// Apply a partial JSON patch (only known UI keys) and write the file
/// atomically. Returns the sanitized public view.
pub fn save_patch_at(path: &Path, patch: &Value) -> Result<Value, String> {
    let Some(patch_obj) = patch.as_object() else {
        return Err("Ожидается JSON-объект настроек".into());
    };
    let mut fields = read_object(path);
    with_defaults(&mut fields);
    for key in UI_KEYS {
        if let Some(v) = patch_obj.get(*key) {
            if let Some(clean) = sanitize_field(key, v) {
                fields.insert((*key).to_string(), clean);
            }
        }
    }
    let json_text = serde_json::to_string_pretty(&Value::Object(fields.clone())).map_err(|e| e.to_string())?;
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent).map_err(|e| format!("не удалось создать папку настроек STT: {e}"))?;
    let tmp = parent.join(format!(".config.tmp{}", std::process::id()));
    let write_result = (|| -> std::io::Result<()> {
        use std::io::Write;
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(json_text.as_bytes())?;
        f.write_all(b"\n")?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    })();
    if let Err(e) = write_result {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("не удалось сохранить настройки STT: {e}"));
    }
    Ok(public_view(&fields, None))
}

pub fn save_patch(patch: &Value) -> Result<Value, String> {
    save_patch_at(&config_path(), patch)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_path(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dsm_stt_config_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("stt").join("config.json")
    }

    #[test]
    fn defaults_and_missing_file_are_safe() {
        let p = tmp_path("missing");
        let v = load_public_at(&p);
        assert_eq!(v["language"], "auto");
        assert_eq!(v["voice_mode"], "auto");
        assert_eq!(v["wake_word"], "jarvis");
        assert_eq!(v["wake_word_required"], false);
        assert_eq!(v["dry_run"], false);
        assert_eq!(v["shell_enabled"], false);
        assert_eq!(v["mute_button"], true);
        assert_eq!(v["toggle"], false, "hold/tap-latch recording stays the default");
        assert_eq!(v["max_record_secs"], 60, "default recording cap is 60 s");
        assert_eq!(v["volume_step"], 10);
        assert_eq!(v["custom_commands_count"], 0);
    }

    #[test]
    fn patch_roundtrip_clamps_and_preserves_other_fields() {
        let p = tmp_path("patch");
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(
            &p,
            r#"{
              "hotkey_vk": 19, "hotkey_ctrl": true, "language": "ru", "toggle": false,
              "custom_commands": [{"phrases":["привет"],"type":"cmd","target":"echo hi"}],
              "app_aliases": {"танки": "tanki.exe"},
              "some_future_field": 42
            }"#,
        )
        .unwrap();
        let saved = save_patch_at(
            &p,
            &json!({
                "language": "en",
                "voice_mode": "commands",
                "wake_word_required": true,
                "dry_run": true,
                "shell_enabled": true,
                "mute_button": false,
                "toggle": true,
                "max_record_secs": 999,
                "volume_step": 200,
                "wake_word": " Jarvis! ",
                "hotkey_vk": 1,
                "custom_commands": [],
            }),
        )
        .unwrap();
        assert_eq!(saved["language"], "en");
        assert_eq!(saved["voice_mode"], "commands");
        assert_eq!(saved["wake_word_required"], true);
        assert_eq!(saved["dry_run"], true);
        assert_eq!(saved["shell_enabled"], true);
        assert_eq!(saved["mute_button"], false);
        assert_eq!(saved["toggle"], true, "press-ON / press-OFF recording roundtrips");
        assert_eq!(saved["max_record_secs"], 300, "clamped to 1..=300 for long dictation");
        assert_eq!(saved["volume_step"], 50, "clamped to 1..=50");
        assert_eq!(saved["wake_word"], "jarvis");
        assert_eq!(saved["custom_commands_count"], 1);
        assert_eq!(saved["app_aliases_count"], 1);
        let disk: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(disk["hotkey_vk"], 19, "non-UI field untouched");
        assert_eq!(disk["some_future_field"], 42);
        assert_eq!(disk["custom_commands"][0]["target"], "echo hi");
        assert_eq!(disk["app_aliases"]["танки"], "tanki.exe");
        assert_eq!(disk["voice_mode"], "commands");
        // Invalid values fall back to safe defaults.
        let saved2 = save_patch_at(
            &p,
            &json!({ "language": "de", "voice_mode": "hack", "volume_step": 0, "dry_run": "yes", "wake_word_required": "yes", "toggle": "yes", "max_record_secs": 0 }),
        )
        .unwrap();
        assert_eq!(saved2["language"], "auto");
        assert_eq!(saved2["voice_mode"], "auto");
        assert_eq!(saved2["volume_step"], 1);
        assert_eq!(saved2["dry_run"], false);
        assert_eq!(saved2["wake_word_required"], false);
        assert_eq!(saved2["toggle"], false);
        assert_eq!(saved2["max_record_secs"], 1);
        assert!(save_patch_at(&p, &json!(["not", "an", "object"])).is_err());
        let _ = std::fs::remove_dir_all(p.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn corrupt_config_is_backed_up_instead_of_silently_lost() {
        let p = tmp_path("corrupt");
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, "{ broken json with custom_commands").unwrap();
        let v = load_public_at(&p);
        assert_eq!(v["language"], "auto");
        let warn = v["config_warning"].as_str().expect("warning must be exposed");
        assert!(warn.contains("config.json.corrupt-"), "warning: {warn}");
        let backups: Vec<_> = std::fs::read_dir(p.parent().unwrap())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("config.json.corrupt-"))
            .collect();
        assert_eq!(backups.len(), 1, "exactly one backup created");
        assert_eq!(
            std::fs::read_to_string(backups[0].path()).unwrap(),
            "{ broken json with custom_commands"
        );
        // A later save writes a valid config; the backup stays intact and the
        // returned public view no longer carries the warning.
        let saved = save_patch_at(&p, &json!({ "language": "ru" })).unwrap();
        assert!(saved.get("config_warning").is_none());
        let disk: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(disk["language"], "ru");
        assert!(backups[0].path().exists());
        let _ = std::fs::remove_dir_all(p.parent().unwrap().parent().unwrap());
    }
}
