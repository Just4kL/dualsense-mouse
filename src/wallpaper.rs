//! Custom background picture (GIF / SVG / JPEG / PNG / JPG) with a playful
//! unlock: run the program for 10 hours or enter the secret code on the
//! About screen (↑ ↑ ↓ ↓ ← → ← → Triangle).
//!
//! The image itself and the unlock progress live in the data directory next to
//! the config (not inside config.json): `wallpaper.json` keeps the counters and
//! metadata, `wallpaper/custom.<ext>` keeps the uploaded picture. Serving is
//! token-protected through `/api/wallpaper/custom`, so the picture is never
//! exposed as a public static file.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// Time with the running program needed to unlock the custom wallpaper (10 h).
pub const UNLOCK_SECONDS: u64 = 10 * 60 * 60;
/// Largest accepted picture (24 MiB): GIF wallpapers can be noticeably larger
/// than a still PNG/JPEG/SVG.
pub const MAX_CUSTOM_BYTES: usize = 24 * 1024 * 1024;
/// Progress is flushed to disk every 15 s while the service keeps running.
const PERSIST_EVERY_SECONDS: u64 = 15;
/// One main-loop tick counts at most this much (a suspended laptop must not
/// turn a night of sleep into free hours).
const MAX_TICK_SECONDS: u64 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageKind {
    Png,
    Jpeg,
    Gif,
    Svg,
}

impl ImageKind {
    pub fn id(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpeg",
            Self::Gif => "gif",
            Self::Svg => "svg",
        }
    }

    pub fn mime(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Gif => "image/gif",
            Self::Svg => "image/svg+xml",
        }
    }

    pub fn ext(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Gif => "gif",
            Self::Svg => "svg",
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct CustomRecord {
    #[serde(default)]
    name: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    mime: String,
    #[serde(default)]
    bytes: u64,
    #[serde(default)]
    uploaded_at: u64,
    #[serde(default)]
    file: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Persisted {
    #[serde(default)]
    used_seconds: u64,
    #[serde(default)]
    secret_unlocked: bool,
    #[serde(default)]
    custom: Option<CustomRecord>,
}

/// Persistent unlock progress + the currently stored custom picture.
pub struct WallpaperStore {
    dir: PathBuf,
    used_seconds: u64,
    secret_unlocked: bool,
    custom: Option<CustomRecord>,
    last_tick: Instant,
    dirty_seconds: u64,
}

impl WallpaperStore {
    /// Loads `wallpaper.json` from `dir`; a missing/corrupt file starts locked.
    pub fn load(dir: &Path) -> Self {
        let persisted = fs::read_to_string(dir.join("wallpaper.json"))
            .ok()
            .and_then(|text| serde_json::from_str::<Persisted>(&text).ok())
            .unwrap_or_default();
        let mut custom = persisted.custom.filter(|record| {
            !record.file.is_empty() && image_path(dir, &record.file).is_file()
        });
        if let Some(record) = custom.as_mut() {
            if record.mime.is_empty() {
                record.mime = match record.kind.as_str() {
                    "png" => ImageKind::Png.mime().to_string(),
                    "gif" => ImageKind::Gif.mime().to_string(),
                    "svg" => ImageKind::Svg.mime().to_string(),
                    _ => ImageKind::Jpeg.mime().to_string(),
                };
            }
        }
        Self {
            dir: dir.to_path_buf(),
            used_seconds: persisted.used_seconds,
            secret_unlocked: persisted.secret_unlocked,
            custom,
            last_tick: Instant::now(),
            dirty_seconds: 0,
        }
    }

    pub fn is_unlocked(&self) -> bool {
        self.secret_unlocked || self.used_seconds >= UNLOCK_SECONDS
    }

    /// Main-loop tick: accumulates real running time and periodically persists.
    pub fn tick(&mut self) {
        let now = Instant::now();
        let elapsed = now.saturating_duration_since(self.last_tick);
        self.last_tick = now;
        let seconds = elapsed.as_secs().min(MAX_TICK_SECONDS);
        if seconds > 0 {
            self.add_seconds(seconds);
        }
        if self.dirty_seconds >= PERSIST_EVERY_SECONDS {
            let _ = self.persist();
            self.dirty_seconds = 0;
        }
    }

    pub fn add_seconds(&mut self, seconds: u64) {
        if seconds == 0 {
            return;
        }
        self.used_seconds = self.used_seconds.saturating_add(seconds);
        self.dirty_seconds = self.dirty_seconds.saturating_add(seconds);
    }

    /// Secret code on the About screen: unlocks immediately and persists.
    pub fn unlock_secret(&mut self) {
        if self.secret_unlocked {
            return;
        }
        self.secret_unlocked = true;
        let _ = self.persist();
        self.dirty_seconds = 0;
    }

    /// QA-only hook (`DSM_TEST_HOOKS=1`): jump to an arbitrary uptime value.
    pub fn dev_set_used(&mut self, seconds: u64) {
        self.used_seconds = seconds;
        let _ = self.persist();
        self.dirty_seconds = 0;
    }

    /// QA-only hook: back to a fresh locked state (keeps the stored picture).
    pub fn dev_reset(&mut self) {
        self.used_seconds = 0;
        self.secret_unlocked = false;
        let _ = self.persist();
        self.dirty_seconds = 0;
    }

    pub fn status_json(&self) -> Value {
        let custom = match &self.custom {
            Some(record) => json!({
                "available": true,
                "name": record.name,
                "kind": record.kind,
                "mime": record.mime,
                "bytes": record.bytes,
                "uploaded_at": record.uploaded_at,
            }),
            None => json!({"available": false}),
        };
        json!({
            "unlocked": self.is_unlocked(),
            "secret_unlocked": self.secret_unlocked,
            "used_seconds": self.used_seconds,
            "threshold_seconds": UNLOCK_SECONDS,
            "remaining_seconds": UNLOCK_SECONDS.saturating_sub(self.used_seconds),
            "custom": custom,
        })
    }

    /// Validates and stores a new custom picture. Only allowed once unlocked.
    pub fn store_custom(&mut self, name: &str, bytes: &[u8]) -> Result<(), String> {
        if !self.is_unlocked() {
            return Err("Своя картинка ещё заблокирована: проведите в программе 10 часов или введите секретный код в разделе «О программе».".into());
        }
        let kind = detect_image(bytes)?;
        let images = images_dir(&self.dir);
        fs::create_dir_all(&images).map_err(|error| format!("Не удалось создать папку обоев: {error}"))?;
        let file = format!("custom.{}", kind.ext());
        write_atomic(&images.join(&file), bytes)?;
        // Replacing a PNG with a GIF/JPEG/SVG must not leave the old file behind.
        if let Ok(entries) = fs::read_dir(&images) {
            for entry in entries.flatten() {
                let entry_name = entry.file_name().to_string_lossy().to_string();
                if entry_name.starts_with("custom.") && entry_name != file {
                    let _ = fs::remove_file(entry.path());
                }
            }
        }
        self.custom = Some(CustomRecord {
            name: clean_name(name, &format!("wallpaper.{}", kind.ext())),
            kind: kind.id().to_string(),
            mime: kind.mime().to_string(),
            bytes: bytes.len() as u64,
            uploaded_at: now_unix_seconds(),
            file,
        });
        let _ = self.persist();
        self.dirty_seconds = 0;
        Ok(())
    }

    /// Raw bytes + MIME of the stored custom picture.
    pub fn custom_image(&self) -> Option<(String, Vec<u8>)> {
        let record = self.custom.as_ref()?;
        let bytes = fs::read(image_path(&self.dir, &record.file)).ok()?;
        Some((record.mime.clone(), bytes))
    }

    pub fn remove_custom(&mut self) {
        if let Some(record) = self.custom.take() {
            let _ = fs::remove_file(image_path(&self.dir, &record.file));
        }
        // Also clean up any orphaned custom.* files from an interrupted replace.
        if let Ok(entries) = fs::read_dir(images_dir(&self.dir)) {
            for entry in entries.flatten() {
                let entry_name = entry.file_name().to_string_lossy().to_string();
                if entry_name.starts_with("custom.") {
                    let _ = fs::remove_file(entry.path());
                }
            }
        }
        let _ = self.persist();
        self.dirty_seconds = 0;
    }

    /// Flush pending usage progress (shutdown). Never fails the caller.
    pub fn flush(&mut self) {
        let _ = self.persist();
        self.dirty_seconds = 0;
    }

    fn persist(&self) -> Result<(), String> {
        let persisted = Persisted {
            used_seconds: self.used_seconds,
            secret_unlocked: self.secret_unlocked,
            custom: self.custom.clone(),
        };
        let json = serde_json::to_string_pretty(&persisted).map_err(|error| error.to_string())?;
        write_atomic(&self.dir.join("wallpaper.json"), json.as_bytes())
    }
}

fn images_dir(dir: &Path) -> PathBuf {
    dir.join("wallpaper")
}

fn image_path(dir: &Path, file: &str) -> PathBuf {
    // `file` is generated internally (`custom.<ext>`), never user-controlled.
    images_dir(dir).join(file)
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|error| format!("Не удалось создать папку: {error}"))?;
    let tmp = parent.join(format!(
        ".{}.tmp{}",
        path.file_name().and_then(|name| name.to_str()).unwrap_or("wallpaper"),
        std::process::id()
    ));
    {
        let mut file = fs::File::create(&tmp).map_err(|error| format!("Не удалось создать файл: {error}"))?;
        file.write_all(bytes).map_err(|error| format!("Ошибка записи: {error}"))?;
        file.sync_all().map_err(|error| format!("Ошибка сброса на диск: {error}"))?;
    }
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp, path).map_err(|error| format!("Не удалось сохранить файл: {error}"))
}

fn now_unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn clean_name(name: &str, fallback: &str) -> String {
    let cleaned: String = name
        .trim()
        .chars()
        .filter(|ch| !ch.is_control())
        .take(160)
        .collect();
    if cleaned.is_empty() {
        fallback.to_string()
    } else {
        cleaned
    }
}

/// Detects GIF / SVG / JPEG / PNG by content (never by the client extension).
pub fn detect_image(bytes: &[u8]) -> Result<ImageKind, String> {
    if bytes.is_empty() {
        return Err("Пустой файл".into());
    }
    if bytes.len() > MAX_CUSTOM_BYTES {
        return Err(format!(
            "Файл {} МиБ превышает лимит {} МиБ",
            bytes.len() / (1024 * 1024),
            MAX_CUSTOM_BYTES / (1024 * 1024)
        ));
    }
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return Ok(ImageKind::Png);
    }
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return Ok(ImageKind::Jpeg);
    }
    if bytes.len() >= 6 && (&bytes[..6] == b"GIF87a" || &bytes[..6] == b"GIF89a") {
        return Ok(ImageKind::Gif);
    }
    if bytes.len() >= 32 && is_svg(bytes) {
        return Ok(ImageKind::Svg);
    }
    Err("Поддерживаются только GIF, SVG, JPEG, PNG и JPG".into())
}

fn is_svg(bytes: &[u8]) -> bool {
    let full = String::from_utf8_lossy(bytes);
    let lower = full.to_ascii_lowercase();
    let trimmed = lower.trim_start_matches('\u{feff}').trim_start();
    let starts_ok = trimmed.starts_with("<svg")
        || trimmed.starts_with("<?xml")
        || trimmed.starts_with("<!--")
        || trimmed.starts_with("<!doctype svg");
    starts_ok && lower.contains("<svg") && svg_is_safe(&lower)
}

fn svg_is_safe(lower: &str) -> bool {
    const BLOCKED: [&str; 9] = [
        "<script",
        "javascript:",
        "<foreignobject",
        "<iframe",
        "<embed",
        "<object",
        "<!entity",
        "<link",
        "<meta",
    ];
    if BLOCKED.iter().any(|needle| lower.contains(needle)) {
        return false;
    }
    // Reject inline event handlers such as `onload=` / `onclick=`.
    for token in lower.split(|ch: char| ch.is_whitespace() || matches!(ch, '<' | '>' | '/')) {
        if !token.starts_with("on") {
            continue;
        }
        if let Some(eq) = token.find('=') {
            let name = &token[..eq];
            if name.len() >= 3 && name.chars().all(|ch| ch.is_ascii_alphabetic()) {
                return false;
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(tag: &str) -> PathBuf {
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "dsm_wallpaper_{}_{}_{}",
            tag,
            std::process::id(),
            seq
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    const PNG: [u8; 12] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3, 4];
    const JPEG: [u8; 6] = [0xFF, 0xD8, 0xFF, 0xE0, 1, 2];
    const GIF: [u8; 10] = *b"GIF89a1234";
    const SVG_OK: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><rect width="10" height="10" fill="#58f"/></svg>"##;

    #[test]
    fn detects_supported_image_formats_by_magic_and_rejects_unsafe_svg() {
        assert_eq!(detect_image(&PNG).unwrap(), ImageKind::Png);
        assert_eq!(detect_image(&JPEG).unwrap(), ImageKind::Jpeg);
        assert_eq!(detect_image(&GIF).unwrap(), ImageKind::Gif);
        assert_eq!(detect_image(SVG_OK).unwrap(), ImageKind::Svg);
        assert_eq!(
            detect_image(b"<?xml version=\"1.0\"?><svg xmlns=\"http://www.w3.org/2000/svg\"></svg>").unwrap(),
            ImageKind::Svg
        );
        assert!(detect_image(b"").is_err());
        assert!(detect_image(b"webp? nope").is_err());
        assert!(detect_image(b"<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(1)</script></svg>").is_err());
        assert!(detect_image(b"<svg onload=\"alert(1)\"></svg>").is_err());
        assert!(detect_image(b"<svg><a href=\"javascript:alert(1)\">x</a></svg>").is_err());
        // Case-insensitive `<SCRIPT`.
        assert!(detect_image(b"<svg><SCRIPT>alert(1)</SCRIPT></svg>").is_err());
    }

    #[test]
    fn ten_hours_unlock_persists_and_survives_restart() {
        let dir = temp_dir("hours");
        let mut store = WallpaperStore::load(&dir);
        assert!(!store.is_unlocked());
        let first = store.status_json();
        assert_eq!(first["unlocked"], false);
        assert_eq!(first["threshold_seconds"], UNLOCK_SECONDS);
        assert_eq!(first["remaining_seconds"], UNLOCK_SECONDS);

        store.add_seconds(UNLOCK_SECONDS - 1);
        store.flush();
        let mut reopened = WallpaperStore::load(&dir);
        assert!(!reopened.is_unlocked());
        assert_eq!(reopened.status_json()["used_seconds"], UNLOCK_SECONDS - 1);
        assert_eq!(reopened.status_json()["remaining_seconds"], 1);

        reopened.add_seconds(1);
        assert!(reopened.is_unlocked());
        reopened.flush();
        let third = WallpaperStore::load(&dir);
        assert!(third.is_unlocked());
        assert_eq!(third.status_json()["remaining_seconds"], 0);

        // A tick counts at most MAX_TICK_SECONDS; the constructor's last_tick
        // is fresh so a direct tick adds 0 seconds here.
        let mut ticking = WallpaperStore::load(&dir);
        ticking.add_seconds(MAX_TICK_SECONDS);
        ticking.tick();
        assert!(ticking.status_json()["used_seconds"].as_u64().unwrap() >= UNLOCK_SECONDS);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn secret_code_unlocks_immediately_and_persists() {
        let dir = temp_dir("secret");
        let mut store = WallpaperStore::load(&dir);
        store.unlock_secret();
        let status = store.status_json();
        assert_eq!(status["unlocked"], true);
        assert_eq!(status["secret_unlocked"], true);
        assert_eq!(status["used_seconds"], 0);
        let reopened = WallpaperStore::load(&dir);
        assert!(reopened.is_unlocked());
        assert_eq!(reopened.status_json()["secret_unlocked"], true);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn custom_wallpaper_requires_unlock_and_replaces_previous_format() {
        let dir = temp_dir("custom");
        let mut store = WallpaperStore::load(&dir);
        assert!(store.store_custom("bg.png", &PNG).is_err());
        assert_eq!(store.status_json()["custom"]["available"], false);

        store.unlock_secret();
        store.store_custom("Мой фон.png", &PNG).unwrap();
        let status = store.status_json();
        assert_eq!(status["custom"]["available"], true);
        assert_eq!(status["custom"]["name"], "Мой фон.png");
        assert_eq!(status["custom"]["kind"], "png");
        assert_eq!(status["custom"]["mime"], "image/png");
        assert_eq!(status["custom"]["bytes"], PNG.len() as u64);
        assert!(images_dir(&dir).join("custom.png").is_file());

        let (mime, bytes) = store.custom_image().unwrap();
        assert_eq!(mime, "image/png");
        assert_eq!(bytes, PNG);

        // Replacing PNG with GIF removes the old file and updates MIME.
        store.store_custom("anim.gif", &GIF).unwrap();
        assert!(!images_dir(&dir).join("custom.png").exists());
        assert!(images_dir(&dir).join("custom.gif").is_file());
        let reopened = WallpaperStore::load(&dir);
        let status = reopened.status_json();
        assert_eq!(status["custom"]["kind"], "gif");
        assert_eq!(reopened.custom_image().unwrap().0, "image/gif");

        // Invalid replacement keeps the previous picture.
        assert!(store.store_custom("bad.svg", b"<svg><script>x</script></svg>").is_err());
        assert_eq!(store.status_json()["custom"]["kind"], "gif");

        // Reopening after a manual file removal hides the stale metadata.
        let _ = fs::remove_file(images_dir(&dir).join("custom.gif"));
        let missing = WallpaperStore::load(&dir);
        assert_eq!(missing.status_json()["custom"]["available"], false);

        let mut store = WallpaperStore::load(&dir);
        store.remove_custom();
        assert_eq!(store.status_json()["custom"]["available"], false);
        assert!(store.custom_image().is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn svg_wallpaper_is_accepted_and_served_with_its_mime() {
        let dir = temp_dir("svg");
        let mut store = WallpaperStore::load(&dir);
        store.unlock_secret();
        store.store_custom("clean.svg", SVG_OK).unwrap();
        let (mime, bytes) = store.custom_image().unwrap();
        assert_eq!(mime, "image/svg+xml");
        assert_eq!(bytes, SVG_OK);
        let _ = fs::remove_dir_all(&dir);
    }
}
