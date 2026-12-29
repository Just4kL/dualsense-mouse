//! Config v2 persistence: location pointer, migration from v1, atomic auto-save,
//! backups and safe relocation.

use crate::log;
use crate::model::*;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_BACKUPS: usize = 5;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct LocationPointer {
    config_path: String,
}

pub fn data_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("DUALSENSE_MOUSE_DATA") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir);
        }
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        if !local.trim().is_empty() {
            return PathBuf::from(local).join("DualSenseMouse");
        }
    }
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn default_config_path() -> PathBuf {
    data_dir().join("config.json")
}

fn location_file() -> PathBuf {
    data_dir().join("location.json")
}

/// Effective config path: env override > pointer file > default.
pub fn config_path() -> PathBuf {
    if let Ok(p) = std::env::var("DUALSENSE_MOUSE_CONFIG") {
        let p = p.trim();
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    if let Ok(text) = fs::read_to_string(location_file()) {
        if let Ok(ptr) = serde_json::from_str::<LocationPointer>(&text) {
            let p = ptr.config_path.trim();
            if is_safe_absolute(p) {
                return PathBuf::from(p);
            }
        }
    }
    default_config_path()
}

pub fn log_dir() -> PathBuf {
    data_dir().join("logs")
}

pub fn cache_dir() -> PathBuf {
    data_dir().join("cache")
}

fn is_safe_absolute(s: &str) -> bool {
    if s.trim().is_empty() || s.starts_with("\\\\") || s.starts_with("//") {
        return false;
    }
    let p = Path::new(s);
    if !p.is_absolute() {
        return false;
    }
    if p.components().any(|c| matches!(c, Component::ParentDir)) {
        return false;
    }
    matches!(p.components().next(), Some(Component::Prefix(_)))
}

/// Validate a directory chosen for the config; create it when needed.
pub fn validate_target_dir(dir: &str) -> Result<PathBuf, String> {
    let dir = dir.trim();
    if dir.is_empty() {
        return Err("Путь не указан".into());
    }
    if !is_safe_absolute(dir) {
        return Err("Нужен абсолютный локальный путь вида C:\\Папка (без .. и сетевых путей)".into());
    }
    let p = PathBuf::from(dir);
    fs::create_dir_all(&p).map_err(|e| format!("Не удалось создать папку: {e}"))?;
    // Write probe: the folder must be writable.
    let probe = p.join(".dsm_write_test");
    match fs::write(&probe, b"ok") {
        Ok(()) => {
            let _ = fs::remove_file(&probe);
        }
        Err(e) => return Err(format!("Папка недоступна для записи: {e}")),
    }
    Ok(p)
}

fn rotated_backup_name(prefix: &str) -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("{prefix}-{secs}-{}.json", std::process::id())
}

fn backup_file(path: &Path) {
    if !path.is_file() {
        return;
    }
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .join("backups");
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    let name = rotated_backup_name("config");
    let dest = dir.join(name);
    let _ = fs::copy(path, &dest);
    prune_backups(&dir);
}

fn prune_backups(dir: &Path) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(SystemTime, PathBuf)> = Vec::new();
    for e in rd.flatten() {
        let p = e.path();
        if p.extension().and_then(|s| s.to_str()) == Some("json") {
            if let Ok(m) = e.metadata() {
                if let Ok(t) = m.modified() {
                    files.push((t, p));
                }
            }
        }
    }
    files.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, p) in files.into_iter().skip(MAX_BACKUPS) {
        let _ = fs::remove_file(p);
    }
}

/// Atomic config write: unique temp in the same directory, flush, then rename.
pub fn save_settings_at(path: &Path, cfg: &ConfigV2) -> Result<(), String> {
    let cfg = cfg.clamped();
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|e| format!("Не удалось создать папку настроек: {e}"))?;
    let json = serde_json::to_string_pretty(&cfg).map_err(|e| e.to_string())?;
    if path.is_file() {
        backup_file(path);
    }
    let tmp = parent.join(format!(
        ".{}.tmp{}",
        path.file_name().and_then(|s| s.to_str()).unwrap_or("config.json"),
        std::process::id()
    ));
    {
        let mut f = fs::File::create(&tmp).map_err(|e| format!("Не удалось записать настройки: {e}"))?;
        f.write_all(json.as_bytes()).map_err(|e| format!("Ошибка записи: {e}"))?;
        f.write_all(b"\n").map_err(|e| format!("Ошибка записи: {e}"))?;
        f.sync_all().map_err(|e| format!("Ошибка сброса на диск: {e}"))?;
    }
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("Не удалось заменить файл настроек: {e}")
    })
}

fn write_location_pointer(path: &Path) -> Result<(), String> {
    let data = data_dir();
    fs::create_dir_all(&data).map_err(|e| format!("Не удалось создать папку данных: {e}"))?;
    let text = serde_json::to_string_pretty(&LocationPointer {
        config_path: path.to_string_lossy().to_string(),
    })
    .map_err(|e| e.to_string())?;
    let tmp = data.join(format!(".location.tmp{}", std::process::id()));
    fs::write(&tmp, text).map_err(|e| e.to_string())?;
    fs::rename(&tmp, location_file()).map_err(|e| e.to_string())
}

/// Move the config to `<dir>/config.json`: validate, write, update pointer.
/// On any failure the old config and pointer stay intact.
pub fn relocate(dir: &str, cfg: &ConfigV2) -> Result<PathBuf, String> {
    let folder = validate_target_dir(dir)?;
    let new_path = folder.join("config.json");
    save_settings_at(&new_path, cfg)?;
    if let Err(e) = write_location_pointer(&new_path) {
        return Err(format!("Не удалось запомнить новое расположение: {e}"));
    }
    log::info(format!("Конфигурация перенесена: {}", new_path.display()));
    Ok(new_path)
}

fn legacy_migrate(value: &serde_json::Value) -> Option<ConfigV2> {
    let obj = value.as_object()?;
    if obj.contains_key("schema_version") || obj.contains_key("profiles") {
        return None;
    }
    let mut cfg = ConfigV2::default();
    let f = |key: &str, def: f32| obj.get(key).and_then(|v| v.as_f64()).map(|v| v as f32).unwrap_or(def);
    cfg.base.stick_speed = f("stick_speed", cfg.base.stick_speed);
    cfg.base.stick_deadzone = f("stick_deadzone", cfg.base.stick_deadzone);
    cfg.base.stick_curve = f("stick_curve", cfg.base.stick_curve);
    cfg.base.stick_smoothing_ms = f("stick_smoothing_ms", cfg.base.stick_smoothing_ms);
    cfg.base.tp_base_sensitivity = f("tp_base_sensitivity", cfg.base.tp_base_sensitivity);
    cfg.base.tp_accel_strength = f("tp_accel_strength", cfg.base.tp_accel_strength);
    cfg.base.tp_accel_max = f("tp_accel_max", cfg.base.tp_accel_max);
    cfg.base.tp_accel_ref = f("tp_accel_ref", cfg.base.tp_accel_ref);
    cfg.base.tp_accel_exp = f("tp_accel_exp", cfg.base.tp_accel_exp);
    cfg.base.tp_smoothing_ms = f("tp_smoothing_ms", cfg.base.tp_smoothing_ms);
    if obj.get("cursor_mode").and_then(|v| v.as_str()) == Some("relative") {
        cfg.base.cursor_mode = CursorModeV2::Relative;
    }
    let down_action = match obj.get("down_chord_action").and_then(|v| v.as_str()) {
        Some("minimize") => Action::system("minimize_window"),
        _ => Action::system("close_window"),
    };
    if let Some(desktop) = cfg.find_profile_mut("desktop") {
        desktop.bindings.insert("square+dpad_down".into(), down_action);
    }
    Some(cfg.clamped())
}

/// v3 migration: add ready-made presets to existing configs, but only where
/// the user has not customized the slot. A binding is treated as untouched
/// when it is absent or still equals the old common desktop binding; scroll
/// mode is changed only when it was still the old default Horizontal.
fn migrate_presets_v3(cfg: &mut ConfigV2) -> bool {
    let base = desktop_bindings_v3();
    let mut changed = false;
    for p in cfg.profiles.iter_mut() {
        if p.kind == ProfileKind::Game {
            continue;
        }
        if p.id == "steam"
            && p.rules.iter().any(|r| r.eq_ignore_ascii_case("steam.exe"))
            && !p.rules.iter().any(|r| r.eq_ignore_ascii_case("steamwebhelper.exe"))
        {
            p.rules.push("steamwebhelper.exe".into());
            changed = true;
        }
        let Some(preset) = crate::presets::preset_for(&p.id) else { continue; };
        for (k, want) in &preset.bindings {
            let untouched = match p.bindings.get(k) {
                None => true,
                Some(cur) => base.get(k).map(|b| b == cur).unwrap_or(false),
            };
            if untouched && p.bindings.get(k) != Some(want) {
                p.bindings.insert(k.clone(), want.clone());
                changed = true;
            }
        }
        if p.scroll.mode == ScrollMode::Horizontal && preset.scroll != ScrollMode::Horizontal {
            p.scroll.mode = preset.scroll;
            changed = true;
        }
    }
    changed
}

/// v6 migration: the "Рабочий стол" profile gets its own face-button layout
/// (× = LMB, ○ = RMB hold, △ = Esc). Only slots of the desktop profile that
/// still equal the exact v4/v5 common defaults are rewritten; custom bindings,
/// disabled slots and every other profile (browsers, Steam's Circle = RMB Tap,
/// etc.) stay untouched. Idempotent because it runs only for schema < 6.
fn migrate_desktop_v6(cfg: &mut ConfigV2) -> bool {
    let mut changed = false;
    if let Some(desktop) = cfg.profiles.iter_mut().find(|p| p.id == "desktop") {
        let old_circle = Action::key(0x1B, &[]);
        let new_circle = Action::mouse(MouseButtonName::Right, MouseMode::Hold);
        if desktop.bindings.get("circle") == Some(&old_circle) {
            desktop.bindings.insert("circle".into(), new_circle);
            changed = true;
        }
        // Triangle: the desktop context-menu slot was RMB (Hold in v4/v5,
        // Tap in some customized configs). In schema v6 the desktop profile
        // uses △ = Esc; any other custom binding is left alone.
        if matches!(
            desktop.bindings.get("triangle"),
            Some(Action::Mouse { button: MouseButtonName::Right, .. })
        ) {
            desktop.bindings.insert("triangle".into(), Action::key(0x1B, &[]));
            changed = true;
        }
    }
    // Browser presets: tab switching moved from bare D-pad ←/→ to the □
    // layer (□ + D-pad ←/→). Only untouched preset slots are changed; a
    // custom bare binding stays as the user configured it.
    const BROWSER_IDS: &[&str] = &[
        "browser", "chrome", "edge", "firefox", "opera", "yandex", "brave", "vivaldi",
    ];
    let old_left = Action::key(0x09, &["ctrl", "shift"]);
    let old_right = Action::key(0x09, &["ctrl"]);
    for p in cfg.profiles.iter_mut() {
        if !BROWSER_IDS.contains(&p.id.as_str()) {
            continue;
        }
        for (bare, chord, old) in [
            ("dpad_left", "square+dpad_left", &old_left),
            ("dpad_right", "square+dpad_right", &old_right),
        ] {
            if p.bindings.get(bare) == Some(old) {
                p.bindings.insert(bare.to_string(), Action::Disabled);
                changed = true;
                let chord_free = matches!(p.bindings.get(chord), None | Some(Action::Disabled));
                if chord_free {
                    p.bindings.insert(chord.to_string(), old.clone());
                }
            }
        }
    }
    changed
}

/// v4 migration: new face-button semantics (× accept, ○ cancel → Esc,
/// △ context menu → RMB, □ function key without a bare tap). Only slots that
/// still hold the exact v3 default are rewritten; customized or preset-specific
/// bindings (e.g. Steam's Circle = RMB Tap) stay untouched.
fn migrate_layout_v4(cfg: &mut ConfigV2) -> bool {
    let old = desktop_bindings_v3();
    let new = desktop_bindings();
    let mut changed = false;
    for p in cfg.profiles.iter_mut() {
        let untouched_square = p.bindings.get("square") == old.get("square");
        for key in ["circle", "triangle", "square"] {
            let (Some(old_a), Some(new_a)) = (old.get(key), new.get(key)) else { continue; };
            if old_a != new_a && p.bindings.get(key) == Some(old_a) {
                p.bindings.insert(key.to_string(), new_a.clone());
                changed = true;
            }
        }
        // Ctrl+C moved from bare □ to □ + L1: add the new chord only where □
        // was untouched and the chord is not already bound to something else.
        if untouched_square && !p.bindings.contains_key("square+l1") {
            if let Some(new_a) = new.get("square+l1") {
                p.bindings.insert("square+l1".to_string(), new_a.clone());
                changed = true;
            }
        }
    }
    changed
}

/// v9 migration: safe first-run gyro activation. v8 defaulted `gyro_activation`
/// to `Always` even for users who never enabled gyro aiming, so enabling it
/// after upgrading would move the cursor on any hand movement. Untouched v8
/// configs (gyro disabled, `always`, every other gyro value still default) are
/// switched to hold-L3, which no bundled profile binds. Enabled gyro aiming and
/// any customized gyro settings are preserved as-is.
fn migrate_gyro_v9(cfg: &mut ConfigV2) -> bool {
    let d = BaseSettings::default();
    let b = &mut cfg.base;
    let untouched = !b.gyro_enabled
        && b.gyro_activation == GyroActivation::Always
        && b.gyro_sensitivity == d.gyro_sensitivity
        && b.gyro_deadzone == d.gyro_deadzone
        && b.gyro_smoothing_ms == d.gyro_smoothing_ms
        && b.gyro_smooth_threshold == d.gyro_smooth_threshold
        && b.gyro_accel_strength == d.gyro_accel_strength
        && b.gyro_accel_max == d.gyro_accel_max
        && b.gyro_accel_ref == d.gyro_accel_ref
        && b.gyro_accel_exp == d.gyro_accel_exp
        && !b.gyro_invert_x
        && !b.gyro_invert_y;
    if untouched {
        b.gyro_activation = GyroActivation::L3;
        true
    } else {
        false
    }
}

fn load_from_path(path: &Path) -> (ConfigV2, Option<String>) {
    match fs::read_to_string(path) {
        Ok(text) => {
            let value: serde_json::Value = match serde_json::from_str(&text) {
                Ok(v) => v,
                Err(e) => {
                    let backup = path.with_extension("json.bad");
                    let _ = fs::copy(path, &backup);
                    return (
                        ConfigV2::default(),
                        Some(format!(
                            "Файл настроек повреждён ({e}); используются значения по умолчанию. Копия: {}",
                            backup.display()
                        )),
                    );
                }
            };
            if let Some(mut legacy) = legacy_migrate(&value) {
                log::info("Обнаружен конфиг v1: настройки перенесены в профиль «Рабочий стол»");
                // A migrated legacy config is an existing installation: keep
                // the full (advanced) UI it had before.
                legacy.app.ui_mode = UiMode::Advanced;
                // Persist the migrated config (the old v1 file is kept in backups\)
                // so the legacy file is not re-migrated on every launch.
                let _ = save_settings_at(path, &legacy);
                return (legacy, None);
            }
            let old_schema = value.get("schema_version").and_then(|v| v.as_u64()).unwrap_or(0);
            match serde_json::from_value::<ConfigV2>(value) {
                Ok(c) => {
                    let mut c = c.clamped();
                    if old_schema < SCHEMA_VERSION as u64 {
                        let mut changed = false;
                        if old_schema < 3 && migrate_presets_v3(&mut c) {
                            changed = true;
                        }
                        if old_schema < 4 && migrate_layout_v4(&mut c) {
                            changed = true;
                        }
                        if old_schema < 6 && migrate_desktop_v6(&mut c) {
                            changed = true;
                        }
                        if old_schema < 7 {
                            // Existing installations keep the full (advanced)
                            // UI; only brand-new configs start in Simple mode.
                            c.app.ui_mode = UiMode::Advanced;
                        }
                        if old_schema < 9 && migrate_gyro_v9(&mut c) {
                            changed = true;
                        }
                        if old_schema < 10 {
                            // 0.2.8: auto-update was on by default in all older
                            // configs, which made the PIN prompt appear right
                            // after launch when a release was published. Make
                            // it an explicit opt-in (once; re-enabling later
                            // saves a newer schema and is preserved).
                            c.app.auto_update = false;
                            c.app.hide_pin_from_capture = false;
                        }
                        if old_schema < 11 {
                            // 0.2.9: PIN confirmation becomes the user's choice
                            // and is off by default. 0.2.8 had it on by default,
                            // so reset it once; explicit re-enable in v11 stays.
                            c.app.update_pin_required = false;
                        }
                        c.schema_version = SCHEMA_VERSION;
                        let _ = save_settings_at(path, &c);
                        if changed {
                            log::info("Настройки обновлены: добавлены готовые пресеты и новая раскладка кнопок");
                        }
                    }
                    (c, None)
                }
                Err(e) => {
                    let backup = path.with_extension("json.bad");
                    let _ = fs::copy(path, &backup);
                    (
                        ConfigV2::default(),
                        Some(format!(
                            "Файл настроек не подходит ({e}); используются значения по умолчанию. Копия: {}",
                            backup.display()
                        )),
                    )
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // Try legacy v1 location once.
            if let Ok(appdata) = std::env::var("APPDATA") {
                let legacy_path = PathBuf::from(appdata).join("DualSenseMouse").join("config.json");
                if legacy_path.is_file() {
                    let (cfg, notice) = load_from_path(&legacy_path);
                    if notice.is_none() {
                        log::info(format!("Миграция из {}", legacy_path.display()));
                        return (cfg, None);
                    }
                }
            }
            (ConfigV2::default(), None)
        }
        Err(e) => (
            ConfigV2::default(),
            Some(format!(
                "Не удалось прочитать настройки ({e}); используются значения по умолчанию."
            )),
        ),
    }
}

/// Load config (migrating v1 if needed) and choose the effective path.
pub fn load_settings() -> (ConfigV2, PathBuf, Option<String>) {
    let path = config_path();
    let (cfg, notice) = load_from_path(&path);
    (cfg, path, notice)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("dsm_test_{tag}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn save_and_load_roundtrip() {
        let d = temp_dir("rt");
        let p = d.join("config.json");
        let mut cfg = ConfigV2::default();
        cfg.overlay.width = 91;
        cfg.profiles[0].name = "Мой стол".into();
        save_settings_at(&p, &cfg).unwrap();
        let (loaded, notice) = load_from_path(&p);
        assert!(notice.is_none());
        assert_eq!(loaded.overlay.width, 91);
        assert_eq!(loaded.profiles[0].name, "Мой стол");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn legacy_v1_is_migrated() {
        let d = temp_dir("legacy");
        let p = d.join("config.json");
        fs::write(
            &p,
            r#"{"stick_speed": 2222.0, "down_chord_action": "minimize", "cursor_mode": "relative"}"#,
        )
        .unwrap();
        let (cfg, notice) = load_from_path(&p);
        assert!(notice.is_none());
        assert_eq!(cfg.base.stick_speed, 2222.0);
        assert_eq!(cfg.base.cursor_mode, CursorModeV2::Relative);
        assert_eq!(
            cfg.find_profile("desktop").unwrap().bindings["square+dpad_down"],
            Action::system("minimize_window")
        );
        // The migrated v1 config is persisted as current schema (old file backed up).
        let saved: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(saved["schema_version"], 11);
        assert_eq!(saved["app"]["ui_mode"], "advanced", "migrated configs stay in Advanced mode");
        assert_eq!(
            cfg.find_profile("desktop").unwrap().binding("circle"),
            Action::mouse(MouseButtonName::Right, MouseMode::Hold)
        );
        assert_eq!(cfg.find_profile("desktop").unwrap().binding("triangle"), Action::key(0x1B, &[]));
        assert!(d.join("backups").read_dir().map(|mut rd| rd.next().is_some()).unwrap_or(false));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn v4_config_gets_v5_and_v6_defaults_without_touching_bindings() {
        let d = temp_dir("v4v6");
        let p = d.join("config.json");
        let mut cfg = ConfigV2::default();
        cfg.schema_version = 4;
        let mut value = serde_json::to_value(&cfg).unwrap();
        // Simulate a schema-v4 file: no input_tester, no doom, no scroll.h_mode.
        value.as_object_mut().unwrap().remove("input_tester");
        value.as_object_mut().unwrap().remove("doom");
        for prof in value["profiles"].as_array_mut().unwrap() {
            if let Some(sc) = prof.get_mut("scroll").and_then(|s| s.as_object_mut()) {
                sc.remove("h_mode");
            }
        }
        fs::write(&p, serde_json::to_string(&value).unwrap()).unwrap();
        let (loaded, notice) = load_from_path(&p);
        assert!(notice.is_none());
        assert!(!loaded.input_tester.visible);
        assert_eq!(loaded.input_tester.opacity, 80);
        assert!(loaded.input_tester.x.is_none());
        assert_eq!(loaded.find_profile("desktop").unwrap().scroll.h_mode, HWheelMode::Native);
        assert_eq!(loaded.find_profile("browser").unwrap().scroll.h_mode, HWheelMode::Native);
        // New DOOM settings block appears with classic defaults, hidden until found.
        assert_eq!(loaded.doom.layout, "classic");
        assert!(loaded.doom.mouse_enabled);
        assert_eq!(loaded.doom.mouse_sensitivity, 1.0);
        assert!(!loaded.doom.mouse_invert_y);
        assert!(!loaded.doom.discovered);
        assert_eq!(loaded.doom.action_for("cross"), "jump");
        assert_eq!(loaded.doom.action_for("square"), "fire");
        assert_eq!(loaded.doom.action_for("l1"), "prev_weapon");
        assert_eq!(loaded.doom.action_for("r1"), "next_weapon");
        let raw: serde_json::Value = serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(raw["schema_version"], 11);
        assert_eq!(raw["app"]["ui_mode"], "advanced");
        assert_eq!(raw["app"]["mouse_driver"], true);
        assert_eq!(raw["app"]["anticheat_action"], "passive");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn v5_config_migrates_desktop_layout_and_browser_tab_chords_v6() {
        let d = temp_dir("v5v6");
        let p = d.join("config.json");
        let mut cfg = ConfigV2::default();
        cfg.schema_version = 5;
        // Desktop as it looked in v4/v5: ○ = Esc, △ = RMB.
        {
            let desktop = cfg.find_profile_mut("desktop").unwrap();
            desktop.bindings = desktop_bindings();
            desktop.bindings.insert("square+l1".into(), Action::key(0x43, &["ctrl"]));
            // Like the reporter's real v5 config: custom LMB Tap for × and RMB Tap for △.
            desktop.bindings.insert("cross".into(), Action::mouse(MouseButtonName::Left, MouseMode::Tap));
            desktop.bindings.insert("triangle".into(), Action::mouse(MouseButtonName::Right, MouseMode::Tap));
        }
        // Untouched v5 browser preset: bare D-pad ←/→ switch tabs.
        {
            let chrome = cfg.find_profile_mut("chrome").unwrap();
            chrome.bindings = desktop_bindings();
            chrome.bindings.insert("dpad_left".into(), Action::key(0x09, &["ctrl", "shift"]));
            chrome.bindings.insert("dpad_right".into(), Action::key(0x09, &["ctrl"]));
        }
        // A browser with a customised bare D-pad ← binding must keep it.
        {
            let firefox = cfg.find_profile_mut("firefox").unwrap();
            firefox.bindings = desktop_bindings();
            firefox.bindings.insert("dpad_left".into(), Action::key(0x25, &["alt"])); // Alt+Left (Back)
            firefox.bindings.insert("dpad_right".into(), Action::key(0x09, &["ctrl"]));
        }
        // Custom desktop circle/triangle and a second normal profile must stay.
        {
            let telegram = cfg.find_profile_mut("telegram").unwrap();
            telegram.bindings = desktop_bindings();
            telegram.bindings.insert("circle".into(), Action::key(0x54, &[]));
            telegram.bindings.insert("triangle".into(), Action::key(0x1B, &[]));
        }
        let mut value = serde_json::to_value(&cfg).unwrap();
        value.as_object_mut().unwrap().remove("doom");
        fs::write(&p, serde_json::to_string(&value).unwrap()).unwrap();
        let (loaded, notice) = load_from_path(&p);
        assert!(notice.is_none());
        // Desktop got ○ = RMB hold and △ = Esc; the custom × = LMB tap stays.
        let desktop = loaded.find_profile("desktop").unwrap();
        assert_eq!(desktop.binding("circle"), Action::mouse(MouseButtonName::Right, MouseMode::Hold));
        assert_eq!(desktop.binding("triangle"), Action::key(0x1B, &[]));
        assert_eq!(desktop.binding("cross"), Action::mouse(MouseButtonName::Left, MouseMode::Tap));
        // Other profiles keep their v4/v5 face buttons (telegram custom Esc circle intact).
        let telegram = loaded.find_profile("telegram").unwrap();
        assert_eq!(telegram.binding("circle"), Action::key(0x54, &[]));
        assert_eq!(telegram.binding("triangle"), Action::key(0x1B, &[]));
        let discord = loaded.find_profile("discord").unwrap();
        assert_eq!(discord.binding("circle"), Action::key(0x1B, &[]));
        assert_eq!(discord.binding("triangle"), Action::mouse(MouseButtonName::Right, MouseMode::Hold));
        let steam = loaded.find_profile("steam").unwrap();
        assert_eq!(steam.binding("circle"), Action::mouse(MouseButtonName::Right, MouseMode::Tap));
        // Chrome's untouched bare tab switching moved onto the □ layer.
        let chrome = loaded.find_profile("chrome").unwrap();
        assert_eq!(chrome.binding("dpad_left"), Action::Disabled);
        assert_eq!(chrome.binding("dpad_right"), Action::Disabled);
        assert_eq!(chrome.binding("square+dpad_left"), Action::key(0x09, &["ctrl", "shift"]));
        assert_eq!(chrome.binding("square+dpad_right"), Action::key(0x09, &["ctrl"]));
        // Firefox keeps its custom Back on bare D-pad ← but untouched → migrated.
        let firefox = loaded.find_profile("firefox").unwrap();
        assert_eq!(firefox.binding("dpad_left"), Action::key(0x25, &["alt"]));
        assert_eq!(firefox.binding("dpad_right"), Action::Disabled);
        assert_eq!(firefox.binding("square+dpad_right"), Action::key(0x09, &["ctrl"]));
        // Secret stays hidden until discovered; the file is now schema 6 and idempotent.
        assert!(!loaded.doom.discovered);
        let first = fs::read_to_string(&p).unwrap();
        assert!(first.contains("\"schema_version\": 11"));
        assert!(first.contains("\"ui_mode\": \"advanced\""));
        let (again, notice2) = load_from_path(&p);
        assert!(notice2.is_none());
        assert_eq!(again.find_profile("chrome").unwrap().binding("square+dpad_left"), Action::key(0x09, &["ctrl", "shift"]));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn corrupt_config_falls_back_and_keeps_bad_copy() {
        let d = temp_dir("corrupt");
        let p = d.join("config.json");
        fs::write(&p, "{broken").unwrap();
        let (cfg, notice) = load_from_path(&p);
        assert!(notice.is_some());
        assert!(cfg.profiles.len() >= MIN_PROFILES);
        assert!(p.with_extension("json.bad").is_file());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn target_validation_rejects_relative_and_traversal() {
        assert!(validate_target_dir("relative\\dir").is_err());
        assert!(validate_target_dir("C:\\temp\\..\\evil").is_err());
        assert!(validate_target_dir("\\\\server\\share").is_err());
        assert!(validate_target_dir("").is_err());
    }

    #[test]
    fn old_config_gets_presets_but_keeps_custom_slots() {
        let d = temp_dir("presetmig");
        let p = d.join("config.json");
        let mut cfg = ConfigV2::default();
        cfg.schema_version = 2;
        let base = desktop_bindings_v3();
        {
            let discord = cfg.find_profile_mut("discord").unwrap();
            discord.bindings = base.clone();
            discord.bindings.insert("circle".into(), Action::mouse(MouseButtonName::Right, MouseMode::Tap));
            discord.scroll.mode = ScrollMode::Horizontal;
        }
        {
            let chrome = cfg.find_profile_mut("chrome").unwrap();
            chrome.bindings = base.clone();
            chrome.bindings.insert("dpad_up".into(), Action::key(0x77, &[])); // custom F8
            chrome.scroll.mode = ScrollMode::Horizontal;
        }
        fs::write(&p, serde_json::to_string(&cfg).unwrap()).unwrap();
        let (loaded, notice) = load_from_path(&p);
        assert!(notice.is_none());
        let discord = loaded.find_profile("discord").unwrap();
        assert_eq!(discord.binding("r1"), Action::key(0x4B, &["ctrl"]));
        assert_eq!(discord.scroll.mode, ScrollMode::Vertical);
        let chrome = loaded.find_profile("chrome").unwrap();
        assert_eq!(chrome.binding("dpad_up"), Action::key(0x77, &[]), "custom binding must survive migration");
        // Browser tab switching moved to □ + D-pad ←/→ (v6).
        assert_eq!(chrome.binding("dpad_left"), Action::Disabled);
        assert_eq!(chrome.binding("square+dpad_left"), Action::key(0x09, &["ctrl", "shift"]));
        assert_eq!(chrome.binding("square+dpad_right"), Action::key(0x09, &["ctrl"]));
        let raw: serde_json::Value = serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(raw["schema_version"], 11);
        assert_eq!(raw["app"]["ui_mode"], "advanced");
        // Desktop is migrated to the v6 layout (× LMB, ○ RMB, △ Esc).
        assert_eq!(loaded.find_profile("desktop").unwrap().binding("circle"), Action::mouse(MouseButtonName::Right, MouseMode::Hold));
        assert_eq!(loaded.find_profile("desktop").unwrap().binding("triangle"), Action::key(0x1B, &[]));
        assert_eq!(loaded.find_profile("desktop").unwrap().binding("square"), Action::Disabled);
        assert_eq!(loaded.find_profile("desktop").unwrap().binding("square+l1"), Action::key(0x43, &["ctrl"]));
        // Custom Circle stays; the Steam preset's Circle = RMB Tap also stays.
        assert_eq!(discord.binding("circle"), Action::mouse(MouseButtonName::Right, MouseMode::Tap));
        assert_eq!(discord.binding("triangle"), Action::mouse(MouseButtonName::Right, MouseMode::Hold));
        assert_eq!(discord.binding("square"), Action::Disabled);
        assert_eq!(discord.binding("square+l1"), Action::key(0x43, &["ctrl"]));
        let steam = loaded.find_profile("steam").unwrap();
        assert_eq!(steam.binding("circle"), Action::mouse(MouseButtonName::Right, MouseMode::Tap));
        assert_eq!(steam.binding("square"), Action::Disabled);
        assert_eq!(loaded.app.mouse_stick, MouseStick::Left);
        assert!(loaded.app.browser_gestures);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn backups_are_rotated() {
        let d = temp_dir("bak");
        let p = d.join("config.json");
        let cfg = ConfigV2::default();
        for i in 0..8 {
            let mut c = cfg.clone();
            c.overlay.width = 50 + i;
            save_settings_at(&p, &c).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let count = fs::read_dir(d.join("backups")).map(|rd| rd.count()).unwrap_or(0);
        assert!(count <= MAX_BACKUPS, "backups={count}");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn fresh_config_starts_simple_and_v6_migrates_to_advanced() {
        // Brand-new config: Simple UI, driver on, anti-cheat action = Passive.
        let fresh = ConfigV2::default();
        assert_eq!(fresh.schema_version, 11);
        assert_eq!(fresh.app.ui_mode, UiMode::Simple);
        assert!(fresh.app.mouse_driver);
        assert_eq!(fresh.app.anticheat_action, AntiCheatAction::Passive);
        // Wire names used by the web UI and docs.
        assert_eq!(serde_json::to_value(UiMode::Simple).unwrap(), "simple");
        assert_eq!(serde_json::to_value(UiMode::Advanced).unwrap(), "advanced");
        assert_eq!(serde_json::to_value(AntiCheatAction::Passive).unwrap(), "passive");
        assert_eq!(serde_json::to_value(AntiCheatAction::SendInput).unwrap(), "sendinput");
        let parsed: AntiCheatAction = serde_json::from_str("\"sendinput\"").unwrap();
        assert_eq!(parsed, AntiCheatAction::SendInput);

        // A real v6 file (no ui_mode / mouse_driver / anticheat_action fields)
        // migrates to schema 7 as Advanced and keeps every custom binding.
        let d = temp_dir("v6v7");
        let p = d.join("config.json");
        let mut cfg = ConfigV2::default();
        cfg.schema_version = 6;
        cfg.app.ui_mode = UiMode::Advanced;
        {
            let chrome = cfg.find_profile_mut("chrome").unwrap();
            chrome.bindings.insert("dpad_up".into(), Action::key(0x77, &[]));
        }
        let mut value = serde_json::to_value(&cfg).unwrap();
        let app = value["app"].as_object_mut().unwrap();
        app.remove("ui_mode");
        app.remove("mouse_driver");
        app.remove("anticheat_action");
        fs::write(&p, serde_json::to_string(&value).unwrap()).unwrap();
        let (loaded, notice) = load_from_path(&p);
        assert!(notice.is_none());
        assert_eq!(loaded.schema_version, 11);
        assert_eq!(loaded.app.ui_mode, UiMode::Advanced, "existing config must stay advanced");
        assert!(loaded.app.mouse_driver);
        assert_eq!(loaded.app.anticheat_action, AntiCheatAction::Passive);
        assert_eq!(
            loaded.find_profile("chrome").unwrap().binding("dpad_up"),
            Action::key(0x77, &[])
        );
        let saved: serde_json::Value = serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(saved["schema_version"], 11);
        assert_eq!(saved["app"]["ui_mode"], "advanced");
        // Idempotent: a second load keeps everything and does not re-migrate.
        let (again, notice2) = load_from_path(&p);
        assert!(notice2.is_none());
        assert_eq!(again.app.ui_mode, UiMode::Advanced);
        assert_eq!(again.schema_version, 11);

        // An explicit Simple choice in a v7 config survives a reload untouched.
        let mut simple = ConfigV2::default();
        simple.app.ui_mode = UiMode::Simple;
        simple.app.anticheat_action = AntiCheatAction::SendInput;
        simple.app.mouse_driver = false;
        save_settings_at(&p, &simple).unwrap();
        let (reloaded, _) = load_from_path(&p);
        assert_eq!(reloaded.app.ui_mode, UiMode::Simple);
        assert_eq!(reloaded.app.anticheat_action, AntiCheatAction::SendInput);
        assert!(!reloaded.app.mouse_driver);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn clock_palette_defaults_to_auto_and_roundtrips_additively() {
        // rc9.7: additive `app.clock_palette` field (schema stays v11).
        let fresh = ConfigV2::default();
        assert_eq!(fresh.app.clock_palette, ClockPalette::Auto);
        assert!(fresh.app.clock_lean, "unified phosphor lean defaults to on");
        assert_eq!(fresh.app.clock_colors, ClockColors::default(), "custom clock colours default to palette");
        assert_eq!(serde_json::to_value(ClockPalette::Auto).unwrap(), "auto");
        assert_eq!(ClockPalette::Silver.as_str(), "silver");
        assert_eq!(ClockPalette::Green.as_str(), "green");
        assert_eq!(ClockPalette::Amber.as_str(), "amber");
        assert_eq!(ClockPalette::Ice.as_str(), "ice");
        assert_eq!(ClockPalette::Red.as_str(), "red");
        assert_eq!(ClockPalette::Violet.as_str(), "violet");
        assert_eq!(ClockPalette::Sunset.as_str(), "sunset");
        assert_eq!(ClockPalette::Aurora.as_str(), "aurora");
        assert_eq!(serde_json::to_value(ClockPalette::Sunset).unwrap(), "sunset");
        assert_eq!(serde_json::to_value(ClockPalette::Aurora).unwrap(), "aurora");

        let d = temp_dir("clockpal");
        let p = d.join("config.json");
        // Old config without the keys loads as `auto` + lean + empty custom colours and saves with them.
        let mut legacy = ConfigV2::default();
        legacy.overlay.width = 77;
        let mut value = serde_json::to_value(&legacy).unwrap();
        for key in ["clock_palette", "clock_lean", "clock_colors"] {
            value["app"].as_object_mut().unwrap().remove(key);
        }
        fs::write(&p, serde_json::to_string(&value).unwrap()).unwrap();
        let (loaded, notice) = load_from_path(&p);
        assert!(notice.is_none());
        assert_eq!(loaded.schema_version, 11);
        assert_eq!(loaded.app.clock_palette, ClockPalette::Auto);
        assert!(loaded.app.clock_lean);
        assert_eq!(loaded.app.clock_colors, ClockColors::default());
        assert_eq!(loaded.overlay.width, 77);
        save_settings_at(&p, &loaded).unwrap();
        let saved: serde_json::Value = serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(saved["schema_version"], 11);
        assert_eq!(saved["app"]["clock_palette"], "auto");
        assert_eq!(saved["app"]["clock_lean"], true);
        assert_eq!(saved["app"]["clock_colors"]["d0"], "");

        // Explicit palette survives a save/load round trip.
        legacy.app.clock_palette = ClockPalette::Amber;
        save_settings_at(&p, &legacy).unwrap();
        let (reloaded, _) = load_from_path(&p);
        assert_eq!(reloaded.app.clock_palette, ClockPalette::Amber);
        assert_eq!(reloaded.overlay.width, 77);
        let raw: serde_json::Value = serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(raw["app"]["clock_palette"], "amber");
        assert_eq!(ClockPalette::Neon.as_str(), "neon");

        legacy.app.clock_palette = ClockPalette::Neon;
        save_settings_at(&p, &legacy).unwrap();
        let (reloaded_neon, _) = load_from_path(&p);
        assert_eq!(reloaded_neon.app.clock_palette, ClockPalette::Neon);
        assert_eq!(serde_json::to_value(ClockPalette::Neon).unwrap(), "neon");

        // 0.2.11: violet variant, straight/lean, per-digit/label colours roundtrip
        // and sanitize anything that is not #rrggbb.
        let mut tuned = legacy.clone();
        tuned.app.clock_palette = ClockPalette::Violet;
        tuned.app.clock_lean = false;
        tuned.app.clock_colors = ClockColors {
            d0: "#FF00AA".into(),
            d1: "bad".into(),
            d2: "#00C8FF".into(),
            d3: "".into(),
            d4: "#12345".into(),
            d5: "#abcdef".into(),
            separators: "#00c8ff".into(),
            day: "url(javascript:alert(1))".into(),
            date: "#102030".into(),
        };
        save_settings_at(&p, &tuned.clamped()).unwrap();
        let (reloaded_tuned, _) = load_from_path(&p);
        assert_eq!(reloaded_tuned.app.clock_palette, ClockPalette::Violet);
        assert!(!reloaded_tuned.app.clock_lean);
        assert_eq!(reloaded_tuned.app.clock_colors.d0, "#ff00aa");
        assert_eq!(reloaded_tuned.app.clock_colors.d1, "");
        assert_eq!(reloaded_tuned.app.clock_colors.d2, "#00c8ff");
        assert_eq!(reloaded_tuned.app.clock_colors.d4, "");
        assert_eq!(reloaded_tuned.app.clock_colors.d5, "#abcdef");
        assert_eq!(reloaded_tuned.app.clock_colors.separators, "#00c8ff");
        assert_eq!(reloaded_tuned.app.clock_colors.day, "");
        assert_eq!(reloaded_tuned.app.clock_colors.date, "#102030");
        let raw_tuned: serde_json::Value = serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(raw_tuned["app"]["clock_palette"], "violet");
        assert_eq!(raw_tuned["app"]["clock_lean"], false);
        assert_eq!(raw_tuned["app"]["clock_colors"]["d0"], "#ff00aa");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn v7_config_migrates_to_v8_with_gyro_defaults_off() {
        let d = temp_dir("v7v8");
        let p = d.join("config.json");
        let mut cfg = ConfigV2::default();
        cfg.schema_version = 7;
        cfg.base.stick_speed = 1777.0;
        cfg.app.ui_mode = UiMode::Simple;
        let mut value = serde_json::to_value(&cfg).unwrap();
        // A real v7 base block has no gyro keys at all.
        let base = value["base"].as_object_mut().unwrap();
        for k in [
            "gyro_enabled",
            "gyro_activation",
            "gyro_sensitivity",
            "gyro_deadzone",
            "gyro_smoothing_ms",
            "gyro_smooth_threshold",
            "gyro_accel_strength",
            "gyro_accel_max",
            "gyro_accel_ref",
            "gyro_accel_exp",
            "gyro_invert_x",
            "gyro_invert_y",
        ] {
            assert!(base.remove(k).is_some(), "default config must serialize {k}");
        }
        fs::write(&p, serde_json::to_string(&value).unwrap()).unwrap();
        let (loaded, notice) = load_from_path(&p);
        assert!(notice.is_none());
        assert_eq!(loaded.schema_version, 11);
        assert_eq!(loaded.base.stick_speed, 1777.0);
        assert_eq!(loaded.app.ui_mode, UiMode::Simple, "v7 Simple choice survives v9");
        // Gyro aiming is opt-in: old configs must never start moving the cursor.
        assert!(!loaded.base.gyro_enabled);
        // Safe first-run activation: hold L3, not always-on.
        assert_eq!(loaded.base.gyro_activation, GyroActivation::L3);
        assert_eq!(loaded.base.gyro_sensitivity, 12.0);
        assert_eq!(loaded.base.gyro_deadzone, 0.4);
        assert_eq!(loaded.base.gyro_smoothing_ms, 25.0);
        assert_eq!(loaded.base.gyro_smooth_threshold, 8.0);
        assert_eq!(loaded.base.gyro_accel_strength, 0.5);
        assert_eq!(loaded.base.gyro_accel_max, 2.0);
        assert_eq!(loaded.base.gyro_accel_ref, 80.0);
        assert_eq!(loaded.base.gyro_accel_exp, 1.3);
        assert!(!loaded.base.gyro_invert_x && !loaded.base.gyro_invert_y);
        let saved: serde_json::Value = serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(saved["schema_version"], 11);
        assert_eq!(saved["base"]["gyro_enabled"], false);
        assert_eq!(saved["base"]["gyro_activation"], "l3");

        // Clamping protects the engine from absurd persisted values.
        let mut bad = ConfigV2::default();
        bad.base.gyro_sensitivity = 99999.0;
        bad.base.gyro_deadzone = -5.0;
        bad.base.gyro_smoothing_ms = 9999.0;
        bad.base.gyro_smooth_threshold = -1.0;
        bad.base.gyro_accel_strength = -2.0;
        bad.base.gyro_accel_max = 0.1;
        bad.base.gyro_accel_ref = 0.0;
        bad.base.gyro_accel_exp = 99.0;
        let clean = bad.clamped();
        assert_eq!(clean.base.gyro_sensitivity, 200.0);
        assert_eq!(clean.base.gyro_deadzone, 0.0);
        assert_eq!(clean.base.gyro_smoothing_ms, 250.0);
        assert_eq!(clean.base.gyro_smooth_threshold, 0.0);
        assert_eq!(clean.base.gyro_accel_strength, 0.0);
        assert_eq!(clean.base.gyro_accel_max, 1.0);
        assert_eq!(clean.base.gyro_accel_ref, 10.0);
        assert_eq!(clean.base.gyro_accel_exp, 3.0);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn v8_config_migrates_untouched_gyro_activation_to_hold_l3() {
        let d = temp_dir("v8v9");
        let p = d.join("config.json");

        // Untouched v8 config: gyro off, activation "always", all other gyro
        // values default -> migrated to hold-L3 so first enable is safe.
        let mut untouched = ConfigV2::default();
        untouched.schema_version = 8;
        untouched.base.gyro_enabled = false;
        untouched.base.gyro_activation = GyroActivation::Always;
        fs::write(&p, serde_json::to_string(&untouched).unwrap()).unwrap();
        let (loaded, notice) = load_from_path(&p);
        assert!(notice.is_none());
        assert_eq!(loaded.schema_version, 11);
        assert_eq!(loaded.base.gyro_activation, GyroActivation::L3);
        let saved: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(saved["schema_version"], 11);
        assert_eq!(saved["base"]["gyro_activation"], "l3");

        // Enabled gyro aiming keeps the user's always-on choice.
        let mut enabled = ConfigV2::default();
        enabled.schema_version = 8;
        enabled.base.gyro_enabled = true;
        enabled.base.gyro_activation = GyroActivation::Always;
        fs::write(&p, serde_json::to_string(&enabled).unwrap()).unwrap();
        let (loaded, _) = load_from_path(&p);
        assert_eq!(loaded.schema_version, 11);
        assert!(loaded.base.gyro_enabled);
        assert_eq!(loaded.base.gyro_activation, GyroActivation::Always);

        // Disabled but customized gyro settings keep activation as configured.
        let mut custom = ConfigV2::default();
        custom.schema_version = 8;
        custom.base.gyro_enabled = false;
        custom.base.gyro_activation = GyroActivation::Always;
        custom.base.gyro_sensitivity = 18.0;
        fs::write(&p, serde_json::to_string(&custom).unwrap()).unwrap();
        let (loaded, _) = load_from_path(&p);
        assert_eq!(loaded.schema_version, 11);
        assert_eq!(loaded.base.gyro_activation, GyroActivation::Always);
        assert_eq!(loaded.base.gyro_sensitivity, 18.0);

        // A brand-new config starts with hold-L3 too.
        assert_eq!(
            ConfigV2::default().base.gyro_activation,
            GyroActivation::L3
        );
        let _ = fs::remove_dir_all(&d);
    }
    #[test]
    fn v9_config_turns_auto_update_and_pin_off_and_keeps_explicit_reenable() {
        let d = temp_dir("v9v11");
        let p = d.join("config.json");
        let mut cfg = ConfigV2::default();
        cfg.schema_version = 9;
        cfg.app.auto_update = true;
        cfg.app.hide_pin_from_capture = true;
        cfg.app.update_pin_required = true;
        fs::write(&p, serde_json::to_string(&cfg).unwrap()).unwrap();
        let (loaded, notice) = load_from_path(&p);
        assert!(notice.is_none());
        assert_eq!(loaded.schema_version, 11);
        assert!(!loaded.app.auto_update, "auto-update becomes explicit opt-in");
        assert!(!loaded.app.hide_pin_from_capture, "capture exclusion is opt-in too");
        assert!(!loaded.app.update_pin_required, "PIN confirmation is off by default since 0.2.9");
        let saved: serde_json::Value = serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(saved["schema_version"], 11);
        assert_eq!(saved["app"]["auto_update"], false);
        assert_eq!(saved["app"]["update_pin_required"], false);
        // The user can explicitly re-enable everything in schema v11; reload preserves it.
        let mut reenabled = loaded.clone();
        reenabled.app.auto_update = true;
        reenabled.app.hide_pin_from_capture = true;
        reenabled.app.update_pin_required = true;
        save_settings_at(&p, &reenabled).unwrap();
        let (again, _) = load_from_path(&p);
        assert!(again.app.auto_update);
        assert!(again.app.hide_pin_from_capture);
        assert!(again.app.update_pin_required);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn v10_config_keeps_explicit_auto_update_but_turns_pin_off_once() {
        let d = temp_dir("v10v11");
        let p = d.join("config.json");
        let mut cfg = ConfigV2::default();
        cfg.schema_version = 10;
        // In 0.2.8 auto_update was already opt-in, but update_pin_required was
        // still on by default (and got persisted on migration/creation).
        cfg.app.auto_update = true;
        cfg.app.update_pin_required = true;
        fs::write(&p, serde_json::to_string(&cfg).unwrap()).unwrap();
        let (loaded, notice) = load_from_path(&p);
        assert!(notice.is_none());
        assert_eq!(loaded.schema_version, 11);
        assert!(loaded.app.auto_update, "explicit 0.2.8 auto_update choice survives");
        assert!(!loaded.app.update_pin_required, "PIN confirmation resets to off by default once");
        let mut reenabled = loaded.clone();
        reenabled.app.update_pin_required = true;
        save_settings_at(&p, &reenabled).unwrap();
        let (again, _) = load_from_path(&p);
        assert!(again.app.update_pin_required);
        let _ = fs::remove_dir_all(&d);
    }
}
