//! Modular auto-updater: main app, optional extensions and the optional HID
//! mouse driver.
//!
//! Source: GitHub Releases of the public repository. Each release carries an
//! `update-manifest.json` asset describing the latest versions, per-version
//! changelogs, asset file names and SHA-256 hashes, plus its detached
//! RSA-3072 PSS signature `update-manifest.json.sig`. The updater:
//!
//! * checks releases over HTTPS (WinHTTP),
//! * verifies the manifest signature against the pinned public key BEFORE
//!   parsing it (see `crate::secure_pin`), then compares versions with a
//!   semver-aware comparator and shows `installed >>> latest` + changelog;
//! * when `app.auto_update` is explicitly enabled (off by default since 0.2.8)
//!   automatically installs updates for already-installed components after a
//!   signed check; manual buttons remain when it is disabled,
//! * requires PIN confirmation in the separate signature-verified
//!   `dsm-security.exe` helper BEFORE downloading any update bytes,
//! * downloads only allow-listed HTTPS assets, verifies size + SHA-256, scans
//!   them with Windows Defender when available, extracts zips with a strict
//!   flat-file policy, and installs:
//!     - main app: verified per-user MSI + detached helper (copy of this exe)
//!       waits for exit, runs msiexec and relaunches the app;
//!     - `swipe-keypad`: validated package in `<data_dir>\extensions\swipe-keypad`;
//!     - `hid-driver`: only when already installed; elevated `pnputil` via UAC.
//!
//! Network/process/file I/O is isolated; pure logic is unit-tested. The source
//! is abstracted behind `RemoteRelease`; a second source (GitVerse) can be
//! plugged in by resolving its releases to the same signed manifest/asset map.

use crate::driver::DriverMouse;
use crate::log;
use crate::model::UpdateChannel;
use crate::state::Shared;
use crate::v2config;
use crate::version::Version;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::fs;
use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, WAIT_OBJECT_0};
use windows_sys::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetOption, WinHttpSetTimeouts, INTERNET_DEFAULT_HTTPS_PORT, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
    WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_OPTION_MAX_HTTP_AUTOMATIC_REDIRECTS,
    WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP,
    WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};
use windows_sys::Win32::Security::Cryptography::{
    BCryptCloseAlgorithmProvider, BCryptCreateHash, BCryptDestroyHash, BCryptFinishHash,
    BCryptGetProperty, BCryptHashData, BCryptOpenAlgorithmProvider, BCRYPT_ALG_HANDLE,
    BCRYPT_HASH_HANDLE, BCRYPT_OBJECT_LENGTH, BCRYPT_SHA256_ALGORITHM,
};
use windows_sys::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, WaitForSingleObject};
use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

pub const SOURCE_GITHUB: &str = "github";
pub const GITHUB_OWNER: &str = "Just4kL";
pub const GITHUB_REPO: &str = "dualsense-mouse";

pub const APP_MODULE_ID: &str = "app";
pub const EXT_MODULE_ID: &str = "swipe-keypad";
pub const STT_MODULE_ID: &str = "stt";
pub const DRIVER_MODULE_ID: &str = "hid-driver";

/// Display-name fallbacks for well-known extension modules; any other valid
/// extension id from a signed manifest or an installed package is supported
/// without code changes (title comes from the manifest or extension.json).
const KNOWN_EXTENSION_TITLES: &[(&str, &str)] = &[
    (EXT_MODULE_ID, "Swipe-KeyPad"),
    (STT_MODULE_ID, "Голосовой ввод"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ModuleKind {
    App,
    Extension,
    Driver,
}

impl ModuleKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::App => "app",
            Self::Extension => "extension",
            Self::Driver => "driver",
        }
    }
}

/// Reserved (non-extension) module ids.
fn is_builtin_module_id(id: &str) -> bool {
    matches!(id, APP_MODULE_ID | DRIVER_MODULE_ID)
}

/// True for any well-formed extension module id (not reserved for app/driver).
pub fn is_extension_module_id(id: &str) -> bool {
    !is_builtin_module_id(id) && crate::extensions::valid_extension_id(id)
}

fn module_kind(id: &str) -> Option<ModuleKind> {
    match id {
        APP_MODULE_ID => Some(ModuleKind::App),
        DRIVER_MODULE_ID => Some(ModuleKind::Driver),
        _ if is_extension_module_id(id) => Some(ModuleKind::Extension),
        _ => None,
    }
}

/// Version of the driver package shipped in `driver/vmouse/x64/Release`.
/// The driver ABI does not carry a package semver, so the updater tracks the
/// installed driver package version in `<data_dir>/modules.json`; until an
/// update is installed this is the version of the bundled/manual package.
pub const BUNDLED_DRIVER_VERSION: &str = "1.2.0";

const MANIFEST_SCHEMA: u32 = 1;
const MANIFEST_ASSET: &str = "update-manifest.json";
const MANIFEST_SIG_ASSET: &str = "update-manifest.json.sig";
const MAX_RELEASES_BYTES: usize = 4 * 1024 * 1024;
const MAX_MANIFEST_BYTES: usize = 512 * 1024;
const MAX_SIGNATURE_BYTES: usize = 1024;
const MAX_ASSET_BYTES: u64 = 128 * 1024 * 1024;
const MAX_ZIP_FILES: usize = 32;
const MAX_ZIP_UNCOMPRESSED: u64 = 128 * 1024 * 1024;
const DEFENDER_TIMEOUT: Duration = Duration::from_secs(120);
const HELPER_WAIT_TIMEOUT: Duration = Duration::from_secs(180);
const HELPER_START_DELAY: Duration = Duration::from_millis(900);
/// After msiexec succeeds the helper waits for the new app to publish its
/// startup-health marker, then keeps it alive for a short stability window.
const HELPER_HEALTH_TIMEOUT: Duration = Duration::from_secs(15);
const HELPER_HEALTH_STABLE: Duration = Duration::from_secs(2);
/// Extension updates must stay alive, valid and crash-free for this long before
/// the previous version's rollback copy is deleted.
const EXTENSION_HEALTH_STABLE: Duration = Duration::from_millis(1500);
/// Core program files backed up and restored around an in-app MSI update.
/// RC9.8: DOOM (`doom.exe` / `DOOM1.WAD`) is decoupled from the main program's
/// update/rollback payload — it never changes between builds, is not shipped
/// to GitHub with each release and user-local DOOM files are left untouched.
const APP_MANAGED_FILES: &[&str] = &[
    "DualSenseMouse.exe",
    "DualSenseMouse.exe.sig",
    "dsm-security.exe",
    "dsm-security.sig",
];
const LAST_UPDATE_RESULT_FILE: &str = "last-update-result.json";
const STARTUP_HEALTH_FILE: &str = "startup-health.json";
const UPDATE_TX_FILE: &str = "update-state.json";
const UPDATE_HELPER_LOG: &str = "helper.log";
/// Command-line flag used by the detached self-update helper (a copy of the
/// running exe that waits for this process to exit, installs the verified MSI
/// and restarts the app). Parsed in main() before single-instance handling.
pub const HELPER_FLAG: &str = "--apply-update";
const MAX_CHANGELOG_ENTRIES: usize = 40;
const MAX_NOTES_PER_ENTRY: usize = 30;
const MAX_NOTE_CHARS: usize = 400;
const AUTO_START_DELAY: Duration = Duration::from_secs(3);
const AUTO_CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
const DRIVER_PROBE_INTERVAL: Duration = Duration::from_secs(5);
const DRIVER_INSTALL_TIMEOUT: Duration = Duration::from_secs(180);
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

// ---------------------------------------------------------------------------
// Public state (stored in Shared::update)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct ModuleResult {
    pub ok: bool,
    pub message: String,
}

/// Persistent result of the last app self-update (written by the detached
/// helper, read by the restarted app/UI and logged at startup).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct LastUpdateResult {
    #[serde(default)]
    pub schema: u32,
    #[serde(default)]
    pub module: String,
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub rolled_back: bool,
    #[serde(default)]
    pub from_version: String,
    #[serde(default)]
    pub to_version: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub at_ms: u64,
}

/// Pending tray balloon about a newly discovered release (one per release tag).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateNotice {
    pub tag: String,
    pub title: String,
    pub body: String,
}

#[derive(Clone, Debug, Default)]
pub struct UpdateState {
    pub checking: bool,
    pub checked_at: Option<String>,
    pub error: Option<String>,
    pub release: Option<RemoteRelease>,
    /// Module currently being downloaded/installed.
    pub busy_module: Option<String>,
    /// Human-readable current install step.
    pub busy_stage: Option<String>,
    /// Last manual install result per module (cleared on a new check).
    pub results: BTreeMap<String, ModuleResult>,
    /// Installed HID driver package version (`None` = driver not installed).
    pub driver_installed_version: Option<String>,
    /// QA-only: suppress automatic installation for a synthetic dev release.
    pub(crate) dev_suppress_auto: bool,
    /// After one successful PIN prompt, further module installs within this
    /// short window (same check) reuse the grant instead of prompting again.
    pub(crate) pin_grant_until: Option<Instant>,
    /// Set when the PIN gate/self-signature check failed: stop automatic
    /// installs for the rest of this check (no repeated PIN prompts), while
    /// manual buttons remain available.
    pub(crate) auto_halted: bool,
}

#[derive(Clone, Debug)]
pub struct RemoteAsset {
    pub url: String,
    pub size: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChangelogEntry {
    pub version: String,
    #[serde(default)]
    pub date: Option<String>,
    #[serde(default)]
    pub notes: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModuleRelease {
    pub version: String,
    pub asset: String,
    pub sha256: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub min_app: Option<String>,
    #[serde(default)]
    pub changelog: Vec<ChangelogEntry>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpdateManifest {
    schema: u32,
    #[serde(default)]
    pub modules: BTreeMap<String, ModuleRelease>,
}

#[derive(Clone, Debug)]
pub struct RemoteRelease {
    pub source: String,
    pub tag: String,
    pub html_url: String,
    pub published_at: Option<String>,
    pub manifest: UpdateManifest,
    pub assets: BTreeMap<String, RemoteAsset>,
}

pub fn is_valid_module_id(id: &str) -> bool {
    module_kind(id).is_some()
}

/// Ordered module catalog for the UI / auto-update scheduler: app first, then
/// extension modules (installed packages and modules offered by the loaded
/// release manifest), then the HID driver. Extensions are manifest-driven;
/// no extension id is hardcoded into the pipeline.
fn module_catalog(shared: &Shared, release: Option<&RemoteRelease>) -> Vec<(String, String, ModuleKind)> {
    let mut extensions: Vec<(String, String)> = Vec::new();
    let push_ext = |id: &str, title: Option<String>, extensions: &mut Vec<(String, String)>| {
        if !is_extension_module_id(id) || extensions.iter().any(|(eid, _)| eid == id) {
            return;
        }
        let title = title
            .filter(|t| !t.trim().is_empty())
            .or_else(|| {
                KNOWN_EXTENSION_TITLES
                    .iter()
                    .find(|(kid, _)| *kid == id)
                    .map(|(_, t)| (*t).to_string())
            })
            .unwrap_or_else(|| id.to_string());
        extensions.push((id.to_string(), title));
    };
    if let Ok(list) = shared.extensions.lock() {
        for e in list.iter() {
            push_ext(&e.id, Some(e.name.clone()), &mut extensions);
        }
    }
    if let Some(rel) = release {
        for (id, m) in &rel.manifest.modules {
            push_ext(id, m.title.clone(), &mut extensions);
        }
    }
    // Stable, familiar order: Swipe-KeyPad, then STT, then any other extension.
    extensions.sort_by(|a, b| {
        let rank = |id: &str| match id {
            EXT_MODULE_ID => 0u8,
            STT_MODULE_ID => 1,
            _ => 2,
        };
        (rank(&a.0), a.0.clone()).cmp(&(rank(&b.0), b.0.clone()))
    });
    let mut out = Vec::with_capacity(extensions.len() + 2);
    out.push((
        APP_MODULE_ID.to_string(),
        "Основная программа".to_string(),
        ModuleKind::App,
    ));
    for (id, title) in extensions {
        out.push((id, title, ModuleKind::Extension));
    }
    out.push((
        DRIVER_MODULE_ID.to_string(),
        "Драйвер HID для мыши".to_string(),
        ModuleKind::Driver,
    ));
    out
}

fn channel_str(ch: UpdateChannel) -> &'static str {
    match ch {
        UpdateChannel::Stable => "stable",
        UpdateChannel::Prerelease => "prerelease",
    }
}

#[cfg(test)]
fn version_greater(a: &str, b: &str) -> bool {
    match (Version::parse(a), Version::parse(b)) {
        (Some(x), Some(y)) => x > y,
        _ => false,
    }
}

/// Extension `min_app` compatibility mirrors `extensions::version_at_least`:
/// the numeric core is compared, so `0.2.0-alpha.1` satisfies `min_app 0.2.0`.
fn min_app_satisfied(app_version: &str, min_app: &str) -> bool {
    crate::version::core_at_least(app_version, min_app)
}

// ---------------------------------------------------------------------------
// Manifest validation / selection (pure)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

#[derive(Clone, Debug, Deserialize)]
struct GhRelease {
    #[serde(default)]
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

fn valid_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Asset file name: flat, printable, no path separators or reserved device
/// names. The updater joins it with its own staging directory only.
fn valid_asset_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 160 || name.starts_with('.') {
        return false;
    }
    if !name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-')
    {
        return false;
    }
    let base = name.split('.').next().unwrap_or("").to_ascii_uppercase();
    !matches!(
        base.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "COM1" | "COM2" | "COM3" | "COM4" | "COM5" | "COM6"
            | "COM7" | "COM8" | "COM9" | "LPT1" | "LPT2" | "LPT3" | "LPT4" | "LPT5" | "LPT6"
            | "LPT7" | "LPT8" | "LPT9"
    )
}

/// Release manifests and assets must come from this repository's GitHub
/// release download path. GitHub redirects HTTPS -> HTTPS to its object
/// storage (WinHTTP follows only HTTPS redirects).
fn allowed_source_url(url: &str) -> bool {
    let prefix = format!("https://github.com/{GITHUB_OWNER}/{GITHUB_REPO}/releases/download/");
    url.starts_with(&prefix) && !url[prefix.len()..].is_empty()
}

fn sanitize_notes(notes: &[String]) -> Vec<String> {
    notes
        .iter()
        .map(|n| n.trim())
        .filter(|n| !n.is_empty())
        .take(MAX_NOTES_PER_ENTRY)
        .map(|n| {
            n.chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .take(MAX_NOTE_CHARS)
                .collect::<String>()
        })
        .collect()
}

fn validate_module_release(id: &str, m: &ModuleRelease) -> Result<ModuleRelease, String> {
    let Some(target) = Version::parse(&m.version) else {
        return Err(format!("модуль {id}: некорректная версия «{}»", m.version));
    };
    if !valid_asset_name(&m.asset) {
        return Err(format!("модуль {id}: некорректное имя файла «{}»", m.asset));
    }
    if !valid_sha256(&m.sha256) {
        return Err(format!("модуль {id}: некорректный SHA-256"));
    }
    if m.size == 0 || m.size > MAX_ASSET_BYTES {
        return Err(format!("модуль {id}: недопустимый размер файла ({})", m.size));
    }
    if let Some(min) = &m.min_app {
        if Version::parse(min).is_none() {
            return Err(format!("модуль {id}: некорректный min_app «{min}»"));
        }
    }
    let mut changelog: Vec<ChangelogEntry> = Vec::new();
    let mut seen = Vec::new();
    for e in &m.changelog {
        let Some(v) = Version::parse(&e.version) else {
            return Err(format!("модуль {id}: некорректная версия в списке изменений «{}»", e.version));
        };
        if seen.contains(&v) {
            return Err(format!("модуль {id}: версия {} повторяется в списке изменений", e.version));
        }
        if changelog.len() >= MAX_CHANGELOG_ENTRIES {
            break;
        }
        seen.push(v);
        let notes = sanitize_notes(&e.notes);
        if notes.is_empty() {
            return Err(format!("модуль {id}: пустой список изменений для версии {}", e.version));
        }
        let date = e
            .date
            .as_ref()
            .map(|d| d.trim().chars().take(32).collect::<String>())
            .filter(|d| !d.is_empty());
        changelog.push(ChangelogEntry {
            version: e.version.trim().to_string(),
            date,
            notes,
        });
    }
    // The manifest must explain what changed in the version it offers.
    let has_target_entry = changelog
        .iter()
        .any(|e| Version::parse(&e.version).as_ref() == Some(&target));
    if !has_target_entry {
        return Err(format!(
            "модуль {id}: в списке изменений нет записи для версии {}",
            m.version
        ));
    }
    let title = m
        .title
        .as_ref()
        .map(|s| s.trim().chars().take(64).collect::<String>())
        .filter(|s| !s.is_empty());
    Ok(ModuleRelease {
        version: m.version.trim().to_string(),
        asset: m.asset.clone(),
        sha256: m.sha256.to_ascii_lowercase(),
        size: m.size,
        title,
        min_app: m.min_app.as_ref().map(|s| s.trim().to_string()),
        changelog,
    })
}

/// Parse a manifest from a release and bind every module to an asset of that
/// release. Pure (no network/fs) so tests can exercise it with fixtures.
pub fn build_remote_release(
    source: &str,
    tag: &str,
    html_url: &str,
    published_at: Option<String>,
    assets: BTreeMap<String, RemoteAsset>,
    manifest_text: &str,
) -> Result<RemoteRelease, String> {
    if !matches!(source, SOURCE_GITHUB) {
        return Err(format!("неизвестный источник обновлений: {source}"));
    }
    let tag_clean = tag.trim();
    let Some(tag_version) = Version::parse(tag_clean) else {
        return Err(format!("некорректный тег релиза «{tag}»"));
    };
    if manifest_text.len() > MAX_MANIFEST_BYTES {
        return Err("манифест обновлений слишком большой".into());
    }
    let mut manifest: UpdateManifest =
        serde_json::from_str(manifest_text).map_err(|e| format!("манифест обновлений повреждён: {e}"))?;
    if manifest.schema != MANIFEST_SCHEMA {
        return Err(format!(
            "неподдерживаемая версия манифеста обновлений: {}",
            manifest.schema
        ));
    }
    let mut clean = BTreeMap::new();
    for (id, raw) in &manifest.modules {
        if !is_valid_module_id(id) {
            return Err(format!("модуль {id}: недопустимый идентификатор модуля"));
        }
        let m = validate_module_release(id, raw)?;
        let Some(asset) = assets.get(&m.asset) else {
            return Err(format!(
                "модуль {id}: файл «{}» отсутствует в релизе {tag_clean}",
                m.asset
            ));
        };
        if !allowed_source_url(&asset.url) {
            return Err(format!("модуль {id}: недопустимая ссылка на файл"));
        }
        if let Some(api_size) = asset.size {
            if api_size != m.size {
                return Err(format!(
                    "модуль {id}: размер файла в API ({api_size}) не совпадает с манифестом ({})",
                    m.size
                ));
            }
        }
        clean.insert(id.clone(), m);
    }
    let Some(app) = clean.get(APP_MODULE_ID) else {
        return Err("в манифесте нет модуля основной программы".into());
    };
    let Some(app_version) = Version::parse(&app.version) else {
        return Err("некорректная версия основной программы в манифесте".into());
    };
    if app_version != tag_version {
        return Err(format!(
            "версия основной программы в манифесте ({}) не совпадает с тегом релиза ({tag_clean})",
            app.version
        ));
    }
    if !app.asset.to_ascii_lowercase().ends_with(".msi") {
        return Err("основная программа должна распространяться как .msi".into());
    }
    manifest.modules = clean;
    Ok(RemoteRelease {
        source: source.to_string(),
        tag: tag_clean.to_string(),
        html_url: html_url.to_string(),
        published_at,
        manifest,
        assets,
    })
}

/// Filter the GitHub releases list by channel and sort the best candidate
/// first (highest semver; stable releases beat prereleases of the same core).
fn github_candidates(json_text: &str, channel: UpdateChannel) -> Result<Vec<GhRelease>, String> {
    let releases: Vec<GhRelease> =
        serde_json::from_str(json_text).map_err(|e| format!("ответ GitHub Releases не распознан: {e}"))?;
    let mut out: Vec<(Version, GhRelease)> = Vec::new();
    for r in releases {
        if r.draft {
            continue;
        }
        let Some(v) = Version::parse(&r.tag_name) else { continue };
        if channel == UpdateChannel::Stable && (r.prerelease || v.is_prerelease()) {
            continue;
        }
        if r.html_url.is_empty() || !r.html_url.starts_with("https://github.com/") {
            continue;
        }
        out.push((v, r));
    }
    out.sort_by(|a, b| b.0.cmp(&a.0));
    Ok(out.into_iter().map(|(_, r)| r).collect())
}

fn changelog_since(m: &ModuleRelease, installed: Option<&str>, target: &Version) -> Vec<ChangelogEntry> {
    let inst = installed.and_then(Version::parse);
    let mut out: Vec<ChangelogEntry> = m
        .changelog
        .iter()
        .filter(|e| {
            let Some(v) = Version::parse(&e.version) else { return false };
            if v > *target {
                return false;
            }
            match &inst {
                Some(i) => v > *i,
                None => true,
            }
        })
        .cloned()
        .collect();
    out.sort_by(|a, b| {
        match (Version::parse(&b.version), Version::parse(&a.version)) {
            (Some(x), Some(y)) => x.cmp(&y),
            _ => std::cmp::Ordering::Equal,
        }
    });
    out
}

// ---------------------------------------------------------------------------
// WinHTTP (HTTPS GET, bounded size, timeouts, HTTPS-only redirects)
// ---------------------------------------------------------------------------

struct WinHandle(*mut c_void);
impl Drop for WinHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                WinHttpCloseHandle(self.0);
            }
        }
    }
}

struct HttpRequest {
    req: *mut c_void,
    connect: *mut c_void,
    session: *mut c_void,
    status: u32,
}
impl Drop for HttpRequest {
    fn drop(&mut self) {
        unsafe {
            if !self.req.is_null() {
                WinHttpCloseHandle(self.req);
            }
            if !self.connect.is_null() {
                WinHttpCloseHandle(self.connect);
            }
            if !self.session.is_null() {
                WinHttpCloseHandle(self.session);
            }
        }
    }
}

fn http_error(what: &str, code: u32) -> String {
    let hint = match code {
        12002 => "таймаут",
        12007 => "не удалось разрешить имя сервера",
        12029 => "нет соединения",
        12030 => "соединение прервано",
        12044 => "требуется клиентский сертификат",
        12175 => "ошибка TLS-сертификата",
        _ => "сетевая ошибка",
    };
    format!("{what}: {hint} (WinHTTP {code})")
}

fn parse_https_url(url: &str) -> Result<(String, String), String> {
    let rest = url
        .strip_prefix("https://")
        .ok_or_else(|| "разрешены только HTTPS-ссылки".to_string())?;
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    if authority.is_empty()
        || authority.len() > 253
        || authority.contains('@')
        || authority.contains(':')
        || !authority
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        return Err("некорректный адрес сервера в ссылке".into());
    }
    if !path.starts_with('/') || path.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err("некорректный путь в ссылке".into());
    }
    Ok((authority.to_string(), path.to_string()))
}

fn http_open(url: &str, accept: &str) -> Result<HttpRequest, String> {
    let (host, path) = parse_https_url(url)?;
    let agent = crate::win::to_wide(&format!("DualSenseMouse/{}", env!("CARGO_PKG_VERSION")));
    let mut session_raw = unsafe {
        WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            std::ptr::null(),
            std::ptr::null(),
            0,
        )
    };
    if session_raw.is_null() {
        session_raw = unsafe {
            WinHttpOpen(
                agent.as_ptr(),
                WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                std::ptr::null(),
                std::ptr::null(),
                0,
            )
        };
    }
    if session_raw.is_null() {
        return Err(http_error("не удалось инициализировать WinHTTP", unsafe { GetLastError() }));
    }
    let session = WinHandle(session_raw);
    unsafe {
        WinHttpSetTimeouts(session.0, 5000, 5000, 10000, 15000);
    }
    let host_w = crate::win::to_wide(&host);
    let connect_raw =
        unsafe { WinHttpConnect(session.0, host_w.as_ptr(), INTERNET_DEFAULT_HTTPS_PORT, 0) };
    if connect_raw.is_null() {
        return Err(http_error("не удалось подключиться к серверу", unsafe { GetLastError() }));
    }
    let connect = WinHandle(connect_raw);
    let verb = crate::win::to_wide("GET");
    let path_w = crate::win::to_wide(&path);
    let request_raw = unsafe {
        WinHttpOpenRequest(
            connect.0,
            verb.as_ptr(),
            path_w.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        )
    };
    if request_raw.is_null() {
        return Err(http_error("не удалось создать HTTPS-запрос", unsafe { GetLastError() }));
    }
    let request = WinHandle(request_raw);
    let policy: u32 = WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP;
    let policy_set = unsafe {
        WinHttpSetOption(
            request.0,
            WINHTTP_OPTION_REDIRECT_POLICY,
            &policy as *const u32 as *const c_void,
            4,
        )
    };
    if policy_set == 0 {
        return Err(http_error(
            "не удалось запретить понижение HTTPS→HTTP при редиректах",
            unsafe { GetLastError() },
        ));
    }
    let max_redirects: u32 = 5;
    let redirects_set = unsafe {
        WinHttpSetOption(
            request.0,
            WINHTTP_OPTION_MAX_HTTP_AUTOMATIC_REDIRECTS,
            &max_redirects as *const u32 as *const c_void,
            4,
        )
    };
    if redirects_set == 0 {
        return Err(http_error(
            "не удалось ограничить число автоматических редиректов",
            unsafe { GetLastError() },
        ));
    }
    let headers = crate::win::to_wide(&format!(
        "Accept: {accept}\r\nUser-Agent: DualSenseMouse/{}\r\nX-GitHub-Api-Version: 2022-11-28\r\n",
        env!("CARGO_PKG_VERSION")
    ));
    let sent = unsafe {
        WinHttpSendRequest(
            request.0,
            headers.as_ptr(),
            u32::MAX,
            std::ptr::null(),
            0,
            0,
            0,
        )
    };
    if sent == 0 {
        return Err(http_error("не удалось отправить запрос", unsafe { GetLastError() }));
    }
    let received = unsafe { WinHttpReceiveResponse(request.0, std::ptr::null_mut()) };
    if received == 0 {
        return Err(http_error("не удалось получить ответ", unsafe { GetLastError() }));
    }
    let mut status: u32 = 0;
    let mut len: u32 = 4;
    let mut idx: u32 = 0;
    let ok = unsafe {
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            std::ptr::null(),
            &mut status as *mut u32 as *mut c_void,
            &mut len,
            &mut idx,
        )
    };
    if ok == 0 {
        return Err(http_error("не удалось прочитать статус ответа", unsafe { GetLastError() }));
    }
    let req_ptr = request.0;
    let conn_ptr = connect.0;
    let sess_ptr = session.0;
    std::mem::forget(request);
    std::mem::forget(connect);
    std::mem::forget(session);
    Ok(HttpRequest {
        req: req_ptr,
        connect: conn_ptr,
        session: sess_ptr,
        status,
    })
}

fn http_content_length(resp: &HttpRequest) -> Option<u64> {
    let mut value: u32 = 0;
    let mut len: u32 = 4;
    let mut idx: u32 = 0;
    let ok = unsafe {
        WinHttpQueryHeaders(
            resp.req,
            WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER,
            std::ptr::null(),
            &mut value as *mut u32 as *mut c_void,
            &mut len,
            &mut idx,
        )
    };
    if ok != 0 {
        Some(value as u64)
    } else {
        None
    }
}

fn http_status_error(status: u32) -> String {
    match status {
        403 => "GitHub отклонил запрос (403: превышен лимит запросов или доступ запрещён)".to_string(),
        404 => "ресурс не найден на GitHub (404)".to_string(),
        _ => format!("сервер вернул HTTP {status}"),
    }
}

fn http_get_bytes(url: &str, accept: &str, max_bytes: usize, running: &AtomicBool) -> Result<Vec<u8>, String> {
    let resp = http_open(url, accept)?;
    if !(200..300).contains(&resp.status) {
        return Err(http_status_error(resp.status));
    }
    if let Some(cl) = http_content_length(&resp) {
        if cl > max_bytes as u64 {
            return Err("ответ сервера превышает допустимый размер".into());
        }
    }
    let mut out: Vec<u8> = Vec::new();
    let mut buf = [0u8; 32 * 1024];
    loop {
        if !running.load(Ordering::Relaxed) {
            return Err("загрузка отменена (завершение работы)".into());
        }
        let mut avail: u32 = 0;
        if unsafe { WinHttpQueryDataAvailable(resp.req, &mut avail) } == 0 {
            return Err(http_error("ошибка чтения ответа", unsafe { GetLastError() }));
        }
        if avail == 0 {
            break;
        }
        let want = (avail as usize).min(buf.len());
        let mut read: u32 = 0;
        if unsafe {
            WinHttpReadData(
                resp.req,
                buf.as_mut_ptr() as *mut c_void,
                want as u32,
                &mut read,
            )
        } == 0
        {
            return Err(http_error("ошибка чтения данных", unsafe { GetLastError() }));
        }
        if read == 0 {
            break;
        }
        if out.len().saturating_add(read as usize) > max_bytes {
            return Err("ответ сервера превышает допустимый размер".into());
        }
        out.extend_from_slice(&buf[..read as usize]);
    }
    Ok(out)
}

fn http_download(url: &str, dest: &Path, max_bytes: u64, running: &AtomicBool) -> Result<u64, String> {
    let resp = http_open(url, "*/*")?;
    if !(200..300).contains(&resp.status) {
        return Err(http_status_error(resp.status));
    }
    if let Some(cl) = http_content_length(&resp) {
        if cl > max_bytes {
            return Err(format!(
                "файл слишком большой ({:.1} МБ > {:.1} МБ)",
                cl as f64 / 1_048_576.0,
                max_bytes as f64 / 1_048_576.0
            ));
        }
    }
    let mut file = fs::File::create(dest).map_err(|e| format!("не удалось создать файл: {e}"))?;
    let mut total: u64 = 0;
    let mut buf = [0u8; 64 * 1024];
    loop {
        if !running.load(Ordering::Relaxed) {
            drop(file);
            let _ = fs::remove_file(dest);
            return Err("загрузка отменена (завершение работы)".into());
        }
        let mut avail: u32 = 0;
        if unsafe { WinHttpQueryDataAvailable(resp.req, &mut avail) } == 0 {
            drop(file);
            let _ = fs::remove_file(dest);
            return Err(http_error("ошибка чтения файла", unsafe { GetLastError() }));
        }
        if avail == 0 {
            break;
        }
        let want = (avail as usize).min(buf.len());
        let mut read: u32 = 0;
        if unsafe {
            WinHttpReadData(
                resp.req,
                buf.as_mut_ptr() as *mut c_void,
                want as u32,
                &mut read,
            )
        } == 0
        {
            drop(file);
            let _ = fs::remove_file(dest);
            return Err(http_error("ошибка загрузки файла", unsafe { GetLastError() }));
        }
        if read == 0 {
            break;
        }
        total = total.saturating_add(read as u64);
        if total > max_bytes {
            drop(file);
            let _ = fs::remove_file(dest);
            return Err("файл превышает допустимый размер".into());
        }
        if let Err(e) = file.write_all(&buf[..read as usize]) {
            drop(file);
            let _ = fs::remove_file(dest);
            return Err(format!("не удалось записать файл: {e}"));
        }
    }
    file.flush().map_err(|e| format!("не удалось сохранить файл: {e}"))?;
    file.sync_all().map_err(|e| format!("не удалось сохранить файл: {e}"))?;
    Ok(total)
}

// ---------------------------------------------------------------------------
// SHA-256 (BCrypt, streaming)
// ---------------------------------------------------------------------------

struct Sha256Ctx {
    alg: BCRYPT_ALG_HANDLE,
    hash: BCRYPT_HASH_HANDLE,
    _obj: Vec<u8>,
}

impl Sha256Ctx {
    fn new() -> Result<Self, String> {
        let mut alg: BCRYPT_ALG_HANDLE = std::ptr::null_mut();
        let st = unsafe {
            BCryptOpenAlgorithmProvider(&mut alg, BCRYPT_SHA256_ALGORITHM, std::ptr::null(), 0)
        };
        if st < 0 || alg.is_null() {
            return Err(format!("BCryptOpenAlgorithmProvider: 0x{:08X}", st as u32));
        }
        let mut obj_len: u32 = 0;
        let mut got: u32 = 0;
        let st = unsafe {
            BCryptGetProperty(
                alg,
                BCRYPT_OBJECT_LENGTH,
                &mut obj_len as *mut u32 as *mut u8,
                4,
                &mut got,
                0,
            )
        };
        if st < 0 || obj_len == 0 || obj_len > 4096 {
            unsafe {
                BCryptCloseAlgorithmProvider(alg, 0);
            }
            return Err(format!("BCryptGetProperty: 0x{:08X}", st as u32));
        }
        let mut obj = vec![0u8; obj_len as usize];
        let mut hash: BCRYPT_HASH_HANDLE = std::ptr::null_mut();
        let st = unsafe {
            BCryptCreateHash(alg, &mut hash, obj.as_mut_ptr(), obj_len, std::ptr::null(), 0, 0)
        };
        if st < 0 || hash.is_null() {
            unsafe {
                BCryptCloseAlgorithmProvider(alg, 0);
            }
            return Err(format!("BCryptCreateHash: 0x{:08X}", st as u32));
        }
        Ok(Self {
            alg,
            hash,
            _obj: obj,
        })
    }

    fn update(&mut self, data: &[u8]) -> Result<(), String> {
        if data.is_empty() {
            return Ok(());
        }
        let st = unsafe { BCryptHashData(self.hash, data.as_ptr(), data.len() as u32, 0) };
        if st < 0 {
            return Err(format!("BCryptHashData: 0x{:08X}", st as u32));
        }
        Ok(())
    }

    fn finish(&mut self) -> Result<[u8; 32], String> {
        let mut out = [0u8; 32];
        let st = unsafe { BCryptFinishHash(self.hash, out.as_mut_ptr(), 32, 0) };
        if st < 0 {
            return Err(format!("BCryptFinishHash: 0x{:08X}", st as u32));
        }
        Ok(out)
    }
}

impl Drop for Sha256Ctx {
    fn drop(&mut self) {
        unsafe {
            if !self.hash.is_null() {
                BCryptDestroyHash(self.hash);
            }
            if !self.alg.is_null() {
                BCryptCloseAlgorithmProvider(self.alg, 0);
            }
        }
    }
}

fn to_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

#[cfg(test)]
fn sha256_bytes(data: &[u8]) -> Result<String, String> {
    let mut ctx = Sha256Ctx::new()?;
    ctx.update(data)?;
    Ok(to_hex(&ctx.finish()?))
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let mut f = fs::File::open(path).map_err(|e| format!("не удалось открыть файл: {e}"))?;
    let mut ctx = Sha256Ctx::new()?;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf).map_err(|e| format!("не удалось прочитать файл: {e}"))?;
        if n == 0 {
            break;
        }
        ctx.update(&buf[..n])?;
    }
    Ok(to_hex(&ctx.finish()?))
}

// ---------------------------------------------------------------------------
// GitHub Releases source
// ---------------------------------------------------------------------------

fn github_headers_accept() -> &'static str {
    "application/vnd.github+json"
}

fn github_releases_url() -> String {
    format!(
        "https://api.github.com/repos/{GITHUB_OWNER}/{GITHUB_REPO}/releases?per_page=30"
    )
}

fn github_fetch_latest(running: &AtomicBool, channel: UpdateChannel) -> Result<RemoteRelease, String> {
    let body = http_get_bytes(
        &github_releases_url(),
        github_headers_accept(),
        MAX_RELEASES_BYTES,
        running,
    )?;
    let text = String::from_utf8(body).map_err(|_| "ответ GitHub Releases не в UTF-8".to_string())?;
    let candidates = github_candidates(&text, channel)?;
    if candidates.is_empty() {
        return Err(match channel {
            UpdateChannel::Stable => {
                "в канале «Стабильные» пока нет опубликованных релизов".to_string()
            }
            UpdateChannel::Prerelease => "опубликованных релизов пока нет".to_string(),
        });
    }
    for r in &candidates {
        let Some(asset) = r.assets.iter().find(|a| a.name == MANIFEST_ASSET) else {
            continue;
        };
        if !allowed_source_url(&asset.browser_download_url) {
            return Err("GitHub вернул недопустимую ссылку на манифест обновлений".into());
        }
        // A manifest without its detached signature is never trusted: fail
        // closed instead of falling back to an older release.
        let Some(sig_asset) = r.assets.iter().find(|a| a.name == MANIFEST_SIG_ASSET) else {
            return Err(
                "в релизе есть update-manifest.json, но нет подписи update-manifest.json.sig — обновление отклонено"
                    .into(),
            );
        };
        if !allowed_source_url(&sig_asset.browser_download_url) {
            return Err("GitHub вернул недопустимую ссылку на подпись манифеста".into());
        }
        let manifest_bytes = http_get_bytes(
            &asset.browser_download_url,
            "*/*",
            MAX_MANIFEST_BYTES,
            running,
        )?;
        let sig_bytes = http_get_bytes(
            &sig_asset.browser_download_url,
            "*/*",
            MAX_SIGNATURE_BYTES,
            running,
        )?;
        let signing_key =
            crate::secure_pin::verify_update_manifest_signature_with_key(&manifest_bytes, &sig_bytes)?;
        log::info(format!(
            "Обновления: подпись манифеста релиза {} проверена (RSA-3072 PSS/SHA-256, ключ {})",
            r.tag_name, signing_key
        ));
        let manifest_text = String::from_utf8(manifest_bytes)
            .map_err(|_| "манифест обновлений не в UTF-8".to_string())?;
        let mut assets = BTreeMap::new();
        for a in &r.assets {
            if valid_asset_name(&a.name) {
                assets.insert(
                    a.name.clone(),
                    RemoteAsset {
                        url: a.browser_download_url.clone(),
                        size: Some(a.size),
                    },
                );
            }
        }
        let rel = build_remote_release(
            SOURCE_GITHUB,
            &r.tag_name,
            &r.html_url,
            r.published_at.clone(),
            assets,
            &manifest_text,
        )?;
        return Ok(rel);
    }
    Err(
        "в релизах GitHub пока нет файла update-manifest.json — обновления по модулям появятся после публикации релиза, собранного скриптом scripts\\build-update-manifest.ps1"
            .into(),
    )
}

// ---------------------------------------------------------------------------
// Installed versions / metadata
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct InstalledModules {
    #[serde(default)]
    versions: BTreeMap<String, String>,
}

fn modules_meta_path() -> PathBuf {
    v2config::data_dir().join("modules.json")
}

fn load_modules_meta() -> InstalledModules {
    let Ok(text) = fs::read_to_string(modules_meta_path()) else {
        return InstalledModules::default();
    };
    serde_json::from_str::<InstalledModules>(&text)
        .map(|mut m| {
            m.versions.retain(|k, v| is_valid_module_id(k) && Version::parse(v).is_some());
            m
        })
        .unwrap_or_default()
}

fn save_modules_meta(meta: &InstalledModules) -> Result<(), String> {
    let path = modules_meta_path();
    let parent = path.parent().ok_or_else(|| "нет папки данных".to_string())?;
    fs::create_dir_all(parent).map_err(|e| format!("не удалось создать папку данных: {e}"))?;
    let json = serde_json::to_string_pretty(meta).map_err(|e| e.to_string())?;
    let tmp = parent.join(format!(".modules.tmp{}", std::process::id()));
    {
        let mut f = fs::File::create(&tmp).map_err(|e| format!("не удалось записать modules.json: {e}"))?;
        f.write_all(json.as_bytes()).map_err(|e| e.to_string())?;
        f.write_all(b"\n").map_err(|e| e.to_string())?;
        f.sync_all().map_err(|e| e.to_string())?;
    }
    fs::rename(&tmp, &path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("не удалось заменить modules.json: {e}")
    })
}

/// Probe the real driver device. Only `NotInstalled` means absent; a device
/// that exists but fails to start is still an installed (broken) driver and
/// should be updatable.
fn probe_driver_version(meta: &InstalledModules) -> Option<String> {
    // Only a driver that actually answers PING is reported as installed; a
    // present-but-broken device (ABI mismatch, WUDFHost down, ACL error) must
    // not be advertised as a healthy tracked version.
    let dev = match DriverMouse::open() {
        Ok(d) => d,
        Err(_) => return None,
    };
    // The driver ABI tells 1.0.x (ABI 1, mouse only) from 1.1.x (ABI 2, mouse
    // + gamepad) and 1.2.x (ABI 3, RumblePad 2 emulation + HID PID FFB). If a
    // newer package was installed manually without updating modules.json,
    // detect it by ABI so the updater neither loops on 1.0.0 nor misses a
    // 1.1.0 -> 1.2.0 driver update.
    let detected = if dev.supports_feedback() {
        BUNDLED_DRIVER_VERSION
    } else if dev.supports_gamepad() {
        "1.1.0"
    } else {
        "1.0.0"
    };
    let tracked = meta
        .versions
        .get(DRIVER_MODULE_ID)
        .filter(|v| Version::parse(v).is_some())
        .cloned()
        .unwrap_or_else(|| detected.to_string());
    let tracked_v = Version::parse(&tracked);
    let detected_v = Version::parse(detected);
    if tracked == "1.0.0" && detected != "1.0.0" {
        Some(detected.to_string())
    } else if tracked == "1.1.0" && detected == BUNDLED_DRIVER_VERSION && detected_v > tracked_v {
        Some(detected.to_string())
    } else {
        Some(tracked)
    }
}

fn installed_version(shared: &Shared, id: &str, driver_version: Option<&str>) -> Option<String> {
    match id {
        APP_MODULE_ID => Some(env!("CARGO_PKG_VERSION").to_string()),
        DRIVER_MODULE_ID => driver_version.map(|s| s.to_string()),
        _ if is_extension_module_id(id) => shared
            .extensions
            .lock()
            .ok()?
            .iter()
            .find(|e| e.id == id && e.installed && e.valid)
            .map(|e| e.version.clone()),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// JSON for the web UI
// ---------------------------------------------------------------------------

pub fn json(shared: &Shared) -> Value {
    // The update snapshot (including per-version changelogs) is embedded in
    // the 10 Hz display stream. Cache it by a cheap state key so unchanged
    // update state is not rebuilt ten times per second.
    static JSON_CACHE: OnceLock<Mutex<Option<(String, Value)>>> = OnceLock::new();
    let queued_count = shared
        .update_install_queue
        .lock()
        .map(|q| q.len())
        .unwrap_or(0);
    let st_guard = match shared.update.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    let st: &UpdateState = &st_guard;
    let cfg = shared.cfg_arc();
    let channel = cfg.app.update_channel;
    let pin_required = cfg.app.update_pin_required;
    let hide_pin_from_capture = cfg.app.hide_pin_from_capture;
    let catalog = module_catalog(shared, st.release.as_ref());
    let ext_installed = installed_version(shared, EXT_MODULE_ID, None);
    let app_installed = installed_version(shared, APP_MODULE_ID, None);
    let catalog_sig: Vec<(String, String, Option<String>, &'static str)> = catalog
        .iter()
        .map(|(id, title, kind)| {
            (
                id.clone(),
                title.clone(),
                installed_version(shared, id, st.driver_installed_version.as_deref()),
                kind.as_str(),
            )
        })
        .collect();
    let pin_configured = crate::secure_pin::is_configured(&v2config::data_dir());
    let last_result = read_last_update_result();
    let key = format!(
        "{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}",
        st.checking,
        st.checked_at,
        st.error,
        st.release.as_ref().map(|r| (&r.tag, &r.html_url, &r.published_at)),
        st.release.as_ref().map(|r| r
            .manifest
            .modules
            .iter()
            .map(|(k, m)| (
                k.clone(),
                m.version.clone(),
                m.asset.clone(),
                m.sha256.clone(),
                m.size,
                m.title.clone(),
                m.min_app.clone(),
                m.changelog.len()
            ))
            .collect::<Vec<_>>()),
        st.busy_module,
        st.busy_stage,
        st.results
            .iter()
            .map(|(k, r)| (k.clone(), r.ok, r.message.clone()))
            .collect::<Vec<_>>(),
        st.driver_installed_version,
        ext_installed,
        app_installed,
        cfg.app.auto_update,
        channel_str(channel),
        pin_configured,
        env!("CARGO_PKG_VERSION"),
        shared.cfg_seq(),
        st.auto_halted,
        catalog_sig
    ) + &format!(
        "|{:?}|{}|{}|{}",
        last_result
            .as_ref()
            .map(|r| (r.at_ms, r.rolled_back, r.ok, r.reason.clone())),
        hide_pin_from_capture,
        pin_required,
        queued_count
    );
    if let Some(cache) = JSON_CACHE.get() {
        if let Ok(g) = cache.lock() {
            if let Some((cached_key, value)) = g.as_ref() {
                if *cached_key == key {
                    return value.clone();
                }
            }
        }
    }
    let mut modules = Vec::new();
    let mut any_available = false;
    for (id, title, kind) in catalog {
        let installed = installed_version(shared, &id, st.driver_installed_version.as_deref());
        let rel_mod = st
            .release
            .as_ref()
            .and_then(|r| r.manifest.modules.get(&id));
        let target = rel_mod.map(|m| m.version.clone());
        let target_v = target.as_deref().and_then(|v| Version::parse(v));
        let inst_v = installed.as_deref().and_then(Version::parse);
        let newer = match (&target_v, &inst_v) {
            (Some(t), Some(i)) => *t > *i,
            (Some(_), None) => true,
            _ => false,
        };
        let is_busy = st.busy_module.as_deref() == Some(id.as_str());
        let result = st.results.get(&id);
        let mut note = String::new();
        let mut error: Option<String> = None;
        let mut status = "idle";
        if is_busy {
            status = "installing";
            note = st.busy_stage.clone().unwrap_or_else(|| "Установка…".into());
        } else if let Some(r) = result {
            if r.ok {
                status = "done";
                note = r.message.clone();
            } else {
                status = "error";
                error = Some(r.message.clone());
            }
        } else if st.release.is_none() {
            if st.checking {
                status = "checking";
            } else if st.error.is_some() {
                status = "unavailable";
                note = "Проверка обновлений не удалась".into();
            }
        } else if rel_mod.is_none() {
            status = "unavailable";
            note = "В этом релизе нет данного модуля".into();
        } else if installed.is_none() {
            status = "not_installed";
        } else if newer {
            status = "available";
        } else {
            status = "current";
            if let (Some(t), Some(i)) = (&target_v, &inst_v) {
                if *i > *t {
                    note = "Установлена версия новее доступной в выбранном канале".into();
                }
            }
        }
        // "available" means: an installed module has a newer version in the
        // loaded release. Uninstalled modules are not counted as updates.
        let available = st.release.is_some()
            && rel_mod.is_some()
            && installed.is_some()
            && newer
            && status != "done";
        if available {
            any_available = true;
        }
        let mut can_install = st.busy_module.is_none()
            && rel_mod.is_some()
            && (installed.is_none() || newer)
            && status != "done";
        if let Some(m) = rel_mod {
            if kind == ModuleKind::Extension {
                if let Some(min) = &m.min_app {
                    let cur = installed_version(shared, APP_MODULE_ID, None)
                        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
                    if !min_app_satisfied(&cur, min) {
                        can_install = false;
                        note = format!(
                            "Требуется основная программа {min} или новее — сначала обновите её."
                        );
                    }
                }
            }
            if kind == ModuleKind::Driver && installed.is_none() {
                can_install = false;
                note = "Драйвер не установлен. Первая установка выполняется отдельно; автоматические обновления работают для уже установленного драйвера.".into();
            }
            if kind == ModuleKind::App && !m.asset.to_ascii_lowercase().ends_with(".msi") {
                can_install = false;
                note = "В релизе нет MSI-установщика основной программы.".into();
            }
            if kind != ModuleKind::App && !m.asset.to_ascii_lowercase().ends_with(".zip") {
                can_install = false;
                note = "Модуль должен распространяться как .zip.".into();
            }
            if let Some(a) = st.release.as_ref().and_then(|r| r.assets.get(&m.asset)) {
                if a.url.is_empty() {
                    can_install = false;
                }
            } else {
                can_install = false;
            }
        } else {
            can_install = false;
        }
        let changelog = match (rel_mod, target_v.as_ref()) {
            (Some(m), Some(t)) if installed.is_none() || newer => {
                changelog_since(m, installed.as_deref(), t)
            }
            _ => Vec::new(),
        };
        modules.push(json!({
            "id": id,
            "title": title,
            "kind": kind.as_str(),
            "installed_version": installed,
            "latest_version": target,
            "available": available,
            "installable": can_install && (installed.is_none() || available),
            "status": status,
            "note": if note.is_empty() { Value::Null } else { json!(note) },
            "error": error,
            "changelog": changelog,
            "asset": rel_mod.map(|m| m.asset.clone()),
            "size": rel_mod.map(|m| m.size),
        }));
    }
    let source_url = format!("https://github.com/{GITHUB_OWNER}/{GITHUB_REPO}/releases");
    let built = json!({
        "source": st.release.as_ref().map(|r| r.source.as_str()).unwrap_or(SOURCE_GITHUB),
        "source_title": "GitHub Releases",
        "source_url": source_url,
        "sources": [
            { "id": SOURCE_GITHUB, "title": "GitHub Releases", "available": true, "active": true },
            // Second source seam: GitVerse will be resolved to the same
            // manifest/asset map once its release feed is configured.
            { "id": "gitverse", "title": "GitVerse", "available": false, "active": false },
        ],
        "checking": st.checking,
        "checked_at": st.checked_at,
        "error": st.error,
        "busy": st.busy_module,
        "busy_stage": st.busy_stage,
        "queued": queued_count,
        "auto_update": cfg.app.auto_update,
        "hide_pin_from_capture": hide_pin_from_capture,
        "channel": channel_str(channel),
        "release_tag": st.release.as_ref().map(|r| r.tag.clone()),
        "release_url": st.release.as_ref().map(|r| r.html_url.clone()),
        "release_published_at": st.release.as_ref().and_then(|r| r.published_at.clone()),
        "any_available": any_available,
        "last_result": serde_json::to_value(last_result).unwrap_or(Value::Null),
        "security": {
            "pin_required": pin_required,
            "pin_configured": pin_configured,
        },
        "modules": modules,
    });
    let cache = JSON_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(mut g) = cache.lock() {
        *g = Some((key, built.clone()));
    }
    built
}

/// Queue an install request. The actual work happens on `dsm-updater`.
pub fn request_install(shared: &Shared, id: &str) -> Result<(), String> {
    if !is_valid_module_id(id) {
        return Err("Неизвестный модуль обновления".into());
    }
    {
        let st = shared.update.lock().map_err(|_| "Состояние обновлений недоступно".to_string())?;
        if let Some(busy) = &st.busy_module {
            return Err(format!("Уже выполняется установка модуля «{busy}»"));
        }
    }
    let mut slot = shared
        .update_install
        .lock()
        .map_err(|_| "Очередь обновлений недоступна".to_string())?;
    if let Some(prev) = slot.as_deref() {
        return Err(format!("Установка модуля «{prev}» уже запрошена"));
    }
    if !shared
        .update_install_queue
        .lock()
        .map_err(|_| "Очередь обновлений недоступна".to_string())?
        .is_empty()
    {
        return Err("Установка обновлений уже запрошена".into());
    }
    *slot = Some(id.to_string());
    Ok(())
}

/// Queue every available update of installed components ("Обновить всё").
/// Non-app modules go first and the main app (MSI, restarts the app) last, so
/// the in-memory queue is not lost on restart. Returns the queued module ids.
pub fn request_install_all(shared: &Shared) -> Result<Vec<String>, String> {
    {
        let st = shared
            .update
            .lock()
            .map_err(|_| "Состояние обновлений недоступно".to_string())?;
        if let Some(busy) = &st.busy_module {
            return Err(format!("Уже выполняется установка модуля «{busy}»"));
        }
    }
    if shared
        .update_install
        .lock()
        .map_err(|_| "Очередь обновлений недоступна".to_string())?
        .is_some()
    {
        return Err("Установка уже запрошена".into());
    }
    if !shared
        .update_install_queue
        .lock()
        .map_err(|_| "Очередь обновлений недоступна".to_string())?
        .is_empty()
    {
        return Err("Установка уже запрошена".into());
    }
    let snapshot = json(shared);
    let mut ids: Vec<String> = snapshot["modules"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter(|m| {
                    m["available"].as_bool().unwrap_or(false)
                        && m["installable"].as_bool().unwrap_or(false)
                        && m["status"].as_str() != Some("done")
                })
                .filter_map(|m| m["id"].as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    if ids.is_empty() {
        return Err("Нет доступных обновлений для установки".into());
    }
    // Stable sort: keep catalog order for extensions/driver, move app last.
    ids.sort_by_key(|id| if id == APP_MODULE_ID { 1 } else { 0 });
    let mut queue = shared
        .update_install_queue
        .lock()
        .map_err(|_| "Очередь обновлений недоступна".to_string())?;
    for id in &ids {
        queue.push_back(id.clone());
    }
    Ok(ids)
}

/// QA-only: populate the updater state with a synthetic release so the web UI
/// can be exercised without publishing to GitHub. Callers MUST gate this on
/// `DSM_TEST_HOOKS=1` (see `/api/dev/updates` in web.rs).
pub fn dev_inject(shared: &Shared, body: &Value) -> Result<(), String> {
    let mut st = shared
        .update
        .lock()
        .map_err(|_| "Состояние обновлений недоступно".to_string())?;
    if body.get("clear").and_then(Value::as_bool).unwrap_or(false) {
        let meta = load_modules_meta();
        *st = UpdateState::default();
        st.driver_installed_version = probe_driver_version(&meta);
        st.checked_at = Some(crate::win::now_hms());
        return Ok(());
    }
    let app_v = body
        .get("app_version")
        .and_then(Value::as_str)
        .unwrap_or("0.2.0-alpha.2");
    let ext_v = body
        .get("ext_version")
        .and_then(Value::as_str)
        .unwrap_or("0.3.1");
    let stt_v = body
        .get("stt_version")
        .and_then(Value::as_str)
        .unwrap_or("0.2.2");
    let drv_v = body
        .get("driver_version")
        .and_then(Value::as_str)
        .unwrap_or("1.0.1");
    let drv_installed = body
        .get("driver_installed")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let tag = body
        .get("tag")
        .and_then(Value::as_str)
        .map(|s| s.to_string())
        .unwrap_or_else(|| format!("v{app_v}"));
    let app_asset = format!("DualSenseMouse-{app_v}-x64.msi");
    let ext_asset = format!("swipe-keypad-{ext_v}.zip");
    let stt_asset = format!("stt-{stt_v}.zip");
    let drv_asset = format!("dsmvmouse-{drv_v}.zip");
    let manifest = json!({
        "schema": 1,
        "modules": {
            "app": {
                "version": app_v, "asset": app_asset, "sha256": "a".repeat(64), "size": 3010560,
                "changelog": [{"version": app_v, "date": "2026-12-22", "notes": [
                    "Модульные автообновления: основная программа, Swipe-KeyPad и драйвер HID.",
                    "Улучшен автоматический возврат на SendInput при сбое драйвера."
                ]}]
            },
            "swipe-keypad": {
                "version": ext_v, "asset": ext_asset, "sha256": "b".repeat(64), "size": 1320000,
                "title": "Swipe-KeyPad", "min_app": "0.2.0",
                "changelog": [{"version": ext_v, "date": "2026-12-22", "notes": [
                    "Улучшено распознавание свайпов и предсказание слов.",
                    "Исправлено закрытие оверлея при потере фокуса и зависании UIA."
                ]}]
            },
            "stt": {
                "version": stt_v, "asset": stt_asset, "sha256": "d".repeat(64), "size": 36593711,
                "title": "Голосовой ввод", "min_app": "0.2.1",
                "changelog": [{"version": stt_v, "date": "2026-12-23", "notes": [
                    "Голосовой ввод: офлайн-распознавание и установка через модульные обновления."
                ]}]
            },
            "hid-driver": {
                "version": drv_v, "asset": drv_asset, "sha256": "c".repeat(64), "size": 78000,
                "changelog": [{"version": drv_v, "date": "2026-12-22", "notes": [
                    "Драйвер UMDF 2 + VHF стал устойчивее к перезапуску WUDFHost.",
                    "ACL устройства ограничен системой и интерактивными пользователями."
                ]}]
            }
        }
    })
    .to_string();
    let mut assets = BTreeMap::new();
    for (name, size) in [
        (&app_asset, 3010560u64),
        (&ext_asset, 1320000),
        (&stt_asset, 36593711),
        (&drv_asset, 78000),
    ] {
        assets.insert(
            name.clone(),
            RemoteAsset {
                url: format!(
                    "https://github.com/{GITHUB_OWNER}/{GITHUB_REPO}/releases/download/{tag}/{name}"
                ),
                size: Some(size),
            },
        );
    }
    let html_url = format!("https://github.com/{GITHUB_OWNER}/{GITHUB_REPO}/releases/tag/{tag}");
    let rel = build_remote_release(
        SOURCE_GITHUB,
        &tag,
        &html_url,
        Some("2026-12-22T12:00:00Z".into()),
        assets,
        &manifest,
    )?;
    st.checking = false;
    st.error = None;
    st.checked_at = Some(crate::win::now_hms());
    st.busy_module = None;
    st.busy_stage = None;
    st.results.clear();
    st.release = Some(rel);
    st.driver_installed_version = if drv_installed {
        Some("1.0.0".to_string())
    } else {
        None
    };
    st.dev_suppress_auto = true;
    st.pin_grant_until = None;
    st.auto_halted = false;
    drop(st);
    if body.get("notify").and_then(Value::as_bool).unwrap_or(false) {
        queue_update_notice(shared);
    }
    Ok(())
}

/// Publish a tray balloon notice if the current (verified) release has
/// available updates for installed components. Called only for background
/// checks; manual checks are already visible in the web UI.
fn queue_update_notice(shared: &Shared) {
    let snapshot = json(shared);
    if !snapshot["any_available"].as_bool().unwrap_or(false) {
        return;
    }
    let tag = snapshot["release_tag"].as_str().unwrap_or("").to_string();
    let mut labels: Vec<String> = Vec::new();
    if let Some(mods) = snapshot["modules"].as_array() {
        for m in mods {
            if m["available"].as_bool().unwrap_or(false) {
                let title = m["title"].as_str().unwrap_or("компонент");
                let latest = m["latest_version"].as_str().unwrap_or("");
                labels.push(if latest.is_empty() {
                    title.to_string()
                } else {
                    format!("{title} v{latest}")
                });
            }
        }
    }
    if labels.is_empty() {
        return;
    }
    let body = format!(
        "{} — нажмите, чтобы открыть раздел «Обновления»",
        labels.join(", ")
    );
    if let Ok(mut notice) = shared.update_notice.lock() {
        *notice = Some(UpdateNotice {
            tag,
            title: "DualSense Mouse: доступно обновление".into(),
            body,
        });
    }
}

/// Pick the next installed module that should be updated automatically from
/// the already signature-verified release. Optional modules are updated only
/// when they are already installed (never auto-installed from scratch), the
/// app goes first, and a module that already has a result for this check
/// (success or failure) is not retried until the next check/restart.
fn auto_update_candidate(shared: &Shared) -> Option<String> {
    if shared.dry_run {
        return None;
    }
    let cfg = shared.cfg_arc();
    if !cfg.app.auto_update {
        return None;
    }
    let st = shared.update.lock().ok()?;
    if st.dev_suppress_auto || st.auto_halted || st.checking || st.busy_module.is_some() {
        return None;
    }
    let rel = st.release.as_ref()?;
    let catalog = module_catalog(shared, Some(rel));
    for (id, _, kind) in catalog {
        let Some(m) = rel.manifest.modules.get(&id) else { continue };
        if st.results.contains_key(&id) {
            continue;
        }
        // Only update already installed components; installing a missing
        // optional extension/driver stays an explicit user action.
        let Some(installed) = installed_version(shared, &id, st.driver_installed_version.as_deref())
        else {
            continue;
        };
        let (Some(t), Some(i)) = (Version::parse(&m.version), Version::parse(&installed)) else {
            continue;
        };
        if t <= i {
            continue;
        }
        let Some(asset) = rel.assets.get(&m.asset) else { continue };
        if !allowed_source_url(&asset.url) || asset.size.is_some_and(|s| s != m.size) {
            continue;
        }
        let lower_asset = m.asset.to_ascii_lowercase();
        if kind == ModuleKind::App {
            if !lower_asset.ends_with(".msi") {
                continue;
            }
        } else if !lower_asset.ends_with(".zip") {
            continue;
        }
        if kind == ModuleKind::Extension {
            if let Some(min) = &m.min_app {
                if !min_app_satisfied(env!("CARGO_PKG_VERSION"), min) {
                    continue;
                }
            }
        }
        return Some(id);
    }
    None
}

// ---------------------------------------------------------------------------
// Background worker
// ---------------------------------------------------------------------------

/// Background updater loop. Checks for a new release at startup and every
/// 6 hours (always, with a tray notification if updates are available);
/// `app.auto_update` controls ONLY automatic installation of already installed
/// modules. Handles manual check/install requests, keeps the installed driver
/// version fresh and exits promptly when `shared.running` is cleared.
pub fn run(shared: Arc<Shared>) {
    if !crate::edition::current_policy().self_update {
        log::info("Самообновление отключено для этой редакции (Steam/Storefront)");
        return;
    }
    let mut meta = load_modules_meta();
    let mut driver_installed = probe_driver_version(&meta);
    if let Ok(mut st) = shared.update.lock() {
        st.driver_installed_version = driver_installed.clone();
    }
    let mut next_driver_probe = Instant::now() + DRIVER_PROBE_INTERVAL;
    let mut next_auto_check = Instant::now() + AUTO_START_DELAY;

    while shared.running.load(Ordering::Relaxed) {
        let now = Instant::now();
        if now >= next_driver_probe {
            next_driver_probe = now + DRIVER_PROBE_INTERVAL;
            let probed = probe_driver_version(&meta);
            if probed != driver_installed {
                driver_installed = probed;
                if let Ok(mut st) = shared.update.lock() {
                    st.driver_installed_version = driver_installed.clone();
                }
            }
        }

        // 1) Install requested from the UI: single module or the "Обновить всё"
        // queue (processed one module per iteration).
        let install_req = shared
            .update_install
            .lock()
            .ok()
            .and_then(|mut g| g.take())
            .or_else(|| {
                shared
                    .update_install_queue
                    .lock()
                    .ok()
                    .and_then(|mut q| q.pop_front())
            });
        if let Some(id) = install_req {
            if is_valid_module_id(&id) {
                do_install(&shared, &id, &mut meta, &mut driver_installed);
            }
            continue;
        }

        // 2) Manual check (button / channel change).
        let manual_check = shared.update_check.swap(false, Ordering::Relaxed);
        let cfg = shared.cfg_arc();
        let channel = cfg.app.update_channel;
        drop(cfg);
        if manual_check {
            do_check(&shared, channel, false);
            // A manual check also postpones the next automatic one.
            next_auto_check = Instant::now() + AUTO_CHECK_INTERVAL;
            continue;
        }

        // 3) Periodic background check: always on (auto_update only controls
        // automatic installation). A new release triggers a tray notification
        // with a deep link to the Updates section. QA synthetic releases
        // (`dev_inject` sets dev_suppress_auto) are not overwritten by it.
        let synthetic = shared
            .update
            .lock()
            .map(|st| st.dev_suppress_auto)
            .unwrap_or(false);
        if !synthetic && Instant::now() >= next_auto_check {
            next_auto_check = Instant::now() + AUTO_CHECK_INTERVAL;
            do_check(&shared, channel, true);
            continue;
        }

        // 4) Automatic installation of verified updates (only when the user
        // explicitly enabled app.auto_update; one module at a time; optional
        // modules only if already installed; PIN gate if enabled).
        if let Some(id) = auto_update_candidate(&shared) {
            log::info(format!("Автообновление: установка модуля {id}"));
            do_install(&shared, &id, &mut meta, &mut driver_installed);
            continue;
        }

        std::thread::sleep(Duration::from_millis(200));
    }
    log::info("Поток обновлений остановлен");
}

fn do_check(shared: &Shared, channel: UpdateChannel, notify: bool) {
    if let Ok(mut st) = shared.update.lock() {
        st.checking = true;
        st.error = None;
        st.results.clear();
        st.pin_grant_until = None;
        st.auto_halted = false;
    }
    log::info(format!(
        "Проверка обновлений: GitHub Releases, канал {}",
        match channel {
            UpdateChannel::Stable => "стабильные",
            UpdateChannel::Prerelease => "включая пре-релизы",
        }
    ));
    let result = github_fetch_latest(&shared.running, channel);
    match result {
        Ok(rel) => {
            log::info(format!(
                "Обновления: последний релиз {} (модулей: {})",
                rel.tag,
                rel.manifest.modules.len()
            ));
            let mut applied = false;
            if let Ok(mut st) = shared.update.lock() {
                st.checking = false;
                if st.dev_suppress_auto {
                    // A QA synthetic release was injected while this check was
                    // in flight; keep it instead of overwriting with GitHub.
                    log::info("Обновления: результат фоновой проверки пропущен (QA synthetic release)");
                } else {
                    st.error = None;
                    st.checked_at = Some(crate::win::now_hms());
                    st.release = Some(rel);
                    applied = true;
                }
            }
            if applied && notify {
                queue_update_notice(shared);
            }
        }
        Err(e) => {
            if shared.running.load(Ordering::Relaxed) {
                log::warn(format!("Не удалось проверить обновления: {e}"));
            }
            if let Ok(mut st) = shared.update.lock() {
                st.checking = false;
                if !st.dev_suppress_auto {
                    st.error = Some(e);
                    st.checked_at = Some(crate::win::now_hms());
                    // Never keep offering modules from a stale release after a
                    // failed check (e.g. the user switched to the Stable channel
                    // where no suitable release exists yet).
                    st.release = None;
                }
            }
        }
    }
}

fn set_stage(shared: &Shared, stage: &str) {
    if let Ok(mut st) = shared.update.lock() {
        if st.busy_module.is_some() {
            st.busy_stage = Some(stage.to_string());
        }
    }
}

fn do_install(
    shared: &Shared,
    id: &str,
    meta: &mut InstalledModules,
    driver_installed: &mut Option<String>,
) {
    let release = {
        let Ok(mut st) = shared.update.lock() else {
            log::error("Обновления: состояние недоступно");
            return;
        };
        st.busy_module = Some(id.to_string());
        st.busy_stage = Some("Подготовка…".into());
        st.results.remove(id);
        st.release.clone()
    };
    log::info(format!("Обновление модуля {id}: начало"));
    let result: Result<String, String> = match release {
        Some(rel) => install_from_release(shared, &rel, id, meta, driver_installed),
        None => Err("Сначала проверьте обновления — данные о релизе ещё не загружены".into()),
    };
    let app_exit = id == APP_MODULE_ID && result.is_ok();
    if let Ok(mut st) = shared.update.lock() {
        st.driver_installed_version = driver_installed.clone();
        match &result {
            Ok(msg) => {
                st.results.insert(
                    id.to_string(),
                    ModuleResult {
                        ok: true,
                        message: msg.clone(),
                    },
                );
            }
            Err(e) => {
                st.results.insert(
                    id.to_string(),
                    ModuleResult {
                        ok: false,
                        message: e.clone(),
                    },
                );
            }
        }
        if !app_exit {
            st.busy_module = None;
            st.busy_stage = None;
        }
    }
    // A cancelled/failed PIN gate stops automatic retries (auto_halted) and
    // must also cancel the rest of an "Обновить всё" queue.
    if result.is_err()
        && shared
            .update
            .lock()
            .map(|st| st.auto_halted)
            .unwrap_or(false)
    {
        if let Ok(mut q) = shared.update_install_queue.lock() {
            q.clear();
        }
    }
    match &result {
        Ok(msg) => log::info(format!("Обновление модуля {id}: {msg}")),
        Err(e) => log::warn(format!("Обновление модуля {id} не установлено: {e}")),
    }
}

fn safe_version_tag(version: &str) -> String {
    version
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .take(48)
        .collect()
}

fn updates_root() -> PathBuf {
    v2config::data_dir().join("updates")
}

// ---------------------------------------------------------------------------
// Windows Defender (MpCmdRun.exe) scan of downloaded update packages
// ---------------------------------------------------------------------------

fn find_mpcmdrun() -> Option<PathBuf> {
    let program_files = std::env::var_os("ProgramFiles")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
    let direct = program_files.join("Windows Defender").join("MpCmdRun.exe");
    if direct.is_file() {
        return Some(direct);
    }
    let program_data = std::env::var_os("ProgramData")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
    let platform = program_data
        .join("Microsoft")
        .join("Windows Defender")
        .join("Platform");
    let mut dirs: Vec<PathBuf> = fs::read_dir(&platform)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
    for d in dirs {
        let p = d.join("MpCmdRun.exe");
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

/// Ask Windows Defender to scan a downloaded package before installation.
/// The scan is a defense-in-depth layer on top of the mandatory RSA signature
/// and SHA-256 checks: exit code 2 (threat found) aborts and deletes the file;
/// if Defender is absent/disabled/broken the signed install still proceeds.
fn scan_with_defender(path: &Path, running: &AtomicBool) -> Result<(), String> {
    const THREAT_FOUND: i32 = 2;
    let Some(exe) = find_mpcmdrun() else {
        log::info("Windows Defender (MpCmdRun.exe) не найден — антивирусная проверка пропущена (ЭЦП и SHA-256 подтверждены)");
        return Ok(());
    };
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("файл обновления")
        .to_string();
    let mut cmd = Command::new(&exe);
    cmd.arg("-Scan")
        .arg("-ScanType")
        .arg("3")
        .arg("-File")
        .arg(path)
        .arg("-DisableRemediation")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            log::warn(format!(
                "Не удалось запустить Windows Defender ({e}) — антивирусная проверка пропущена"
            ));
            return Ok(());
        }
    };
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let code = status.code().unwrap_or(-1);
                if code == THREAT_FOUND {
                    return Err(format!(
                        "Windows Defender обнаружил угрозу в файле {name} — установка отменена, файл удалён"
                    ));
                }
                if code == 0 {
                    log::info(format!("Windows Defender: угроз в {name} не найдено"));
                } else {
                    log::warn(format!(
                        "Windows Defender завершился с кодом {code} — антивирусная проверка пропущена (ЭЦП и SHA-256 подтверждены)"
                    ));
                }
                return Ok(());
            }
            Ok(None) => {
                if !running.load(Ordering::Relaxed) {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("Проверка Windows Defender отменена (завершение работы)".into());
                }
                if started.elapsed() > DEFENDER_TIMEOUT {
                    let _ = child.kill();
                    let _ = child.wait();
                    log::warn("Windows Defender не ответил за 120 с — антивирусная проверка пропущена");
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(150));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                log::warn(format!(
                    "Ошибка ожидания Windows Defender ({e}) — антивирусная проверка пропущена"
                ));
                return Ok(());
            }
        }
    }
}

fn install_from_release(
    shared: &Shared,
    rel: &RemoteRelease,
    id: &str,
    meta: &mut InstalledModules,
    driver_installed: &mut Option<String>,
) -> Result<String, String> {
    let Some(module) = rel.manifest.modules.get(id) else {
        return Err("В этом релизе нет выбранного модуля".into());
    };
    let Some(target) = Version::parse(&module.version) else {
        return Err("Некорректная версия модуля в манифесте".into());
    };
    let installed = installed_version(shared, id, driver_installed.as_deref());
    if let Some(inst) = installed.as_deref() {
        if let Some(iv) = Version::parse(inst) {
            if target <= iv {
                return Err(format!("Уже установлена актуальная версия {inst}"));
            }
        } else {
            return Err(format!("Не удалось распознать установленную версию «{inst}»"));
        }
    }
    if id == DRIVER_MODULE_ID && installed.is_none() {
        return Err(
            "Драйвер не установлен. Автоматическое обновление работает только для уже установленного драйвера; первая установка выполняется отдельно."
                .into(),
        );
    }
    if is_extension_module_id(id) {
        if let Some(min) = &module.min_app {
            if !min_app_satisfied(env!("CARGO_PKG_VERSION"), min) {
                return Err(format!(
                    "Для этой версии расширения требуется основная программа {min} или новее — сначала обновите её."
                ));
            }
        }
    }
    if id == APP_MODULE_ID && !module.asset.to_ascii_lowercase().ends_with(".msi") {
        return Err("Основная программа должна распространяться как .msi".into());
    }
    if id != APP_MODULE_ID && !module.asset.to_ascii_lowercase().ends_with(".zip") {
        return Err("Модуль должен распространяться как .zip".into());
    }
    let Some(asset) = rel.assets.get(&module.asset) else {
        return Err(format!("Файл «{}» отсутствует в релизе", module.asset));
    };
    if !allowed_source_url(&asset.url) {
        return Err("Недопустимая ссылка на файл обновления".into());
    }
    // PIN gate (on by default): the user confirms the update in the separate
    // signed security helper BEFORE any bytes are downloaded. The helper and
    // this exe must carry valid detached signatures from the pinned release
    // key. `app.update_pin_required = false` is an explicit opt-out (0.2.8):
    // manifest signature, SHA-256 and Defender checks still run, but no
    // confirmation window is shown.
    let pin_required = shared.cfg_arc().app.update_pin_required;
    if pin_required {
        // One successful prompt covers all modules installed within the same
        // check for up to 5 minutes (e.g. extension + driver after an app update).
        let now = Instant::now();
        // The grant has a fixed 5-minute deadline from the PIN confirmation:
        // using it for another module must NOT slide the expiry forward (a
        // drawn-out install must not keep the authorization alive indefinitely).
        let already_granted = shared
            .update
            .lock()
            .map(|st| st.pin_grant_until.map(|t| t > now).unwrap_or(false))
            .unwrap_or(false);
        if !already_granted {
            set_stage(shared, "Подтверждение PIN-кода…");
            log::info(format!(
                "Обновление {id}: ожидание подтверждения PIN в защищённом окне"
            ));
            let hide_capture = shared.cfg_arc().app.hide_pin_from_capture;
            if let Err(e) = crate::secure_pin::authorize_update(
                &v2config::data_dir(),
                &shared.running,
                hide_capture,
            ) {
                // Cancelled PIN, lockout or a failed self/helper signature check:
                // do not immediately prompt again for another module in this
                // automatic pass.
                if let Ok(mut st) = shared.update.lock() {
                    st.auto_halted = true;
                }
                return Err(e);
            }
            if let Ok(mut st) = shared.update.lock() {
                st.pin_grant_until = Some(Instant::now() + Duration::from_secs(300));
            }
            log::info(format!("Обновление {id}: PIN подтверждён"));
        }
    } else {
        log::warn(format!(
            "Обновление {id}: подтверждение PIN отключено настройкой app.update_pin_required=false — установка без окна PIN (подпись, SHA-256 и Defender проверяются)"
        ));
    }

    let module_dir = updates_root().join(format!(
        "{}-{}",
        safe_version_tag(id),
        safe_version_tag(&module.version)
    ));
    fs::create_dir_all(&module_dir).map_err(|e| format!("Не удалось создать папку обновления: {e}"))?;
    let dest = module_dir.join(&module.asset);

    // Reuse an already downloaded + verified file (e.g. retry after a failed
    // elevation prompt), otherwise download into `<asset>.part`.
    let mut have_file = false;
    if dest.is_file() {
        let size_ok = fs::metadata(&dest).map(|m| m.len() == module.size).unwrap_or(false);
        if size_ok {
            if let Ok(h) = sha256_file(&dest) {
                have_file = h.eq_ignore_ascii_case(&module.sha256);
            }
        }
        if !have_file {
            let _ = fs::remove_file(&dest);
        }
    }
    if !have_file {
        set_stage(shared, &format!("Скачивание {}…", module.asset));
        let part = module_dir.join(format!("{}.part", module.asset));
        let _ = fs::remove_file(&part);
        log::info(format!(
            "Обновление {id}: загрузка {} ({} байт)",
            module.asset, module.size
        ));
        let got = http_download(&asset.url, &part, MAX_ASSET_BYTES, &shared.running)?;
        if got != module.size {
            let _ = fs::remove_file(&part);
            return Err(format!(
                "Размер загруженного файла ({got} байт) не совпадает с манифестом ({} байт) — файл удалён",
                module.size
            ));
        }
        let hash = match sha256_file(&part) {
            Ok(h) => h,
            Err(e) => {
                let _ = fs::remove_file(&part);
                return Err(format!("Не удалось проверить SHA-256: {e}"));
            }
        };
        if !hash.eq_ignore_ascii_case(&module.sha256) {
            let _ = fs::remove_file(&part);
            return Err(
                "Контрольная сумма SHA-256 не совпала с манифестом — загруженный файл удалён".into(),
            );
        }
        fs::rename(&part, &dest).map_err(|e| {
            let _ = fs::remove_file(&part);
            format!("Не удалось сохранить загруженный файл: {e}")
        })?;
        log::info(format!("Обновление {id}: SHA-256 подтверждён ({hash})"));
    }

    set_stage(shared, "Проверка Windows Defender…");
    if let Err(e) = scan_with_defender(&dest, &shared.running) {
        // Threat found or shutdown requested: never leave a flagged package
        // around for a later attempt.
        let _ = fs::remove_file(&dest);
        return Err(e);
    }
    // Re-check size/hash after the Defender scan to narrow the window for a
    // local file swap between verification and extraction.
    let post_size = fs::metadata(&dest).map(|m| m.len()).unwrap_or(0);
    let post_hash = sha256_file(&dest).unwrap_or_default();
    if post_size != module.size || !post_hash.eq_ignore_ascii_case(&module.sha256) {
        let _ = fs::remove_file(&dest);
        return Err("Файл обновления изменился после проверки — установка отменена, файл удалён".into());
    }
    set_stage(shared, "Проверка пакета и установка…");
    match id {
        APP_MODULE_ID => install_app_update(shared, module, &dest, &module_dir),
        DRIVER_MODULE_ID => {
            let msg = install_driver_update(shared, module, &dest, &module_dir)?;
            meta.versions.insert(DRIVER_MODULE_ID.to_string(), module.version.clone());
            let _ = save_modules_meta(meta);
            *driver_installed = Some(module.version.clone());
            Ok(msg)
        }
        _ if is_extension_module_id(id) => {
            install_extension_update(shared, id, module, &dest, &module_dir)
        }
        _ => Err("Неизвестный модуль обновления".into()),
    }
}

// ---------------------------------------------------------------------------
// App update: verified MSI + detached helper process (copy of this exe)
// ---------------------------------------------------------------------------

fn system32_exe(name: &str) -> PathBuf {
    let root = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    root.join("System32").join(name)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct HelperArgs {
    #[allow(dead_code)]
    job: PathBuf,
    msi: PathBuf,
    parent_pid: u32,
    open_ui: bool,
    autostart: bool,
    tray: bool,
    from_version: String,
    target_version: String,
}

const HELPER_JOB_SCHEMA: u32 = 1;
const HELPER_JOB_FILE: &str = "update-job.json";

/// Signed-manifest-derived install job written by the verified updater inside
/// its own module folder. The detached helper accepts only such a job (never a
/// raw MSI path) and re-checks the expected size + SHA-256 before msiexec.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct HelperJob {
    schema: u32,
    msi: String,
    sha256: String,
    size: u64,
    parent_pid: u32,
    open_ui: bool,
    autostart: bool,
    tray: bool,
    #[serde(default)]
    from_version: String,
    #[serde(default)]
    target_version: String,
}

/// Parse and validate a helper job under `root` (unit-testable with a temp root).
fn parse_helper_job(job_path: &Path, root: &Path) -> Result<HelperArgs, String> {
    let root_canon = fs::canonicalize(root).map_err(|_| "helper: папка обновлений недоступна".to_string())?;
    let job_canon = fs::canonicalize(job_path).map_err(|_| "helper: файл задания не найден".to_string())?;
    if !job_canon.starts_with(&root_canon) || job_canon == root_canon {
        return Err("helper: задание вне папки обновлений".into());
    }
    if job_canon.file_name().and_then(|s| s.to_str()) != Some(HELPER_JOB_FILE)
        || job_canon.parent() == Some(root_canon.as_path())
    {
        return Err("helper: недопустимое имя или место файла задания".into());
    }
    let meta = fs::metadata(&job_canon).map_err(|_| "helper: задание не читается".to_string())?;
    if !meta.is_file() || meta.len() > 64 * 1024 {
        return Err("helper: файл задания некорректен".into());
    }
    let text = fs::read_to_string(&job_canon).map_err(|_| "helper: задание не читается".to_string())?;
    let job: HelperJob = serde_json::from_str(&text).map_err(|_| "helper: битый файл задания".to_string())?;
    if job.schema != HELPER_JOB_SCHEMA
        || job.parent_pid == 0
        || job.size == 0
        || job.sha256.len() != 64
        || !job.sha256.bytes().all(|b| b.is_ascii_hexdigit())
        || job.target_version.is_empty()
        || job.target_version.len() > 48
        || !job.target_version.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'))
        || job.from_version.len() > 48
        || !job.from_version.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'))
    {
        return Err("helper: некорректные поля задания".into());
    }
    let msi_path = PathBuf::from(&job.msi);
    if !msi_path.is_absolute() {
        return Err("helper: путь к MSI должен быть абсолютным".into());
    }
    let msi_canon = fs::canonicalize(&msi_path)
        .map_err(|_| "helper: MSI-файл не найден".to_string())?;
    // The MSI must live in the same module folder as the job file (never an
    // arbitrary path elsewhere on disk).
    if msi_canon.parent() != job_canon.parent() {
        return Err("helper: MSI вне папки задания".into());
    }
    if !msi_canon
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("msi"))
        .unwrap_or(false)
    {
        return Err("helper: файл не является MSI".into());
    }
    let msi_meta = fs::metadata(&msi_canon).map_err(|_| "helper: MSI-файл не найден".to_string())?;
    if !msi_meta.is_file() || msi_meta.len() != job.size {
        return Err("helper: размер MSI не совпадает с заданием".into());
    }
    let hash = sha256_file(&msi_canon)?;
    if !hash.eq_ignore_ascii_case(&job.sha256) {
        return Err("helper: SHA-256 MSI не совпадает с заданием".into());
    }
    Ok(HelperArgs {
        job: job_canon,
        // Keep the original absolute path (no \\?\ verbatim prefix from
        // canonicalize): msiexec does not reliably accept extended-length paths.
        msi: msi_path,
        parent_pid: job.parent_pid,
        open_ui: job.open_ui,
        autostart: job.autostart,
        tray: job.tray,
        from_version: job.from_version,
        target_version: job.target_version,
    })
}

/// Arguments of `--apply-update <job-file>` (one path, inside updates_root).
fn parse_helper_args(args: &[String]) -> Result<HelperArgs, String> {
    if args.len() != 1 {
        return Err("helper: ожидается путь к файлу задания".into());
    }
    parse_helper_job(Path::new(&args[0]), &updates_root())
}

fn wait_for_pid_exit(pid: u32, timeout: Duration) {
    const SYNCHRONIZE_ACCESS: u32 = 0x0010_0000;
    unsafe {
        let h: HANDLE = OpenProcess(SYNCHRONIZE_ACCESS, 0, pid);
        if !h.is_null() {
            WaitForSingleObject(h, timeout.as_millis().min(u32::MAX as u128) as u32);
            CloseHandle(h);
        }
    }
}


fn installed_app_exe() -> Option<PathBuf> {
    if let Some(dir) = crate::win::reg_query_hkcu_sz(r"Software\DualSenseMouse\Installer", "InstallDir") {
        let p = PathBuf::from(dir).join("DualSenseMouse.exe");
        if p.is_file() {
            return Some(p);
        }
    }
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from)?;
    let p = local.join("Programs").join("DualSenseMouse").join("DualSenseMouse.exe");
    if p.is_file() { Some(p) } else { None }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn write_json_atomic(path: &Path, value: &Value) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let tmp = path.with_file_name(format!(
        ".{}.tmp-{}",
        path.file_name().and_then(|s| s.to_str()).unwrap_or("file"),
        std::process::id()
    ));
    let bytes = serde_json::to_vec(value).unwrap_or_default();
    if fs::write(&tmp, bytes).is_ok() {
        if fs::rename(&tmp, path).is_err() {
            let _ = fs::remove_file(&tmp);
        }
    }
}

fn helper_log(path: &Path, msg: &str) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "[{}] {}", now_ms(), msg);
    }
}

fn updates_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("updates")
}

fn last_update_result_path(data_dir: &Path) -> PathBuf {
    updates_dir(data_dir).join(LAST_UPDATE_RESULT_FILE)
}

fn startup_health_path(data_dir: &Path) -> PathBuf {
    updates_dir(data_dir).join(STARTUP_HEALTH_FILE)
}

/// Read the last app self-update result written by the detached helper.
pub fn read_last_update_result() -> Option<LastUpdateResult> {
    let path = last_update_result_path(&v2config::data_dir());
    let text = fs::read_to_string(path).ok()?;
    let r: LastUpdateResult = serde_json::from_str(&text).ok()?;
    if r.schema == 1 {
        Some(r)
    } else {
        None
    }
}

/// Log the previous self-update outcome once at app startup (the restarted
/// app — new or rolled back — is the first process to see the result file).
pub fn log_last_update_result() {
    let Some(r) = read_last_update_result() else { return };
    if r.rolled_back {
        log::warn(format!(
            "Предыдущее обновление {} {} → {} не удалось: {}.",
            r.module, r.from_version, r.to_version, r.reason
        ));
    } else if r.ok && r.module == APP_MODULE_ID {
        log::info(format!(
            "Предыдущее обновление приложения {} → {} установлено успешно.",
            r.from_version, r.to_version
        ));
    }
}

/// Publish a startup health marker. The detached update helper waits for this
/// file with its target version + child PID before treating an app update as
/// successful; without it the helper restores the previous version.
pub fn write_startup_health_marker() {
    let path = startup_health_path(&v2config::data_dir());
    write_json_atomic(
        &path,
        &json!({
            "schema": 1,
            "version": env!("CARGO_PKG_VERSION"),
            "pid": std::process::id(),
            "at_ms": now_ms(),
        }),
    );
}

fn write_update_tx(data_dir: &Path, stage: &str, a: &HelperArgs, backup_dir: &Path) {
    write_json_atomic(
        &updates_dir(data_dir).join(UPDATE_TX_FILE),
        &json!({
            "schema": 1,
            "module": APP_MODULE_ID,
            "stage": stage,
            "from_version": a.from_version,
            "to_version": a.target_version,
            "msi": a.msi.to_string_lossy(),
            "backup_dir": backup_dir.to_string_lossy(),
            "helper_pid": std::process::id(),
            "updated_at_ms": now_ms(),
        }),
    );
}

fn clear_update_tx(data_dir: &Path) {
    let _ = fs::remove_file(updates_dir(data_dir).join(UPDATE_TX_FILE));
}

fn write_last_update_result(
    data_dir: &Path,
    ok: bool,
    rolled_back: bool,
    from_version: &str,
    to_version: &str,
    reason: &str,
) {
    let result = LastUpdateResult {
        schema: 1,
        module: APP_MODULE_ID.into(),
        ok,
        rolled_back,
        from_version: from_version.into(),
        to_version: to_version.into(),
        reason: reason.into(),
        at_ms: now_ms(),
    };
    if let Ok(v) = serde_json::to_value(&result) {
        write_json_atomic(&last_update_result_path(data_dir), &v);
    }
}

fn copy_file_retry(src: &Path, dst: &Path, attempts: usize) -> Result<(), String> {
    let mut last = String::new();
    for i in 0..attempts.max(1) {
        match fs::copy(src, dst) {
            Ok(_) => return Ok(()),
            Err(e) => {
                last = e.to_string();
                if i + 1 < attempts {
                    std::thread::sleep(Duration::from_millis(120));
                }
            }
        }
    }
    Err(last)
}

/// Copy the MSI-managed files of the currently installed app into `backup_dir`
/// with size + SHA-256 manifest. Returns Err when no usable backup exists —
/// the helper then aborts before touching the installation.
fn backup_app_files(install_dir: &Path, backup_dir: &Path) -> Result<usize, String> {
    let _ = remove_dir_all_retry(backup_dir, 3);
    fs::create_dir_all(backup_dir)
        .map_err(|e| format!("не удалось создать папку резервной копии: {e}"))?;
    let mut files = Vec::new();
    for name in APP_MANAGED_FILES {
        let src = install_dir.join(name);
        if !src.is_file() {
            continue;
        }
        let dst = backup_dir.join(name);
        copy_file_retry(&src, &dst, 5)
            .map_err(|e| format!("не удалось сохранить резервную копию {name}: {e}"))?;
        let src_size = fs::metadata(&src).map(|m| m.len()).unwrap_or(u64::MAX);
        let dst_meta = fs::metadata(&dst)
            .map_err(|e| format!("не удалось проверить резервную копию {name}: {e}"))?;
        if dst_meta.len() != src_size {
            return Err(format!("размер резервной копии {name} не совпал с оригиналом"));
        }
        let sha = sha256_file(&dst)?;
        files.push(json!({"name": name, "size": dst_meta.len(), "sha256": sha}));
    }
    if files.is_empty() || !backup_dir.join("DualSenseMouse.exe").is_file() {
        return Err("в папке установки не найдена рабочая версия DualSenseMouse.exe".into());
    }
    write_json_atomic(&backup_dir.join("backup.json"), &json!({"schema": 1, "files": files}));
    Ok(files.len())
}

fn backup_manifest_entries(backup_dir: &Path) -> Vec<(String, u64, String)> {
    let mut out = Vec::new();
    let text = fs::read_to_string(backup_dir.join("backup.json")).unwrap_or_default();
    if let Ok(v) = serde_json::from_str::<Value>(&text) {
        if let Some(files) = v.get("files").and_then(|f| f.as_array()) {
            for f in files {
                let name = f.get("name").and_then(|n| n.as_str()).unwrap_or("");
                let size = f.get("size").and_then(|n| n.as_u64()).unwrap_or(0);
                let sha = f.get("sha256").and_then(|n| n.as_str()).unwrap_or("").to_string();
                if !name.is_empty() && APP_MANAGED_FILES.contains(&name) {
                    out.push((name.to_string(), size, sha));
                }
            }
        }
    }
    if out.is_empty() {
        for name in APP_MANAGED_FILES {
            if backup_dir.join(name).is_file() {
                let size = fs::metadata(backup_dir.join(name)).map(|m| m.len()).unwrap_or(0);
                out.push(((*name).to_string(), size, String::new()));
            }
        }
    }
    out
}

/// Restore MSI-managed files from the backup and verify size + SHA-256 of
/// every restored file. Retries tolerate a just-killed process releasing its
/// image for a few hundred milliseconds.
fn restore_app_files(backup_dir: &Path, install_dir: &Path) -> Result<(), String> {
    fs::create_dir_all(install_dir).map_err(|e| format!("не удалось открыть папку установки: {e}"))?;
    let entries = backup_manifest_entries(backup_dir);
    if entries.is_empty() || !backup_dir.join("DualSenseMouse.exe").is_file() {
        return Err("резервная копия отсутствует или повреждена".into());
    }
    let mut restored = 0usize;
    for (name, size, sha) in entries {
        let src = backup_dir.join(&name);
        let dst = install_dir.join(&name);
        copy_file_retry(&src, &dst, 25)
            .map_err(|e| format!("не удалось восстановить {name}: {e}"))?;
        let got_size = fs::metadata(&dst).map(|m| m.len()).unwrap_or(0);
        if size != 0 && got_size != size {
            return Err(format!("размер восстановленного {name} не совпал с резервной копией"));
        }
        if !sha.is_empty() {
            let got_sha = sha256_file(&dst)?;
            if !got_sha.eq_ignore_ascii_case(&sha) {
                return Err(format!("SHA-256 восстановленного {name} не совпал с резервной копией"));
            }
        }
        restored += 1;
    }
    if restored == 0 || !install_dir.join("DualSenseMouse.exe").is_file() {
        return Err("восстановленная версия не найдена в папке установки".into());
    }
    Ok(())
}

fn launch_installed_app(open_ui: bool) -> Option<std::process::Child> {
    let exe = installed_app_exe()?;
    let mut cmd = Command::new(&exe);
    if !open_ui {
        cmd.arg("--tray").arg("--no-shortcuts");
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()
}

fn startup_health_matches(data_dir: &Path, target_version: &str, pid: u32) -> bool {
    let Ok(text) = fs::read_to_string(startup_health_path(data_dir)) else {
        return false;
    };
    let Ok(v) = serde_json::from_str::<Value>(&text) else {
        return false;
    };
    v.get("schema").and_then(|x| x.as_u64()) == Some(1)
        && v.get("version").and_then(|x| x.as_str()) == Some(target_version)
        && v.get("pid").and_then(|x| x.as_u64()) == Some(pid as u64)
}

/// Wait for the new app process to write its startup-health marker and stay
/// alive through a short stability window. On failure the child is killed.
fn wait_child_healthy(
    child: &mut std::process::Child,
    data_dir: &Path,
    target_version: &str,
    timeout: Duration,
    stable: Duration,
) -> Result<(), String> {
    let pid = child.id();
    let started = Instant::now();
    let mut seen = false;
    while started.elapsed() < timeout {
        if let Ok(Some(status)) = child.try_wait() {
            return Err(format!(
                "новая версия завершилась при запуске (код {})",
                status.code().unwrap_or(-1)
            ));
        }
        if startup_health_matches(data_dir, target_version, pid) {
            seen = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    if !seen {
        let _ = child.kill();
        let _ = child.wait();
        return Err(format!(
            "новая версия не подтвердила запуск за {} с",
            timeout.as_secs()
        ));
    }
    let stable_started = Instant::now();
    while stable_started.elapsed() < stable {
        if let Ok(Some(status)) = child.try_wait() {
            return Err(format!(
                "новая версия аварийно завершилась после запуска (код {})",
                status.code().unwrap_or(-1)
            ));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

/// Entry point of the detached self-update helper. Runs from a copy of the
/// currently executing exe inside the update folder (never from a script), so
/// no interpreter or generated script file is involved. Returns the process
/// exit code.
///
/// Rollback flow:
/// 1. copy the MSI-managed files of the installed version to `updates\rollback`;
/// 2. run msiexec; on a non-zero exit restore the backup and relaunch the old app;
/// 3. on success launch the new app, wait for its startup-health marker (target
///    version + child PID) and a short stability window; if it exits, times out
///    or never confirms, kill it, restore the backup and relaunch the old app;
/// 4. persist the outcome in `updates\last-update-result.json` and remove the
///    transaction file + backup on success.
pub fn run_update_helper(args: &[String]) -> i32 {
    let a = match parse_helper_args(args) {
        Ok(a) => a,
        Err(_) => return 2,
    };
    wait_for_pid_exit(a.parent_pid, HELPER_WAIT_TIMEOUT);
    std::thread::sleep(HELPER_START_DELAY);
    let data_dir = v2config::data_dir();
    let hlog_path = updates_dir(&data_dir).join(UPDATE_HELPER_LOG);
    let hlog = |msg: &str| helper_log(&hlog_path, msg);
    hlog(&format!(
        "start {} -> {} msi={}",
        a.from_version,
        a.target_version,
        a.msi.display()
    ));

    let rollback_root = updates_dir(&data_dir).join("rollback");
    // Remove leftovers from an older crashed helper (only one update at a time).
    if let Ok(rd) = fs::read_dir(&rollback_root) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() && e.file_name().to_string_lossy().starts_with("app-") {
                let _ = remove_dir_all_retry(&p, 3);
            }
        }
    }
    let backup_dir = rollback_root.join(format!(
        "app-{}-{}",
        safe_version_tag(&a.from_version),
        std::process::id()
    ));
    write_update_tx(&data_dir, "backup", &a, &backup_dir);
    let Some(install_dir) = installed_app_exe().and_then(|p| p.parent().map(Path::to_path_buf)) else {
        hlog("abort: install dir not found");
        write_last_update_result(
            &data_dir,
            false,
            false,
            &a.from_version,
            &a.target_version,
            "не найдена папка установленной версии для резервной копии",
        );
        clear_update_tx(&data_dir);
        let _ = launch_installed_app(a.open_ui);
        return 5;
    };
    if let Err(e) = backup_app_files(&install_dir, &backup_dir) {
        hlog(&format!("abort backup: {e}"));
        write_last_update_result(
            &data_dir,
            false,
            false,
            &a.from_version,
            &a.target_version,
            &format!("обновление отменено до установки: {e}"),
        );
        clear_update_tx(&data_dir);
        let _ = launch_installed_app(a.open_ui);
        return 5;
    }
    hlog(&format!("backup ok: {}", backup_dir.display()));
    write_update_tx(&data_dir, "installing", &a, &backup_dir);

    let log_path = a
        .msi
        .with_file_name(format!("msi-install-{}.log", std::process::id()));
    let status = Command::new(system32_exe("msiexec.exe"))
        .arg("/i")
        .arg(&a.msi)
        .arg("/passive")
        .arg("/norestart")
        .arg("/L*v")
        .arg(&log_path)
        .arg(format!("AUTOSTART={}", if a.autostart { 1 } else { 0 }))
        .arg(format!("TRAYSTART={}", if a.tray { 1 } else { 0 }))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status();
    let code = match status {
        Ok(s) => s.code().unwrap_or(1),
        Err(_) => 1,
    };
    hlog(&format!("msiexec exit {code}"));

    let rollback_reason: Option<String>;
    let mut exit_code = code;
    if code == 0 || code == 3010 {
        write_update_tx(&data_dir, "health_check", &a, &backup_dir);
        match launch_installed_app(a.open_ui) {
            Some(mut child) => {
                let pid = child.id();
                hlog(&format!("launched new version pid={pid}"));
                match wait_child_healthy(
                    &mut child,
                    &data_dir,
                    &a.target_version,
                    HELPER_HEALTH_TIMEOUT,
                    HELPER_HEALTH_STABLE,
                ) {
                    Ok(()) => {
                        hlog("health check OK");
                        let _ = remove_dir_all_retry(&backup_dir, 5);
                        let _ = fs::remove_dir(&rollback_root);
                        write_last_update_result(
                            &data_dir,
                            true,
                            false,
                            &a.from_version,
                            &a.target_version,
                            "",
                        );
                        clear_update_tx(&data_dir);
                        return 0;
                    }
                    Err(e) => {
                        hlog(&format!("health check FAILED: {e}"));
                        let _ = child.kill();
                        let _ = child.wait();
                        rollback_reason = Some(e);
                        exit_code = 3;
                    }
                }
            }
            None => {
                hlog("launch failed: installed exe missing");
                rollback_reason = Some("не удалось запустить новую версию".into());
                exit_code = 3;
            }
        }
    } else {
        rollback_reason = Some(format!("установщик MSI завершился с кодом {code}"));
        if exit_code == 0 {
            exit_code = 4;
        }
    }

    if let Some(reason) = rollback_reason {
        write_update_tx(&data_dir, "rolling_back", &a, &backup_dir);
        hlog(&format!("rollback: {reason}"));
        std::thread::sleep(Duration::from_millis(300));
        match restore_app_files(&backup_dir, &install_dir) {
            Ok(()) => {
                hlog("rollback restore OK");
                let relaunched = launch_installed_app(a.open_ui).map(|c| c.id());
                hlog(&format!("relaunched old version pid={relaunched:?}"));
                let msg = format!(
                    "{reason}; автоматически восстановлена предыдущая версия {}",
                    if a.from_version.is_empty() { "(резервная копия)" } else { a.from_version.as_str() }
                );
                write_last_update_result(
                    &data_dir,
                    false,
                    true,
                    &a.from_version,
                    &a.target_version,
                    &msg,
                );
                let _ = remove_dir_all_retry(&backup_dir, 5);
                let _ = fs::remove_dir(&rollback_root);
                clear_update_tx(&data_dir);
                if exit_code == 0 {
                    exit_code = 3;
                }
                exit_code
            }
            Err(e) => {
                hlog(&format!("rollback restore FAILED: {e}"));
                write_last_update_result(
                    &data_dir,
                    false,
                    false,
                    &a.from_version,
                    &a.target_version,
                    &format!(
                        "{reason}; откат не удался: {e}; резервная копия: {}",
                        backup_dir.display()
                    ),
                );
                // Keep the backup and transaction file for manual recovery.
                let _ = launch_installed_app(a.open_ui);
                6
            }
        }
    } else {
        exit_code
    }
}

fn install_app_update(
    shared: &Shared,
    module: &ModuleRelease,
    msi: &Path,
    module_dir: &Path,
) -> Result<String, String> {
    // The helper is a copy of the already running (trusted) executable, not a
    // generated PowerShell/CMD script, so no script text can be injected.
    let current = std::env::current_exe().map_err(|e| format!("не удалось определить путь программы: {e}"))?;
    let helper = module_dir.join("dsm-update-helper.exe");
    fs::copy(&current, &helper).map_err(|e| format!("не удалось подготовить помощник обновления: {e}"))?;
    let au = crate::win::autostart_query();
    let open_ui = shared.ui_active() || shared.http_clients.load(Ordering::Relaxed) > 0;
    let job = HelperJob {
        schema: HELPER_JOB_SCHEMA,
        msi: msi.to_string_lossy().into_owned(),
        sha256: module.sha256.clone(),
        size: module.size,
        parent_pid: std::process::id(),
        open_ui,
        autostart: au.enabled,
        tray: au.enabled && au.tray,
        from_version: env!("CARGO_PKG_VERSION").to_string(),
        target_version: module.version.clone(),
    };
    let job_path = module_dir.join(HELPER_JOB_FILE);
    let job_json = serde_json::to_vec(&job)
        .map_err(|e| format!("не удалось сформировать задание обновления: {e}"))?;
    fs::write(&job_path, job_json)
        .map_err(|e| format!("не удалось сохранить задание обновления: {e}"))?;
    let mut cmd = Command::new(&helper);
    cmd.arg(HELPER_FLAG)
        .arg(&job_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    cmd.spawn()
        .map_err(|e| format!("не удалось запустить помощник обновления: {e}"))?;
    log::info(format!(
        "Обновление основной программы {}: помощник обновления запущен, приложение закроется для замены файлов",
        module.version
    ));
    // Stop the service. The detached helper waits for this process to exit,
    // installs the verified MSI (/passive) and starts the new version.
    shared.running.store(false, Ordering::Relaxed);
    Ok(format!(
        "Проверенный установщик версии {} запущен. Программа закроется, установит обновление и перезапустится.",
        module.version
    ))
}

// ---------------------------------------------------------------------------
// Zip extraction (pure Rust `zip`, flat-file-only policy, size limits)
// ---------------------------------------------------------------------------

fn valid_zip_entry(name: &str) -> bool {
    if name.is_empty() || name.len() > 160 || name.starts_with('.') {
        return false;
    }
    if name.contains('/') || name.contains('\\') || name.contains(':') {
        return false;
    }
    if !name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-')
    {
        return false;
    }
    let base = name.split('.').next().unwrap_or("").to_ascii_uppercase();
    !matches!(
        base.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "COM1" | "COM2" | "COM3" | "COM4" | "COM5" | "COM6"
            | "COM7" | "COM8" | "COM9" | "LPT1" | "LPT2" | "LPT3" | "LPT4" | "LPT5" | "LPT6"
            | "LPT7" | "LPT8" | "LPT9"
    )
}

/// Extract a verified module zip into an empty staging directory. The policy
/// is deliberately strict: only flat regular files, safe ASCII names, no
/// directories/symlinks/duplicates, bounded file count and uncompressed size.
fn extract_zip_flat(archive: &Path, dest: &Path) -> Result<Vec<String>, String> {
    fn inner(archive: &Path, dest: &Path) -> Result<Vec<String>, String> {
        let file = fs::File::open(archive).map_err(|e| format!("не удалось открыть архив: {e}"))?;
        let mut zip = zip::ZipArchive::new(file)
            .map_err(|_| "архив обновления повреждён или не является zip".to_string())?;
        if zip.is_empty() {
            return Err("архив обновления пуст".into());
        }
        if zip.len() > MAX_ZIP_FILES {
            return Err("в архиве обновления слишком много файлов".into());
        }
        fs::create_dir_all(dest).map_err(|e| format!("не удалось создать папку распаковки: {e}"))?;
        let mut names: Vec<String> = Vec::new();
        let mut total: u64 = 0;
        for i in 0..zip.len() {
            let mut entry = zip
                .by_index(i)
                .map_err(|_| "не удалось прочитать запись архива обновления".to_string())?;
            if entry.is_dir() {
                return Err("архив обновления содержит папки — допустимы только плоские файлы".into());
            }
            if let Some(mode) = entry.unix_mode() {
                let ft = mode & 0o170000;
                if ft != 0 && ft != 0o100000 {
                    return Err("архив обновления содержит ссылки или специальные файлы — установка отменена".into());
                }
            }
            let name = entry
                .name()
                .map_err(|_| "недопустимое имя файла в архиве обновления".to_string())?
                .to_string();
            if !valid_zip_entry(&name) {
                return Err(format!("в архиве обновления недопустимое имя файла: «{name}»"));
            }
            if names.iter().any(|n| n == &name) {
                return Err("в архиве обновления повторяется имя файла".into());
            }
            let declared = entry.size();
            if declared > MAX_ZIP_UNCOMPRESSED {
                return Err("файл в архиве обновления слишком большой".into());
            }
            total = total.saturating_add(declared);
            if total > MAX_ZIP_UNCOMPRESSED {
                return Err("распакованный размер архива обновления слишком велик".into());
            }
            let out_path = dest.join(&name);
            let mut out = fs::File::create(&out_path)
                .map_err(|e| format!("не удалось создать файл {name}: {e}"))?;
            let mut limited = (&mut entry).take(MAX_ZIP_UNCOMPRESSED + 1);
            let copied = std::io::copy(&mut limited, &mut out)
                .map_err(|_| format!("не удалось распаковать файл {name} (повреждённый архив?)"))?;
            if copied != declared || copied > MAX_ZIP_UNCOMPRESSED {
                return Err(format!("размер распакованного файла {name} не совпал с архивом"));
            }
            out.sync_all().map_err(|e| format!("не удалось сохранить файл {name}: {e}"))?;
            names.push(name);
        }
        names.sort();
        // Confirm the staging folder contains exactly those regular files and
        // nothing else (no junctions, nested entries, hidden leftovers).
        let mut actual: Vec<String> = Vec::new();
        for entry in fs::read_dir(dest).map_err(|e| format!("не удалось проверить распаковку: {e}"))? {
            let entry = entry.map_err(|e| format!("не удалось проверить распаковку: {e}"))?;
            let ft = entry.file_type().map_err(|e| e.to_string())?;
            if !ft.is_file() {
                return Err("архив обновления содержит папки или ссылки — установка отменена".into());
            }
            let Some(n) = entry.file_name().to_str().map(|s| s.to_string()) else {
                return Err("в архиве обновления недопустимое имя файла".into());
            };
            actual.push(n);
        }
        actual.sort();
        if actual != names {
            return Err("состав архива обновления не совпал со списком файлов".into());
        }
        Ok(names)
    }
    if dest.exists() {
        remove_dir_all_retry(dest, 10)?;
    }
    let result = inner(archive, dest);
    if result.is_err() {
        let _ = remove_dir_all_retry(dest, 3);
    }
    result
}

fn remove_dir_all_retry(path: &Path, attempts: usize) -> Result<(), String> {
    let mut last_err = String::new();
    for i in 0..attempts.max(1) {
        match fs::remove_dir_all(path) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => {
                last_err = e.to_string();
                if i + 1 < attempts {
                    std::thread::sleep(Duration::from_millis(120));
                }
            }
        }
    }
    Err(format!("не удалось удалить {}: {last_err}", path.display()))
}

// ---------------------------------------------------------------------------
// Extension update (generic: swipe-keypad, stt, any valid extension id)
// ---------------------------------------------------------------------------

fn extension_rollback_backup_path(target_root: &Path, id: &str) -> PathBuf {
    // Leading dot + rollback prefix: discovery ignores hidden folders, and the
    // name can never collide with a valid extension id.
    target_root.join(format!(".rollback-{id}"))
}

struct ExtensionSwap {
    target_root: PathBuf,
    id: String,
    target: PathBuf,
    backup: PathBuf,
    had_target: bool,
}

impl ExtensionSwap {
    fn commit(&self) {
        let _ = remove_dir_all_retry(&self.backup, 5);
    }

    /// Remove the failed new folder and restore the previous version. The
    /// backup is kept if restoring fails so a retry/manual recovery is possible.
    fn rollback(&self) -> Result<(), String> {
        if self.target.exists() {
            let failed = self
                .target_root
                .join(format!(".failed-{}-{}", self.id, std::process::id()));
            let _ = remove_dir_all_retry(&failed, 3);
            let mut moved = false;
            for i in 0..20 {
                if fs::rename(&self.target, &failed).is_ok() {
                    moved = true;
                    break;
                }
                if i + 1 < 20 {
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
            if moved {
                let _ = remove_dir_all_retry(&failed, 8);
            } else {
                // Last resort: delete in place (handles a process that ignored stop).
                remove_dir_all_retry(&self.target, 15).map_err(|e| {
                    format!("не удалось убрать папку неудачной версии расширения: {e}")
                })?;
            }
        }
        if self.had_target {
            if !self.backup.is_dir() {
                return Err("резервная копия предыдущей версии расширения не найдена".into());
            }
            let mut last_err = String::new();
            for i in 0..25 {
                match fs::rename(&self.backup, &self.target) {
                    Ok(()) => return Ok(()),
                    Err(e) => {
                        last_err = e.to_string();
                        if i + 1 < 25 {
                            std::thread::sleep(Duration::from_millis(100));
                        }
                    }
                }
            }
            return Err(format!("не удалось вернуть папку предыдущей версии: {last_err}"));
        }
        Ok(())
    }
}

/// Atomically swap a validated staging folder into `<target_root>/<id>`,
/// keeping the previous version in `<target_root>/.rollback-<id>` until the
/// caller commits or rolls back. A crash between the two renames is repaired
/// on the next start by `recover_interrupted_extension_swaps`.
fn swap_extension_stage(
    target_root: &Path,
    id: &str,
    stage: &Path,
) -> Result<ExtensionSwap, String> {
    let target = target_root.join(id);
    let backup = extension_rollback_backup_path(target_root, id);
    if backup.exists() {
        remove_dir_all_retry(&backup, 10)?;
    }
    let had_target = target.exists();
    if had_target {
        fs::rename(&target, &backup).map_err(|e| {
            format!("не удалось освободить папку расширения (возможно, процесс ещё выполняется): {e}")
        })?;
    }
    if let Err(e) = fs::rename(stage, &target) {
        if had_target {
            let _ = fs::rename(&backup, &target);
        }
        return Err(format!("не удалось установить новую версию расширения: {e}"));
    }
    Ok(ExtensionSwap {
        target_root: target_root.to_path_buf(),
        id: id.to_string(),
        target,
        backup,
        had_target,
    })
}

/// Startup recovery for a power loss/crash between the two renames of
/// `swap_extension_stage`: restore any `.rollback-<id>` backup over a missing
/// or half-installed target. Returns the number of recovered extensions.
pub fn recover_interrupted_extension_swaps() -> usize {
    recover_interrupted_extension_swaps_in(&v2config::data_dir().join("extensions"))
}

fn recover_interrupted_extension_swaps_in(root: &Path) -> usize {
    let Ok(rd) = fs::read_dir(root) else {
        return 0;
    };
    let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    let mut recovered = 0usize;
    for backup in entries {
        let Some(name) = backup.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let Some(id) = name.strip_prefix(".rollback-") else {
            continue;
        };
        if !crate::extensions::valid_extension_id(id) || !backup.is_dir() {
            continue;
        }
        let target = root.join(id);
        let failed = root.join(format!(".failed-{id}-recover-{}", std::process::id()));
        if target.exists() {
            let _ = remove_dir_all_retry(&failed, 3);
            if fs::rename(&target, &failed).is_err() && remove_dir_all_retry(&target, 10).is_err() {
                log::error(format!(
                    "Прерванное обновление расширения {id}: не удалось убрать незавершённую версию"
                ));
                continue;
            }
        }
        match fs::rename(&backup, &target) {
            Ok(()) => {
                let _ = remove_dir_all_retry(&failed, 8);
                log::warn(format!(
                    "Обнаружено прерванное обновление расширения {id}: автоматически восстановлена предыдущая версия"
                ));
                recovered += 1;
            }
            Err(e) => {
                log::error(format!(
                    "Прерванное обновление расширения {id}: не удалось восстановить резервную копию: {e}"
                ));
            }
        }
    }
    recovered
}

fn extension_snapshot(shared: &Shared, id: &str) -> Option<(String, bool, bool, Option<String>, u32)> {
    let (version, valid, running, err) = {
        let l = shared.extensions.lock().ok()?;
        let e = l.iter().find(|e| e.id == id)?;
        (e.version.clone(), e.valid, e.running, e.error.clone())
    };
    let crashes = shared
        .ext_crashes
        .lock()
        .ok()
        .and_then(|m| m.get(id).copied())
        .unwrap_or(0);
    Some((version, valid, running, err, crashes))
}

fn wait_extension_stopped(shared: &Shared, id: &str) {
    for _ in 0..12 {
        let running = shared
            .extensions
            .lock()
            .map(|l| l.iter().any(|e| e.id == id && e.running))
            .unwrap_or(false);
        if !running {
            break;
        }
        std::thread::sleep(Duration::from_millis(80));
    }
}

/// Wait until the new extension package is discovered with the expected
/// version and (if it was enabled before the update) is running without
/// errors for a stability window. Any error, crash/respawn or timeout
/// triggers rollback.
fn wait_extension_healthy(
    shared: &Shared,
    id: &str,
    version: &str,
    want_running: bool,
    baseline_crashes: u32,
    timeout: Duration,
) -> Result<(), String> {
    let started = Instant::now();
    let mut running_since: Option<Instant> = None;
    let mut enable_attempt: Option<Instant> = None;
    let mut last_note = String::new();
    while started.elapsed() < timeout {
        if want_running {
            match extension_snapshot(shared, id) {
                Some((ver, valid, running, err, crashes)) => {
                    if crashes != baseline_crashes {
                        running_since = None;
                        last_note = "процесс расширения завершился после обновления".into();
                    } else if valid && ver == version && running && err.is_none() {
                        let since = *running_since.get_or_insert_with(Instant::now);
                        if since.elapsed() >= EXTENSION_HEALTH_STABLE {
                            return Ok(());
                        }
                    } else {
                        running_since = None;
                        if let Some(e) = err {
                            last_note = e;
                        } else if !valid {
                            last_note = "пакет не прошёл проверку".into();
                        } else if ver != version {
                            last_note = format!("ожидается версия {version}, найдена {ver}");
                        } else {
                            last_note = "процесс расширения не запущен".into();
                        }
                        if valid && ver == version && !running {
                            if enable_attempt
                                .map(|t| t.elapsed() >= Duration::from_millis(450))
                                .unwrap_or(true)
                            {
                                enable_attempt = Some(Instant::now());
                                if let Err(e) = crate::extensions::set_enabled(shared, id, true) {
                                    last_note = e;
                                }
                            }
                        }
                    }
                }
                None => {
                    running_since = None;
                    last_note = "расширение не найдено после установки".into();
                }
            }
        } else {
            match extension_snapshot(shared, id) {
                Some((ver, valid, _, err, crashes)) => {
                    if valid && ver == version && crashes == baseline_crashes {
                        return Ok(());
                    }
                    last_note = if crashes != baseline_crashes {
                        "процесс расширения завершился после обновления".into()
                    } else {
                        err.unwrap_or_else(|| format!("версия {ver}"))
                    };
                }
                None => last_note = "расширение не найдено после установки".into(),
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(if last_note.is_empty() {
        "истекло время проверки".into()
    } else {
        last_note
    })
}

fn reenable_restored_extension(shared: &Shared, id: &str) -> bool {
    for _ in 0..35 {
        let valid_old = extension_snapshot(shared, id)
            .map(|(_, valid, _, _, _)| valid)
            .unwrap_or(false);
        if valid_old && crate::extensions::set_enabled(shared, id, true).is_ok() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

fn install_extension_update(
    shared: &Shared,
    id: &str,
    module: &ModuleRelease,
    archive: &Path,
    module_dir: &Path,
) -> Result<String, String> {
    if !is_extension_module_id(id) {
        return Err("Недопустимый идентификатор расширения".into());
    }
    let stage_root = module_dir.join("stage");
    // validate_package requires the folder name to equal the extension id.
    let stage = stage_root.join(id);
    let _ = remove_dir_all_retry(&stage_root, 10);
    extract_zip_flat(archive, &stage)?;
    let pkg = crate::extensions::validate_package(&stage);
    if !pkg.valid {
        let _ = remove_dir_all_retry(&stage_root, 3);
        return Err(format!(
            "Архив расширения не прошёл проверку: {}",
            pkg.error.unwrap_or_else(|| "некорректный манифест".into())
        ));
    }
    if pkg.id != id || pkg.version != module.version {
        let _ = remove_dir_all_retry(&stage_root, 3);
        return Err(format!(
            "Манифест расширения не совпадает с ожидаемым (id {id}, версия {})",
            module.version
        ));
    }
    let target_root = v2config::data_dir().join("extensions");
    fs::create_dir_all(&target_root)
        .map_err(|e| format!("не удалось создать папку расширений: {e}"))?;
    let target = target_root.join(id);
    let existing = target.exists()
        || shared
            .extensions
            .lock()
            .map(|l| l.iter().any(|e| e.id == id && e.installed))
            .unwrap_or(false);
    let was_enabled = shared
        .ext_enabled
        .lock()
        .map(|m| m.get(id).copied().unwrap_or(false))
        .unwrap_or(false);
    let old_version = shared
        .extensions
        .lock()
        .map(|l| {
            l.iter()
                .find(|e| e.id == id && e.installed && e.valid)
                .map(|e| e.version.clone())
        })
        .unwrap_or(None);
    let baseline_crashes = shared
        .ext_crashes
        .lock()
        .map(|m| m.get(id).copied().unwrap_or(0))
        .unwrap_or(0);
    if was_enabled && existing {
        // Stop the running helper process so the old folder/files can be
        // replaced. Restore the enabled state on any failure below.
        if let Err(e) = crate::extensions::set_enabled(shared, id, false) {
            let _ = remove_dir_all_retry(&stage_root, 3);
            return Err(format!("Не удалось остановить расширение перед обновлением: {e}"));
        }
        wait_extension_stopped(shared, id);
    }
    let swap = match swap_extension_stage(&target_root, id, &stage) {
        Ok(s) => s,
        Err(e) => {
            let _ = remove_dir_all_retry(&stage_root, 3);
            if was_enabled {
                let _ = reenable_restored_extension(shared, id);
            }
            return Err(e);
        }
    };
    let health_timeout = if was_enabled {
        Duration::from_secs(10)
    } else {
        Duration::from_secs(4)
    };
    if let Err(health_err) = wait_extension_healthy(
        shared,
        id,
        &module.version,
        was_enabled,
        baseline_crashes,
        health_timeout,
    ) {
        // Health/start check failed: stop the new version, restore the backup
        // and re-enable the previous version if it had been enabled.
        let _ = crate::extensions::set_enabled(shared, id, false);
        wait_extension_stopped(shared, id);
        let rollback_result = swap.rollback();
        let mut reenable_note = String::new();
        if rollback_result.is_ok() && was_enabled && swap.had_target {
            if !reenable_restored_extension(shared, id) {
                reenable_note = " Предыдущая версия восстановлена, но автоматически включить её не удалось — включите расширение вручную.".into();
            }
        }
        let _ = remove_dir_all_retry(&stage_root, 3);
        return match rollback_result {
            Ok(()) => {
                let restored = if swap.had_target {
                    format!(
                        "Автоматически восстановлена предыдущая версия {}.",
                        old_version.unwrap_or_else(|| "(резервная копия)".into())
                    )
                } else {
                    "Установка отменена, файлы новой версии удалены.".into()
                };
                Err(format!(
                    "Обновление расширения {id} до {} не прошло проверку ({health_err}). {restored}{reenable_note}",
                    module.version
                ))
            }
            Err(rb_err) => Err(format!(
                "Обновление расширения {id} до {} не прошло проверку ({health_err}); откат не удался: {rb_err}",
                module.version
            )),
        };
    }
    // Healthy: remove the rollback backup and staging leftovers.
    swap.commit();
    let _ = remove_dir_all_retry(&stage_root, 3);
    if was_enabled {
        Ok(format!("Расширение обновлено до {} и включено", module.version))
    } else if existing {
        Ok(format!(
            "Расширение обновлено до {} (осталось выключенным)",
            module.version
        ))
    } else {
        Ok(format!(
            "Расширение {} установлено. Включите его в разделе «Расширения».",
            module.version
        ))
    }
}

// ---------------------------------------------------------------------------
// HID driver update (installed driver only, elevated pnputil)
// ---------------------------------------------------------------------------

fn parse_inf_driver_version(inf: &str) -> Option<String> {
    for line in inf.lines() {
        // Strip a UTF-8 BOM (some INF editors add one) and compare bytes so
        // non-ASCII comments/lines can never panic on a char boundary.
        let l = line.trim_start_matches('\u{feff}').trim();
        let bytes = l.as_bytes();
        if bytes.len() >= 9 && bytes[..9].eq_ignore_ascii_case(b"driverver") {
            let (_, rhs) = l.split_once('=')?;
            let ver = rhs.split(',').nth(1)?.trim();
            if ver.is_empty() {
                return None;
            }
            let parts: Vec<&str> = ver.split('.').collect();
            if parts.len() == 4
                && parts
                    .iter()
                    .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
                && parts[3] == "0"
            {
                return Some(parts[..3].join("."));
            }
            return Some(ver.to_string());
        }
    }
    None
}

/// Validate that an INF really is the DSM virtual mouse package before it is
/// allowed into the elevated `pnputil /delete-driver` rollback path. Returns
/// the `DriverVer` version on success.
fn validate_dsm_inf_text(inf: &str) -> Result<String, String> {
    let lower = inf.to_ascii_lowercase();
    if !lower.contains("root\\dsmvmouse") {
        return Err("INF не содержит ROOT\\DSMVMOUSE".into());
    }
    let catalog_ok = inf.lines().any(|line| {
        let l = line.trim_start_matches('\u{feff}').trim();
        match l.split_once('=') {
            Some((k, v)) => {
                k.trim().eq_ignore_ascii_case("catalogfile")
                    && v.trim().eq_ignore_ascii_case("dsmvmouse.cat")
            }
            None => false,
        }
    });
    if !catalog_ok {
        return Err("INF не содержит CatalogFile = dsmvmouse.cat".into());
    }
    let version = parse_inf_driver_version(inf)
        .ok_or_else(|| "в INF не найдена строка DriverVer".to_string())?;
    if Version::parse(&version).is_none() {
        return Err(format!("некорректная версия DriverVer: {version}"));
    }
    Ok(version)
}

/// True when `oem_inf` (already validated as `oemNN.inf`) in the Driver Store
/// is the DSM virtual mouse package. Any read/validation error is false
/// (fail-closed: never delete an unidentified package).
fn is_dsm_driver_store_inf(dir: &Path, oem_inf: &str) -> bool {
    match fs::read_to_string(dir.join(oem_inf)) {
        Ok(text) => validate_dsm_inf_text(&text).is_ok(),
        Err(_) => false,
    }
}

fn pnputil_failure_message(code: i32) -> String {
    format!(
        "pnputil завершился с кодом {code}. Возможные причины: пакет драйвера не доверен системой (нужен установленный сертификат), устройство не найдено или установка отменена."
    )
}

/// Run an elevated `pnputil.exe` command via ShellExecuteExW ("runas") and
/// wait for it. No PowerShell/script files are involved; UAC is the only
/// interactive step. Returns Ok only on exit code 0.
fn run_elevated_pnputil_args(shared: &Shared, params_str: &str) -> Result<(), String> {
    const ERROR_CANCELLED: u32 = 1223;
    let exe = system32_exe("pnputil.exe");
    if !exe.is_file() {
        return Err("в системе не найден System32\\pnputil.exe".into());
    }
    let verb = crate::win::to_wide("runas");
    let file = crate::win::to_wide(&exe.to_string_lossy());
    let params = crate::win::to_wide(params_str);
    let mut sei: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    sei.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    sei.fMask = SEE_MASK_NOCLOSEPROCESS;
    sei.lpVerb = verb.as_ptr();
    sei.lpFile = file.as_ptr();
    sei.lpParameters = params.as_ptr();
    sei.nShow = SW_HIDE;
    let ok = unsafe { ShellExecuteExW(&mut sei) };
    if ok == 0 {
        let code = unsafe { GetLastError() };
        if code == ERROR_CANCELLED {
            return Err("Запрос прав администратора (UAC) отклонён — операция с драйвером не выполнена.".into());
        }
        return Err(format!(
            "не удалось запустить pnputil с правами администратора (код {code})"
        ));
    }
    if sei.hProcess.is_null() {
        return Err("pnputil не вернул дескриптор процесса".into());
    }
    let started = Instant::now();
    let mut exit_code: u32 = 1;
    let mut got_code = false;
    loop {
        let waited = unsafe { WaitForSingleObject(sei.hProcess, 200) };
        if waited == WAIT_OBJECT_0 {
            let mut code: u32 = 1;
            if unsafe { GetExitCodeProcess(sei.hProcess, &mut code) } != 0 {
                exit_code = code;
                got_code = true;
            }
            break;
        }
        if !shared.running.load(Ordering::Relaxed) {
            unsafe {
                CloseHandle(sei.hProcess);
            }
            return Err("Операция с драйвером продолжается в фоне (приложение завершается)".into());
        }
        if started.elapsed() > DRIVER_INSTALL_TIMEOUT {
            unsafe {
                CloseHandle(sei.hProcess);
            }
            return Err("Истекло время ожидания операции с драйвером (запрос UAC не подтверждён?)".into());
        }
    }
    unsafe {
        CloseHandle(sei.hProcess);
    }
    if got_code && exit_code == 0 {
        Ok(())
    } else if !got_code {
        Err("не удалось получить код завершения pnputil".into())
    } else {
        Err(pnputil_failure_message(exit_code as i32))
    }
}

/// `pnputil /add-driver "<inf>" /install` elevated via UAC.
fn run_elevated_pnputil(shared: &Shared, inf: &Path) -> Result<(), String> {
    let params_str = format!("/add-driver \"{}\" /install", inf.to_string_lossy());
    run_elevated_pnputil_args(shared, &params_str)
}

/// Driver Store INF directory (`%WINDIR%\INF`).
fn driver_store_inf_dir() -> std::path::PathBuf {
    std::env::var_os("WINDIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"))
        .join("INF")
}

/// Snapshot of published Driver Store INF names (`oemNN.inf`, lower-case).
/// Locale-independent: we diff file names instead of parsing localized
/// `pnputil /enum-drivers` output. Errors are returned (fail-closed): an empty
/// snapshot caused by an unreadable directory must never be used for rollback.
fn snapshot_oem_infs(dir: &Path) -> Result<std::collections::BTreeSet<String>, String> {
    let mut out = std::collections::BTreeSet::new();
    let rd = fs::read_dir(dir)
        .map_err(|e| format!("не удалось прочитать {}: {e}", dir.display()))?;
    for entry in rd {
        let entry =
            entry.map_err(|e| format!("ошибка чтения {}: {e}", dir.display()))?;
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if name.starts_with("oem") && name.ends_with(".inf") {
            out.insert(name);
        }
    }
    Ok(out)
}

/// The newly appeared `oemNN.inf` (deterministic: lexicographically first).
fn new_oem_inf(
    before: &std::collections::BTreeSet<String>,
    after: &std::collections::BTreeSet<String>,
) -> Option<String> {
    after.iter().find(|n| !before.contains(*n)).cloned()
}

/// Build safe `pnputil /delete-driver` arguments strictly for `oemNN.inf`.
fn pnputil_delete_params(oem_inf: &str) -> Option<String> {
    let name = oem_inf.trim().to_ascii_lowercase();
    let digits = name.strip_prefix("oem")?.strip_suffix(".inf")?;
    if digits.is_empty() || digits.len() > 8 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(format!("/delete-driver {name} /uninstall /force"))
}

/// Wait until the refreshed driver answers `IOCTL_DSM_VMOUSE_PING` with the
/// expected ABI. Used as a post-install health check before declaring success.
fn wait_driver_health(timeout: Duration) -> Result<(), String> {
    let started = Instant::now();
    loop {
        let last = match crate::driver::DriverMouse::open() {
            Ok(dev) => match dev.ping() {
                Ok(_) => return Ok(()),
                Err(e) => format!("{e:?}"),
            },
            Err(e) => format!("{e:?}"),
        };
        if started.elapsed() >= timeout {
            return Err(format!(
                "драйвер установлен, но устройство не ответило на PING за {} с ({last})",
                timeout.as_secs()
            ));
        }
        std::thread::sleep(Duration::from_millis(400));
    }
}

/// Clears `driver_update` when the update/rollback attempt leaves scope, so the
/// engine reopens the driver and returns to SendInput fallback → driver.
struct DriverUpdatePause<'a>(&'a Shared);
impl Drop for DriverUpdatePause<'_> {
    fn drop(&mut self) {
        self.0
            .driver_update
            .store(false, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Rollback attempt after a failed add-driver/health check: delete the newly
/// appeared Driver Store package so Windows falls back to the previous one.
/// Fail-closed: refuses to delete a package that is not unambiguously the DSM
/// driver (`ROOT\DSMVMOUSE` + `CatalogFile = dsmvmouse.cat` + valid DriverVer).
/// Returns a human-readable note for the error/log.
fn try_rollback_new_driver_package(shared: &Shared, before: &std::collections::BTreeSet<String>) -> String {
    let dir = driver_store_inf_dir();
    let after = match snapshot_oem_infs(&dir) {
        Ok(a) => a,
        Err(e) => {
            return format!(
                " Не удалось перечитать Driver Store после ошибки установки ({e}); автоматический откат не выполнялся."
            )
        }
    };
    let Some(new_inf) = new_oem_inf(before, &after) else {
        return " Новый пакет драйвера в Driver Store не обнаружен — откат не требовался.".into();
    };
    let Some(params) = pnputil_delete_params(&new_inf) else {
        return format!(" Имя нового пакета ({new_inf}) недопустимо — автоматический откат не выполнялся.");
    };
    if !is_dsm_driver_store_inf(&dir, &new_inf) {
        return format!(
            " Новый пакет {new_inf} не опознан как драйвер DSM (ROOT\\DSMVMOUSE / dsmvmouse.cat) — автоматический откат не выполнялся; проверьте пакет вручную."
        );
    }
    set_stage(shared, "Откат драйвера (подтвердите запрос UAC)…");
    match run_elevated_pnputil_args(shared, &params) {
        Ok(()) => {
            let removed = snapshot_oem_infs(&dir)
                .map(|s| !s.contains(&new_inf))
                .unwrap_or(false);
            if !removed {
                return format!(
                    " Команда удаления {new_inf} завершилась, но пакет всё ещё в Driver Store — проверьте драйвер вручную."
                );
            }
            match wait_driver_health(Duration::from_secs(10)) {
                Ok(()) => format!(
                    " Новый пакет {new_inf} удалён из Driver Store (откат); прежний драйвер отвечает на PING."
                ),
                Err(e) => format!(
                    " Новый пакет {new_inf} удалён из Driver Store, но прежний драйвер не подтвердил работу ({e})."
                ),
            }
        }
        Err(e) => format!(" Не удалось удалить новый пакет {new_inf}: {e}"),
    }
}

fn install_driver_update(
    shared: &Shared,
    module: &ModuleRelease,
    archive: &Path,
    module_dir: &Path,
) -> Result<String, String> {
    let stage = module_dir.join("stage");
    extract_zip_flat(archive, &stage)?;
    for required in ["dsmvmouse.inf", "dsmvmouse.dll", "dsmvmouse.cat"] {
        let p = stage.join(required);
        let meta = fs::metadata(&p).map_err(|_| format!("в архиве драйвера нет файла {required}"))?;
        if !meta.is_file() || meta.len() == 0 {
            let _ = remove_dir_all_retry(&stage, 3);
            return Err(format!("файл {required} в архиве драйвера пуст"));
        }
    }
    let inf_text = fs::read_to_string(stage.join("dsmvmouse.inf"))
        .map_err(|e| format!("не удалось прочитать INF драйвера: {e}"))?;
    let inf_ver = match validate_dsm_inf_text(&inf_text) {
        Ok(v) => v,
        Err(e) => {
            let _ = remove_dir_all_retry(&stage, 3);
            return Err(format!("INF не прошёл проверку пакета DSM: {e}"));
        }
    };
    let target_v = Version::parse(&module.version);
    match (Version::parse(&inf_ver), target_v) {
        (Some(iv), Some(tv)) if iv == tv => {}
        (Some(iv), Some(tv)) => {
            let _ = remove_dir_all_retry(&stage, 3);
            return Err(format!(
                "Версия в INF драйвера ({iv:?}) не совпадает с манифестом ({tv:?})"
            ));
        }
        _ => {
            let _ = remove_dir_all_retry(&stage, 3);
            return Err("Не удалось определить версию драйвера в INF".into());
        }
    }
    let package = module_dir.join("package");
    let _ = remove_dir_all_retry(&package, 5);
    fs::rename(&stage, &package).map_err(|e| format!("не удалось подготовить пакет драйвера: {e}"))?;
    let inf = package.join("dsmvmouse.inf");
    let before = snapshot_oem_infs(&driver_store_inf_dir()).map_err(|e| {
        format!("Не удалось сохранить снимок Driver Store перед обновлением драйвера: {e}")
    })?;
    // Pause the engine's driver handle for the whole UAC/pnputil/health/rollback
    // window: otherwise a stale open handle can keep the old device instance
    // alive and make the PING health check pass without a real rebind.
    shared
        .driver_update
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let _pause = DriverUpdatePause(shared);
    let wait_deadline = Instant::now() + Duration::from_millis(2500);
    while shared
        .driver_handle_open
        .load(std::sync::atomic::Ordering::Relaxed)
        && Instant::now() < wait_deadline
    {
        std::thread::sleep(Duration::from_millis(25));
    }
    if shared
        .driver_handle_open
        .load(std::sync::atomic::Ordering::Relaxed)
    {
        crate::log::warn("Обновление драйвера: engine не отпустил handle за 2.5 с, продолжаем");
    }
    set_stage(shared, "Установка драйвера (подтвердите запрос UAC)…");
    let install_res = match run_elevated_pnputil(shared, &inf) {
        Ok(()) => wait_driver_health(Duration::from_secs(15)),
        Err(e) => Err(e),
    };
    if let Err(e) = install_res {
        // Safe rollback attempt. Deleting only the newly added, validated DSM
        // package lets Windows fall back to the previous driver package.
        let note = try_rollback_new_driver_package(shared, &before);
        crate::log::warn(format!("Обновление драйвера не удалось: {e}.{note}"));
        return Err(format!("{e}.{note}"));
    }
    crate::log::info(format!(
        "Драйвер обновлён до {} (pnputil, handle отпускался, PING health check)",
        module.version
    ));
    Ok(format!(
        "Драйвер обновлён до {} (pnputil, PING подтверждён). Приложение переподключит устройство автоматически.",
        module.version
    ))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_manifest(app_ver: &str, ext_ver: &str, driver_ver: &str) -> String {
        json!({
            "schema": 1,
            "modules": {
                "app": {
                    "version": app_ver,
                    "asset": "DualSenseMouse-app.msi",
                    "sha256": "a".repeat(64),
                    "size": 100,
                    "changelog": [
                        {"version": app_ver, "date": "2026-12-22", "notes": ["Новая версия"]},
                        {"version": "0.2.0-alpha.1", "date": "2026-12-21", "notes": ["Старая версия"]}
                    ]
                },
                "swipe-keypad": {
                    "version": ext_ver,
                    "asset": "swipe-keypad.zip",
                    "sha256": "b".repeat(64),
                    "size": 200,
                    "min_app": "0.2.0",
                    "changelog": [
                        {"version": ext_ver, "date": "2026-12-22", "notes": ["Улучшен свайп"]},
                        {"version": "0.1.0", "date": "2026-12-21", "notes": ["Первый выпуск"]}
                    ]
                },
                "hid-driver": {
                    "version": driver_ver,
                    "asset": "dsmvmouse.zip",
                    "sha256": "c".repeat(64),
                    "size": 300,
                    "changelog": [
                        {"version": driver_ver, "date": "2026-12-22", "notes": ["Исправлен fallback"]}
                    ]
                }
            }
        })
        .to_string()
    }

    fn fixture_assets() -> BTreeMap<String, RemoteAsset> {
        let mut assets = BTreeMap::new();
        for (name, path, size) in [
            ("DualSenseMouse-app.msi", "DualSenseMouse-app.msi", 100u64),
            ("swipe-keypad.zip", "swipe-keypad.zip", 200),
            ("dsmvmouse.zip", "dsmvmouse.zip", 300),
        ] {
            assets.insert(
                name.to_string(),
                RemoteAsset {
                    url: format!("https://github.com/Just4kL/dualsense-mouse/releases/download/v1/{path}"),
                    size: Some(size),
                },
            );
        }
        assets
    }

    /// An app version strictly newer than the running package, so "update
    /// available" tests stay valid after every version bump (e.g. when
    /// CARGO_PKG_VERSION becomes 0.2.0-alpha.4, this yields 0.2.0-alpha.5).
    fn newer_app_fixture_version() -> String {
        let cur = env!("CARGO_PKG_VERSION");
        if let Some((core, pre)) = cur.split_once("-alpha.") {
            if let Ok(n) = pre.parse::<u64>() {
                return format!("{core}-alpha.{}", n + 1);
            }
        }
        "99.0.0".to_string()
    }

    fn fixture_release(app_ver: &str, ext_ver: &str, driver_ver: &str) -> RemoteRelease {
        build_remote_release(
            SOURCE_GITHUB,
            &format!("v{app_ver}"),
            "https://github.com/Just4kL/dualsense-mouse/releases/tag/v",
            Some("2026-12-22T10:00:00Z".into()),
            fixture_assets(),
            &fixture_manifest(app_ver, ext_ver, driver_ver),
        )
        .unwrap()
    }

    #[test]
    fn version_parser_and_ordering() {
        let v = |s: &str| Version::parse(s).unwrap();
        assert_eq!(v("v0.2.0-alpha.1"), v("0.2.0-alpha.1"));
        assert!(v("0.2.0-alpha.1") < v("0.2.0-alpha.2"));
        assert!(v("0.2.0-alpha.2") < v("0.2.0-alpha.10"));
        assert!(v("0.2.0-alpha.10") < v("0.2.0-beta.1"));
        assert!(v("0.2.0-beta.1") < v("0.2.0-rc.1"));
        assert!(v("0.2.0-rc.1") < v("0.2.0"));
        assert!(v("0.2.0") < v("0.2.1"));
        // 0.2.10 RC cycle: single-identifier prereleases order rc1 < rc2 < rc4 < final.
        assert!(v("0.2.9") < v("0.2.10-beta-rc1"));
        assert!(v("0.2.10-beta-rc1") < v("0.2.10-beta-rc2"));
        assert!(v("0.2.10-beta-rc2") < v("0.2.10-beta-rc4"));
        assert!(v("0.2.10-beta-rc4") < v("0.2.10"));
        assert!(v("0.2.10-beta-rc1") == v("v0.2.10-beta-rc1"));
        assert!(v("0.2.10-beta-rc1").is_prerelease());
        assert!(!v("0.2.10").is_prerelease());
        assert!(v("0.9.9") < v("0.10.0"));
        assert!(v("1.0") == v("1.0.0"));
        assert!(v("1.0.0+build.5") == v("1.0.0"));
        assert_eq!(v("0.2.0-alpha.1").pre, vec!["alpha", "1"]);
        assert!(Version::parse("").is_none());
        assert!(Version::parse("1.2.3.4").is_none());
        assert!(Version::parse("abc").is_none());
        assert!(Version::parse("1..2").is_none());
        assert!(Version::parse("1.2.3-").is_none());
        assert!(version_greater("0.2.0-alpha.2", "0.2.0-alpha.1"));
        assert!(!version_greater("0.2.0-alpha.1", "0.2.0-alpha.1"));
    }

    #[test]
    fn sha256_known_vectors() {
        assert_eq!(
            sha256_bytes(b"").unwrap(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_bytes(b"abc").unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn manifest_validation_accepts_consistent_release() {
        let rel = fixture_release("0.2.0-alpha.2", "0.2.0", "1.0.1");
        assert_eq!(rel.tag, "v0.2.0-alpha.2");
        assert_eq!(rel.manifest.modules.len(), 3);
        assert_eq!(rel.manifest.modules[EXT_MODULE_ID].min_app.as_deref(), Some("0.2.0"));
    }

    #[test]
    fn manifest_accepts_stt_and_rejects_invalid_module_ids() {
        let base = fixture_manifest("0.2.0-alpha.2", "0.2.0", "1.0.1");
        let with_stt = base.replace(
            "\"hid-driver\":{",
            "\"stt\":{\"version\":\"0.1.1\",\"asset\":\"stt-0.1.1.zip\",\"sha256\":\"dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd\",\"size\":400,\"title\":\"Голосовой ввод\",\"min_app\":\"0.2.1\",\"changelog\":[{\"version\":\"0.1.1\",\"notes\":[\"Голосовой ввод\"]}]},\"hid-driver\":{",
        );
        let mut assets = fixture_assets();
        assets.insert(
            "stt-0.1.1.zip".into(),
            RemoteAsset {
                url: "https://github.com/Just4kL/dualsense-mouse/releases/download/v1/stt-0.1.1.zip".into(),
                size: Some(400),
            },
        );
        let rel = build_remote_release(
            SOURCE_GITHUB,
            "v0.2.0-alpha.2",
            "https://github.com/Just4kL/dualsense-mouse/releases/tag/v0.2.0-alpha.2",
            None,
            assets.clone(),
            &with_stt,
        )
        .expect("stt module must be accepted from the signed manifest");
        assert_eq!(rel.manifest.modules.len(), 4);
        assert_eq!(rel.manifest.modules[STT_MODULE_ID].version, "0.1.1");
        assert_eq!(rel.manifest.modules[STT_MODULE_ID].title.as_deref(), Some("Голосовой ввод"));
        assert!(is_valid_module_id(STT_MODULE_ID));
        assert!(is_extension_module_id("future-ext"));
        assert!(!is_valid_module_id("Bad_ID"));
        assert!(!is_valid_module_id("app\r\n"));
        assert!(!is_extension_module_id(APP_MODULE_ID));

        // Unknown/ill-formed module ids fail closed instead of being ignored.
        let bad_id = base.replace("\"hid-driver\":{", "\"../evil\":{\"version\":\"1.0.0\",\"asset\":\"x.zip\",\"sha256\":\"eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee\",\"size\":1,\"changelog\":[{\"version\":\"1.0.0\",\"notes\":[\"x\"]}]},\"hid-driver\":{");
        assert!(build_remote_release(
            SOURCE_GITHUB,
            "v0.2.0-alpha.2",
            "https://github.com/x/y/releases/tag/v",
            None,
            assets,
            &bad_id,
        )
        .is_err());
    }

    #[test]
    fn stt_module_is_installable_and_auto_updates_only_when_installed() {
        let mut cfg = crate::model::ConfigV2::default();
        assert!(!cfg.app.auto_update, "auto-update must be opt-in");
        let shared = Shared::new(
            cfg.clone(),
            PathBuf::from("unused_test_config.json"),
            false,
            None,
        );
        // Synthetic release includes STT (0.2.2) next to Swipe-KeyPad (0.3.1).
        // Both must be newer than the shipped 0.2.1/0.3.0 so manual update
        // installs (and the VM PIN gate tests) actually reach the installer.
        dev_inject(&shared, &json!({ "driver_installed": false })).unwrap();
        {
            let mut st = shared.update.lock().unwrap();
            st.dev_suppress_auto = false;
        }
        let j = json(&shared);
        let mods = j["modules"].as_array().unwrap();
        let ids: Vec<&str> = mods.iter().map(|m| m["id"].as_str().unwrap()).collect();
        assert_eq!(ids, vec!["app", "swipe-keypad", "stt", "hid-driver"]);
        let stt = mods.iter().find(|m| m["id"] == STT_MODULE_ID).unwrap();
        assert_eq!(stt["title"], "Голосовой ввод");
        assert_eq!(stt["status"], "not_installed");
        assert_eq!(stt["installable"], true);
        assert_eq!(stt["available"], false);
        // Not installed -> auto-update must not install STT from scratch.
        // (App is older in the synthetic release, so no candidate at all.)
        assert_eq!(auto_update_candidate(&shared), None);

        // Once installed at 0.1.0, STT is offered as an update and picked by
        // the auto-update scheduler after the app has been handled.
        {
            let mut ext = shared.extensions.lock().unwrap();
            ext.push(crate::extensions::ExtensionInfo {
                id: STT_MODULE_ID.into(),
                name: "Голосовой ввод".into(),
                version: "0.1.0".into(),
                description: String::new(),
                premium: false,
                installed: true,
                valid: true,
                enabled: false,
                running: false,
                status: "disabled".into(),
                error: None,
                capabilities: vec![],
                license_required: false,
                licensed: true,
                license_error: None,
            });
        }
        let j = json(&shared);
        let stt = j["modules"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == STT_MODULE_ID)
            .unwrap();
        assert_eq!(stt["status"], "available");
        assert_eq!(stt["installable"], true);
        assert_eq!(stt["installed_version"], "0.1.0");
        assert_eq!(stt["latest_version"], "0.2.2");
        {
            let mut st = shared.update.lock().unwrap();
            st.results.insert(
                APP_MODULE_ID.into(),
                ModuleResult { ok: false, message: "app handled".into() },
            );
            st.results.insert(
                EXT_MODULE_ID.into(),
                ModuleResult { ok: false, message: "swipe handled".into() },
            );
        }
        // With auto-update off (default) even an installed, outdated module is
        // NOT scheduled automatically; explicit opt-in enables the scheduler.
        assert_eq!(auto_update_candidate(&shared), None);
        cfg.app.auto_update = true;
        *shared.cfg.write().unwrap() = cfg.into();
        assert_eq!(auto_update_candidate(&shared).as_deref(), Some(STT_MODULE_ID));
    }

    #[test]
    fn manifest_validation_rejects_mismatches_and_unsafe_assets() {
        let assets = fixture_assets();
        // App version does not match release tag.
        assert!(build_remote_release(
            SOURCE_GITHUB,
            "v0.2.0",
            "https://github.com/x/y/releases/tag/v0.2.0",
            None,
            assets.clone(),
            &fixture_manifest("0.2.0-alpha.2", "0.2.0", "1.0.1"),
        )
        .is_err());
        // Missing asset.
        let mut missing = assets.clone();
        missing.remove("swipe-keypad.zip");
        assert!(build_remote_release(
            SOURCE_GITHUB,
            "v0.2.0-alpha.2",
            "https://github.com/x/y/releases/tag/v",
            None,
            missing,
            &fixture_manifest("0.2.0-alpha.2", "0.2.0", "1.0.1"),
        )
        .is_err());
        // Unsafe asset name / bad hash / missing changelog entry.
        let bad_name = fixture_manifest("0.2.0-alpha.2", "0.2.0", "1.0.1").replace("swipe-keypad.zip", "../evil.zip");
        assert!(build_remote_release(
            SOURCE_GITHUB,
            "v0.2.0-alpha.2",
            "https://github.com/x/y/releases/tag/v",
            None,
            assets.clone(),
            &bad_name,
        )
        .is_err());
        let bad_hash = fixture_manifest("0.2.0-alpha.2", "0.2.0", "1.0.1").replace(&"b".repeat(64), "xyz");
        assert!(build_remote_release(
            SOURCE_GITHUB,
            "v0.2.0-alpha.2",
            "https://github.com/x/y/releases/tag/v",
            None,
            assets.clone(),
            &bad_hash,
        )
        .is_err());
        let no_notes = fixture_manifest("0.2.0-alpha.2", "0.2.0", "1.0.1").replace("Улучшен свайп", "");
        assert!(build_remote_release(
            SOURCE_GITHUB,
            "v0.2.0-alpha.2",
            "https://github.com/x/y/releases/tag/v",
            None,
            assets.clone(),
            &no_notes,
        )
        .is_err());
        // Non-github asset URL is rejected.
        let mut evil = fixture_assets();
        evil.get_mut("swipe-keypad.zip").unwrap().url = "https://evil.example/swipe.zip".into();
        assert!(build_remote_release(
            SOURCE_GITHUB,
            "v0.2.0-alpha.2",
            "https://github.com/x/y/releases/tag/v",
            None,
            evil,
            &fixture_manifest("0.2.0-alpha.2", "0.2.0", "1.0.1"),
        )
        .is_err());
    }

    #[test]
    fn github_candidates_filter_by_channel_and_sort_by_version() {
        let body = json!([
            {"tag_name": "v0.2.0-alpha.1", "prerelease": true, "draft": false, "html_url": "https://github.com/a/b/releases/tag/v0.2.0-alpha.1", "assets": []},
            {"tag_name": "v0.2.0-alpha.3", "prerelease": true, "draft": false, "html_url": "https://github.com/a/b/releases/tag/v0.2.0-alpha.3", "assets": []},
            {"tag_name": "v0.2.0", "prerelease": false, "draft": false, "html_url": "https://github.com/a/b/releases/tag/v0.2.0", "assets": []},
            {"tag_name": "v9.9.9", "prerelease": false, "draft": true, "html_url": "https://github.com/a/b/releases/tag/v9.9.9", "assets": []},
            {"tag_name": "not-a-version", "prerelease": false, "draft": false, "html_url": "https://github.com/a/b/releases/tag/x", "assets": []}
        ])
        .to_string();
        let pre = github_candidates(&body, UpdateChannel::Prerelease).unwrap();
        let tags: Vec<&str> = pre.iter().map(|r| r.tag_name.as_str()).collect();
        assert_eq!(tags, vec!["v0.2.0", "v0.2.0-alpha.3", "v0.2.0-alpha.1"]);
        let stable = github_candidates(&body, UpdateChannel::Stable).unwrap();
        let tags: Vec<&str> = stable.iter().map(|r| r.tag_name.as_str()).collect();
        assert_eq!(tags, vec!["v0.2.0"]);
    }

    #[test]
    fn changelog_shows_only_versions_newer_than_installed() {
        let rel = fixture_release("0.2.0-alpha.3", "0.2.0", "1.0.1");
        let app = &rel.manifest.modules[APP_MODULE_ID];
        let target = Version::parse(&app.version).unwrap();
        let entries = changelog_since(app, Some("0.2.0-alpha.1"), &target);
        let versions: Vec<&str> = entries.iter().map(|e| e.version.as_str()).collect();
        assert_eq!(versions, vec!["0.2.0-alpha.3"]);
        // Right at the target: nothing to show.
        let entries = changelog_since(app, Some("0.2.0-alpha.3"), &target);
        assert_eq!(entries.len(), 0);
        let ext = &rel.manifest.modules[EXT_MODULE_ID];
        let entries = changelog_since(ext, Some("0.1.0"), &Version::parse("0.2.0").unwrap());
        let versions: Vec<&str> = entries.iter().map(|e| e.version.as_str()).collect();
        assert_eq!(versions, vec!["0.2.0"]);
    }

    #[test]
    fn json_reports_available_update_and_not_installed_module() {
        let shared = Shared::new(
            crate::model::ConfigV2::default(),
            PathBuf::from("unused_test_config.json"),
            true,
            None,
        );
        let newer = newer_app_fixture_version();
        {
            let mut st = shared.update.lock().unwrap();
            st.release = Some(fixture_release(&newer, "0.2.0", "1.0.1"));
            st.checked_at = Some("12:00:00".into());
        }
        let j = json(&shared);
        assert_eq!(j["checking"], false);
        assert_eq!(j["auto_update"], false, "auto-update is opt-in since 0.2.8");
        assert_eq!(j["channel"], "prerelease");
        let mods = j["modules"].as_array().unwrap();
        assert_eq!(mods.len(), 3);
        // Main app: current package version -> a newer alpha with changelog.
        assert_eq!(mods[0]["id"], "app");
        assert_eq!(mods[0]["status"], "available");
        assert_eq!(mods[0]["installed_version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(mods[0]["latest_version"], newer);
        assert_eq!(mods[0]["available"], true);
        assert_eq!(mods[0]["installable"], true);
        assert!(!mods[0]["changelog"].as_array().unwrap().is_empty());
        // Extension not installed: installable because min_app 0.2.0 is
        // satisfied by the 0.2.0 numeric core (same rule as extensions.rs).
        assert_eq!(mods[1]["id"], "swipe-keypad");
        assert_eq!(mods[1]["status"], "not_installed");
        assert_eq!(mods[1]["installable"], true);
        assert_eq!(mods[1]["available"], false);
        // Driver not installed: shown but automatic install is disabled.
        assert_eq!(mods[2]["id"], "hid-driver");
        assert_eq!(mods[2]["status"], "not_installed");
        assert_eq!(mods[2]["installable"], false);
        assert!(mods[2]["note"].as_str().unwrap_or("").contains("не установлен"));
        assert_eq!(j["any_available"], true);
    }

    #[test]
    fn json_reports_current_extension_and_installable_when_versions_match() {
        // Use a manifest whose app version equals the running app so min_app
        // checks pass without pretending the app was updated.
        let cur = env!("CARGO_PKG_VERSION");
        let shared = Shared::new(
            crate::model::ConfigV2::default(),
            PathBuf::from("unused_test_config.json"),
            true,
            None,
        );
        {
            let mut ext = shared.extensions.lock().unwrap();
            ext.push(crate::extensions::ExtensionInfo {
                id: EXT_MODULE_ID.into(),
                name: "Swipe-KeyPad".into(),
                version: "0.1.0".into(),
                description: String::new(),
                premium: true,
                installed: true,
                valid: true,
                enabled: false,
                running: false,
                status: "disabled".into(),
                error: None,
                capabilities: vec![],
                license_required: true,
                licensed: true,
                license_error: None,
            });
            let mut st = shared.update.lock().unwrap();
            // Build manually with an extension history containing an intermediate version.
            let manifest = json!({
                "schema": 1,
                "modules": {
                    "app": {"version": cur, "asset": "a.msi", "sha256": "a".repeat(64), "size": 100, "changelog": [{"version": cur, "notes": ["ok"]}]},
                    "swipe-keypad": {
                        "version": "0.2.0",
                        "asset": "swipe-keypad.zip",
                        "sha256": "b".repeat(64),
                        "size": 200,
                        "min_app": "0.1.0",
                        "changelog": [
                            {"version": "0.2.0", "notes": ["Новое"]},
                            {"version": "0.1.5", "notes": ["Среднее"]},
                            {"version": "0.1.0", "notes": ["Старое"]}
                        ]
                    }
                }
            }).to_string();
            let mut assets = fixture_assets();
            assets.insert("a.msi".into(), RemoteAsset { url: "https://github.com/Just4kL/dualsense-mouse/releases/download/v1/a.msi".into(), size: Some(100) });
            let rel = build_remote_release(
                SOURCE_GITHUB,
                &format!("v{cur}"),
                "https://github.com/a/b/releases/tag/v",
                None,
                assets,
                &manifest,
            ).unwrap();
            st.release = Some(rel);
        }
        let j = json(&shared);
        let mods = j["modules"].as_array().unwrap();
        assert_eq!(mods[0]["status"], "current");
        assert_eq!(mods[0]["installable"], false);
        assert_eq!(mods[1]["status"], "available");
        assert_eq!(mods[1]["installable"], true);
        let cl = mods[1]["changelog"].as_array().unwrap();
        let versions: Vec<&str> = cl.iter().map(|e| e["version"].as_str().unwrap()).collect();
        assert_eq!(versions, vec!["0.2.0", "0.1.5"]);
    }

    #[test]
    fn inf_version_parser_normalizes_four_part_bundled_version() {
        assert_eq!(
            parse_inf_driver_version("DriverVer   = 12/21/2026,1.0.0.0\r\n").as_deref(),
            Some("1.0.0")
        );
        assert_eq!(
            parse_inf_driver_version("DriverVer=1/2/2027,1.2.3.4").as_deref(),
            Some("1.2.3.4")
        );
        assert_eq!(parse_inf_driver_version("[Version]\nClass=System\n"), None);
    }

    #[test]
    fn zip_and_asset_name_validation_blocks_traversal() {
        assert!(valid_zip_entry("swipe-keypad.exe"));
        assert!(valid_zip_entry("model.json"));
        assert!(!valid_zip_entry("../evil.exe"));
        assert!(!valid_zip_entry("sub/evil.exe"));
        assert!(!valid_zip_entry("sub\\evil.exe"));
        assert!(!valid_zip_entry("C:evil.exe"));
        assert!(!valid_zip_entry(".hidden"));
        assert!(!valid_zip_entry("CON"));
        assert!(!valid_zip_entry("nul.txt"));
        assert!(valid_asset_name("DualSenseMouse-0.2.0-alpha.2-x64.msi"));
        assert!(valid_asset_name("swipe-keypad-0.1.0.zip"));
        assert!(!valid_asset_name("..\\x.zip"));
        assert!(!valid_asset_name("x/y.zip"));
    }

    #[test]
    fn helper_job_is_confined_and_hash_checked() {
        let dir = std::env::temp_dir().join(format!("dsm_upd_helper_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let root = dir.join("updates");
        let module = root.join("app-0.2.0");
        fs::create_dir_all(&module).unwrap();
        let msi = module.join("update.msi");
        fs::write(&msi, b"msi-package-bytes").unwrap();
        let size = fs::metadata(&msi).unwrap().len();
        let hash = sha256_file(&msi).unwrap();
        let job_path = module.join(HELPER_JOB_FILE);
        let job = HelperJob {
            schema: HELPER_JOB_SCHEMA,
            msi: msi.to_string_lossy().into_owned(),
            sha256: hash.clone(),
            size,
            parent_pid: 4242,
            open_ui: true,
            autostart: false,
            tray: true,
            from_version: "0.2.3".into(),
            target_version: "0.2.4".into(),
        };
        fs::write(&job_path, serde_json::to_vec(&job).unwrap()).unwrap();
        let a = parse_helper_job(&job_path, &root).expect("valid job");
        assert_eq!(a.msi, msi, "msiexec must receive the original non-verbatim path");
        assert!(!a.msi.to_string_lossy().starts_with(r"\\?\"));
        assert_eq!(a.parent_pid, 4242);
        assert!(a.open_ui && !a.autostart && a.tray);

        // Raw MSI paths are no longer accepted as helper arguments.
        let raw = vec![msi.to_string_lossy().to_string()];
        assert!(parse_helper_args(&raw).is_err());
        // Jobs/executables outside the allowed folder are rejected.
        assert!(parse_helper_job(&msi, &root).is_err());
        let other_msi = root.join("other.msi");
        fs::write(&other_msi, b"msi-package-bytes").unwrap();
        let mut other_job = job.clone();
        other_job.msi = other_msi.to_string_lossy().into_owned();
        let other_job_path = module.join("other-job.json");
        fs::write(&other_job_path, serde_json::to_vec(&other_job).unwrap()).unwrap();
        assert!(parse_helper_job(&other_job_path, &root).is_err());
        // A valid file name in the wrong folder is rejected.
        fs::write(&other_job_path, serde_json::to_vec(&other_job).unwrap()).unwrap();
        let fake_job = root.join(HELPER_JOB_FILE);
        fs::write(&fake_job, serde_json::to_vec(&other_job).unwrap()).unwrap();
        assert!(parse_helper_job(&fake_job, &root).is_err());
        // Wrong hash, size or schema are rejected.
        let mut wrong = job.clone();
        wrong.sha256 = "0".repeat(64);
        fs::write(&job_path, serde_json::to_vec(&wrong).unwrap()).unwrap();
        assert!(parse_helper_job(&job_path, &root).is_err());
        let mut wrong = job.clone();
        wrong.size += 1;
        fs::write(&job_path, serde_json::to_vec(&wrong).unwrap()).unwrap();
        assert!(parse_helper_job(&job_path, &root).is_err());
        let mut wrong = job.clone();
        wrong.schema = 99;
        fs::write(&job_path, serde_json::to_vec(&wrong).unwrap()).unwrap();
        assert!(parse_helper_job(&job_path, &root).is_err());
        // Restore the valid job, then tamper with the MSI after the fact.
        fs::write(&job_path, serde_json::to_vec(&job).unwrap()).unwrap();
        fs::write(&msi, b"tampered-package").unwrap();
        assert!(parse_helper_job(&job_path, &root).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn auto_update_candidate_updates_only_installed_modules_and_does_not_retry_failures() {
        let mut cfg = crate::model::ConfigV2::default();
        cfg.app.auto_update = true;
        let shared = Shared::new(
            cfg,
            PathBuf::from("unused_test_config.json"),
            false,
            None,
        );
        let newer = newer_app_fixture_version();
        {
            let mut st = shared.update.lock().unwrap();
            st.release = Some(fixture_release(&newer, "0.2.0", "1.0.1"));
        }
        // App is always installed -> updated first. Extension/driver are not
        // installed -> never auto-installed from scratch.
        assert_eq!(auto_update_candidate(&shared).as_deref(), Some(APP_MODULE_ID));
        // After an app failure in this check, the missing extension is skipped.
        {
            let mut st = shared.update.lock().unwrap();
            st.results.insert(
                APP_MODULE_ID.into(),
                ModuleResult { ok: false, message: "test".into() },
            );
        }
        assert_eq!(auto_update_candidate(&shared), None);
        // An installed extension is updated once the app has been handled.
        {
            let mut ext = shared.extensions.lock().unwrap();
            ext.push(crate::extensions::ExtensionInfo {
                id: EXT_MODULE_ID.into(),
                name: "Swipe-KeyPad".into(),
                version: "0.1.0".into(),
                description: String::new(),
                premium: true,
                installed: true,
                valid: true,
                enabled: false,
                running: false,
                status: "disabled".into(),
                error: None,
                capabilities: vec![],
                license_required: true,
                licensed: true,
                license_error: None,
            });
        }
        assert_eq!(auto_update_candidate(&shared).as_deref(), Some(EXT_MODULE_ID));
        {
            let mut st = shared.update.lock().unwrap();
            st.results.insert(
                EXT_MODULE_ID.into(),
                ModuleResult { ok: false, message: "test".into() },
            );
            st.driver_installed_version = Some("1.0.0".into());
        }
        assert_eq!(auto_update_candidate(&shared).as_deref(), Some(DRIVER_MODULE_ID));
        {
            let mut st = shared.update.lock().unwrap();
            st.results.insert(
                DRIVER_MODULE_ID.into(),
                ModuleResult { ok: false, message: "test".into() },
            );
        }
        assert_eq!(auto_update_candidate(&shared), None);
        // Turning automatic updates off disables automatic installs entirely.
        {
            let cur = shared.cfg_arc();
            let mut next = (*cur).clone();
            next.app.auto_update = false;
            shared.replace_cfg(next);
        }
        assert_eq!(auto_update_candidate(&shared), None);
    }

    #[test]
    fn https_url_parser_rejects_non_https_and_userinfo() {
        assert_eq!(
            parse_https_url("https://api.github.com/repos/x/y?per_page=1").unwrap(),
            ("api.github.com".into(), "/repos/x/y?per_page=1".into())
        );
        assert!(parse_https_url("http://api.github.com/x").is_err());
        assert!(parse_https_url("https://user@api.github.com/x").is_err());
        assert!(parse_https_url("https://api.github.com:8443/x").is_err());
    }

    #[test]
    fn bundled_driver_version_parses() {
        assert!(Version::parse(BUNDLED_DRIVER_VERSION).is_some());
    }

    fn write_test_zip(path: &Path, entries: &[(&str, &[u8])]) {
        use std::io::Write as _;
        let file = fs::File::create(path).unwrap();
        let mut zw = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for (name, data) in entries {
            zw.start_file(*name, opts).unwrap();
            zw.write_all(data).unwrap();
        }
        zw.finish().unwrap();
    }

    #[test]
    fn zip_extract_rejects_nested_entries_and_validates_extension_package() {
        let dir = std::env::temp_dir().join(format!("dsm_upd_zip_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let manifest = json!({
            "schema": 1, "id": "swipe-keypad", "name": "Swipe-KeyPad", "version": "9.9.9",
            "api": 2, "entry": "swipe-keypad.exe", "capabilities": ["input.raw"]
        })
        .to_string();
        let zip = dir.join("pkg.zip");
        write_test_zip(
            &zip,
            &[
                ("swipe-keypad.exe", b"MZ-test"),
                ("extension.json", manifest.as_bytes()),
            ],
        );
        let stage = dir.join("out").join("swipe-keypad");
        let files = extract_zip_flat(&zip, &stage).expect("extract");
        assert_eq!(files, vec!["extension.json".to_string(), "swipe-keypad.exe".to_string()]);
        let pkg = crate::extensions::validate_package(&stage);
        assert!(pkg.valid, "staged extension invalid: {:?}", pkg.error);
        assert_eq!(pkg.version, "9.9.9");

        // Nested paths and traversal entries must be rejected before writing.
        for (i, bad_name) in ["sub/evil.exe", "../evil.exe", "sub\\evil.exe"].iter().enumerate() {
            let bad_zip = dir.join(format!("bad{i}.zip"));
            write_test_zip(&bad_zip, &[(bad_name, b"MZ")]);
            let bad_out = dir.join(format!("bad_out{i}"));
            assert!(extract_zip_flat(&bad_zip, &bad_out).is_err(), "entry {bad_name} must be rejected");
            assert!(!bad_out.join("evil.exe").exists() && !dir.join("evil.exe").exists());
        }
        // Corrupted/truncated archives are rejected.
        let broken = dir.join("broken.zip");
        fs::write(&broken, b"not a zip at all").unwrap();
        assert!(extract_zip_flat(&broken, &dir.join("broken_out")).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn extension_swap_rollback_restores_previous_version_and_commit_cleans_backup() {
        let dir = std::env::temp_dir().join(format!("dsm_ext_swap_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let root = dir.join("extensions");
        fs::create_dir_all(root.join("swipe-keypad")).unwrap();
        fs::write(root.join("swipe-keypad/extension.json"), b"old-manifest").unwrap();
        fs::write(root.join("swipe-keypad/swipe-keypad.exe"), b"old-exe").unwrap();

        // Stage a newer version outside the target root and swap it in.
        let stage = dir.join("stage/swipe-keypad");
        fs::create_dir_all(&stage).unwrap();
        fs::write(stage.join("extension.json"), b"new-manifest").unwrap();
        fs::write(stage.join("swipe-keypad.exe"), b"new-exe").unwrap();
        let swap = swap_extension_stage(&root, "swipe-keypad", &stage).expect("swap");
        assert_eq!(fs::read(root.join("swipe-keypad/extension.json")).unwrap(), b"new-manifest");
        assert!(root.join(".rollback-swipe-keypad").is_dir());
        // Discovery must ignore hidden rollback folders.
        let found = crate::extensions::discover_in_roots(std::slice::from_ref(&root));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].version, ""); // fake manifest is invalid, but single non-hidden entry

        // Failure after swap: rollback restores the previous files and removes
        // the failed replacement + backup marker.
        swap.rollback().expect("rollback");
        assert_eq!(fs::read(root.join("swipe-keypad/extension.json")).unwrap(), b"old-manifest");
        assert_eq!(fs::read(root.join("swipe-keypad/swipe-keypad.exe")).unwrap(), b"old-exe");
        assert!(!root.join(".rollback-swipe-keypad").exists());

        // Successful update: commit removes the backup and keeps the new files.
        let stage_ok = dir.join("stage_ok/swipe-keypad");
        fs::create_dir_all(&stage_ok).unwrap();
        fs::write(stage_ok.join("extension.json"), b"new-ok").unwrap();
        let swap_ok = swap_extension_stage(&root, "swipe-keypad", &stage_ok).expect("swap ok");
        swap_ok.commit();
        assert_eq!(fs::read(root.join("swipe-keypad/extension.json")).unwrap(), b"new-ok");
        assert!(!root.join(".rollback-swipe-keypad").exists());

        // Fresh install that fails health check is removed completely.
        let fresh_stage = dir.join("stage_fresh/brand-new");
        fs::create_dir_all(&fresh_stage).unwrap();
        fs::write(fresh_stage.join("extension.json"), b"fresh").unwrap();
        let fresh = swap_extension_stage(&root, "brand-new", &fresh_stage).expect("swap fresh");
        assert!(root.join("brand-new").is_dir());
        fresh.rollback().expect("rollback fresh");
        assert!(!root.join("brand-new").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn interrupted_extension_swap_is_recovered_on_start() {
        let dir = std::env::temp_dir().join(format!("dsm_ext_recover_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let root = dir.join("extensions");
        // Crash after the new folder was renamed in but before commit: both
        // the half-installed target and the rollback backup exist.
        fs::create_dir_all(root.join("stt")).unwrap();
        fs::write(root.join("stt/extension.json"), b"half-new").unwrap();
        fs::create_dir_all(root.join(".rollback-stt")).unwrap();
        fs::write(root.join(".rollback-stt/extension.json"), b"previous-good").unwrap();
        // Crash after the old folder was renamed to backup but before the new
        // folder was renamed in: only the backup exists.
        fs::create_dir_all(root.join(".rollback-swipe-keypad")).unwrap();
        fs::write(root.join(".rollback-swipe-keypad/extension.json"), b"swipe-good").unwrap();
        // A stray hidden folder with an invalid id is ignored.
        fs::create_dir_all(root.join(".rollback-Bad_ID")).unwrap();

        let n = recover_interrupted_extension_swaps_in(&root);
        assert_eq!(n, 2);
        assert_eq!(fs::read(root.join("stt/extension.json")).unwrap(), b"previous-good");
        assert_eq!(
            fs::read(root.join("swipe-keypad/extension.json")).unwrap(),
            b"swipe-good"
        );
        assert!(!root.join(".rollback-stt").exists());
        assert!(!root.join(".rollback-swipe-keypad").exists());
        // Re-running is idempotent.
        assert_eq!(recover_interrupted_extension_swaps_in(&root), 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn app_backup_and_restore_roundtrip_verifies_hashes() {
        let dir = std::env::temp_dir().join(format!("dsm_app_backup_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let install = dir.join("install");
        let backup = dir.join("backup");
        fs::create_dir_all(&install).unwrap();
        fs::write(install.join("DualSenseMouse.exe"), b"old-exe").unwrap();
        fs::write(install.join("DualSenseMouse.exe.sig"), b"old-sig").unwrap();
        fs::write(install.join("dsm-security.exe"), b"old-helper").unwrap();
        fs::write(install.join("dsm-security.sig"), b"old-helper-sig").unwrap();
        fs::write(install.join("doom.exe"), b"old-doom").unwrap();
        fs::write(install.join("doom1.wad"), b"old-wad").unwrap();
        // User extensions are NOT part of the MSI backup/restore set.
        fs::create_dir_all(install.join("extensions/stt")).unwrap();
        fs::write(install.join("extensions/stt/extension.json"), b"keep-me").unwrap();

        assert_eq!(backup_app_files(&install, &backup).unwrap(), 4);
        assert!(backup.join("backup.json").is_file());
        // DOOM files are decoupled: never backed up, never restored/rolled back.
        assert!(!backup.join("doom.exe").is_file());
        assert!(!backup.join("doom1.wad").is_file());
        fs::remove_file(install.join("doom1.wad")).unwrap();
        // Simulate a failed MSI: new binary, missing helper.
        fs::write(install.join("DualSenseMouse.exe"), b"broken-new-exe").unwrap();
        fs::remove_file(install.join("dsm-security.exe")).unwrap();
        restore_app_files(&backup, &install).expect("restore");
        assert_eq!(fs::read(install.join("DualSenseMouse.exe")).unwrap(), b"old-exe");
        assert_eq!(fs::read(install.join("DualSenseMouse.exe.sig")).unwrap(), b"old-sig");
        assert_eq!(fs::read(install.join("dsm-security.exe")).unwrap(), b"old-helper");
        assert_eq!(fs::read(install.join("dsm-security.sig")).unwrap(), b"old-helper-sig");
        assert!(fs::read(install.join("doom.exe")).is_ok(), "local doom.exe untouched by restore");
        assert!(!install.join("doom1.wad").exists(), "user-local doom1.wad is not rolled back");
        assert_eq!(fs::read(install.join("extensions/stt/extension.json")).unwrap(), b"keep-me");

        // Tampered backup is detected by the SHA-256 manifest check and the
        // restore reports an error instead of accepting corrupt files.
        fs::write(backup.join("DualSenseMouse.exe"), b"BAD-exe").unwrap();
        let err = restore_app_files(&backup, &install).unwrap_err();
        assert!(err.contains("SHA-256"), "unexpected error: {err}");

        // Missing backup is rejected.
        assert!(restore_app_files(&dir.join("missing-backup"), &install).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn startup_health_marker_matches_version_and_pid() {
        let dir = std::env::temp_dir().join(format!("dsm_health_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        assert!(!startup_health_matches(&dir, "0.2.4", 1234));
        write_json_atomic(
            &startup_health_path(&dir),
            &json!({"schema": 1, "version": "0.2.4", "pid": 1234, "at_ms": 1}),
        );
        assert!(startup_health_matches(&dir, "0.2.4", 1234));
        assert!(!startup_health_matches(&dir, "0.2.4", 1235));
        assert!(!startup_health_matches(&dir, "0.2.5", 1234));
        // Old markers from a previous run must not satisfy a new version.
        write_json_atomic(
            &startup_health_path(&dir),
            &json!({"schema": 1, "version": "0.2.3", "pid": 1234}),
        );
        assert!(!startup_health_matches(&dir, "0.2.4", 1234));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn install_all_queues_non_app_first_and_app_last_with_queued_count() {
        let shared = Shared::new(
            crate::model::ConfigV2::default(),
            PathBuf::from("unused_test_config.json"),
            false,
            None,
        );
        {
            let mut ext = shared.extensions.lock().unwrap();
            ext.push(crate::extensions::ExtensionInfo {
                id: EXT_MODULE_ID.into(),
                name: "Swipe-KeyPad".into(),
                version: "0.1.0".into(),
                description: String::new(),
                premium: true,
                installed: true,
                valid: true,
                enabled: true,
                running: true,
                status: "running".into(),
                error: None,
                capabilities: vec![],
                license_required: true,
                licensed: true,
                license_error: None,
            });
        }
        {
            let mut st = shared.update.lock().unwrap();
            st.release = Some(fixture_release("99.0.0", "0.3.1", "1.0.1"));
        }
        let queued = request_install_all(&shared).expect("available updates queued");
        assert_eq!(
            queued,
            vec![EXT_MODULE_ID.to_string(), APP_MODULE_ID.to_string()],
            "extensions first, main app (MSI restart) last"
        );
        let j = json(&shared);
        assert_eq!(j["queued"], 2);
        assert_eq!(j["auto_update"], false);
        assert_eq!(j["security"]["pin_required"], false, "PIN off by default");
        assert_eq!(j["modules"][0]["id"], "app");
        assert!(request_install_all(&shared).is_err(), "queue already pending");
        {
            let mut q = shared.update_install_queue.lock().unwrap();
            q.clear();
        }
        assert_eq!(json(&shared)["queued"], 0, "queued count invalidates JSON cache");
    }

    #[test]
    fn background_notice_is_queued_for_available_synthetic_release() {
        let shared = Shared::new(
            crate::model::ConfigV2::default(),
            PathBuf::from("unused_test_config.json"),
            false,
            None,
        );
        dev_inject(&shared, &json!({"app_version":"99.0.0","notify":true})).unwrap();
        let n = shared
            .update_notice
            .lock()
            .unwrap()
            .clone()
            .expect("notice queued");
        assert_eq!(n.tag, "v99.0.0");
        assert!(n.body.contains("99.0.0"), "body={}", n.body);
        assert!(!n.title.is_empty());
        *shared.update_notice.lock().unwrap() = None;
        // No available updates (installed app is newer than the release) -> no notice.
        dev_inject(&shared, &json!({"app_version":"0.0.1","notify":true})).unwrap();
        assert!(shared.update_notice.lock().unwrap().is_none());
    }

    /// Manual network smoke test (ignored by default): verifies WinHTTP TLS,
    /// GitHub's HTTPS -> HTTPS asset redirect and bounded file download.
    #[test]
    #[ignore = "network test; run manually with --ignored live_github_download_smoke"]
    fn live_github_download_smoke() {
        let url = "https://github.com/Just4kL/dualsense-mouse/releases/download/v0.2.0-alpha.1/SHA256SUMS.txt";
        let dir = std::env::temp_dir().join(format!("dsm_upd_live_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let dest = dir.join("SHA256SUMS.txt");
        let running = AtomicBool::new(true);
        let n = http_download(url, &dest, 1_000_000, &running).expect("download");
        assert!(n > 0);
        let text = fs::read_to_string(&dest).unwrap();
        assert!(text.contains("DualSenseMouse"), "unexpected file content: {text:?}");
        assert_eq!(sha256_file(&dest).unwrap().len(), 64);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn driver_rollback_helpers_snapshot_diff_and_validate_names() {
        use std::collections::BTreeSet;
        let dir = std::env::temp_dir().join(format!("dsm_oem_snap_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("oem12.inf"), b"x").unwrap();
        fs::write(dir.join("oem3.inf"), b"x").unwrap();
        fs::write(dir.join("other.inf"), b"x").unwrap();
        let before = snapshot_oem_infs(&dir).unwrap();
        assert_eq!(before.len(), 2);
        assert!(before.contains("oem12.inf"));
        assert!(!before.contains("other.inf"));
        fs::write(dir.join("oem45.inf"), b"x").unwrap();
        let after = snapshot_oem_infs(&dir).unwrap();
        assert_eq!(new_oem_inf(&before, &after).as_deref(), Some("oem45.inf"));
        assert_eq!(new_oem_inf(&after, &after), None);
        let _ = fs::remove_dir_all(&dir);

        // Fail-closed: an unreadable Driver Store directory is an error, not
        // an empty snapshot (which could cause a rollback to pick a foreign INF).
        assert!(snapshot_oem_infs(&dir.join("does-not-exist")).is_err());

        assert_eq!(
            pnputil_delete_params("OEM45.INF").as_deref(),
            Some("/delete-driver oem45.inf /uninstall /force")
        );
        assert_eq!(pnputil_delete_params(" oem007.inf ").as_deref(), Some("/delete-driver oem007.inf /uninstall /force"));
        for bad in ["", "evil.inf", "oem.inf", "oem45.inf /force", "oem45.inf;calc", "oem123456789.inf", "..\\oem1.inf"] {
            assert!(pnputil_delete_params(bad).is_none(), "must reject {bad:?}");
        }

        // `before` is a strict superset check: a pre-existing oem file is not "new".
        let mut b = BTreeSet::new();
        b.insert("oem1.inf".to_string());
        let mut a = b.clone();
        a.insert("oem2.inf".to_string());
        assert_eq!(new_oem_inf(&b, &a).as_deref(), Some("oem2.inf"));
        assert_eq!(new_oem_inf(&a, &b), None);
    }

    #[test]
    fn driver_inf_validation_and_unicode_safety() {
        let good = "\u{feff}; комментарий про драйвер\r\n[Version]\r\nCatalogFile = dsmvmouse.cat\r\nDriverVer = 12/21/2026,1.0.0.0\r\n[Standard.NTamd64]\r\n%DeviceName% = DsmVmouse_Device, ROOT\\DSMVMOUSE\r\n";
        assert_eq!(validate_dsm_inf_text(good).unwrap(), "1.0.0");
        assert_eq!(parse_inf_driver_version(good).as_deref(), Some("1.0.0"));
        // Non-ASCII lines before DriverVer must never panic on a char boundary.
        let unicode = "; Драйвер виртуальной мыши\n; ещё комментарий\nDriverVer=1/2/2027,1.2.3.4\n";
        assert_eq!(parse_inf_driver_version(unicode).as_deref(), Some("1.2.3.4"));

        let foreign = "[Version]\nCatalogFile = other.cat\nDriverVer = 1/1/2026,9.9.9.0\n[Standard]\n%Dev% = Foo, USB\\VID_1234&PID_5678\n";
        assert!(validate_dsm_inf_text(foreign).is_err(), "foreign INF must be rejected");
        let no_catalog = good.replace("dsmvmouse.cat", "evil.cat");
        assert!(validate_dsm_inf_text(&no_catalog).is_err());
        let no_hwid = good.replace("ROOT\\DSMVMOUSE", "ROOT\\OTHER");
        assert!(validate_dsm_inf_text(&no_hwid).is_err());
        let no_ver = good.replace("DriverVer = 12/21/2026,1.0.0.0", "");
        assert!(validate_dsm_inf_text(&no_ver).is_err());

        // is_dsm_driver_store_inf is fail-closed for missing/foreign files.
        let dir = std::env::temp_dir().join(format!("dsm_inf_check_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("oem7.inf"), good.as_bytes()).unwrap();
        fs::write(dir.join("oem8.inf"), foreign.as_bytes()).unwrap();
        assert!(is_dsm_driver_store_inf(&dir, "oem7.inf"));
        assert!(!is_dsm_driver_store_inf(&dir, "oem8.inf"));
        assert!(!is_dsm_driver_store_inf(&dir, "oem99.inf"));
        let _ = fs::remove_dir_all(&dir);
    }
}
