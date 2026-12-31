//! Paid-feature license tokens and host-only extension grants.
//!
//! Contract with the payment/license server (or the offline issuance scripts):
//! * a JSON token + detached RSA-3072 PSS/SHA-256 signature (domain
//!   `DSM-ENTITLEMENT-TOKEN-V1\0`) grant `entitlements` and/or explicit
//!   `extensions` (`{ id, min_version, max_version, plan }`);
//! * the token is bound to this device via `device_thumbprint` — SHA-256 of
//!   the CNG device public key (see `crate::device_key`). The server can verify
//!   possession by asking the client to sign a random challenge
//!   (`dsm-security.exe sign-challenge`);
//! * the main app verifies the pinned license key ring (including short-lived
//!   `DSM-ROT1` rotating tokens certified by a pinned root key), device
//!   binding, validity period, extension id and covered version range offline.
//!   Copying the files to another PC fails;
//! * paid (`premium: true`) extensions are gated by the host: a dedicated
//!   token lives in `<data_dir>\licenses\extensions\<id>.json/.sig` (or the
//!   main `licenses/license.json/.sig` carries an `extensions` grant). The
//!   extension process never receives or validates the token. Base features
//!   remain ungated in the Direct edition.
//!
//! A production server must be the source of truth for payments/refunds/
//! revocations; the local token is only an offline cache with a limited
//! lifetime.

#![allow(dead_code)]

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};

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
    /// Paid extension grants: id + covered version range (host-validated).
    #[serde(default)]
    pub extensions: Vec<ExtensionGrant>,
}

/// Grant for one paid extension: the extension id and the version range a
/// purchase covers (`min_version <= extension.version <= max_version`).
/// Empty bounds mean "unbounded". `plan` is an optional label (`paid`, `pro`).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExtensionGrant {
    pub id: String,
    #[serde(default)]
    pub min_version: Option<String>,
    #[serde(default)]
    pub max_version: Option<String>,
    #[serde(default)]
    pub plan: Option<String>,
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
    if claims.extensions.len() > 16 {
        return Err("слишком много расширений в лицензии".into());
    }
    for g in &claims.extensions {
        if !valid_extension_id(&g.id) {
            return Err(format!("некорректный идентификатор расширения в лицензии: «{}»", g.id));
        }
        let min = match &g.min_version {
            Some(v) => Some(
                crate::version::Version::parse(v)
                    .ok_or_else(|| format!("некорректная min_version расширения {}: «{v}»", g.id))?,
            ),
            None => None,
        };
        let max = match &g.max_version {
            Some(v) => Some(
                crate::version::Version::parse(v)
                    .ok_or_else(|| format!("некорректная max_version расширения {}: «{v}»", g.id))?,
            ),
            None => None,
        };
        if let (Some(a), Some(b)) = (&min, &max) {
            if a > b {
                return Err(format!("диапазон версий расширения {} перевёрнут", g.id));
            }
        }
        if let Some(plan) = &g.plan {
            if plan.is_empty()
                || plan.len() > 32
                || !plan
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
            {
                return Err(format!("некорректный план расширения {}: «{plan}»", g.id));
            }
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
/// fixed value in tests). Signature is checked BEFORE JSON parsing. Returns
/// the claims together with the verified signer (pinned root or rotating token).
fn verify_token_with_signer(
    token_bytes: &[u8],
    signature: &[u8],
    device_thumbprint: &str,
    now: u64,
) -> Result<(LicenseClaims, crate::secure_pin::VerifiedSigner), String> {
    if token_bytes.is_empty() || token_bytes.len() > 64 * 1024 {
        return Err("файл лицензии пуст или слишком большой".into());
    }
    // 0.2.11-beta.3: accepts the rotating delegated-token envelope (DSM-ROT1,
    // time-windowed like a TOTP step) as well as DSM-SIG2 and legacy raw sigs.
    let signer = crate::secure_pin::verify_rsa_pss_signature_ring_at(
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
    Ok((claims, signer))
}

/// Verify a detached license token (rotating, key-id or legacy raw signature).
pub fn verify_token(
    token_bytes: &[u8],
    signature: &[u8],
    device_thumbprint: &str,
    now: u64,
) -> Result<LicenseClaims, String> {
    verify_token_with_signer(token_bytes, signature, device_thumbprint, now).map(|(claims, _)| claims)
}

/// Serialises token+signature pair installs/reads in this process (the web
/// server handles requests on multiple threads). `write_atomic` also uses a
/// unique temp suffix so two writers can never share one temp path.
static LICENSE_STORE_LOCK: Mutex<()> = Mutex::new(());
static TMP_COUNTER: AtomicU64 = AtomicU64::new(1);

fn lock_store() -> MutexGuard<'static, ()> {
    LICENSE_STORE_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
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
    let _guard = lock_store();
    let dir = licenses_dir(data_dir);
    fs::create_dir_all(&dir).map_err(|e| format!("не удалось создать папку лицензий: {e}"))?;
    write_atomic(&token_path(data_dir), token_bytes)?;
    write_atomic(&signature_path(data_dir), signature)?;
    bump_extension_license_epoch();
    Ok(claims)
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path.parent().ok_or_else(|| "нет папки лицензий".to_string())?;
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(
        ".{}.tmp{}-{}",
        path.file_name().and_then(|s| s.to_str()).unwrap_or("lic"),
        std::process::id(),
        seq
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
    let _guard = lock_store();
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

/// Checks a verified license's grant for `extension_id` at the installed
/// `extension_version`. Only explicit `extensions` grants count (id + covered
/// version range); a bare entitlement is never enough to launch a paid
/// extension, and a grant for one extension never covers another.
pub fn extension_grant(
    claims: &LicenseClaims,
    extension_id: &str,
    extension_version: &str,
) -> Result<ExtensionGrant, String> {
    let installed = crate::version::Version::parse(extension_version)
        .ok_or_else(|| format!("некорректная версия расширения {extension_id}: «{extension_version}»"))?;
    let mut last_err = if claims.extensions.is_empty() {
        format!("в лицензии нет явного гранта extensions для расширения {extension_id}")
    } else {
        format!("в лицензии нет разрешения на расширение {extension_id}")
    };
    for g in &claims.extensions {
        if g.id != extension_id {
            continue;
        }
        if let Some(min) = &g.min_version {
            if let Some(m) = crate::version::Version::parse(min) {
                if installed < m {
                    last_err = format!(
                        "лицензия на «{extension_id}» действует с версии {min} (установлена {extension_version})"
                    );
                    continue;
                }
            }
        }
        if let Some(max) = &g.max_version {
            if let Some(m) = crate::version::Version::parse(max) {
                if installed > m {
                    last_err = format!(
                        "лицензия на «{extension_id}» не покрывает версию {extension_version} (максимум {max})"
                    );
                    continue;
                }
            }
        }
        return Ok(g.clone());
    }
    Err(last_err)
}

/// Verifies a detached paid-extension token. Stricter than the general
/// license check:
/// * the signature MUST be a `DSM-ROT1` rotating-token envelope (delegated
///   key certified by the pinned root, bounded lifetime/window) — direct
///   `DSM-SIG2`/raw root signatures are not accepted for launching paid
///   extensions;
/// * the grant MUST be an explicit `extensions` entry for this exact
///   extension id and installed version range (bare entitlements do not
///   unlock paid modules);
/// * `expires_at` is mandatory and bounded by the DSM-ROT1 lifetime limit;
/// * signature, device binding, issue time and expiry are all verified by the
///   host before the grant is returned. Extensions never validate tokens.
pub fn verify_extension_token(
    token_bytes: &[u8],
    signature: &[u8],
    device_thumbprint: &str,
    extension_id: &str,
    extension_version: &str,
    now: u64,
) -> Result<(LicenseClaims, ExtensionGrant), String> {
    if !valid_extension_id(extension_id) {
        return Err("некорректный идентификатор расширения".into());
    }
    let (claims, signer) = verify_token_with_signer(token_bytes, signature, device_thumbprint, now)?;
    if !signer.is_rotating() {
        return Err(
            "токен расширения должен быть подписан ротируемым токеном DSM-ROT1 (ограничение ротации обязательно)"
                .into(),
        );
    }
    let expires_at = claims
        .expires_at
        .ok_or_else(|| "токен расширения должен иметь срок действия (expires_at)".to_string())?;
    if expires_at <= claims.issued_at
        || expires_at.saturating_sub(claims.issued_at)
            > crate::secure_pin::ROTATION_MAX_TOKEN_LIFETIME_SECONDS
    {
        return Err("срок действия токена расширения превышает предел ротации (400 суток)".into());
    }
    let grant = extension_grant(&claims, extension_id, extension_version)?;
    Ok((claims, grant))
}

/// Monotonic revision of the on-disk license/token state. The extension
/// supervisor re-checks license grants when it changes (a token was installed)
/// and otherwise only at a low frequency, never on every 16 ms tick.
static EXTENSION_LICENSE_EPOCH: AtomicU64 = AtomicU64::new(1);

pub fn extension_license_epoch() -> u64 {
    EXTENSION_LICENSE_EPOCH.load(Ordering::Relaxed)
}

fn bump_extension_license_epoch() {
    EXTENSION_LICENSE_EPOCH.fetch_add(1, Ordering::Relaxed);
}

fn extension_token_path(data_dir: &Path, id: &str) -> PathBuf {
    licenses_dir(data_dir).join("extensions").join(format!("{id}.json"))
}

fn extension_signature_path(data_dir: &Path, id: &str) -> PathBuf {
    licenses_dir(data_dir).join("extensions").join(format!("{id}.sig"))
}

fn valid_extension_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    bytes.len() >= 2
        && bytes.len() <= 32
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

/// Installs a per-extension token (`licenses/extensions/<id>.json` + `.sig`)
/// after full host-side verification. An invalid token never replaces a
/// previously installed one.
pub fn install_extension_token(
    data_dir: &Path,
    extension_id: &str,
    token_bytes: &[u8],
    signature: &[u8],
    extension_version: &str,
    device_thumbprint: &str,
) -> Result<ExtensionGrant, String> {
    install_extension_token_at(
        data_dir,
        extension_id,
        token_bytes,
        signature,
        extension_version,
        device_thumbprint,
        now_secs(),
    )
}

fn install_extension_token_at(
    data_dir: &Path,
    extension_id: &str,
    token_bytes: &[u8],
    signature: &[u8],
    extension_version: &str,
    device_thumbprint: &str,
    now: u64,
) -> Result<ExtensionGrant, String> {
    if !valid_extension_id(extension_id) {
        return Err("некорректный идентификатор расширения".into());
    }
    let (_claims, grant) = verify_extension_token(
        token_bytes,
        signature,
        device_thumbprint,
        extension_id,
        extension_version,
        now,
    )?;
    let _guard = lock_store();
    let dir = licenses_dir(data_dir).join("extensions");
    fs::create_dir_all(&dir).map_err(|e| format!("не удалось создать папку лицензий расширений: {e}"))?;
    write_atomic(&extension_token_path(data_dir, extension_id), token_bytes)?;
    write_atomic(&extension_signature_path(data_dir, extension_id), signature)?;
    bump_extension_license_epoch();
    Ok(grant)
}

/// Host-side check for an installed extension version. A dedicated token
/// (`licenses/extensions/<id>.json/.sig`) takes priority; the main license
/// (`licenses/license.json/.sig`) with an extension grant is the fallback.
pub fn extension_license(
    data_dir: &Path,
    extension_id: &str,
    extension_version: &str,
    device_thumbprint: &str,
) -> Result<ExtensionGrant, String> {
    extension_license_at(
        data_dir,
        extension_id,
        extension_version,
        device_thumbprint,
        now_secs(),
    )
}

fn extension_license_at(
    data_dir: &Path,
    extension_id: &str,
    extension_version: &str,
    device_thumbprint: &str,
    now: u64,
) -> Result<ExtensionGrant, String> {
    let _guard = lock_store();
    let mut dedicated_err: Option<String> = None;
    if let (Ok(token), Ok(sig)) = (
        fs::read(extension_token_path(data_dir, extension_id)),
        fs::read(extension_signature_path(data_dir, extension_id)),
    ) {
        match verify_extension_token(&token, &sig, device_thumbprint, extension_id, extension_version, now) {
            Ok((_, grant)) => return Ok(grant),
            Err(e) => dedicated_err = Some(e),
        }
    }
    match fs::read(token_path(data_dir)) {
        Ok(token) => {
            let sig = fs::read(signature_path(data_dir))
                .map_err(|_| "файл подписи лицензии не найден".to_string())?;
            match verify_extension_token(&token, &sig, device_thumbprint, extension_id, extension_version, now) {
                Ok((_, grant)) => Ok(grant),
                Err(e) => Err(dedicated_err.unwrap_or(e)),
            }
        }
        Err(_) => Err(dedicated_err.unwrap_or_else(|| {
            "лицензия на расширение не установлена (нужен подписанный токен с действующей ротацией)".into()
        })),
    }
}

/// Host-side check using the current device thumbprint.
pub fn extension_license_status(
    data_dir: &Path,
    extension_id: &str,
    extension_version: &str,
) -> Result<ExtensionGrant, String> {
    let key = crate::device_key::DeviceKey::open_or_create()?;
    let thumb = key.thumbprint()?;
    extension_license(data_dir, extension_id, extension_version, &thumb)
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

    // Signed with the real license signing root key (outside the repo) via
    // `scripts/new-extension-token.ps1`: one DSM-ROT1 rotating envelope and one
    // direct DSM-SIG2 envelope. Tokens are bound to the synthetic thumbprint
    // "ab"*32 and grant swipe-keypad 0.3.0..=0.3.99. Timestamps are fixed so the
    // tests never depend on the wall clock.
    const EXT_ROT_TOKEN: &[u8] =
        include_bytes!("../tests/fixtures/extension_token/swipe_keypad_rot.token.json");
    const EXT_ROT_SIG: &[u8] =
        include_bytes!("../tests/fixtures/extension_token/swipe_keypad_rot.token.sig");
    const EXT_ROT_ISSUED: u64 = 1_798_698_293;
    const EXT_RAW_TOKEN: &[u8] =
        include_bytes!("../tests/fixtures/extension_token/swipe_keypad_raw.token.json");
    const EXT_RAW_SIG: &[u8] =
        include_bytes!("../tests/fixtures/extension_token/swipe_keypad_raw.token.sig");
    const EXT_RAW_ISSUED: u64 = 1_798_698_294;

    fn test_data_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("dsm_license_{tag}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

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
            extensions: vec![],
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

    fn grant_claims(extensions: Vec<ExtensionGrant>, entitlements: Vec<&str>) -> LicenseClaims {
        LicenseClaims {
            schema: 1,
            license_id: "lic_ext_1".into(),
            subject: "buyer-1".into(),
            entitlements: entitlements.into_iter().map(String::from).collect(),
            device_thumbprint: "ab".repeat(32),
            issued_at: 10,
            expires_at: Some(10_000),
            nonce: "n-ext".into(),
            extensions,
        }
    }

    #[test]
    fn extension_grant_enforces_id_and_version_range() {
        let grant = ExtensionGrant {
            id: "swipe-keypad".into(),
            min_version: Some("0.3.0".into()),
            max_version: Some("0.3.9".into()),
            plan: Some("paid".into()),
        };
        let claims = grant_claims(vec![grant.clone()], vec!["swipe-keypad"]);
        assert!(validate_claims(&claims, &"ab".repeat(32), 100).is_ok());
        assert_eq!(extension_grant(&claims, "swipe-keypad", "0.3.2").unwrap(), grant);
        assert_eq!(extension_grant(&claims, "swipe-keypad", "0.3.0").unwrap(), grant);
        assert_eq!(extension_grant(&claims, "swipe-keypad", "0.3.9").unwrap(), grant);
        // Version below the paid range and above the paid major line are rejected.
        let low = extension_grant(&claims, "swipe-keypad", "0.2.9").unwrap_err();
        assert!(low.contains("0.3.0") && low.contains("0.2.9"), "{low}");
        let high = extension_grant(&claims, "swipe-keypad", "0.4.0").unwrap_err();
        assert!(high.contains("0.3.9") && high.contains("0.4.0"), "{high}");
        // Other extensions are not covered by someone else's token.
        assert!(extension_grant(&claims, "other-ext", "0.3.2").is_err());
        // A token with explicit grants ignores plain entitlements.
        let multi = grant_claims(vec![grant.clone()], vec!["swipe-keypad", "other-ext"]);
        assert!(extension_grant(&multi, "other-ext", "1.0.0").is_err());
        // Unbounded grants cover any valid version.
        let open = grant_claims(vec![ExtensionGrant { id: "swipe-keypad".into(), min_version: None, max_version: None, plan: Some("lifetime".into()) }], vec!["swipe-keypad"]);
        assert!(extension_grant(&open, "swipe-keypad", "9.9.9").is_ok());
        // A bare entitlement without an explicit `extensions` grant never
        // unlocks a paid extension (no legacy/version-unbounded fallback).
        let legacy = grant_claims(vec![], vec!["swipe-keypad"]);
        let legacy_err = extension_grant(&legacy, "swipe-keypad", "0.3.2").unwrap_err();
        assert!(legacy_err.contains("extensions"), "{legacy_err}");
        assert!(extension_grant(&legacy, "other-ext", "0.3.2").is_err());
        // Invalid extension version string is rejected, not silently allowed.
        assert!(extension_grant(&claims, "swipe-keypad", "not-a-version").is_err());
    }

    #[test]
    fn extension_claim_validation_rejects_bad_ranges_and_ids() {
        let bad = vec![
            ExtensionGrant { id: "Bad Id".into(), min_version: None, max_version: None, plan: None },
            ExtensionGrant { id: "swipe-keypad".into(), min_version: Some("x.y".into()), max_version: None, plan: None },
            ExtensionGrant { id: "swipe-keypad".into(), min_version: Some("0.4.0".into()), max_version: Some("0.3.0".into()), plan: None },
            ExtensionGrant { id: "swipe-keypad".into(), min_version: None, max_version: None, plan: Some("Paid Plan!".into()) },
        ];
        for g in bad {
            let claims = grant_claims(vec![g], vec!["swipe-keypad"]);
            assert!(validate_claims(&claims, &"ab".repeat(32), 100).is_err());
        }
        let many: Vec<ExtensionGrant> = (0..17).map(|i| ExtensionGrant { id: format!("ext-{i}"), min_version: None, max_version: None, plan: None }).collect();
        assert!(validate_claims(&grant_claims(many, vec!["swipe-keypad"]), &"ab".repeat(32), 100).is_err());
    }

    #[test]
    fn extension_token_with_forged_signature_is_rejected() {
        let claims = grant_claims(vec![ExtensionGrant { id: "swipe-keypad".into(), min_version: None, max_version: None, plan: Some("paid".into()) }], vec!["swipe-keypad"]);
        let token = serde_json::to_vec(&claims).unwrap();
        for forged in [b"not-a-signature".to_vec(), vec![0u8; 384], b"DSM-ROT1 forged".to_vec()] {
            let err = verify_extension_token(&token, &forged, &"ab".repeat(32), "swipe-keypad", "0.3.2", 100).unwrap_err();
            assert!(err.contains("подпись"), "forged token must fail signature check: {err}");
        }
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
            extensions: vec![],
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

    #[test]
    fn extension_token_fixtures_verify_scope_and_rotation() {
        let thumb = "ab".repeat(32);
        let rot_now = EXT_ROT_ISSUED + 3_600;
        let (claims, grant) = verify_extension_token(
            EXT_ROT_TOKEN,
            EXT_ROT_SIG,
            &thumb,
            "swipe-keypad",
            "0.3.2",
            rot_now,
        )
        .expect("rotating extension token must verify");
        assert_eq!(claims.license_id, "lic_ext_fixture_rot");
        assert_eq!(grant.id, "swipe-keypad");
        assert_eq!(grant.min_version.as_deref(), Some("0.3.0"));
        assert_eq!(grant.max_version.as_deref(), Some("0.3.99"));
        assert_eq!(grant.plan.as_deref(), Some("paid"));

        // Covered version range boundaries.
        assert!(verify_extension_token(EXT_ROT_TOKEN, EXT_ROT_SIG, &thumb, "swipe-keypad", "0.3.0", rot_now).is_ok());
        assert!(verify_extension_token(EXT_ROT_TOKEN, EXT_ROT_SIG, &thumb, "swipe-keypad", "0.3.99", rot_now).is_ok());
        for bad_version in ["0.2.9", "0.4.0", "not-a-version"] {
            assert!(
                verify_extension_token(EXT_ROT_TOKEN, EXT_ROT_SIG, &thumb, "swipe-keypad", bad_version, rot_now).is_err(),
                "version {bad_version} must be outside the grant"
            );
        }
        // A token for swipe-keypad must never unlock another extension.
        assert!(verify_extension_token(EXT_ROT_TOKEN, EXT_ROT_SIG, &thumb, "other-ext", "0.3.2", rot_now).is_err());
        // Device binding: another machine's thumbprint is rejected.
        assert!(verify_extension_token(EXT_ROT_TOKEN, EXT_ROT_SIG, &"cd".repeat(32), "swipe-keypad", "0.3.2", rot_now).is_err());
        // Validity window: not yet issued / expired (claims + rotation envelope).
        assert!(verify_extension_token(EXT_ROT_TOKEN, EXT_ROT_SIG, &thumb, "swipe-keypad", "0.3.2", 0).is_err());
        assert!(verify_extension_token(EXT_ROT_TOKEN, EXT_ROT_SIG, &thumb, "swipe-keypad", "0.3.2", 1_830_234_293 + 1).is_err());
        // Tampered claims (paid -> pro) and flipped signature bytes are rejected.
        let text = std::str::from_utf8(EXT_ROT_TOKEN).unwrap();
        let tampered = text.replace("\"plan\":\"paid\"", "\"plan\":\"pro\"");
        assert_ne!(tampered, text);
        assert!(verify_extension_token(tampered.as_bytes(), EXT_ROT_SIG, &thumb, "swipe-keypad", "0.3.2", rot_now).is_err());
        let mut flipped = EXT_ROT_SIG.to_vec();
        let mid = flipped.len() / 2;
        flipped[mid] = if flipped[mid] == b'0' { b'1' } else { b'0' };
        assert!(verify_extension_token(EXT_ROT_TOKEN, &flipped, &thumb, "swipe-keypad", "0.3.2", rot_now).is_err());
        // A signature for another token bytes / envelope type is not transferable.
        assert!(verify_extension_token(EXT_ROT_TOKEN, EXT_RAW_SIG, &thumb, "swipe-keypad", "0.3.2", rot_now).is_err());

        // Direct root-signed (DSM-SIG2) token is valid as a general license
        // (see verify_token) but MUST NOT launch a paid extension: extension
        // tokens require the rotation-limited DSM-ROT1 envelope.
        let raw_now = EXT_RAW_ISSUED + 3_600;
        assert!(verify_token(EXT_RAW_TOKEN, EXT_RAW_SIG, &thumb, raw_now).is_ok());
        let raw_err = verify_extension_token(
            EXT_RAW_TOKEN,
            EXT_RAW_SIG,
            &thumb,
            "swipe-keypad",
            "0.3.2",
            raw_now,
        )
        .unwrap_err();
        assert!(raw_err.contains("DSM-ROT1"), "raw token must be rejected for extensions: {raw_err}");
    }

    #[test]
    fn extension_token_install_and_host_check_are_atomic() {
        let thumb = "ab".repeat(32);
        let rot_now = EXT_ROT_ISSUED + 3_600;
        let raw_now = EXT_RAW_ISSUED + 3_600;
        let dir = test_data_dir("ext_install");

        // No token yet -> host reports a clear error.
        let err = extension_license_at(&dir, "swipe-keypad", "0.3.2", &thumb, rot_now).unwrap_err();
        assert!(err.contains("не установлена"), "{err}");

        // Install the rotating token at a fixed time; the epoch bumps.
        let before = extension_license_epoch();
        let grant = install_extension_token_at(
            &dir,
            "swipe-keypad",
            EXT_ROT_TOKEN,
            EXT_ROT_SIG,
            "0.3.2",
            &thumb,
            rot_now,
        )
        .expect("valid rotating token installs");
        assert_eq!(grant.plan.as_deref(), Some("paid"));
        assert!(extension_license_epoch() > before);
        assert!(dir.join("licenses").join("extensions").join("swipe-keypad.json").is_file());
        assert!(dir.join("licenses").join("extensions").join("swipe-keypad.sig").is_file());

        // Host accepts covered versions and rejects others / other devices.
        let checked = extension_license_at(&dir, "swipe-keypad", "0.3.2", &thumb, rot_now).unwrap();
        assert_eq!(checked, grant);
        assert!(extension_license_at(&dir, "swipe-keypad", "0.4.0", &thumb, rot_now).is_err());
        assert!(extension_license_at(&dir, "swipe-keypad", "0.3.2", &"cd".repeat(32), rot_now).is_err());
        assert!(extension_license_at(&dir, "other-ext", "0.3.2", &thumb, rot_now).is_err());

        // Forged tokens are rejected before touching the installed files.
        let epoch_after_install = extension_license_epoch();
        let err = install_extension_token_at(
            &dir,
            "swipe-keypad",
            EXT_ROT_TOKEN,
            b"forged-signature",
            "0.3.2",
            &thumb,
            rot_now,
        )
        .unwrap_err();
        assert!(err.contains("подпись"), "{err}");
        assert_eq!(extension_license_epoch(), epoch_after_install);
        assert_eq!(extension_license_at(&dir, "swipe-keypad", "0.3.2", &thumb, rot_now).unwrap(), grant);

        // A token installed for the wrong extension id is rejected.
        assert!(install_extension_token_at(
            &dir,
            "other-ext",
            EXT_ROT_TOKEN,
            EXT_ROT_SIG,
            "0.3.2",
            &thumb,
            rot_now,
        )
        .is_err());

        // Main license fallback: licenses/license.json + .sig with an explicit
        // extensions grant is accepted only when it is a rotating token.
        let main_dir = test_data_dir("ext_main_license");
        let lic_dir = licenses_dir(&main_dir);
        fs::create_dir_all(&lic_dir).unwrap();
        fs::write(token_path(&main_dir), EXT_RAW_TOKEN).unwrap();
        fs::write(signature_path(&main_dir), EXT_RAW_SIG).unwrap();
        assert!(
            extension_license_at(&main_dir, "swipe-keypad", "0.3.2", &thumb, raw_now).is_err(),
            "raw main license must not unlock a paid extension"
        );
        fs::write(token_path(&main_dir), EXT_ROT_TOKEN).unwrap();
        fs::write(signature_path(&main_dir), EXT_ROT_SIG).unwrap();
        let from_main = extension_license_at(&main_dir, "swipe-keypad", "0.3.2", &thumb, rot_now).unwrap();
        assert_eq!(from_main, grant);
        assert!(extension_license_at(&main_dir, "swipe-keypad", "0.4.0", &thumb, rot_now).is_err());

        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&main_dir);
    }
}
