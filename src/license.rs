//! Payment-ready paid-feature license tokens (future use).
//!
//! Contract with a future payment/license server:
//! * the server issues a JSON token (`license.json`) and a detached
//!   RSA-3072 PSS/SHA-256 signature (`license.sig`, domain
//!   `DSM-ENTITLEMENT-TOKEN-V1\0`) after successful payment;
//! * the token lists paid `entitlements` (e.g. `swipe-keypad`) and is bound to
//!   this device via `device_thumbprint` — SHA-256 of the CNG device public
//!   key (see `crate::device_key`). The server can verify possession by asking
//!   the client to sign a random challenge (`dsm-security.exe
//!   sign-challenge`);
//! * the app verifies the pinned license public key, device binding and
//!   validity period offline. Copying the license files to another PC fails.
//!
//! No gating of existing features is enabled yet: this module is the secure
//! foundation for future paid modules. A production server must be the source
//! of truth for payments/refunds/revocations; the local token is only an
//! offline cache with a limited lifetime.

#![allow(dead_code)]

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Public part of the dedicated license-signing key. Keep in sync with
/// `scripts/new-license-signing-key.ps1`; private key stays on the server /
/// outside the repository.
pub const LICENSE_SIGNING_MODULUS_HEX: &str = "9a3734b59e98ab0c3d39dc0c3e5309d41fecd5978cabb7a21fe45f2d3491a34b8a9de52dc363d4ca627770ded6b9e95587453e27e4dd3de201e937fe3595e1447db746a6c1ad59e1dc292e6677140769a30b5c4b3a6e145ca8f34bd4f9e9097b329bdf5ad1d9e7a3c2855618861e6395c7a4b2141b3ccf5b05d8b895587e8bab657c632da792a9d8b2732e7d9ca6e519c844d0391840db909b34561dba6078097fd508280f3de877fbd47c7bb51611b43b911762b71ebec26dfe7130c68cb456bcf06106d8ad349945acca6679fe0a33d2267d71a0cfdf1208e91f10e098c6a9becb45edade8d42513cce34d5d035478795db8102b92401e2c7227b0c9c2b6a8a1e041193de02a9ea61ecdeec15f9f077f3be21b1681c178b343c3eb596ee8be1cf5065f1c93ff540fd1580fc7ddf4c895e6f9cd0f47f698ef050904476cef5ebc4c3593b31ef9d288316c5247d48580303eaf9f10c4fb92dc21fb7ba26bfe764020b1557132f037c868e1048ed8c11bd7524b5f1236ac8e859854b4c107fcf1";
pub const LICENSE_SIGNING_EXPONENT_HEX: &str = "010001";
/// Current license-signing key id (first 8 hex of SHA-256(public modulus)).
pub const LICENSE_SIGNING_KEY_ID: &str = "license-4255e438";
/// Trusted license-signing keys (rotation ring): add the next public key here,
/// ship an update signed by a key already in the ring, then switch the license
/// server to the new private key. Raw legacy signatures are tried against every
/// key; `DSM-SIG2 key_id=<id>` envelopes use the matching key directly.
pub const LICENSE_SIGNING_KEYS: &[crate::secure_pin::PinnedRsaKey] =
    &[crate::secure_pin::PinnedRsaKey {
        id: LICENSE_SIGNING_KEY_ID,
        modulus_hex: LICENSE_SIGNING_MODULUS_HEX,
        exponent_hex: LICENSE_SIGNING_EXPONENT_HEX,
    }];
pub const LICENSE_TOKEN_DOMAIN: &[u8] = b"DSM-ENTITLEMENT-TOKEN-V1\0";
const LICENSE_SCHEMA: u32 = 1;
const CLOCK_SKEW_SECS: u64 = 300;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct LicenseClaims {
    pub schema: u32,
    pub license_id: String,
    pub subject: String,
    pub entitlements: Vec<String>,
    pub device_thumbprint: String,
    pub issued_at: u64,
    #[serde(default)]
    pub expires_at: Option<u64>,
    #[serde(default)]
    pub nonce: String,
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn licenses_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("licenses")
}

pub fn token_path(data_dir: &Path) -> PathBuf {
    licenses_dir(data_dir).join("license.json")
}

pub fn signature_path(data_dir: &Path) -> PathBuf {
    licenses_dir(data_dir).join("license.sig")
}

fn valid_thumbprint(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn validate_claims(claims: &LicenseClaims, device_thumbprint: &str, now: u64) -> Result<(), String> {
    if claims.schema != LICENSE_SCHEMA {
        return Err(format!("неподдерживаемая версия лицензии: {}", claims.schema));
    }
    if claims.license_id.is_empty() || claims.license_id.len() > 128 {
        return Err("некорректный идентификатор лицензии".into());
    }
    if claims.subject.is_empty() || claims.subject.len() > 200 || claims.subject.chars().any(|c| c.is_control()) {
        return Err("некорректный владелец лицензии".into());
    }
    if claims.entitlements.is_empty() || claims.entitlements.len() > 32 {
        return Err("некорректный список оплаченных возможностей".into());
    }
    for e in &claims.entitlements {
        if e.is_empty()
            || e.len() > 64
            || !e.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        {
            return Err(format!("некорректная возможность в лицензии: «{e}»"));
        }
    }
    if !valid_thumbprint(&claims.device_thumbprint) {
        return Err("некорректная привязка лицензии к устройству".into());
    }
    if !claims.device_thumbprint.eq_ignore_ascii_case(device_thumbprint) {
        return Err("лицензия привязана к другому устройству".into());
    }
    if claims.issued_at > now.saturating_add(CLOCK_SKEW_SECS) {
        return Err("лицензия выдана в будущем (проверьте системные часы)".into());
    }
    if let Some(exp) = claims.expires_at {
        if exp <= now {
            return Err("срок действия лицензии истёк".into());
        }
    }
    if claims.nonce.len() > 128 || claims.nonce.chars().any(|c| c.is_control()) {
        return Err("некорректный nonce лицензии".into());
    }
    Ok(())
}

/// Verify a detached license token. `now` is unix time (pass current time or a
/// fixed value in tests). Signature is checked BEFORE JSON parsing.
pub fn verify_token(
    token_bytes: &[u8],
    signature: &[u8],
    device_thumbprint: &str,
    now: u64,
) -> Result<LicenseClaims, String> {
    if token_bytes.is_empty() || token_bytes.len() > 64 * 1024 {
        return Err("файл лицензии пуст или слишком большой".into());
    }
    // 0.2.11-beta.3: accepts the rotating delegated-token envelope (DSM-ROT1,
    // time-windowed like a TOTP step) as well as DSM-SIG2 and legacy raw sigs.
    crate::secure_pin::verify_rsa_pss_signature_ring_at(
        LICENSE_SIGNING_KEYS,
        "license-",
        LICENSE_TOKEN_DOMAIN,
        token_bytes,
        signature,
        now,
    )
    .map_err(|e| format!("подпись лицензии недействительна ({e})"))?;
    let claims: LicenseClaims =
        serde_json::from_slice(token_bytes).map_err(|_| "файл лицензии повреждён".to_string())?;
    validate_claims(&claims, device_thumbprint, now)?;
    Ok(claims)
}

/// Install a server-signed license after verification. Atomic write of both
/// files; an invalid token never touches the existing installed license.
pub fn install_license(
    data_dir: &Path,
    token_bytes: &[u8],
    signature: &[u8],
    device_thumbprint: &str,
) -> Result<LicenseClaims, String> {
    let claims = verify_token(token_bytes, signature, device_thumbprint, now_secs())?;
    let dir = licenses_dir(data_dir);
    fs::create_dir_all(&dir).map_err(|e| format!("не удалось создать папку лицензий: {e}"))?;
    write_atomic(&token_path(data_dir), token_bytes)?;
    write_atomic(&signature_path(data_dir), signature)?;
    Ok(claims)
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path.parent().ok_or_else(|| "нет папки лицензий".to_string())?;
    let tmp = parent.join(format!(
        ".{}.tmp{}",
        path.file_name().and_then(|s| s.to_str()).unwrap_or("lic"),
        std::process::id()
    ));
    {
        let mut f = fs::File::create(&tmp).map_err(|e| format!("не удалось записать лицензию: {e}"))?;
        f.write_all(bytes).map_err(|e| format!("не удалось записать лицензию: {e}"))?;
        f.sync_all().map_err(|e| format!("не удалось сохранить лицензию: {e}"))?;
    }
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("не удалось заменить файл лицензии: {e}")
    })
}

/// Load and verify the installed license (None = no license installed).
pub fn load_installed(data_dir: &Path, device_thumbprint: &str) -> Result<Option<LicenseClaims>, String> {
    let token = match fs::read(token_path(data_dir)) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("не удалось прочитать лицензию: {e}")),
    };
    let sig = fs::read(signature_path(data_dir))
        .map_err(|_| "файл подписи лицензии не найден".to_string())?;
    let claims = verify_token(&token, &sig, device_thumbprint, now_secs())?;
    Ok(Some(claims))
}

/// True when a valid license for this device includes `entitlement`.
pub fn has_entitlement(data_dir: &Path, entitlement: &str) -> Result<bool, String> {
    let key = crate::device_key::DeviceKey::open_or_create()?;
    let thumb = key.thumbprint()?;
    Ok(load_installed(data_dir, &thumb)?
        .map(|c| c.entitlements.iter().any(|e| e == entitlement))
        .unwrap_or(false))
}

/// Helper CLI: verify installed license for the current device and return JSON.
pub fn installed_license_json(data_dir: &Path) -> Result<String, String> {
    let key = crate::device_key::DeviceKey::open_or_create()?;
    let thumb = key.thumbprint()?;
    match load_installed(data_dir, &thumb) {
        Ok(Some(claims)) => Ok(serde_json::json!({
            "schema": 1,
            "valid": true,
            "device_backend": key.backend,
            "device_thumbprint": thumb,
            "license": claims,
        })
        .to_string()),
        Ok(None) => Ok(serde_json::json!({
            "schema": 1,
            "valid": false,
            "error": "лицензия не установлена",
            "device_backend": key.backend,
            "device_thumbprint": thumb,
        })
        .to_string()),
        Err(e) => Ok(serde_json::json!({
            "schema": 1,
            "valid": false,
            "error": e,
            "device_backend": key.backend,
            "device_thumbprint": thumb,
        })
        .to_string()),
    }
}

// ---------------------------------------------------------------------------
// Entitlement providers (pure core; edition policy lives in `crate::edition`)
// ---------------------------------------------------------------------------

/// Product ids exposed by `/api/license`. Default (Direct/Free) builds keep
/// gating disabled; Shareware/Steam editions enable it via `edition.rs`.
pub const PRODUCT_BASE: &str = "base";
pub const PRODUCT_SWIPE_KEYPAD: &str = "swipe-keypad";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SteamSnapshot {
    pub running: bool,
    pub owns_base: bool,
    pub dlc: Vec<String>,
}

fn sanitize_id(raw: &str) -> String {
    raw.trim()
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '-' || *c == '_')
        .take(48)
        .collect()
}

/// Compile-time gated Steamworks provider seam. With `--features steam` this is
/// where the dynamic `steam_api64.dll` binding will live; without an AppID it
/// returns an offline (not running) snapshot. The default build never loads
/// the Steam SDK.
#[cfg(feature = "steam")]
fn steam_provider_snapshot() -> SteamSnapshot {
    SteamSnapshot::default()
}

#[cfg(not(feature = "steam"))]
fn steam_provider_snapshot() -> SteamSnapshot {
    SteamSnapshot::default()
}

/// Dev/QA-only mock for the Steamworks provider. The real `steam_api64.dll`
/// integration needs an AppID; this parser is compiled only for tests/debug
/// builds and is unreachable from release binaries. `DSM_STEAM_MOCK` values:
/// ""/off, `owned`, `offline`, `owned,swipe-keypad`, `dlc`.
#[cfg(any(test, debug_assertions))]
pub fn parse_steam_mock(raw: &str) -> SteamSnapshot {
    let mut s = SteamSnapshot::default();
    for part in raw.split(',') {
        match part.trim().to_ascii_lowercase().as_str() {
            "" | "off" | "none" => {}
            "owned" | "offline" | "steam" => {
                s.running = true;
                s.owns_base = true;
            }
            "dlc" => {
                s.running = true;
                s.owns_base = true;
                s.dlc.push(PRODUCT_SWIPE_KEYPAD.to_string());
            }
            other => {
                let id = sanitize_id(other);
                if !id.is_empty() {
                    s.running = true;
                    s.dlc.push(id);
                }
            }
        }
    }
    s.dlc.sort();
    s.dlc.dedup();
    s
}

#[cfg(any(test, debug_assertions))]
pub fn mock_steam_snapshot() -> SteamSnapshot {
    parse_steam_mock(&std::env::var("DSM_STEAM_MOCK").unwrap_or_default())
}

#[cfg(any(test, debug_assertions))]
fn mock_entitlements() -> Vec<String> {
    std::env::var("DSM_MOCK_ENTITLEMENTS")
        .unwrap_or_default()
        .split(',')
        .filter_map(|p| {
            let id = sanitize_id(p);
            if id.is_empty() {
                None
            } else {
                Some(id)
            }
        })
        .collect()
}

/// Compose the entitlement status for an explicit edition. Pure and
/// unit-tested; `mock` is only non-empty in debug/test builds.
pub fn compose_status_with(
    edition: crate::edition::Edition,
    offline: Result<Option<LicenseClaims>, String>,
    steam: &SteamSnapshot,
    mock: &[String],
    now: u64,
) -> Value {
    let mut entitlements: Vec<String> = Vec::new();
    let mut sources: Vec<&str> = Vec::new();
    let mut offline_json = json!({"valid": false, "error": null, "subject": null, "expires_at": null});
    match offline {
        Ok(Some(c)) => {
            let expired = c.expires_at.map(|e| now >= e).unwrap_or(false);
            if expired {
                offline_json = json!({
                    "valid": false,
                    "error": "срок действия лицензии истёк",
                    "subject": c.subject,
                    "expires_at": c.expires_at,
                });
            } else {
                offline_json = json!({
                    "valid": true,
                    "error": null,
                    "subject": c.subject,
                    "expires_at": c.expires_at,
                });
                sources.push("offline_license");
                for e in c.entitlements {
                    if !entitlements.contains(&e) {
                        entitlements.push(e);
                    }
                }
            }
        }
        Ok(None) => {}
        Err(e) => {
            offline_json = json!({"valid": false, "error": e, "subject": null, "expires_at": null});
        }
    }
    if steam.running && steam.owns_base {
        sources.push("steam");
        if !entitlements.iter().any(|e| e == PRODUCT_BASE) {
            entitlements.push(PRODUCT_BASE.to_string());
        }
    }
    for d in &steam.dlc {
        if !entitlements.contains(d) {
            entitlements.push(d.clone());
        }
    }
    if !mock.is_empty() {
        sources.push("mock");
        for m in mock {
            if !entitlements.contains(m) {
                entitlements.push(m.clone());
            }
        }
    }
    let source = sources.first().copied().unwrap_or("none");
    let base_owned = entitlements.iter().any(|e| e == PRODUCT_BASE);
    let products = json!([
        {"id": PRODUCT_BASE, "name": "Just4Sense Mouse — база", "owned": base_owned},
        {"id": PRODUCT_SWIPE_KEYPAD, "name": "Swipe-KeyPad", "owned": entitlements.iter().any(|e| e == PRODUCT_SWIPE_KEYPAD)},
    ]);
    json!({
        "source": source,
        "sources": sources,
        "active": !entitlements.is_empty(),
        "gating_enabled": edition.gating_enabled(),
        "edition": edition.as_str(),
        "base": base_owned,
        "entitlements": entitlements,
        "products": products,
        "steam": {"running": steam.running, "owns_base": steam.owns_base, "dlc": steam.dlc},
        "offline_token": offline_json,
        "note": edition.note(),
    })
}

/// Compose the status for the default direct build (tests/legacy callers).
pub fn compose_status(
    offline: Result<Option<LicenseClaims>, String>,
    steam: &SteamSnapshot,
    mock: &[String],
    now: u64,
) -> Value {
    compose_status_with(crate::edition::Edition::Direct, offline, steam, mock, now)
}

/// Status for `/api/license` and `/api/bootstrap`. Opens/loads the device key
/// (CNG) to verify an installed offline token; errors are reported, not fatal.
/// Release builds never read mock entitlement environment variables.
pub fn status_json(data_dir: &Path) -> Value {
    let now = now_secs();
    let offline = match crate::device_key::DeviceKey::open_or_create() {
        Ok(key) => match key.thumbprint() {
            Ok(thumb) => load_installed(data_dir, &thumb),
            Err(e) => Err(e),
        },
        Err(e) => Err(format!("ключ устройства недоступен: {e}")),
    };
    #[cfg(any(test, debug_assertions))]
    let (steam, mock) = (mock_steam_snapshot(), mock_entitlements());
    #[cfg(not(any(test, debug_assertions)))]
    let (steam, mock) = (steam_provider_snapshot(), Vec::new());
    compose_status_with(crate::edition::current(), offline, &steam, &mock, now)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entitlement_status_is_informational_and_works_without_licenses() {
        let none = compose_status(Ok(None), &SteamSnapshot::default(), &[], 100);
        assert_eq!(none["source"], "none");
        assert_eq!(none["base"], false);
        assert_eq!(none["active"], false);
        assert_eq!(none["gating_enabled"], false);
        assert_eq!(none["products"][0]["owned"], false);

        let steam = SteamSnapshot { running: true, owns_base: true, dlc: vec!["swipe-keypad".into()] };
        let st = compose_status(Ok(None), &steam, &[], 100);
        assert_eq!(st["source"], "steam");
        assert_eq!(st["base"], true);
        assert_eq!(st["gating_enabled"], false);
        assert!(st["entitlements"].as_array().unwrap().iter().any(|v| v == "swipe-keypad"));

        let mock = vec!["base".to_string(), "swipe-keypad".to_string()];
        let m = compose_status(Ok(None), &SteamSnapshot::default(), &mock, 100);
        assert_eq!(m["source"], "mock");
        assert_eq!(m["base"], true);
        assert_eq!(m["products"][1]["owned"], true);

        let claims = LicenseClaims {
            schema: 1,
            license_id: "lic_1".into(),
            subject: "buyer-1".into(),
            entitlements: vec!["base".into(), "swipe-keypad".into()],
            device_thumbprint: "ab".repeat(32),
            issued_at: 10,
            expires_at: Some(200),
            nonce: "n1".into(),
        };
        let off = compose_status(Ok(Some(claims.clone())), &steam, &[], 100);
        assert_eq!(off["source"], "offline_license");
        assert_eq!(off["base"], true);
        assert_eq!(off["offline_token"]["valid"], true);
        assert_eq!(off["gating_enabled"], false);
        let expired = compose_status(Ok(Some(claims)), &SteamSnapshot::default(), &[], 300);
        assert_eq!(expired["source"], "none");
        assert_eq!(expired["offline_token"]["valid"], false);
        let err = compose_status(Err("bad".into()), &SteamSnapshot::default(), &[], 100);
        assert_eq!(err["source"], "none");
        assert_eq!(err["offline_token"]["error"], "bad");
    }

    #[test]
    fn steam_mock_parser_is_sanitized() {
        assert_eq!(parse_steam_mock(""), SteamSnapshot::default());
        assert_eq!(parse_steam_mock("off"), SteamSnapshot::default());
        let owned = parse_steam_mock("owned");
        assert!(owned.running && owned.owns_base && owned.dlc.is_empty());
        let dlc = parse_steam_mock("dlc");
        assert_eq!(dlc.dlc, vec!["swipe-keypad"]);
        let custom = parse_steam_mock("owned, SWIPE-KEYPAD, Bad ID!;DROP");
        assert!(custom.running && custom.owns_base);
        assert!(custom.dlc.contains(&"swipe-keypad".to_string()));
        assert!(custom.dlc.contains(&"badiddrop".to_string()));
        assert!(custom.dlc.len() <= 3);
    }

    #[test]
    fn thumbprint_validation() {
        assert!(valid_thumbprint(&"a".repeat(64)));
        assert!(!valid_thumbprint("abc"));
        assert!(!valid_thumbprint(&"g".repeat(64)));
    }

    #[test]
    fn claims_validation_rejects_expired_and_foreign_device() {
        let good = LicenseClaims {
            schema: 1,
            license_id: "lic_1".into(),
            subject: "buyer-1".into(),
            entitlements: vec!["swipe-keypad".into()],
            device_thumbprint: "ab".repeat(32),
            issued_at: 1_000,
            expires_at: Some(2_000),
            nonce: "n1".into(),
        };
        assert!(validate_claims(&good, &"ab".repeat(32), 1_500).is_ok());
        assert!(validate_claims(&good, &"cd".repeat(32), 1_500).is_err());
        assert!(validate_claims(&good, &"ab".repeat(32), 2_000).is_err());
        let mut future = good.clone();
        future.issued_at = 2_000;
        assert!(validate_claims(&future, &"ab".repeat(32), 1_000).is_err());
        let mut bad_ent = good.clone();
        bad_ent.entitlements = vec!["Swipe Keypad; DROP".into()];
        assert!(validate_claims(&bad_ent, &"ab".repeat(32), 1_500).is_err());
        let mut bad_schema = good;
        bad_schema.schema = 2;
        assert!(validate_claims(&bad_schema, &"ab".repeat(32), 1_500).is_err());
    }

    #[test]
    fn edition_controls_gating_and_note() {
        use crate::edition::Edition;
        for (ed, gating) in [
            (Edition::Direct, false),
            (Edition::Free, false),
            (Edition::Shareware, true),
            (Edition::Steam, true),
        ] {
            let v = compose_status_with(
                ed,
                Ok(None),
                &SteamSnapshot::default(),
                &[],
                100,
            );
            assert_eq!(v["gating_enabled"], gating, "edition {ed:?}");
            assert_eq!(v["edition"], ed.as_str());
            assert!(!v["note"].as_str().unwrap().contains("rc2"));
            assert!(!v["note"].as_str().unwrap().contains("rc3"));
        }
    }
}
