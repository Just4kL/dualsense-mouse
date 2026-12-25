//! About / Credit screen data: bundled release notes and legal documents.
//!
//! Everything is compiled into the binary (`include_str!`) so the Credit page
//! works fully offline and never needs the docs directory next to the exe.

use serde_json::{json, Value};
use std::path::Path;

const RELEASE_NOTES: &str = include_str!(concat!(
    "../docs/release-notes-",
    env!("CARGO_PKG_VERSION"),
    ".md"
));
const EULA: &str = include_str!("../EULA.md");
const THIRD_PARTY: &str = include_str!("../THIRD-PARTY-NOTICES.md");
const LICENSE_POLICY: &str = include_str!("../LICENSE-POLICY.md");
const LICENSE_TEXT: &str = include_str!("../LICENSE");

pub const COPYRIGHT: &str = "© 2026 Just4Sense product of Just4KL brand. All rights reserved.";

/// JSON payload for `GET /api/about` (token-protected like every other API).
pub fn json(data_dir: &Path) -> Value {
    let edition = crate::edition::current();
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "version_label": "Бета",
        "edition": edition.as_str(),
        "edition_title": edition.title(),
        "copyright": COPYRIGHT,
        "splash": "/credit-splash.svg",
        "license": crate::license::status_json(data_dir),
        "sections": {
            "release_notes": RELEASE_NOTES,
            "third_party": THIRD_PARTY,
            "eula": EULA,
            "license_policy": LICENSE_POLICY,
            "license": LICENSE_TEXT
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_documents_are_present_and_expected() {
        assert!(RELEASE_NOTES.contains(env!("CARGO_PKG_VERSION")));
        assert!(RELEASE_NOTES.contains("Just4Sense Mouse"));
        assert!(EULA.contains("EULA") || EULA.contains("Соглашение"));
        assert!(THIRD_PARTY.contains("Third-party") || THIRD_PARTY.contains("сторонних"));
        assert!(LICENSE_POLICY.contains("Лицензионная политика"));
        assert!(LICENSE_TEXT.contains("All rights reserved"));
        assert!(COPYRIGHT.contains("2026") && COPYRIGHT.contains("Just4KL brand") && COPYRIGHT.contains("All rights reserved"));
    }

    #[test]
    fn json_contains_credit_sections_and_edition() {
        let tmp = std::env::temp_dir().join(format!("dsm_about_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let v = json(&tmp);
        assert_eq!(v["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(v["copyright"], COPYRIGHT);
        assert_eq!(v["splash"], "/credit-splash.svg");
        assert_eq!(v["edition"], crate::edition::current().as_str());
        assert!(!v["edition_title"].as_str().unwrap_or("").is_empty());
        for key in ["release_notes", "third_party", "eula", "license_policy", "license"] {
            let s = v["sections"][key].as_str().unwrap_or("");
            assert!(s.len() > 80, "section {key} must be bundled");
        }
        assert!(v["license"].is_object());
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
