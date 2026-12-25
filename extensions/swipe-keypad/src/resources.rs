//! Startup resource loading with size caps, tolerant BOM handling and clear
//! error codes. Kept free of reporter/GUI code so it is unit-testable.

use crate::lexicon::Lexicon;
use crate::model::Model;
use std::path::Path;

pub const MAX_MODEL_BYTES: u64 = 1024 * 1024;
pub const MAX_LEXICON_BYTES: u64 = 8 * 1024 * 1024;

/// Stable startup error code + technical detail (no user paths).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceError {
    pub code: &'static str,
    pub detail: String,
}

impl ResourceError {
    fn new(code: &'static str, detail: impl Into<String>) -> Self {
        Self { code, detail: detail.into() }
    }
}

struct Codes {
    missing: &'static str,
    too_big: &'static str,
    read: &'static str,
}

/// Read a data file with a size cap so a corrupt/huge file cannot exhaust RAM.
/// `None`/directory paths and oversize files are rejected before reading.
fn read_limited(path: &Path, max_bytes: u64, codes: &Codes, name: &str) -> Result<Vec<u8>, ResourceError> {
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(ResourceError::new(codes.missing, format!("{name}: file not found")));
        }
        Err(e) => return Err(ResourceError::new(codes.read, format!("{name}: {e}"))),
    };
    if !meta.is_file() {
        return Err(ResourceError::new(codes.read, format!("{name}: not a regular file")));
    }
    if meta.len() > max_bytes {
        return Err(ResourceError::new(
            codes.too_big,
            format!("{name}: {} bytes exceeds limit {} bytes", meta.len(), max_bytes),
        ));
    }
    std::fs::read(path).map_err(|e| ResourceError::new(codes.read, format!("{name}: {e}")))
}

/// Structural model checks that prevent panics/undefined geometry later.
pub fn validate_model(model: &Model) -> Result<(), String> {
    for (name, rows) in [
        ("ru", &model.keyboard.ru),
        ("en", &model.keyboard.en),
        ("sym", &model.keyboard.sym),
    ] {
        if rows.is_empty() {
            return Err(format!("keyboard.{name} has no rows"));
        }
        for (r, row) in rows.iter().enumerate() {
            if row.is_empty() {
                return Err(format!("keyboard.{name}[{r}] is empty"));
            }
        }
    }
    if model.decoder.points == 0 {
        return Err("decoder.points must be greater than 0".into());
    }
    if model.decoder.min_duration_ms >= model.decoder.max_duration_ms {
        return Err("decoder.min_duration_ms must be less than decoder.max_duration_ms".into());
    }
    if !(model.heatmap.min_word_len >= 1 && model.heatmap.min_word_len <= model.heatmap.max_word_len) {
        return Err("heatmap.min_word_len must be within 1..=heatmap.max_word_len".into());
    }
    Ok(())
}

/// Parse and validate `model.json` text (UTF-8 BOM tolerated).
pub fn parse_model(text: &str) -> Result<Model, ResourceError> {
    let model: Model = serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|e| ResourceError::new("E_MODEL_PARSE", format!("model.json: {e}")))?;
    validate_model(&model)
        .map_err(|e| ResourceError::new("E_MODEL_PARSE", format!("model.json: {e}")))?;
    Ok(model)
}

/// Parse and validate `lexicon.bin` bytes. Rejects empty, one-language and
/// malformed lexicons (see `Lexicon::from_bytes`).
pub fn parse_lexicon(bytes: &[u8]) -> Result<Lexicon, ResourceError> {
    Lexicon::from_bytes(bytes).map_err(|e| ResourceError::new("E_LEXICON_PARSE", e))
}

pub fn load_model(path: &Path) -> Result<Model, ResourceError> {
    let codes = Codes { missing: "E_MODEL_MISSING", too_big: "E_MODEL_TOO_BIG", read: "E_MODEL_READ" };
    let bytes = read_limited(path, MAX_MODEL_BYTES, &codes, "model.json")?;
    let text = std::str::from_utf8(&bytes).map_err(|e| {
        ResourceError::new("E_MODEL_UTF8", format!("model.json: invalid UTF-8 at byte {}", e.valid_up_to()))
    })?;
    parse_model(text)
}

pub fn load_lexicon(path: &Path) -> Result<Lexicon, ResourceError> {
    let codes = Codes {
        missing: "E_LEXICON_MISSING",
        too_big: "E_LEXICON_TOO_BIG",
        read: "E_LEXICON_READ",
    };
    let bytes = read_limited(path, MAX_LEXICON_BYTES, &codes, "lexicon.bin")?;
    parse_lexicon(&bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_path(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("dsm-swipe-res-{}-{tag}.tmp", std::process::id()))
    }

    #[test]
    fn bundled_model_and_lexicon_pass_validation() {
        let model = parse_model(include_str!("../data/model.json")).expect("bundled model.json");
        assert_eq!(model.version, 1);
        assert_eq!(model.transparency_percent, 35);
        let lex = parse_lexicon(include_bytes!("../data/lexicon.bin")).expect("bundled lexicon.bin");
        assert!(lex.ru.len() >= 55_000 && lex.en.len() >= 45_000, "ru={} en={}", lex.ru.len(), lex.en.len());
        // BOM-prefixed model text is accepted too.
        let bom = format!("\u{feff}{}", include_str!("../data/model.json"));
        assert!(parse_model(&bom).is_ok());

        let model_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("data/model.json");
        let lex_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("data/lexicon.bin");
        assert!(load_model(&model_path).is_ok());
        assert!(load_lexicon(&lex_path).is_ok());
    }

    #[test]
    fn missing_and_unreadable_files_report_clear_codes() {
        let missing = temp_path("missing");
        let _ = std::fs::remove_file(&missing);
        let e = load_model(&missing).unwrap_err();
        assert_eq!(e.code, "E_MODEL_MISSING");
        assert!(e.detail.contains("model.json"), "{}", e.detail);
        let e = load_lexicon(&missing).unwrap_err();
        assert_eq!(e.code, "E_LEXICON_MISSING");

        // A directory is not a regular file.
        let dir = temp_path("dir");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let e = load_model(&dir).unwrap_err();
        assert_eq!(e.code, "E_MODEL_READ");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bad_model_json_and_structure_are_rejected() {
        let e = parse_model("{ not json").unwrap_err();
        assert_eq!(e.code, "E_MODEL_PARSE");
        assert!(e.detail.contains("model.json"), "{}", e.detail);

        // Invalid UTF-8 in the file.
        let p = temp_path("utf8");
        std::fs::write(&p, [0xff, 0xfe, 0xfd]).unwrap();
        let e = load_model(&p).unwrap_err();
        assert_eq!(e.code, "E_MODEL_UTF8");
        let _ = std::fs::remove_file(&p);

        // Structurally broken model: empty layout rows would panic later.
        let mut v: serde_json::Value = serde_json::from_str(include_str!("../data/model.json")).unwrap();
        v["keyboard"]["ru"] = serde_json::json!([]);
        let e = parse_model(&v.to_string()).unwrap_err();
        assert_eq!(e.code, "E_MODEL_PARSE");
        assert!(e.detail.contains("keyboard.ru"), "{}", e.detail);
        let mut v: serde_json::Value = serde_json::from_str(include_str!("../data/model.json")).unwrap();
        v["keyboard"]["sym"] = serde_json::json!([[]]);
        let e = parse_model(&v.to_string()).unwrap_err();
        assert!(e.detail.contains("keyboard.sym"), "{}", e.detail);

        // Bad decoder bounds.
        let mut v: serde_json::Value = serde_json::from_str(include_str!("../data/model.json")).unwrap();
        v["decoder"]["points"] = serde_json::json!(0);
        let e = parse_model(&v.to_string()).unwrap_err();
        assert!(e.detail.contains("decoder.points"), "{}", e.detail);
        let mut v: serde_json::Value = serde_json::from_str(include_str!("../data/model.json")).unwrap();
        v["decoder"]["max_duration_ms"] = serde_json::json!(10);
        let e = parse_model(&v.to_string()).unwrap_err();
        assert!(e.detail.contains("min_duration_ms"), "{}", e.detail);
    }

    #[test]
    fn corrupt_or_incomplete_lexicon_is_rejected_with_clear_code() {
        let p = temp_path("lex");
        for bytes in [
            &b""[..],
            &b"DSML"[..],
            &b"DSML\x02\x00\x00\x00\x00\x00\x00"[..], // zero languages
            &b"NOPE\x02\x00\x00\x00\x02\x00\x00\x00"[..],
        ] {
            std::fs::write(&p, bytes).unwrap();
            let e = load_lexicon(&p).unwrap_err();
            assert_eq!(e.code, "E_LEXICON_PARSE", "bytes={bytes:?}");
            assert!(!e.detail.is_empty());
        }
        // Wrong version (legacy v1) is rejected explicitly.
        let p2 = temp_path("lexv1");
        std::fs::write(&p2, b"DSML\x01\x00\x00\x00\x02\x00\x00\x00").unwrap();
        let e = load_lexicon(&p2).unwrap_err();
        assert_eq!(e.code, "E_LEXICON_PARSE");
        assert!(e.detail.contains("версия"), "{}", e.detail);
        let _ = std::fs::remove_file(&p);
        let _ = std::fs::remove_file(&p2);
    }
}
