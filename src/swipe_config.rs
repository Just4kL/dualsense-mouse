//! Host-side read/write of Swipe-KeyPad settings (`<data_dir>/swipe/config.json`).
//!
//! The extension reads this file at startup (`--data-dir <data_dir>`); the
//! host writes a partial patch and restarts the enabled extension. Unknown
//! fields (schema/future keys) are preserved. `reset_adaptation` is a command
//! flag: the host writes `true`, restarts the extension and immediately clears
//! it back to `false` so a later restart does not reset adaptation again.

use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

pub fn config_path() -> PathBuf {
    crate::v2config::data_dir().join("swipe").join("config.json")
}

fn defaults() -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("schema".into(), json!(1));
    m.insert("opacity".into(), json!(65));
    m.insert("language".into(), json!("auto"));
    m.insert("auto_cap".into(), json!(true));
    // An empty list means "use the extension's built-in/model quick replies".
    m.insert("quick_replies".into(), json!([]));
    m
}

fn read_object(path: &Path) -> Map<String, Value> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Map::new();
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(m)) => m,
        _ => Map::new(),
    }
}

fn sanitize_opacity(v: &Value) -> u8 {
    let n = match v {
        Value::Number(num) => num.as_f64(),
        Value::String(s) => s.trim().trim_end_matches('%').parse::<f64>().ok(),
        _ => None,
    };
    match n {
        Some(x) if x.is_finite() && x > 0.0 && x <= 1.0 => (x * 100.0).round().clamp(10.0, 100.0) as u8,
        Some(x) if x.is_finite() => x.round().clamp(10.0, 100.0) as u8,
        _ => 65,
    }
}

fn sanitize_language(v: &Value) -> &'static str {
    let s = v.as_str().unwrap_or("auto").trim().to_ascii_lowercase();
    let lang = s.split(['-', '_']).next().unwrap_or("");
    match lang {
        "ru" => "ru",
        "en" => "en",
        _ => "auto",
    }
}

fn sanitize_bool(v: &Value, default: bool) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|x| x != 0.0).unwrap_or(default),
        Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "on" => true,
            "false" | "0" | "no" | "off" => false,
            _ => default,
        },
        _ => default,
    }
}

fn sanitize_quick_replies(v: &Value) -> Vec<String> {
    let Some(arr) = v.as_array() else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    for item in arr {
        let Some(s) = item.as_str() else { continue };
        let t: String = s.trim().chars().take(120).collect();
        if t.is_empty() || out.iter().any(|x| x == &t) {
            continue;
        }
        out.push(t);
        if out.len() >= 32 {
            break;
        }
    }
    out
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|x| x != 0.0).unwrap_or(false),
        Value::String(s) => {
            let t = s.trim().to_ascii_lowercase();
            !t.is_empty() && !matches!(t.as_str(), "false" | "0" | "no" | "off" | "none" | "null")
        }
        _ => false,
    }
}

fn with_defaults(fields: &mut Map<String, Value>) {
    for (k, v) in defaults() {
        fields.entry(k).or_insert(v);
    }
    // Normalize even hand-edited values so the extension and UI agree.
    let op = sanitize_opacity(fields.get("opacity").unwrap_or(&Value::Null));
    let lang = sanitize_language(fields.get("language").unwrap_or(&Value::Null));
    let cap = sanitize_bool(fields.get("auto_cap").unwrap_or(&Value::Null), true);
    let quick = sanitize_quick_replies(fields.get("quick_replies").unwrap_or(&Value::Null));
    fields.insert("opacity".into(), json!(op));
    fields.insert("language".into(), json!(lang));
    fields.insert("auto_cap".into(), json!(cap));
    fields.insert("quick_replies".into(), json!(quick));
}

fn public_view(fields: &Map<String, Value>) -> Value {
    json!({
        "opacity": fields.get("opacity").cloned().unwrap_or(json!(65)),
        "language": fields.get("language").cloned().unwrap_or(json!("auto")),
        "auto_cap": fields.get("auto_cap").cloned().unwrap_or(json!(true)),
        "quick_replies": fields.get("quick_replies").cloned().unwrap_or(json!([])),
    })
}

pub fn load_public_at(path: &Path) -> Value {
    let mut fields = read_object(path);
    with_defaults(&mut fields);
    public_view(&fields)
}

pub fn load_public() -> Value {
    load_public_at(&config_path())
}

fn write_object(path: &Path, fields: &Map<String, Value>) -> Result<(), String> {
    let json_text = serde_json::to_string_pretty(&Value::Object(fields.clone())).map_err(|e| e.to_string())?;
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent).map_err(|e| format!("не удалось создать папку настроек Swipe-KeyPad: {e}"))?;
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
        return Err(format!("не удалось сохранить настройки Swipe-KeyPad: {e}"));
    }
    Ok(())
}

/// Apply a partial patch. Returns `(public_view, reset_adaptation_requested)`.
pub fn save_patch_at(path: &Path, patch: &Value) -> Result<(Value, bool), String> {
    let Some(patch_obj) = patch.as_object() else {
        return Err("Ожидается JSON-объект настроек".into());
    };
    let mut fields = read_object(path);
    with_defaults(&mut fields);
    if let Some(v) = patch_obj.get("opacity") {
        fields.insert("opacity".into(), json!(sanitize_opacity(v)));
    }
    if let Some(v) = patch_obj.get("language") {
        fields.insert("language".into(), json!(sanitize_language(v)));
    }
    if let Some(v) = patch_obj.get("auto_cap") {
        fields.insert("auto_cap".into(), json!(sanitize_bool(v, true)));
    }
    if let Some(v) = patch_obj.get("quick_replies") {
        fields.insert("quick_replies".into(), json!(sanitize_quick_replies(v)));
    }
    let reset = patch_obj
        .get("reset_adaptation")
        .map(truthy)
        .unwrap_or(false);
    if reset {
        fields.insert("reset_adaptation".into(), json!(true));
    }
    write_object(path, &fields)?;
    Ok((public_view(&fields), reset))
}

pub fn save_patch(patch: &Value) -> Result<(Value, bool), String> {
    save_patch_at(&config_path(), patch)
}

/// Clear the one-shot `reset_adaptation` command flag after the extension was
/// restarted (called by the host `/api/swipe/config` handler).
pub fn clear_reset_at(path: &Path) -> Result<Value, String> {
    let mut fields = read_object(path);
    with_defaults(&mut fields);
    if fields.get("reset_adaptation").map(truthy).unwrap_or(false) {
        fields.insert("reset_adaptation".into(), json!(false));
        write_object(path, &fields)?;
    }
    Ok(public_view(&fields))
}

pub fn clear_reset() -> Result<Value, String> {
    clear_reset_at(&config_path())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_path(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dsm_swipe_config_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("swipe").join("config.json")
    }

    #[test]
    fn defaults_and_missing_file() {
        let p = tmp_path("missing");
        let v = load_public_at(&p);
        assert_eq!(v["opacity"], 65);
        assert_eq!(v["language"], "auto");
        assert_eq!(v["auto_cap"], true);
        assert_eq!(v["quick_replies"], json!([]));
    }

    #[test]
    fn patch_clamps_sanitizes_and_preserves_unknown_fields() {
        let p = tmp_path("patch");
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, r#"{"schema":1,"future_flag":42,"opacity":999,"language":"en-US"}"#).unwrap();
        let (v, reset) = save_patch_at(
            &p,
            &json!({
                "opacity": 0.72,
                "language": "de",
                "auto_cap": "false",
                "quick_replies": [" Ок ", "Ок", "", 5, "Да", "Спасибо"],
                "unknown_patch_key": true,
            }),
        )
        .unwrap();
        assert!(!reset);
        assert_eq!(v["opacity"], 72);
        assert_eq!(v["language"], "auto");
        assert_eq!(v["auto_cap"], false);
        assert_eq!(v["quick_replies"], json!(["Ок", "Да", "Спасибо"]));
        let disk: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(disk["future_flag"], 42);
        assert!(disk.get("unknown_patch_key").is_none());
        // Clamp bounds and string percent.
        let (v2, _) = save_patch_at(&p, &json!({"opacity": "5%", "language": "ru-RU"})).unwrap();
        assert_eq!(v2["opacity"], 10);
        assert_eq!(v2["language"], "ru");
        let (v3, _) = save_patch_at(&p, &json!({"opacity": 150})).unwrap();
        assert_eq!(v3["opacity"], 100);
        let _ = std::fs::remove_dir_all(p.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn reset_adaptation_is_one_shot_and_cleared() {
        let p = tmp_path("reset");
        let (_, reset) = save_patch_at(&p, &json!({"reset_adaptation": true})).unwrap();
        assert!(reset);
        let disk: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(disk["reset_adaptation"], true);
        let cleared = clear_reset_at(&p).unwrap();
        assert_eq!(cleared["opacity"], 65);
        let disk2: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(disk2["reset_adaptation"], false);
        let _ = std::fs::remove_dir_all(p.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn corrupt_file_falls_back_to_defaults_and_rejects_non_object() {
        let p = tmp_path("corrupt");
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, "{not json").unwrap();
        let v = load_public_at(&p);
        assert_eq!(v["opacity"], 65);
        assert!(save_patch_at(&p, &json!(["bad"])).is_err());
        let (ok, _) = save_patch_at(&p, &json!({"opacity": 80})).unwrap();
        assert_eq!(ok["opacity"], 80);
        let _ = std::fs::remove_dir_all(p.parent().unwrap().parent().unwrap());
    }
}
