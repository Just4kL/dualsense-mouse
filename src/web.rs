//! Local HTTP server for the NuPhy-style web UI. Loopback only, random port,
//! 256-bit bearer token (fragment URL -> X-DSM-Token header), Host/Origin
//! checks, CSP, strict request limits. Static UI assets live on disk in the
//! cache folder and are held in memory only while the UI is in use.

use crate::log;
use crate::memtrim;
use crate::model::*;
use crate::state::{MemoryInfo, Shared, TargetInfo};
use crate::v2config;
use crate::win;
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows_sys::Win32::System::SystemInformation::GetTickCount64;

const INDEX_HTML: &str = include_str!("ui/index.html");
const STYLE_CSS: &str = include_str!("ui/style.css");
const APP_JS: &str = include_str!("ui/app.js");
const THEME_EARLY_JS: &str = include_str!("ui/theme-early.js");
const I18N_EN_JS: &str = include_str!("ui/i18n-en.js");
const I18N_JS: &str = include_str!("ui/i18n.js");
const CREDIT_SPLASH_SVG: &str = include_str!("../assets/credit-splash.svg");
const APP_ICO: &[u8] = include_bytes!("../installer/assets/dsm.ico");
const DS_REF_PNG: &[u8] = include_bytes!("../assets/dualsense-reference.png");
const DS_XB_PNG: &[u8] = include_bytes!("../assets/xbox-reference.png");
const ELECTRONIKA_JS: &str = include_str!("ui/electronika.js");
const ELECTRONIKA_GAMES_JS: &str = include_str!("ui/electronika-games.js");
const ELECTRONIKA_CSS: &str = include_str!("ui/electronika.css");
const SKINS_CSS: &str = include_str!("ui/skins.css");
const SKINS_JS: &str = include_str!("ui/skins.js");
const SKINS_RENDERER_JS: &str = include_str!("ui/skins-renderer.js");
const PS_SHELL_CSS: &str = include_str!("ui/ps-shell.css");
const PS_SHELL_JS: &str = include_str!("ui/ps-shell.js");

const MAX_HEADER_BYTES: usize = 32 * 1024;
const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;
/// 0.2.11: raw WAV/MIDI uploads for `POST /api/audio/load` (bounded; core
/// `AudioService` enforces its own 16 MiB/120 s limits).
const MAX_AUDIO_BODY_BYTES: usize = crate::audio_service::MAX_AUDIO_SOURCE_BYTES;
/// 0.2.11: raw GIF/SVG/JPEG/PNG upload for `POST /api/wallpaper/custom`.
const MAX_WALLPAPER_BODY_BYTES: usize = crate::wallpaper::MAX_CUSTOM_BYTES;
/// 0.2.12: raw skin ZIP package upload for `POST /api/skins/import`.
const MAX_SKIN_BODY_BYTES: usize = crate::skins::MAX_SKIN_ZIP_BYTES;
const IO_TIMEOUT: Duration = Duration::from_secs(6);
/// Bounded thread/connection budget: a local process cannot exhaust threads by
/// opening many slow or streaming loopback connections.
const MAX_HTTP_CONNECTIONS: usize = 48;
const MAX_STREAM_CLIENTS: usize = 4;
static STREAM_CLIENTS: AtomicUsize = AtomicUsize::new(0);

fn try_acquire_stream_slot() -> bool {
    let mut cur = STREAM_CLIENTS.load(Ordering::Acquire);
    loop {
        if cur >= MAX_STREAM_CLIENTS {
            return false;
        }
        match STREAM_CLIENTS.compare_exchange_weak(
            cur,
            cur + 1,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => return true,
            Err(actual) => cur = actual,
        }
    }
}

#[derive(Clone)]
struct WebInfo {
    port: u16,
    token: String,
}

static WEB_INFO: OnceLock<WebInfo> = OnceLock::new();
static UI_CACHE: OnceLock<Mutex<HashMap<&'static str, Arc<Vec<u8>>>>> = OnceLock::new();
/// Dev/QA-only link override, active solely when DSM_TEST_HOOKS=1 is set in the
/// environment before launch. Lets automated UI tests inject connection and
/// live-input transitions without physically unplugging the controller.
static DEV_LINK: OnceLock<Mutex<Option<Value>>> = OnceLock::new();

fn dev_hooks_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var("DSM_TEST_HOOKS").map(|v| v == "1").unwrap_or(false))
}

/// Streaming cadence for `/api/stream`: live input is written at ~60 Hz while
/// it changes; the heavier display/save snapshot is refreshed at ~10 Hz. A
/// heartbeat lets a closed tab be noticed quickly.
const STREAM_TICK: Duration = Duration::from_millis(16);
const STREAM_FULL_INTERVAL: Duration = Duration::from_millis(100);
const STREAM_HEARTBEAT: Duration = Duration::from_millis(280);

/// Drop in-memory copies of UI assets (called by the memory trimmer and when
/// the last browser tab has gone). Files stay on disk and are re-read lazily.
pub fn drop_ui_cache() {
    if let Some(cache) = UI_CACHE.get() {
        if let Ok(mut g) = cache.lock() {
            g.clear();
            g.shrink_to_fit();
        }
    }
}

fn embedded_asset(name: &str) -> Option<&'static str> {
    match name {
        "index.html" => Some(INDEX_HTML),
        "style.css" => Some(STYLE_CSS),
        "app.js" => Some(APP_JS),
        "theme-early.js" => Some(THEME_EARLY_JS),
        "i18n-en.js" => Some(I18N_EN_JS),
        "i18n.js" => Some(I18N_JS),
        "credit-splash.svg" => Some(CREDIT_SPLASH_SVG),
        "electronika.css" => Some(ELECTRONIKA_CSS),
        "electronika.js" => Some(ELECTRONIKA_JS),
        "electronika-games.js" => Some(ELECTRONIKA_GAMES_JS),
        "skins.css" => Some(SKINS_CSS),
        "skins.js" => Some(SKINS_JS),
        "skins-renderer.js" => Some(SKINS_RENDERER_JS),
        "ps-shell.css" => Some(PS_SHELL_CSS),
        "ps-shell.js" => Some(PS_SHELL_JS),
        _ => None,
    }
}

fn asset(name: &'static str) -> Option<Arc<Vec<u8>>> {
    let cache = UI_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(g) = cache.lock() {
        if let Some(v) = g.get(name) {
            return Some(v.clone());
        }
    }
    let embedded = embedded_asset(name)?;
    let dir = v2config::cache_dir().join("ui");
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join(name);
    // Spill the asset to disk once and refresh it whenever the embedded UI
    // changed. Comparing the bytes prevents a stale cache from an older build
    // from being served forever just because its size was non-zero.
    let same = std::fs::read(&path)
        .map(|disk| disk == embedded.as_bytes())
        .unwrap_or(false);
    if !same {
        let _ = std::fs::write(&path, embedded.as_bytes());
    }
    let bytes = std::fs::read(&path).unwrap_or_else(|_| embedded.as_bytes().to_vec());
    let arc = Arc::new(bytes);
    if let Ok(mut g) = cache.lock() {
        g.insert(name, arc.clone());
    }
    Some(arc)
}

fn random_token() -> Result<String, String> {
    use windows_sys::Win32::Security::Cryptography::{
        BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG,
    };
    let mut buf = [0u8; 32];
    let status = unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            buf.as_mut_ptr(),
            buf.len() as u32,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    if status != 0 {
        // Fail closed: a predictable bearer token would defeat the loopback
        // API protection, so do not start the web server without CSPRNG.
        return Err(format!("BCryptGenRandom: код 0x{:08X}", status as u32));
    }
    Ok(buf.iter().map(|b| format!("{b:02x}")).collect())
}

pub fn open_in_browser() {
    open_in_browser_to(None);
}

/// Open the loopback web UI in the default browser. `view` is an optional
/// deep-link destination (only `[A-Za-z0-9_-]`, up to 24 chars), e.g.
/// `Some("updates")` for the update notification / tray menu.
pub fn open_in_browser_to(view: Option<&str>) {
    match WEB_INFO.get() {
        Some(info) => {
            let mut url = format!("http://127.0.0.1:{}/#t={}", info.port, info.token);
            if let Some(v) = view {
                let safe: String = v
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                    .take(24)
                    .collect();
                if !safe.is_empty() {
                    url.push_str("&go=");
                    url.push_str(&safe);
                }
            }
            if win::shell_open(&url) {
                log::info("Веб-интерфейс открыт в браузере");
            } else {
                log::warn("Не удалось открыть браузер для веб-интерфейса");
            }
        }
        None => log::warn("Веб-сервер ещё не запущен"),
    }
}

/// Start the loopback HTTP server (non-blocking; spawns its own threads).
pub fn start(shared: Arc<Shared>) -> Result<(), String> {
    let listener = TcpListener::bind(("127.0.0.1", 0u16)).map_err(|e| format!("Не удалось занять локальный порт: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let token = random_token()?;
    let _ = WEB_INFO.set(WebInfo { port, token: token.clone() });
    // Test hook: allows automated smoke tests to discover the ephemeral URL.
    // Only active together with DSM_TEST_HOOKS=1; never writes the bearer
    // token to disk in normal builds/runs.
    if dev_hooks_enabled() {
        if let Ok(path) = std::env::var("DSM_TEST_URL_FILE") {
            let _ = std::fs::write(
                path,
                format!("http://127.0.0.1:{port}/#t={token}\n"),
            );
        }
    }
    let sh = shared.clone();
    std::thread::Builder::new()
        .name("dsm-http".into())
        .stack_size(128 * 1024)
        .spawn(move || {
            let _ = listener.set_nonblocking(true);
            let mut conn_id = 0u64;
            while sh.running.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _addr)) => {
                        conn_id += 1;
                        let sh2 = sh.clone();
                        let tok2 = token.clone();
                        let _ = std::thread::Builder::new()
                            .name(format!("dsm-web{conn_id}"))
                            .stack_size(192 * 1024)
                            .spawn(move || {
                                let _ = stream.set_nonblocking(false);
                                let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
                                let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
                                handle_conn(stream, sh2, port, tok2);
                            });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(25));
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(80)),
                }
            }
            log::info("HTTP-сервер остановлен");
        })
        .map_err(|e| format!("Не удалось запустить поток HTTP-сервера: {e}"))?;
    Ok(())
}

// ---------------------------------------------------------------------------
// JSON builders
// ---------------------------------------------------------------------------

fn target_json(t: &Option<TargetInfo>) -> Value {
    match t {
        Some(t) => json!({
            "exe": t.exe,
            "title": t.title,
            "pid": t.pid,
        }),
        None => Value::Null,
    }
}

fn save_json(shared: &Shared) -> Value {
    let s = shared.save.lock().ok();
    match s.as_deref() {
        Some(s) => json!({
            "status": s.status,
            "at": s.at,
            "path": s.path.to_string_lossy(),
            "default_path": v2config::default_config_path().to_string_lossy(),
            "error": s.error,
        }),
        None => json!({
            "status": "error", "at": null,
            "path": v2config::default_config_path().to_string_lossy(),
            "default_path": v2config::default_config_path().to_string_lossy(),
            "error": "Состояние сохранения недоступно",
        }),
    }
}

fn memory_json(m: &MemoryInfo) -> Value {
    json!({ "working_set": m.working_set, "private": m.private })
}

fn battery_json(shared: &Shared) -> (bool, Value, Value, bool, Value, bool, Value, Value) {
    use crate::dualsense::{BatteryState, ControllerKind, Transport};
    let l = shared.live.lock().ok();
    let Some(l) = l else {
        return (
            false,
            Value::Null,
            json!("usb"),
            false,
            Value::Null,
            false,
            json!(ControllerKind::DualSense.name()),
            json!(ControllerKind::DualSense.as_str()),
        );
    };
    let transport = match l.transport {
        Transport::Bluetooth => "bluetooth",
        Transport::Usb => "usb",
    };
    let battery = match l.battery {
        Some(b) => {
            let state = match b.state {
                BatteryState::Charging => "charging",
                BatteryState::Charged => "charged",
                BatteryState::Discharging => "discharging",
                BatteryState::Unknown => "unknown",
            };
            json!({ "percent": b.percent, "state": state })
        }
        None => Value::Null,
    };
    (
        l.connected,
        battery,
        json!(transport),
        l.full_mode,
        json!(l.error),
        l.has_state,
        json!(l.state.kind.name()),
        json!(l.state.kind.as_str()),
    )
}

fn doom_json(shared: &Shared) -> Value {
    let Some(d) = shared.doom.lock().ok() else {
        return json!({"phase":"idle","alive":false,"suspended":false,"saves":[],"ready_remaining_ms":0,"last_error":null});
    };
    let now = Instant::now();
    let remaining = d
        .ready_until
        .and_then(|u| u.checked_duration_since(now))
        .map(|dur| dur.as_millis() as u64)
        .unwrap_or(0);
    json!({
        "phase": d.phase,
        "alive": d.is_alive(),
        "suspended": d.suspended,
        "saves": d.saves,
        "ready_remaining_ms": if d.phase == "ready" { remaining } else { 0 },
        "last_error": d.last_error,
    })
}

fn pad_mode_json(shared: &Shared) -> Value {
    let hid = shared.live.lock().map(|l| (
        l.connected, l.state.kind, l.hw_vid, l.hw_pid,
        l.hw_product.clone(), l.hw_inf.clone(), l.hw_service.clone(),
    )).unwrap_or((false, crate::dualsense::ControllerKind::DualSense, 0, 0, String::new(), String::new(), String::new()));
    let p = shared.effective_pad_plan();
    let cfg = shared.cfg_arc();
    json!({
        "effective": crate::pad_mode::shape_str(p.shape),
        "configured_shape": crate::pad_mode::shape_str(cfg.app.pad_shape),
        "auto_mode": p.auto_mode,
        "configured_auto": cfg.app.pad_auto_mode,
        "remember_choice": cfg.app.pad_remember_choice,
        "source": p.source,
        "touchpad_enabled": p.touchpad_enabled,
        "hid": {
            "connected": hid.0,
            "kind": hid.1.as_str(),
            "name": hid.1.name(),
            "vid": if hid.2 != 0 { crate::hw_info::hex4(hid.2) } else { String::new() },
            "pid": if hid.3 != 0 { crate::hw_info::hex4(hid.3) } else { String::new() },
            "product": hid.4,
            "inf": hid.5,
            "service": hid.6,
        },
        "bridge": {
            "enabled": p.bridge_enabled,
            "layout": crate::pad_mode::bridge_layout_str(p.bridge_emulation),
        },
    })
}

fn overlay_geo_json(shared: &Shared) -> Value {
    let cfg = shared.cfg_arc();
    let ov = &cfg.overlay;
    let w = crate::overlay::overlay_width(ov.width);
    let (gx, _gy, _gw, gh) = crate::overlay::overlay_geometry(ov.width, ov.x, ov.y);
    let (pl, _pt, pr, _pb) = crate::overlay::work_area_for_point(0, 0, true);
    let (vx, _vy, vw, _vh) = win::virtual_screen();
    json!({
        "vx": vx, "vw": vw.max(1),
        "pl": pl, "pr": pr,
        "gx": gx, "w": w.max(1), "h": gh.max(1),
    })
}

fn display_json(shared: &Shared) -> Value {
    let rt = shared.runtime.lock().ok().map(|r| r.clone()).unwrap_or_default();
    let (connected, battery, transport, full_mode, error, has_state, controller_name, controller_kind) =
        battery_json(shared);
    let ac = shared.anti_cheat.lock().ok().map(|a| a.clone()).unwrap_or_default();
    let ib = shared
        .input_backend
        .lock()
        .ok()
        .map(|b| b.clone())
        .unwrap_or_default();
    let memory = shared.memory.lock().ok().map(|m| *m).unwrap_or_default();
    let secure_desktop = shared.secure_desktop.load(Ordering::Relaxed);
    let electronika_capture = crate::state::electronika_capture_active(
        shared.electronika_capture_until.load(Ordering::Relaxed),
        unsafe { GetTickCount64() },
    );
    let elevated_foreground = shared.elevated_foreground.load(Ordering::Relaxed);
    let send_failed = shared.inject_blocked.load(Ordering::Relaxed);
    let inject_error = shared.inject_error.load(Ordering::Relaxed);
    let inject_reason = if secure_desktop {
        "secure_desktop"
    } else if elevated_foreground {
        "elevated_foreground"
    } else if send_failed {
        "send_error"
    } else {
        "none"
    };
    // A brief block is also reported just after it ended (e.g. the user
    // switched away from an elevated window before the UI refreshed), so the
    // UI can explain what happened instead of silently missing it.
    let inject_recent = shared.inject_notice.lock().ok().and_then(|n| n.clone()).and_then(|n| {
        let age_ms = n.at.elapsed().as_millis() as u64;
        if age_ms <= 8000 && n.reason != inject_reason {
            Some(json!({ "reason": n.reason, "age_ms": age_ms }))
        } else {
            None
        }
    });
    let mut out = json!({
        "mode": rt.mode.as_str(),
        "reason": rt.reason,
        "active_profile": rt.active_profile,
        "active_profile_name": rt.active_profile_name,
        "manual": rt.manual,
        "cursor": target_json(&rt.cursor_target),
        "foreground": target_json(&rt.foreground_target),
        "connected": connected,
        "has_state": has_state,
        "controller_name": controller_name,
        "controller_kind": controller_kind,
        "transport": transport,
        "battery": battery,
        "full_mode": full_mode,
        "error": error,
        "anti_cheat": {
            "passive": ac.passive,
            "active": ac.active,
            "scan_ok": ac.scan_ok,
            "rules_version": ac.rules_version,
            "detected": ac.detected,
            "detections": ac.detections,
        },
        "input_backend": ib.active,
        "input_backend_reason": ib.reason,
        "mouse_driver": {
            "state": ib.driver_state,
            "pref": ib.pref,
            "version": ib.driver_version,
            "error": ib.driver_error,
            "mock": ib.mock,
            "sends": shared.driver_mock_sends.load(Ordering::Relaxed),
            "gamepad_supported": ib.driver_version.map(|v| v >= 2).unwrap_or(false),
            "gamepad_sends": shared.driver_gamepad_sends.load(Ordering::Relaxed),
            "gamepad_last": gamepad_last_json(shared),
        },
        "sendinput_mouse_calls": shared.sendinput_mouse_calls.load(Ordering::Relaxed),
        "ui_focused": shared.ui_focused(),
        "memory": memory_json(&memory),
        "enabled": shared.enabled.load(Ordering::Relaxed),
        "dry_run": shared.dry_run,
        "stored_mode": rt.target_is_game,
        "inject_blocked": secure_desktop || elevated_foreground || send_failed,
        "secure_desktop": secure_desktop,
        "elevated_foreground": elevated_foreground,
        "send_failed": send_failed,
        "inject_error": inject_error,
        "inject_reason": inject_reason,
        "inject_recent": inject_recent,
        "self_elevated": shared.self_elevated.load(Ordering::Relaxed),
        "tester_move_remaining_ms": shared.tester_move_remaining().map(|d| d.as_millis() as u64).unwrap_or(0),
        "tester_drag_active": shared.tester_drag_snapshot().active,
        "doom": doom_json(shared),
        "extensions": crate::extensions::list_json(shared),
        "updates": crate::updater::json(shared),
        "energy": energy_json(shared),
        "game_haptics": crate::game_feedback::status_json(shared),
        "cfg_seq": shared.cfg_seq(),
    });
    // Inserted after json! (the macro is already at serde_json's recursion
    // limit for this large object): RC9.5 Electronika capture flag and RC9.6
    // legacy-gamepad emulation / force-feedback status.
    let ffb_packed = shared.ffb_rumble.load(Ordering::Relaxed);
    let emulation = shared
        .cfg_arc()
        .app
        .legacy_gamepad_emulation
        .as_str();
    if let Some(obj) = out.as_object_mut() {
        obj.insert("electronika_capture".into(), json!(electronika_capture));
        obj.insert("pad_mode".into(), pad_mode_json(shared));
        obj.insert("overlay_geo".into(), overlay_geo_json(shared));
        obj.insert("legacy_gamepad_emulation".into(), json!(emulation));
        obj.insert(
            "ffb_rumble".into(),
            json!([ffb_packed & 0xFF, (ffb_packed >> 8) & 0xFF]),
        );
    }
    out
}

fn gamepad_last_json(shared: &Shared) -> Value {
    let last = shared.driver_gamepad_last.lock().ok().and_then(|g| *g);
    match last {
        Some(p) => json!({
            "buttons": p.buttons, "hat": p.hat,
            "x": p.x, "y": p.y, "z": p.z, "rx": p.rx, "ry": p.ry, "rz": p.rz,
        }),
        None => Value::Null,
    }
}

fn energy_json(shared: &Shared) -> Value {
    let enabled = crate::energy::enabled(shared);
    let idle = crate::energy::idle_secs(shared);
    let level = crate::energy::level_for_idle(idle, enabled);
    json!({
        "enabled": enabled,
        "level": level as u8,
        "state": level.as_str(),
        "label": level.label_ru(),
        "idle_secs": idle,
        "thresholds": [crate::energy::LEVEL1_SECS, crate::energy::LEVEL2_SECS, crate::energy::LEVEL3_SECS],
    })
}

fn live_json(shared: &Shared) -> Value {
    // QA/dev synthetic pad (DSM_TEST_HOOKS=1) overrides hardware motion for the
    // live.motion block; read it before locking `live` (lock order: dev_pad→live).
    let dev_motion = shared
        .dev_pad
        .lock()
        .ok()
        .and_then(|g| *g)
        .and_then(|(st, until)| if Instant::now() <= until { Some(st) } else { None });
    let l = shared.live.lock().ok();
    let Some(l) = l else {
        return Value::Null;
    };
    // Never show a stale held button after a disconnect or before the first
    // report of a new connection: neutral sticks, no pressed buttons.
    let st = if l.connected && l.has_state {
        l.state
    } else {
        crate::dualsense::ControllerState {
            lx: 128,
            ly: 128,
            rx: 128,
            ry: 128,
            ..crate::dualsense::ControllerState::default()
        }
    };
    let mut pressed: Vec<&'static str> = Vec::new();
    macro_rules! btn {
        ($field:ident, $name:expr) => {
            if st.$field {
                pressed.push($name);
            }
        };
    }
    btn!(cross, "cross");
    btn!(circle, "circle");
    btn!(square, "square");
    btn!(triangle, "triangle");
    btn!(l1, "l1");
    btn!(r1, "r1");
    btn!(l3, "l3");
    btn!(r3, "r3");
    btn!(create, "create");
    btn!(options, "options");
    btn!(ps, "ps");
    btn!(mute, "mute");
    btn!(touchpad_click, "touch_click");
    btn!(dpad_up, "dpad_up");
    btn!(dpad_down, "dpad_down");
    btn!(dpad_left, "dpad_left");
    btn!(dpad_right, "dpad_right");
    // Schema v2: analogue triggers also appear as digital buttons for skin
    // triggers (button-l2/r2) once pressed past a small dead zone.
    if st.l2 > 32 {
        pressed.push("l2");
    }
    if st.r2 > 32 {
        pressed.push("r2");
    }
    let battery_state = |state: crate::dualsense::BatteryState| -> &'static str {
        match state {
            crate::dualsense::BatteryState::Discharging => "discharging",
            crate::dualsense::BatteryState::Charging => "charging",
            crate::dualsense::BatteryState::Charged => "charged",
            crate::dualsense::BatteryState::Unknown => "unknown",
        }
    };
    json!({
        "connected": l.connected,
        "lx": st.lx, "ly": st.ly, "rx": st.rx, "ry": st.ry,
        "l2": st.l2, "r2": st.r2,
        "pressed": pressed,
        "touch": [
            {"active": st.touch[0].active, "x": st.touch[0].x, "y": st.touch[0].y},
            {"active": st.touch[1].active, "x": st.touch[1].x, "y": st.touch[1].y}
        ],
        "motion": if dev_motion.is_some() || (l.connected && l.has_state) {
            let m = dev_motion.unwrap_or(st);
            json!({"gyro": m.gyro, "accel": m.accel, "timestamp": m.sensor_timestamp, "valid": m.full})
        } else {
            Value::Null
        },
        "aim": {
            "active": l.stats.gyro_active,
            "speed_dps": (l.stats.gyro_speed * 100.0).round() / 100.0,
            "vx_dps": (l.stats.gyro_vx * 100.0).round() / 100.0,
            "vy_dps": (l.stats.gyro_vy * 100.0).round() / 100.0,
            "gain": (l.stats.gyro_gain * 100.0).round() / 100.0
        },
        "full": if l.connected && l.has_state { st.full } else { false },
        "has_state": l.has_state,
        "battery": if l.connected { l.battery.map(|b| json!({"percent": b.percent, "state": battery_state(b.state)})) } else { None },
        "energy": energy_json(shared),
        "game_haptics": crate::game_feedback::status_json(shared),
    })
}

fn describe_action(a: &Action) -> String {
    match a {
        Action::Disabled => "Ничего".into(),
        Action::Key { vk, mods, repeat } => {
            let mut parts: Vec<String> = mods
                .iter()
                .map(|m| match m.as_str() {
                    "ctrl" => "Ctrl".to_string(),
                    "shift" => "Shift".to_string(),
                    "alt" => "Alt".to_string(),
                    "win" => "Win".to_string(),
                    other => other.to_string(),
                })
                .collect();
            parts.push(key_name(*vk));
            let mut s = parts.join("+");
            if *repeat {
                s.push_str(" (повтор)");
            }
            s
        }
        Action::Mouse { button, mode } => {
            let b = match button {
                MouseButtonName::Left => "ЛКМ",
                MouseButtonName::Right => "ПКМ",
                MouseButtonName::Middle => "СКМ",
            };
            match mode {
                MouseMode::Hold => format!("{b} (удержание)"),
                MouseMode::Tap => format!("{b} (клик)"),
            }
        }
        Action::Launch { target } => match target.as_str() {
            "telegram" => "Запуск Telegram".into(),
            "steam" => "Запуск Steam".into(),
            t if t.starts_with("http://") || t.starts_with("https://") => "Открыть ссылку".into(),
            _ => "Запуск приложения".into(),
        },
        Action::System { name } => system_label(name).to_string(),
        Action::Macro { steps, .. } => {
            let mut parts: Vec<String> = steps
                .iter()
                .take(3)
                .map(|s| describe_action(&Action::Key { vk: s.vk, mods: s.mods.clone(), repeat: false }))
                .collect();
            if steps.len() > 3 {
                parts.push("…".into());
            }
            format!("Макрос: {} ({} шаг.)", parts.join(" → "), steps.len())
        }
    }
}

fn key_name(vk: u16) -> String {
    match vk {
        0x08 => "Backspace".into(),
        0x09 => "Tab".into(),
        0x0D => "Enter".into(),
        0x1B => "Esc".into(),
        0x20 => "Space".into(),
        0x21 => "PageUp".into(),
        0x22 => "PageDown".into(),
        0x23 => "End".into(),
        0x24 => "Home".into(),
        0x25 => "←".into(),
        0x26 => "↑".into(),
        0x27 => "→".into(),
        0x28 => "↓".into(),
        0x2D => "Insert".into(),
        0x2E => "Delete".into(),
        0x30..=0x39 => ((vk as u8) as char).to_string(),
        0x41..=0x5A => ((vk as u8) as char).to_string(),
        0x70..=0x7B => format!("F{}", vk - 0x6F),
        0xAF => "Громкость +".into(),
        0xAE => "Громкость −".into(),
        0xAD => "Без звука".into(),
        0xB0 => "Пред. трек".into(),
        0xB1 => "След. трек".into(),
        0xB3 => "Play/Pause".into(),
        other => format!("VK 0x{other:02X}"),
    }
}

fn scroll_mode_label(m: ScrollMode) -> &'static str {
    match m {
        ScrollMode::Horizontal => "Горизонтальная прокрутка",
        ScrollMode::Vertical => "Вертикальная прокрутка",
        ScrollMode::Both => "Прокрутка по обеим осям",
    }
}

fn preset_changes(p: &Profile, preset: &crate::presets::ProfilePreset) -> Vec<Value> {
    let mut changes = Vec::new();
    for (source, want) in &preset.bindings {
        let cur = p.binding(source);
        if cur != *want {
            changes.push(json!({
                "source": source,
                "label": crate::model::source_label(source),
                "from": describe_action(&cur),
                "to": describe_action(want),
            }));
        }
    }
    if p.scroll.mode != preset.scroll {
        changes.push(json!({
            "source": "scroll",
            "label": "Стик прокрутки (второй стик)",
            "from": scroll_mode_label(p.scroll.mode),
            "to": scroll_mode_label(preset.scroll),
        }));
    }
    changes
}

fn recommendations(shared: &Shared) -> Vec<Value> {
    let cfg = shared.cfg_arc();
    let rid = shared
        .runtime
        .lock()
        .ok()
        .and_then(|r| r.active_profile.clone())
        .unwrap_or_else(|| cfg.desktop_profile().id.clone());
    let Some(p) = cfg.find_profile(&rid) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if p.kind == ProfileKind::Game {
        out.push(json!({
            "id": "game_handoff",
            "title": "Игровой режим активен",
            "description": "Эмуляция мыши и клавиатуры передана игре/Steam: курсор, колесо, клики и профильные кнопки отключены. Всегда работают только L3+R3 (Alt+Enter), стрелки + свайпы тачпада (↓+↑↓ — свернуть все окна, ↑+↑↓ — развернуть) и виртуальный HID-геймпад, если он включён.",
            "changes": [],
            "applied": true,
            "profile": p.id,
        }));
        return out;
    }
    if let Some(preset) = crate::presets::preset_for(&p.id) {
        let changes = preset_changes(p, &preset);
        let applied = changes.is_empty();
        out.push(json!({
            "id": format!("preset:{}", p.id),
            "title": preset.title,
            "description": preset.description,
            "changes": changes,
            "applied": applied,
            "profile": p.id,
            "preset": true,
        }));
    }
    out
}

fn catalog_json() -> Value {
    let sources: Vec<Value> = SOURCE_CATALOG
        .iter()
        .map(|(id, label, group, kind)| json!({"id": id, "label": label, "group": group, "kind": kind}))
        .collect();
    let system: Vec<Value> = SYSTEM_NAMES
        .iter()
        .map(|(id, label)| json!({"id": id, "label": label}))
        .collect();
    json!({ "sources": sources, "system": system })
}

fn live_payload_json(shared: &Shared) -> Value {
    let mut payload = json!({
        "display": display_json(shared),
        "live": live_json(shared),
        "save": save_json(shared),
        "recommendations": recommendations(shared),
        "battery_health": crate::battery::json(shared),
        "locator": crate::locator::json(shared),
    });
    apply_dev_link_override(&mut payload);
    payload
}

/// QA-only: shallow-merge `display`/`live` fields from the in-memory override
/// into a live payload. Compiled in always, but inert unless DSM_TEST_HOOKS=1.
fn apply_dev_link_override(payload: &mut Value) {
    if !dev_hooks_enabled() {
        return;
    }
    let ov = DEV_LINK
        .get_or_init(|| Mutex::new(None))
        .lock()
        .ok()
        .and_then(|g| g.clone());
    let Some(ov) = ov else { return };
    for section in ["display", "live"] {
        let (Some(dst), Some(src)) = (
            payload.get_mut(section).and_then(|v| v.as_object_mut()),
            ov.get(section).and_then(|v| v.as_object()),
        ) else {
            continue;
        };
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
}

/// Long-lived NDJSON stream of live snapshots for the web UI. One snapshot is
/// written per ~16 ms frame when something changed (sticks, buttons, triggers,
/// display flags, etc.), plus a heartbeat so a closed tab is detected quickly.
/// Running it on one connection avoids opening a throwing-away HTTP thread per
/// frame, which is what a fast polling loop would do.
fn stream_live(stream: &mut TcpStream, shared: &Arc<Shared>) -> Result<(), (u16, String)> {
    const HEAD: &str = "HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson; charset=utf-8\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n";
    stream
        .write_all(HEAD.as_bytes())
        .map_err(|e| (500, format!("Не удалось открыть поток: {e}")))?;
    let _ = stream.flush();
    let mut last_full_bytes: Option<Vec<u8>> = None;
    let mut last_live_bytes: Option<Vec<u8>> = None;
    let mut last_write: Option<Instant> = None;
    let mut last_full_at: Option<Instant> = None;
    while shared.running.load(Ordering::Relaxed) {
        let now = Instant::now();
        // Full payload (display + save + live) is considered at ~10 Hz; between
        // those ticks only the tiny live-input object is serialized. Frames are
        // sent only when their own content changed, so an unchanged heavy
        // display payload is not re-sent ten times per second.
        let full_due = last_full_at
            .map(|t| now.saturating_duration_since(t) >= STREAM_FULL_INTERVAL)
            .unwrap_or(true);
        let heartbeat_due = last_write
            .map(|t| now.saturating_duration_since(t) >= STREAM_HEARTBEAT)
            .unwrap_or(true);
        let is_full = full_due;
        let value = if full_due {
            last_full_at = Some(now);
            live_payload_json(shared)
        } else {
            let mut compact = json!({ "live": live_json(shared) });
            apply_dev_link_override(&mut compact);
            compact
        };
        let mut bytes = match serde_json::to_vec(&value) {
            Ok(b) => b,
            Err(_) => break,
        };
        bytes.push(b'\n');
        let changed = if is_full {
            last_full_bytes.as_deref() != Some(bytes.as_slice())
        } else {
            last_live_bytes.as_deref() != Some(bytes.as_slice())
        };
        if changed || heartbeat_due {
            if stream.write_all(&bytes).is_err() || stream.flush().is_err() {
                break;
            }
            last_write = Some(Instant::now());
            if is_full {
                last_full_bytes = Some(bytes);
                last_live_bytes = None;
            } else {
                last_live_bytes = Some(bytes);
            }
        }
        // Deadline pacing: no extra fixed sleep after serialization.
        let after = Instant::now();
        let next = now + STREAM_TICK;
        if next > after {
            std::thread::sleep(next - after);
        }
    }
    Ok(())
}

/// Human-readable release label shown next to the version in the UI. The
/// 0.2.1 release is a beta (GitHub release is marked prerelease); keep the
/// machine version plain semver so the updater/tag/manifest stay aligned.
const RELEASE_LABEL: &str = "Бета";

fn bootstrap_json(shared: &Shared) -> Value {
    let cfg = shared.cfg_arc();
    let cfg_val = serde_json::to_value(&*cfg).unwrap_or(Value::Null);
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "version_label": RELEASE_LABEL,
        "config": cfg_val,
        "save": save_json(shared),
        "display": display_json(shared),
        "recommendations": recommendations(shared),
        "catalog": catalog_json(),
        "autostart": autostart_json(&crate::win::autostart_query()),
        "extensions": crate::extensions::list_json(shared),
        "updates": crate::updater::json(shared),
        "battery_health": crate::battery::json(shared),
        "locator": crate::locator::json(shared),
        "wallpaper": wallpaper_status_response(shared),
        "skins": crate::skins::catalog_json(&cfg.app.ui_skin, cfg.app.ui_skin_sounds, cfg.app.ui_skin_volume),
        "license": crate::license::status_json(&crate::v2config::data_dir()),
        "reports": crate::reporter::status_json(shared),
        "logs": log::entries(200),
        "notice": shared.notice.lock().ok().and_then(|n| n.clone()),
    })
}

fn autostart_json(info: &crate::win::AutostartInfo) -> Value {
    json!({
        "enabled": info.enabled,
        // While autostart is off the tray option shows its default (checked):
        // turning autostart on then starts hidden in the tray unless unchecked.
        "tray": if info.enabled { info.tray } else { true },
        "command": info.command,
    })
}

// ---------------------------------------------------------------------------
// Request handling
// ---------------------------------------------------------------------------

struct Request {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

fn reason_phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        413 => "Payload Too Large",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        _ => "Error",
    }
}

fn send_response(stream: &mut TcpStream, status: u16, ctype: &str, body: &[u8], extra: &[(&str, &str)]) {
    let mut head = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nCache-Control: no-store\r\n",
        reason_phrase(status),
        body.len()
    );
    for (k, v) in extra {
        head.push_str(k);
        head.push_str(": ");
        head.push_str(v);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn send_json(stream: &mut TcpStream, status: u16, value: &Value) {
    let body = serde_json::to_vec(value).unwrap_or_else(|_| b"{\"ok\":false,\"error\":\"json\"}".to_vec());
    send_response(stream, status, "application/json; charset=utf-8", &body, &[]);
}

fn api_error(stream: &mut TcpStream, status: u16, msg: &str) {
    send_json(stream, status, &json!({"ok": false, "error": msg}));
}

fn read_request(stream: &mut TcpStream) -> Result<Request, (u16, String)> {
    let mut buf: Vec<u8> = Vec::with_capacity(4096);
    let mut tmp = [0u8; 4096];
    let header_end;
    loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
        if buf.len() > MAX_HEADER_BYTES {
            return Err((431, "Слишком большой заголовок запроса".into()));
        }
        match stream.read(&mut tmp) {
            Ok(0) => return Err((400, "Пустой запрос".into())),
            Ok(n) => buf.extend_from_slice(&tmp[..n]),
            Err(_) => return Err((408, "Таймаут запроса".into())),
        }
    }
    let head = std::str::from_utf8(&buf[..header_end - 4]).map_err(|_| (400, "Некорректный заголовок".to_string()))?;
    let mut lines = head.split("\r\n");
    let first = lines.next().ok_or((400, "Нет строки запроса".to_string()))?;
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("").to_ascii_uppercase();
    let target = parts.next().unwrap_or("");
    if method.is_empty() || target.is_empty() {
        return Err((400, "Некорректная строка запроса".into()));
    }
    let path = target.split(['?', '#']).next().unwrap_or("").to_string();
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    if headers.contains_key("transfer-encoding") {
        return Err((400, "Chunked-запросы не поддерживаются".into()));
    }
    let len: usize = headers
        .get("content-length")
        .map(|v| v.parse::<usize>().map_err(|_| (400, "Некорректный Content-Length".to_string())))
        .transpose()?
        .unwrap_or(0);
    let max_body = if method == "POST" && (path == "/api/audio/load" || path == "/api/music/analyze") {
        MAX_AUDIO_BODY_BYTES
    } else if method == "POST" && path == "/api/wallpaper/custom" {
        MAX_WALLPAPER_BODY_BYTES
    } else if method == "POST" && (path == "/api/skins/import" || path == "/api/skins/validate") {
        MAX_SKIN_BODY_BYTES
    } else {
        MAX_BODY_BYTES
    };
    if len > max_body {
        return Err((413, "Слишком большое тело запроса".into()));
    }
    let mut body = buf[header_end..].to_vec();
    while body.len() < len {
        match stream.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => body.extend_from_slice(&tmp[..n]),
            Err(_) => return Err((408, "Таймаут чтения тела".into())),
        }
    }
    if body.len() < len {
        return Err((400, "Неполное тело запроса".into()));
    }
    body.truncate(len);
    Ok(Request { method, path, headers, body })
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn parse_json<T: DeserializeOwned>(req: &Request) -> Result<T, (u16, String)> {
    serde_json::from_slice::<T>(&req.body).map_err(|e| (400, format!("Некорректный JSON: {e}")))
}

// ---------------------------------------------------------------------------
// 0.2.11 Audio Engine API helpers
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct AudioExportSelection {
    container: crate::audio_service::AudioExportContainer,
    format: crate::audio_service::AudioExportFormat,
    bits: Option<u8>,
    rate: u32,
    channels: u16,
}

#[derive(Default, serde::Deserialize)]
struct AudioExportRequest {
    #[serde(default)]
    container: Option<String>,
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    bits: Option<u8>,
    #[serde(default)]
    rate: Option<u32>,
    #[serde(default)]
    channels: Option<u16>,
}

fn parse_audio_export_request(req: &Request) -> Result<AudioExportSelection, (u16, String)> {
    let raw: AudioExportRequest = if req.body.iter().all(|byte| byte.is_ascii_whitespace()) {
        AudioExportRequest::default()
    } else {
        parse_json(req)?
    };
    let container = crate::audio_service::AudioExportContainer::parse(
        raw.container.as_deref().unwrap_or("wav"),
    )
    .map_err(|error| (400, error))?;
    let format = crate::audio_service::AudioExportFormat::parse(
        raw.format.as_deref().unwrap_or("i16"),
    )
    .map_err(|error| (400, error))?;
    if let Some(bits) = raw.bits {
        if !matches!(bits, 8 | 16 | 24) {
            return Err((400, "Разрядность FLAC должна быть 8, 16 или 24 бит".into()));
        }
    }
    let rate = raw.rate.unwrap_or(48_000);
    let channels = raw.channels.unwrap_or(2);
    if !matches!(rate, 44_100 | 48_000) {
        return Err((400, "Частота экспорта должна быть 44100 или 48000 Гц".into()));
    }
    if channels != 1 && channels != 2 {
        return Err((400, "Каналы экспорта: 1 или 2".into()));
    }
    Ok(AudioExportSelection {
        container,
        format,
        bits: raw.bits,
        rate,
        channels,
    })
}

fn audio_status_response(shared: &Shared) -> Value {
    match shared.audio.lock() {
        Ok(mut audio) => json!({"ok": true, "audio": audio.status_json()}),
        Err(_) => json!({"ok": false, "error": "Audio Engine недоступен"}),
    }
}

/// Lightweight audio-reactive envelope for skin scenes/visualizers.
/// The engine does not expose an FFT yet, so bands are a smooth synthetic
/// envelope driven by playback state/volume/peak (explicit `synthetic: true`).
fn audio_visualizer_response(shared: &Shared) -> Value {
    use std::time::{SystemTime, UNIX_EPOCH};
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let (playing, volume, peak) = match shared.audio.lock() {
        Ok(mut audio) => {
            let st = audio.status_json();
            let pb = st.get("playback").cloned().unwrap_or(Value::Null);
            (
                pb.get("state").and_then(|v| v.as_str()) == Some("playing"),
                pb.get("volume").and_then(|v| v.as_f64()).unwrap_or(0.6),
                pb.get("recent_peak").and_then(|v| v.as_f64()).unwrap_or(0.0),
            )
        }
        Err(_) => (false, 0.6, 0.0),
    };
    let t = (now_ms % 600_000) as f64 / 1000.0;
    let amp = if playing {
        0.55 + 0.35 * volume.clamp(0.0, 1.0) + 0.25 * peak.clamp(0.0, 1.0)
    } else {
        0.18
    };
    let low = (amp * (0.72 + 0.28 * (t * 2.1).sin())).clamp(0.0, 1.0);
    let mid = (amp * (0.65 + 0.35 * (t * 3.3 + 1.1).sin())).clamp(0.0, 1.0);
    let high = (amp * (0.58 + 0.42 * (t * 5.7 + 2.3).sin())).clamp(0.0, 1.0);
    let energy = ((low + mid + high) / 3.0).clamp(0.0, 1.0);
    json!({
        "ok": true,
        "visualizer": {
            "schema": "dsm.audio.visualizer.v1",
            "playing": playing,
            "volume": volume,
            "recent_peak": peak,
            "energy": energy,
            "bands": {"low": low, "mid": mid, "high": high},
            "synthetic": true,
            "updated_ms": now_ms
        }
    })
}

/// Custom wallpaper status: unlock progress and the stored picture metadata.
fn wallpaper_status_response(shared: &Shared) -> Value {
    match shared.wallpaper.lock() {
        Ok(store) => store.status_json(),
        Err(_) => json!({"unlocked": false, "used_seconds": 0, "threshold_seconds": crate::wallpaper::UNLOCK_SECONDS, "remaining_seconds": crate::wallpaper::UNLOCK_SECONDS, "custom": {"available": false}}),
    }
}

fn wallpaper_json(shared: &Shared) -> Value {
    json!({"ok": true, "wallpaper": wallpaper_status_response(shared)})
}

fn send_audio_action(
    stream: &mut TcpStream,
    result: Result<Value, String>,
) -> Result<(), (u16, String)> {
    match result {
        Ok(status) => send_json(stream, 200, &json!({"ok": true, "audio": status})),
        Err(error) => send_json(stream, 200, &json!({"ok": false, "error": error})),
    }
    Ok(())
}

fn send_electronika_action(
    stream: &mut TcpStream,
    result: Result<Value, String>,
) -> Result<(), (u16, String)> {
    match result {
        Ok(status) => send_json(stream, 200, &json!({"ok": true, "electronika": status})),
        Err(error) => send_json(stream, 200, &json!({"ok": false, "error": error})),
    }
    Ok(())
}

/// Decodes percent-encoded UTF-8 from the `X-DSM-Audio-Name` header (browser
/// sends `encodeURIComponent(file.name)` so non-ASCII names survive HTTP).
/// Works on raw bytes only: malformed `%` sequences and raw non-ASCII header
/// bytes must never panic on a UTF-8 char boundary.
fn percent_decode(input: &str) -> String {
    fn hex(value: u8) -> Option<u8> {
        match value {
            b'0'..=b'9' => Some(value - b'0'),
            b'a'..=b'f' => Some(value - b'a' + 10),
            b'A'..=b'F' => Some(value - b'A' + 10),
            _ => None,
        }
    }
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex(bytes[index + 1]), hex(bytes[index + 2])) {
                out.push((hi << 4) | lo);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn handle_conn(mut stream: TcpStream, shared: Arc<Shared>, port: u16, token: String) {
    if !shared.try_http_begin(MAX_HTTP_CONNECTIONS) {
        let _ = stream.set_nonblocking(false);
        let _ = stream.set_write_timeout(Some(Duration::from_millis(300)));
        let _ = api_error(&mut stream, 503, "Слишком много одновременных подключений");
        return;
    }
    // Small streamed snapshots should not wait for Nagle on loopback.
    let _ = stream.set_nodelay(true);
    let result = handle_inner(&mut stream, &shared, port, &token);
    if let Err((status, msg)) = result {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| api_error(&mut stream, status, &msg)));
    }
    shared.http_end();
}

fn handle_inner(stream: &mut TcpStream, shared: &Arc<Shared>, port: u16, token: &str) -> Result<(), (u16, String)> {
    let req = read_request(stream)?;
    // Host must be our loopback listener (anti DNS-rebinding).
    let host = req.headers.get("host").map(|s| s.to_ascii_lowercase()).unwrap_or_default();
    let host_ok = host == format!("127.0.0.1:{port}") || host == format!("localhost:{port}");
    if !host_ok {
        return Err((403, "Недопустимый Host".into()));
    }
    let cors_origin = format!("http://127.0.0.1:{port}");
    let cors_local = format!("http://localhost:{port}");
    if let Some(origin) = req.headers.get("origin") {
        if origin != &cors_origin && origin != &cors_local {
            return Err((403, "Недопустимый Origin".into()));
        }
    }

    // ---- static files (no token; contain no secrets) ----
    if !req.path.starts_with("/api/") {
        if req.method != "GET" {
            return Err((405, "Метод не поддерживается".into()));
        }
        let (name, ctype) = match req.path.as_str() {
            "/" | "/index.html" => ("index.html", "text/html; charset=utf-8"),
            "/style.css" => ("style.css", "text/css; charset=utf-8"),
            "/app.js" => ("app.js", "application/javascript; charset=utf-8"),
            "/theme-early.js" => ("theme-early.js", "application/javascript; charset=utf-8"),
            "/i18n-en.js" => ("i18n-en.js", "application/javascript; charset=utf-8"),
            "/i18n.js" => ("i18n.js", "application/javascript; charset=utf-8"),
            "/credit-splash.svg" => ("credit-splash.svg", "image/svg+xml; charset=utf-8"),
            "/electronika.css" => ("electronika.css", "text/css; charset=utf-8"),
            "/electronika.js" => ("electronika.js", "application/javascript; charset=utf-8"),
            "/electronika-games.js" => ("electronika-games.js", "application/javascript; charset=utf-8"),
            "/skins.css" => ("skins.css", "text/css; charset=utf-8"),
            "/skins.js" => ("skins.js", "application/javascript; charset=utf-8"),
            "/skins-renderer.js" => ("skins-renderer.js", "application/javascript; charset=utf-8"),
            "/ps-shell.css" => ("ps-shell.css", "text/css; charset=utf-8"),
            "/ps-shell.js" => ("ps-shell.js", "application/javascript; charset=utf-8"),
            "/favicon.ico" => {
                send_response(stream, 200, "image/x-icon", APP_ICO, &[]);
                return Ok(());
            }
            "/dualsense-reference.png" => {
                send_response(stream, 200, "image/png", DS_REF_PNG, &[]);
                return Ok(());
            }
            "/xbox-reference.png" => {
                send_response(stream, 200, "image/png", DS_XB_PNG, &[]);
                return Ok(());
            }
            _ => return Err((404, "Не найдено".into())),
        };
        let Some(bytes) = asset(name) else {
            return Err((404, "Не найдено".into()));
        };
        shared.ui_cache_loaded.store(true, Ordering::Relaxed);
        let csp = "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data: blob:; connect-src 'self'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'";
        send_response(stream, 200, ctype, &bytes, &[("Content-Security-Policy", csp)]);
        return Ok(());
    }

    // ---- API requires the bearer token ----
    let supplied = req.headers.get("x-dsm-token").map(|s| s.as_bytes()).unwrap_or(b"");
    if !constant_time_eq(supplied, token.as_bytes()) {
        return Err((401, "Требуется токен доступа".into()));
    }
    shared.ui_cache_loaded.store(true, Ordering::Relaxed);

    let method = req.method.as_str();
    let path = req.path.as_str();
    // Skin asset bytes are served only after bearer-token auth and only from a
    // validated installed/builtin package; the UI fetches them as blob URLs.
    if method == "GET" {
        if let Some(rest) = path.strip_prefix("/api/skins/asset/") {
            let mut parts = rest.splitn(2, '/');
            let skin_id = parts.next().unwrap_or("");
            let name = parts.next().unwrap_or("");
            if skin_id.is_empty() || name.is_empty() || name.contains('/') {
                return Err((404, "Ассет не найден".into()));
            }
            match crate::skins::asset_bytes(skin_id, name) {
                Ok((mime, bytes)) => {
                    let csp = "default-src 'none'; style-src 'unsafe-inline'; sandbox";
                    send_response(
                        stream,
                        200,
                        &mime,
                        &bytes,
                        &[
                            ("Content-Security-Policy", csp),
                            ("Content-Disposition", "inline"),
                        ],
                    );
                    return Ok(());
                }
                Err(_) => return Err((404, "Ассет не найден".into())),
            }
        }
    }
    match (method, path) {
        ("GET", "/api/bootstrap") => {
            send_json(stream, 200, &bootstrap_json(shared));
        }
        ("GET", "/api/skins") => {
            let cfg = shared.cfg_arc();
            send_json(stream, 200, &crate::skins::catalog_json(&cfg.app.ui_skin, cfg.app.ui_skin_sounds, cfg.app.ui_skin_volume));
        }
        ("GET", "/api/skins/active") => {
            let cfg = shared.cfg_arc();
            send_json(stream, 200, &crate::skins::active_manifest_json(&cfg.app.ui_skin));
        }
        ("POST", "/api/skins/import") => {
            match crate::skins::import_zip(&req.body) {
                Ok(manifest) => {
                    let cfg = shared.cfg_arc();
                    log::info(format!("Шкурка установлена: {} v{}", manifest.id, manifest.version));
                    send_json(stream, 200, &json!({
                        "ok": true,
                        "installed": manifest,
                        "catalog": crate::skins::catalog_json(&cfg.app.ui_skin, cfg.app.ui_skin_sounds, cfg.app.ui_skin_volume),
                    }));
                }
                Err(error) => send_json(stream, 200, &json!({"ok": false, "error": error})),
            }
        }
        ("POST", "/api/skins/validate") => {
            match crate::skins::validate_skin_package(&req.body) {
                Ok(report) => {
                    let manifest = report.manifest;
                    send_json(stream, 200, &json!({
                        "ok": true,
                        "valid": true,
                        "dry_run": true,
                        "api_version": crate::skins::SKIN_API_VERSION,
                        "source_schema": report.source_schema,
                        "package": report.package,
                        "assets_checked": report.assets_checked,
                        "assets": report.assets,
                        "id": manifest.id,
                        "manifest": manifest,
                    }))
                }
                Err(error) => send_json(stream, 200, &json!({"ok": false, "valid": false, "error": error})),
            }
        }
        ("POST", "/api/skins/activate") => {
            #[derive(serde::Deserialize)]
            struct B { id: String }
            let b: B = parse_json(&req)?;
            let id = b.id.trim().to_string();
            let valid = id == crate::skins::DEFAULT_SKIN_ID
                || crate::skins::find_skin(&id).is_ok();
            if !valid {
                send_json(stream, 200, &json!({"ok": false, "error": "Шкурка не найдена"}));
            } else {
                let mut cfg = (*shared.cfg_arc()).clone();
                cfg.app.ui_skin = id.clone();
                let clean = shared.replace_cfg(cfg);
                log::info(format!("Шкурка переключена: {id}"));
                send_json(stream, 200, &json!({
                    "ok": true,
                    "active": id,
                    "catalog": crate::skins::catalog_json(&clean.app.ui_skin, clean.app.ui_skin_sounds, clean.app.ui_skin_volume),
                    "config": clean,
                    "save": save_json(shared),
                    "cfg_seq": shared.cfg_seq(),
                }));
            }
        }
        ("POST", "/api/skins/settings") => {
            #[derive(serde::Deserialize)]
            struct B { #[serde(default)] sounds: Option<bool>, #[serde(default)] volume: Option<u8> }
            let b: B = parse_json(&req)?;
            let mut cfg = (*shared.cfg_arc()).clone();
            if let Some(sounds) = b.sounds {
                cfg.app.ui_skin_sounds = sounds;
            }
            if let Some(volume) = b.volume {
                cfg.app.ui_skin_volume = volume.min(100);
            }
            let clean = shared.replace_cfg(cfg);
            send_json(stream, 200, &json!({
                "ok": true,
                "catalog": crate::skins::catalog_json(&clean.app.ui_skin, clean.app.ui_skin_sounds, clean.app.ui_skin_volume),
                "config": clean,
                "save": save_json(shared),
                "cfg_seq": shared.cfg_seq(),
            }));
        }
        ("POST", "/api/skins/delete") => {
            #[derive(serde::Deserialize)]
            struct B { id: String }
            let b: B = parse_json(&req)?;
            match crate::skins::delete_skin(b.id.trim()) {
                Ok(()) => {
                    let mut cfg = (*shared.cfg_arc()).clone();
                    if cfg.app.ui_skin == b.id.trim() {
                        cfg.app.ui_skin = crate::skins::DEFAULT_SKIN_ID.into();
                    }
                    let clean = shared.replace_cfg(cfg);
                    send_json(stream, 200, &json!({
                        "ok": true,
                        "catalog": crate::skins::catalog_json(&clean.app.ui_skin, clean.app.ui_skin_sounds, clean.app.ui_skin_volume),
                        "config": clean,
                        "save": save_json(shared),
                        "cfg_seq": shared.cfg_seq(),
                    }));
                }
                Err(error) => send_json(stream, 200, &json!({"ok": false, "error": error})),
            }
        }
        ("POST", "/api/skins/audio") => {
            #[derive(serde::Deserialize)]
            struct B {
                kind: String,
                #[serde(default)]
                pan: f32,
            }
            let b: B = parse_json(&req)?;
            let cfg = shared.cfg_arc();
            let silent = shared.dry_run
                || std::env::var("DSM_SKIN_AUDIO_SILENT").map(|v| v == "1" || v.eq_ignore_ascii_case("true")).unwrap_or(false);
            if b.kind == "ambient-stop" || b.kind == "ambient_stop" {
                // Stopping the ambient bed must always work, even when the sound
                // toggle was just turned off (config already false in that call).
                if let Ok(mut audio) = shared.audio.lock() {
                    audio.stop_skin_audio();
                }
                send_json(stream, 200, &json!({
                    "ok": true,
                    "audio": {"kind": "ambient-stop", "state": "stopped", "dry_run": silent}
                }));
            } else if !cfg.app.ui_skin_sounds {
                send_json(stream, 200, &json!({"ok": true, "audio": {"state": "disabled"}}));
            } else if silent {
                // QA/dry-run: render offline with the Audio Engine but never open WASAPI.
                match crate::skins::SkinSoundKind::parse(&b.kind) {
                    Some(kind) => {
                        let style = crate::skins::sound_style_for(&cfg.app.ui_skin, kind);
                        match crate::skins::render_skin_sound_styled(kind, b.pan, style.as_deref()) {
                            Ok(buffer) => send_json(stream, 200, &json!({
                                "ok": true,
                                "audio": {
                                    "kind": kind.id(),
                                    "style": style,
                                    "state": "rendered",
                                    "dry_run": true,
                                    "duration_seconds": buffer.duration_seconds(),
                                    "frames": buffer.frames(),
                                    "peak": buffer.peak(),
                                    "sample_rate": buffer.sample_rate(),
                                    "channels": buffer.channels(),
                                }
                            })),
                            Err(error) => send_json(stream, 200, &json!({"ok": false, "error": error})),
                        }
                    }
                    None => send_json(stream, 200, &json!({"ok": false, "error": format!("Неизвестный звук шкурки {:?}", b.kind)})),
                }
            } else {
                let style = crate::skins::SkinSoundKind::parse(&b.kind)
                    .and_then(|kind| crate::skins::sound_style_for(&cfg.app.ui_skin, kind));
                let result = shared
                    .audio
                    .lock()
                    .map_err(|_| "Audio Engine недоступен".to_string())
                    .and_then(|mut audio| {
                        audio.play_skin_sound(&b.kind, b.pan, cfg.app.ui_skin_volume, style.as_deref())
                    });
                match result {
                    Ok(status) => send_json(stream, 200, &json!({"ok": true, "audio": status})),
                    Err(error) => send_json(stream, 200, &json!({"ok": false, "error": error})),
                }
            }
        }
        ("GET", "/api/skins/audio/status") => {
            let result = shared
                .audio
                .lock()
                .map_err(|_| "Audio Engine недоступен".to_string())
                .map(|mut audio| audio.skin_audio_status_json());
            match result {
                Ok(status) => send_json(stream, 200, &json!({"ok": true, "audio": status})),
                Err(error) => send_json(stream, 200, &json!({"ok": false, "error": error})),
            }
        }
        ("GET", "/api/live") => {
            send_json(stream, 200, &live_payload_json(shared));
        }
        ("GET", "/api/stream") => {
            if !try_acquire_stream_slot() {
                return Err((503, "Слишком много открытых потоков состояния".into()));
            }
            let res = stream_live(stream, shared);
            STREAM_CLIENTS.fetch_sub(1, Ordering::AcqRel);
            return res;
        }
        ("POST", "/api/dev/link") => {
            if !dev_hooks_enabled() {
                return Err((404, "Неизвестный метод API".into()));
            }
            let body: Value = parse_json(&req)?;
            let mut next: Option<Value> = None;
            if !body.get("clear").and_then(|v| v.as_bool()).unwrap_or(false) {
                let mut ov = serde_json::Map::new();
                if let Some(d) = body.get("display").and_then(|v| v.as_object()) {
                    ov.insert("display".into(), Value::Object(d.clone()));
                }
                if let Some(l) = body.get("live").and_then(|v| v.as_object()) {
                    ov.insert("live".into(), Value::Object(l.clone()));
                }
                if !ov.is_empty() {
                    next = Some(Value::Object(ov));
                }
            }
            if let Ok(mut g) = DEV_LINK.get_or_init(|| Mutex::new(None)).lock() {
                *g = next;
            }
            send_json(stream, 200, &json!({"ok": true}));
        }
        ("POST", "/api/dev/event") => {
            // QA-only: push a synthetic input-tester row (tests the native
            // overlay window without a gamepad in hand).
            if !dev_hooks_enabled() {
                return Err((404, "Неизвестный метод API".into()));
            }
            #[derive(serde::Deserialize)]
            struct B {
                label: String,
            }
            let b: B = parse_json(&req)?;
            let label = b.label.chars().take(80).collect::<String>();
            if !label.is_empty() {
                shared.push_input_event(Box::leak(label.into_boxed_str()));
            }
            send_json(stream, 200, &json!({"ok": true}));
        }
        ("POST", "/api/dev/pad") => {
            // QA-only synthetic gamepad state for the real engine loop (TTL
            // bounded): lets tests drive DOOM / profiles without physical input.
            if !dev_hooks_enabled() {
                return Err((404, "Неизвестный метод API".into()));
            }
            let b: Value = parse_json(&req)?;
            if b.get("clear").and_then(|v| v.as_bool()).unwrap_or(false) {
                if let Ok(mut g) = shared.dev_pad.lock() {
                    *g = None;
                }
                send_json(stream, 200, &json!({"ok": true, "cleared": true}));
                return Ok(());
            }
            let num = |k: &str, d: u8| {
                b.get(k).and_then(|v| v.as_u64()).map(|v| v.min(255) as u8).unwrap_or(d)
            };
            let flag = |k: &str| b.get(k).and_then(|v| v.as_bool()).unwrap_or(false);
            let i16_triplet = |k: &str| -> [i16; 3] {
                let mut out = [0i16; 3];
                if let Some(arr) = b.get(k).and_then(|v| v.as_array()) {
                    for (i, v) in arr.iter().take(3).enumerate() {
                        out[i] = v
                            .as_i64()
                            .unwrap_or(0)
                            .clamp(i16::MIN as i64, i16::MAX as i64) as i16;
                    }
                }
                out
            };
            let gyro = i16_triplet("gyro");
            let accel = i16_triplet("accel");
            let sensor_timestamp = b
                .get("sensor_timestamp")
                .and_then(|v| v.as_u64())
                .unwrap_or(0)
                .min(u32::MAX as u64) as u32;
            let ttl = b
                .get("ttl_ms")
                .and_then(|v| v.as_u64())
                .unwrap_or(400)
                .clamp(20, 5000);
            let mut touch = [crate::dualsense::TouchPoint::default(); 2];
            if let Some(arr) = b.get("touch").and_then(|v| v.as_array()) {
                for (i, t) in arr.iter().take(2).enumerate() {
                    touch[i].active = t.get("active").and_then(|v| v.as_bool()).unwrap_or(false);
                    touch[i].id = t.get("id").and_then(|v| v.as_u64()).unwrap_or(0).min(127) as u8;
                    touch[i].x = t.get("x").and_then(|v| v.as_u64()).unwrap_or(0).min(1919) as u16;
                    touch[i].y = t.get("y").and_then(|v| v.as_u64()).unwrap_or(0).min(1079) as u16;
                }
            }
            let st = crate::dualsense::ControllerState {
                kind: crate::dualsense::ControllerKind::DualSense,
                lx: num("lx", 128),
                ly: num("ly", 128),
                rx: num("rx", 128),
                ry: num("ry", 128),
                l2: num("l2", 0),
                r2: num("r2", 0),
                square: flag("square"),
                cross: flag("cross"),
                circle: flag("circle"),
                triangle: flag("triangle"),
                dpad_up: flag("dpad_up"),
                dpad_right: flag("dpad_right"),
                dpad_down: flag("dpad_down"),
                dpad_left: flag("dpad_left"),
                l1: flag("l1"),
                r1: flag("r1"),
                l2_digital: flag("l2_digital"),
                r2_digital: flag("r2_digital"),
                create: flag("create"),
                options: flag("options"),
                l3: flag("l3"),
                r3: flag("r3"),
                ps: flag("ps"),
                touchpad_click: flag("touchpad_click"),
                mute: flag("mute"),
                touch,
                battery: None,
                transport: crate::dualsense::Transport::Usb,
                counter: 0,
                gyro,
                accel,
                sensor_timestamp,
                full: true,
            };
            if let Ok(mut g) = shared.dev_pad.lock() {
                *g = Some((st, Instant::now() + Duration::from_millis(ttl)));
            }
            send_json(stream, 200, &json!({"ok": true, "ttl_ms": ttl}));
        }
        ("POST", "/api/dev/tester-drag") => {
            // QA-only: publish a tester-window drag velocity (the window still
            // requires an armed move session, exactly like the real engine).
            if !dev_hooks_enabled() {
                return Err((404, "Неизвестный метод API".into()));
            }
            #[derive(serde::Deserialize)]
            struct B {
                active: bool,
                #[serde(default)]
                vx: f32,
                #[serde(default)]
                vy: f32,
            }
            let b: B = parse_json(&req)?;
            shared.set_tester_drag(b.active, b.vx, b.vy);
            send_json(stream, 200, &json!({"ok": true}));
        }
        ("POST", "/api/dev/wallpaper") => {
            // QA-only: move the custom-wallpaper uptime counter directly so the
            // 10-hour unlock can be tested without waiting.
            if !dev_hooks_enabled() {
                return Err((404, "Неизвестный метод API".into()));
            }
            #[derive(serde::Deserialize)]
            struct B {
                #[serde(default)]
                reset: bool,
                #[serde(default)]
                used_seconds: Option<u64>,
            }
            let b: B = parse_json(&req)?;
            let result = shared
                .wallpaper
                .lock()
                .map_err(|_| "Хранилище обоев недоступно".to_string())
                .map(|mut store| {
                    if b.reset {
                        store.dev_reset();
                    } else if let Some(seconds) = b.used_seconds {
                        store.dev_set_used(seconds);
                    }
                    store.status_json()
                });
            match result {
                Ok(status) => send_json(stream, 200, &json!({"ok": true, "wallpaper": status})),
                Err(error) => send_json(stream, 200, &json!({"ok": false, "error": error})),
            }
        }
        ("POST", "/api/dev/anticheat") => {
            // QA-only: simulate an anti-cheat detection (no TTL = until cleared).
            if !dev_hooks_enabled() {
                return Err((404, "Неизвестный метод API".into()));
            }
            #[derive(serde::Deserialize)]
            struct B {
                active: bool,
                #[serde(default)]
                name: Option<String>,
                #[serde(default)]
                source: Option<String>,
                #[serde(default)]
                ttl_ms: Option<u64>,
            }
            let b: B = parse_json(&req)?;
            if let Ok(mut m) = shared.mock_anticheat.lock() {
                if b.active {
                    let name = b
                        .name
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| "EasyAntiCheat".to_string());
                    let ttl = b.ttl_ms.unwrap_or(0).min(120_000);
                    *m = Some(crate::state::MockAntiCheat {
                        name: name.chars().take(48).collect(),
                        source: b.source.unwrap_or_else(|| "dev".into()),
                        until: if ttl > 0 {
                            Some(Instant::now() + Duration::from_millis(ttl))
                        } else {
                            None
                        },
                    });
                } else {
                    *m = None;
                }
            }
            log::info(format!(
                "QA: симуляция античита {}",
                if b.active { "включена" } else { "выключена" }
            ));
            send_json(stream, 200, &json!({"ok": true, "active": b.active}));
        }
        ("POST", "/api/dev/driver") => {
            // QA-only: simulate the optional mouse driver (never touches a real
            // device). `clear: true` returns to the real probe.
            if !dev_hooks_enabled() {
                return Err((404, "Неизвестный метод API".into()));
            }
            #[derive(serde::Deserialize)]
            struct B {
                #[serde(default)]
                present: Option<bool>,
                #[serde(default)]
                fail_send: bool,
                #[serde(default)]
                clear: bool,
                #[serde(default)]
                reset_counters: bool,
            }
            let b: B = parse_json(&req)?;
            if let Ok(mut g) = shared.dev_driver.lock() {
                if b.clear {
                    *g = None;
                } else {
                    *g = Some(crate::state::DevDriverOverride {
                        present: Some(b.present.unwrap_or(true)),
                        fail_send: b.fail_send,
                    });
                }
            }
            if b.reset_counters || b.clear {
                shared
                    .driver_mock_sends
                    .store(0, Ordering::Relaxed);
                shared
                    .driver_gamepad_sends
                    .store(0, Ordering::Relaxed);
                if let Ok(mut last) = shared.driver_gamepad_last.lock() {
                    *last = None;
                }
                shared
                    .sendinput_mouse_calls
                    .store(0, Ordering::Relaxed);
            }
            log::info(format!(
                "QA: симуляция драйвера мыши {}",
                if b.clear {
                    "выключена".to_string()
                } else {
                    format!(
                        "present={} fail_send={}",
                        b.present.unwrap_or(true),
                        b.fail_send
                    )
                }
            ));
            send_json(stream, 200, &json!({"ok": true}));
        }
        ("GET", "/api/dev/state") => {
            if !dev_hooks_enabled() {
                return Err((404, "Неизвестный метод API".into()));
            }
            let ib = shared
                .input_backend
                .lock()
                .ok()
                .map(|b| b.clone())
                .unwrap_or_default();
            let ac = shared.anti_cheat.lock().ok().map(|a| a.clone()).unwrap_or_default();
            send_json(stream, 200, &json!({
                "ok": true,
                "input_backend": ib.active,
                "input_backend_reason": ib.reason,
                "driver_state": ib.driver_state,
                "driver_error": ib.driver_error,
                "mock": ib.mock,
                "driver_mock_sends": shared.driver_mock_sends.load(Ordering::Relaxed),
                "driver_gamepad_supported": ib.driver_version.map(|v| v >= 2).unwrap_or(false),
                "driver_gamepad_sends": shared.driver_gamepad_sends.load(Ordering::Relaxed),
                "driver_gamepad_last": gamepad_last_json(shared),
                "sendinput_mouse_calls": shared.sendinput_mouse_calls.load(Ordering::Relaxed),
                "anticheat": {
                    "passive": ac.passive, "active": ac.active, "scan_ok": ac.scan_ok,
                    "detected": ac.detected, "detections": ac.detections, "rules_version": ac.rules_version,
                },
            }));
        }
        ("GET", "/api/logs") => {
            send_json(stream, 200, &json!({ "logs": log::entries(200) }));
        }
        ("GET", "/api/reports") => {
            send_json(stream, 200, &crate::reporter::status_json(shared));
        }
        ("POST", "/api/dev/report") => {
            // QA-only: enqueue a synthetic sanitized report and exercise the
            // reporter queue/sender without crashing the running process.
            if !dev_hooks_enabled() {
                return Err((404, "Неизвестный метод API".into()));
            }
            let body: Value = parse_json(&req)?;
            match crate::reporter::dev_enqueue(shared, &body) {
                Ok(v) => send_json(stream, 200, &v),
                Err(e) => return Err((500, e)),
            }
        }
        ("POST", "/api/ui/focus") => {
            #[derive(serde::Deserialize)]
            struct B { #[serde(default)] focused: bool }
            let b: B = parse_json(&req)?;
            shared.set_ui_focus(b.focused);
            send_json(stream, 200, &json!({"ok": true}));
        }
        ("POST", "/api/pad-mode") => {
            #[derive(serde::Deserialize)]
            struct B {
                mode: String,
                #[serde(default)]
                remember: Option<bool>,
            }
            let b: B = parse_json(&req)?;
            let remember = b.remember.unwrap_or(true);
            shared.apply_pad_mode_choice(&b.mode, remember).map_err(|e| (400, e))?;
            let cfg = shared.cfg_arc();
            let v = json!({
                "ok": true,
                "pad_mode": pad_mode_json(shared),
                "config": &*cfg,
                "save": save_json(shared),
                "cfg_seq": shared.cfg_seq(),
            });
            send_json(stream, 200, &v);
        }
        ("PUT", "/api/config") => {
            let cfg: ConfigV2 = parse_json(&req)?;
            // The limit is enforced explicitly here instead of silently
            // truncating extra profiles inside ConfigV2::clamped().
            let limit = crate::model::MAX_PROFILES;
            if cfg.profiles.len() > limit {
                return Err((
                    400,
                    format!(
                        "Лимит профилей — {limit}. Сейчас в запросе {}; удалите лишние профили и повторите сохранение.",
                        cfg.profiles.len()
                    ),
                ));
            }
            let clean = shared.replace_cfg(cfg);
            log::set_level_str(&clean.app.log_level);
            let v = json!({"ok": true, "config": clean, "save": save_json(shared), "cfg_seq": shared.cfg_seq()});
            send_json(stream, 200, &v);
        }
        ("POST", "/api/enabled") => {
            #[derive(serde::Deserialize)]
            struct B { enabled: bool }
            let b: B = parse_json(&req)?;
            shared.enabled.store(b.enabled, Ordering::Relaxed);
            log::info(if b.enabled { "Ввод включён (web-UI)" } else { "Ввод приостановлен (web-UI)" });
            send_json(stream, 200, &json!({"ok": true}));
        }
        ("POST", "/api/profile/active") => {
            #[derive(serde::Deserialize)]
            struct B { #[serde(default)] id: Option<String> }
            let b: B = parse_json(&req)?;
            let cfg = shared.cfg_arc();
            let chosen = b.id.filter(|id| cfg.find_profile(id).is_some());
            if let Ok(mut m) = shared.manual_profile.lock() {
                *m = chosen.clone();
            }
            if let Some(id) = &chosen {
                log::info(format!("Профиль выбран вручную: {id}"));
            } else {
                log::info("Профиль: автоматический режим");
            }
            send_json(stream, 200, &json!({"ok": true}));
        }
        ("POST", "/api/electronika/active") => {
            // RC9.5: the electronika screen reports focus/activity; while the
            // deadline is armed the engine mutes built-in profile/system input
            // (the live stream keeps delivering raw gamepad state). The UI
            // refreshes active=true every ~2 s; 5 s TTL fails safe on a closed
            // tab or crashed browser.
            #[derive(serde::Deserialize)]
            struct B {
                #[serde(default)]
                active: bool,
            }
            let b: B = parse_json(&req)?;
            let now_ms = unsafe { GetTickCount64() };
            let ttl_ms: u64 = 5000;
            let until = if b.active { now_ms.saturating_add(ttl_ms) } else { 0 };
            shared.electronika_capture_until.store(until, Ordering::Relaxed);
            let active_now = crate::state::electronika_capture_active(until, unsafe { GetTickCount64() });
            send_json(stream, 200, &json!({"ok": true, "active": active_now, "ttl_ms": ttl_ms}));
        }
        ("GET", "/api/electronika/audio/status") => {
            let result = shared
                .audio
                .lock()
                .map_err(|_| "Audio Engine недоступен".to_string())
                .map(|mut audio| audio.electronika_status_json());
            send_electronika_action(stream, result)?;
        }
        ("POST", "/api/electronika/audio/prepare") => {
            // Untrusted cartridge descriptor (id/title/tick_ms/controls/sounds).
            // The audio engine itself builds instruments, theme score and cues.
            let descriptor: Value = parse_json(&req)?;
            let result = shared
                .audio
                .lock()
                .map_err(|_| "Audio Engine недоступен".to_string())
                .and_then(|mut audio| audio.prepare_electronika(&descriptor));
            send_electronika_action(stream, result)?;
        }
        ("POST", "/api/electronika/audio/event") => {
            #[derive(serde::Deserialize)]
            struct B {
                name: String,
            }
            let b: B = parse_json(&req)?;
            let result = shared
                .audio
                .lock()
                .map_err(|_| "Audio Engine недоступен".to_string())
                .and_then(|mut audio| audio.play_electronika_event(&b.name));
            send_electronika_action(stream, result)?;
        }
        ("POST", "/api/electronika/audio/events") => {
            // Batch of cue events (one HTTP round-trip per UI tick). The live
            // mixer accepts up to 128 events/s in a rolling window; overflow is
            // reported in the status (`last_batch`, `rate_limited_events`).
            #[derive(serde::Deserialize)]
            struct B {
                events: Vec<String>,
            }
            let b: B = parse_json(&req)?;
            let result = shared
                .audio
                .lock()
                .map_err(|_| "Audio Engine недоступен".to_string())
                .and_then(|mut audio| audio.play_electronika_events(&b.events));
            send_electronika_action(stream, result)?;
        }
        ("POST", "/api/electronika/audio/pause") => {
            let result = shared
                .audio
                .lock()
                .map_err(|_| "Audio Engine недоступен".to_string())
                .and_then(|mut audio| audio.pause_electronika());
            send_electronika_action(stream, result)?;
        }
        ("POST", "/api/electronika/audio/resume") => {
            let result = shared
                .audio
                .lock()
                .map_err(|_| "Audio Engine недоступен".to_string())
                .and_then(|mut audio| audio.resume_electronika());
            send_electronika_action(stream, result)?;
        }
        ("POST", "/api/electronika/audio/music") => {
            #[derive(serde::Deserialize)]
            struct B {
                gain: f32,
            }
            let b: B = parse_json(&req)?;
            let result = shared
                .audio
                .lock()
                .map_err(|_| "Audio Engine недоступен".to_string())
                .and_then(|mut audio| {
                    audio.set_electronika_music_gain(b.gain)?;
                    Ok(audio.electronika_status_json())
                });
            send_electronika_action(stream, result)?;
        }
        ("POST", "/api/electronika/audio/theme") => {
            let result = shared
                .audio
                .lock()
                .map_err(|_| "Audio Engine недоступен".to_string())
                .and_then(|mut audio| audio.play_electronika_theme());
            send_electronika_action(stream, result)?;
        }
        ("POST", "/api/electronika/audio/preview") => {
            let result = shared
                .audio
                .lock()
                .map_err(|_| "Audio Engine недоступен".to_string())
                .and_then(|mut audio| audio.play_electronika_preview());
            send_electronika_action(stream, result)?;
        }
        ("POST", "/api/electronika/audio/volume") => {
            #[derive(serde::Deserialize)]
            struct B {
                volume: f32,
            }
            let b: B = parse_json(&req)?;
            let result = shared
                .audio
                .lock()
                .map_err(|_| "Audio Engine недоступен".to_string())
                .and_then(|mut audio| {
                    audio.set_electronika_volume(b.volume)?;
                    Ok(audio.electronika_status_json())
                });
            send_electronika_action(stream, result)?;
        }
        ("POST", "/api/electronika/audio/stop") => {
            let result = shared
                .audio
                .lock()
                .map_err(|_| "Audio Engine недоступен".to_string())
                .map(|mut audio| {
                    audio.stop_electronika();
                    audio.electronika_status_json()
                });
            send_electronika_action(stream, result)?;
        }
        ("POST", "/api/electronika/audio/export") => {
            #[derive(Default, serde::Deserialize)]
            struct B {
                #[serde(default)]
                container: Option<String>,
                #[serde(default)]
                bits: Option<u8>,
            }
            let raw: B = if req.body.iter().all(|byte| byte.is_ascii_whitespace()) {
                B::default()
            } else {
                parse_json(&req)?
            };
            let container = match crate::audio_service::AudioExportContainer::parse(
                raw.container.as_deref().unwrap_or("wav"),
            ) {
                Ok(value) => value,
                Err(error) => return Err((400, error)),
            };
            let bits = raw.bits.unwrap_or(16);
            let result = shared
                .audio
                .lock()
                .map_err(|_| "Audio Engine недоступен".to_string())
                .and_then(|mut audio| audio.export_electronika(container, bits));
            match result {
                Ok((bytes, meta)) => {
                    let flac = container == crate::audio_service::AudioExportContainer::Flac;
                    let filename = meta["filename"]
                        .as_str()
                        .unwrap_or(if flac { "electronika-preview.flac" } else { "electronika-preview.wav" })
                        .to_string();
                    let disposition = format!("attachment; filename=\"{filename}\"");
                    send_response(
                        stream,
                        200,
                        if flac { "audio/flac" } else { "audio/wav" },
                        &bytes,
                        &[("Content-Disposition", &disposition)],
                    );
                }
                Err(error) => send_json(stream, 200, &json!({"ok": false, "error": error})),
            }
        }
        ("POST", "/api/ui/mode") => {
            #[derive(serde::Deserialize)]
            struct B {
                mode: UiMode,
            }
            let b: B = parse_json(&req)?;
            let cur = shared.cfg_arc();
            if cur.app.ui_mode == b.mode {
                send_json(stream, 200, &json!({
                    "ok": true,
                    "config": (*cur).clone(),
                    "save": save_json(shared),
                    "cfg_seq": shared.cfg_seq(),
                }));
            } else {
                drop(cur);
                let mut cfg = (*shared.cfg_arc()).clone();
                cfg.app.ui_mode = b.mode;
                let clean = shared.replace_cfg(cfg);
                log::info(format!(
                    "Режим интерфейса переключён: {}",
                    match b.mode {
                        UiMode::Simple => "упрощённый",
                        UiMode::Advanced => "продвинутый",
                    }
                ));
                send_json(stream, 200, &json!({
                    "ok": true,
                    "config": clean,
                    "save": save_json(shared),
                    "cfg_seq": shared.cfg_seq(),
                }));
            }
        }
        ("POST", "/api/recommendations/apply") => {
            #[derive(serde::Deserialize)]
            struct B { id: String }
            let b: B = parse_json(&req)?;
            let pid: Option<String> = if let Some(rest) = b.id.strip_prefix("preset:") {
                Some(rest.to_string())
            } else if b.id == "browser_tabs" {
                // Backward-compatible id from older UI builds.
                shared
                    .runtime
                    .lock()
                    .ok()
                    .and_then(|r| r.active_profile.clone())
            } else {
                None
            };
            let Some(pid) = pid else {
                send_json(stream, 200, &json!({"ok": false, "error": "Неизвестная рекомендация"}));
                return Ok(());
            };
            let mut cfg = (*shared.cfg_arc()).clone();
            // Snapshot the profile before applying so Simple/Advanced users can
            // undo a recommended preset exactly (last 5 snapshots kept).
            let snapshot = cfg.find_profile(&pid).cloned();
            let undo_token = if snapshot.is_some() {
                let token = format!("undo-{}", shared.preset_seq.fetch_add(1, Ordering::Relaxed) + 1);
                if let (Some(old), Ok(mut q)) = (snapshot, shared.preset_snapshots.lock()) {
                    q.push_back((token.clone(), pid.clone(), old));
                    while q.len() > 5 {
                        q.pop_front();
                    }
                }
                Some(token)
            } else {
                None
            };
            if crate::presets::apply_preset(&mut cfg, &pid) {
                let clean = shared.replace_cfg(cfg);
                log::info(format!("Применён готовый пресет профиля {pid}"));
                send_json(stream, 200, &json!({
                    "ok": true,
                    "config": clean,
                    "undo_token": undo_token,
                    "save": save_json(shared),
                    "cfg_seq": shared.cfg_seq(),
                }));
            } else {
                // Nothing applied: drop the unused snapshot so tokens stay meaningful.
                if let Some(t) = &undo_token {
                    if let Ok(mut q) = shared.preset_snapshots.lock() {
                        q.retain(|(tok, _, _)| tok != t);
                    }
                }
                send_json(stream, 200, &json!({"ok": false, "error": "Для этого профиля нет готового пресета"}));
            }
        }
        ("POST", "/api/recommendations/undo") => {
            #[derive(serde::Deserialize)]
            struct B { token: String }
            let b: B = parse_json(&req)?;
            let taken = {
                match shared.preset_snapshots.lock() {
                    Ok(mut q) => q
                        .iter()
                        .position(|(tok, _, _)| tok == &b.token)
                        .and_then(|i| q.remove(i)),
                    Err(_) => None,
                }
            };
            let Some((_, pid, old_profile)) = taken else {
                send_json(stream, 200, &json!({"ok": false, "error": "Снимок настроек не найден или уже использован"}));
                return Ok(());
            };
            let mut cfg = (*shared.cfg_arc()).clone();
            if let Some(pos) = cfg.profiles.iter().position(|p| p.id == pid) {
                cfg.profiles[pos] = old_profile;
                let clean = shared.replace_cfg(cfg);
                log::info(format!("Восстановлены прежние настройки профиля {pid}"));
                send_json(stream, 200, &json!({
                    "ok": true,
                    "profile": pid,
                    "config": clean,
                    "save": save_json(shared),
                    "cfg_seq": shared.cfg_seq(),
                }));
            } else {
                send_json(stream, 200, &json!({"ok": false, "error": "Профиль для отката больше не существует"}));
            }
        }
        ("POST", "/api/overlay/move") => {
            let mut cfg = (*shared.cfg_arc()).clone();
            cfg.overlay.visible = true;
            shared.replace_cfg(cfg);
            if let Ok(mut g) = shared.overlay_drag_until.lock() {
                *g = Some(Instant::now() + Duration::from_secs(15));
            }
            log::info("Режим перемещения оверлея включён на 15 секунд (web-UI)");
            send_json(stream, 200, &json!({"ok": true, "cfg_seq": shared.cfg_seq()}));
        }
        ("POST", "/api/tester/move") => {
            // Explicit 15 s move session: profile layer is paused, so the
            // L1+L2+□+× hold cannot fire Alt+Tab / Telegram / LMB.
            let mut cfg = (*shared.cfg_arc()).clone();
            cfg.input_tester.visible = true;
            shared.replace_cfg(cfg);
            shared.arm_tester_move();
            log::info("Режим перемещения окна тестера включён на 15 секунд (web-UI)");
            send_json(stream, 200, &json!({
                "ok": true,
                "seconds": 15,
                "cfg_seq": shared.cfg_seq(),
            }));
        }
        ("GET", "/api/autostart") => {
            send_json(stream, 200, &autostart_json(&crate::win::autostart_query()));
        }
        ("GET", "/api/extensions") => {
            send_json(stream, 200, &json!({"ok": true, "extensions": crate::extensions::list_json(shared)}));
        }
        ("POST", "/api/extensions/toggle") => {
            #[derive(serde::Deserialize)]
            struct B {
                id: String,
                enabled: bool,
            }
            let b: B = parse_json(&req)?;
            match crate::extensions::set_enabled(shared, &b.id, b.enabled) {
                Ok(list) => {
                    let ext = serde_json::to_value(&list).unwrap_or_else(|_| json!([]));
                    send_json(stream, 200, &json!({"ok": true, "extensions": ext}));
                }
                Err(e) => send_json(stream, 200, &json!({"ok": false, "error": e})),
            }
        }
        ("POST", "/api/extensions/license") => {
            // Host-only installation of a paid-extension license token. The
            // token is verified here (pinned license key ring + rotation
            // window + device binding + extension id + installed version);
            // the extension process never sees or validates the token.
            #[derive(serde::Deserialize)]
            struct B {
                id: String,
                token: serde_json::Value,
                signature: String,
            }
            let b: B = parse_json(&req)?;
            let id = b.id.trim().to_string();
            if !crate::extensions::valid_extension_id(&id) {
                send_json(stream, 200, &json!({"ok": false, "error": "Некорректный идентификатор расширения"}));
            } else if let Some(pkg) = crate::extensions::discover_packages().into_iter().find(|p| p.id == id && p.valid) {
                fn decode_license_signature(text: &str) -> Result<Vec<u8>, String> {
                    let s = text.trim();
                    if s.is_empty() {
                        return Err("пустая подпись лицензии".into());
                    }
                    if s.starts_with("DSM-") {
                        if s.len() > 16 * 1024 {
                            return Err("конверт подписи слишком большой".into());
                        }
                        return Ok(s.as_bytes().to_vec());
                    }
                    let hex: String = s.chars().filter(|c| !c.is_whitespace()).collect();
                    if hex.len() < 64 || hex.len() % 2 != 0 || hex.len() > 2 * 16 * 1024 || !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
                        return Err("подпись лицензии: ожидается hex или конверт DSM-SIG2/DSM-ROT1".into());
                    }
                    let mut out = Vec::with_capacity(hex.len() / 2);
                    let bytes = hex.as_bytes();
                    for i in (0..bytes.len()).step_by(2) {
                        let hi = (bytes[i] as char).to_digit(16).unwrap_or(0) as u8;
                        let lo = (bytes[i + 1] as char).to_digit(16).unwrap_or(0) as u8;
                        out.push((hi << 4) | lo);
                    }
                    Ok(out)
                }
                let token_bytes: Result<Vec<u8>, String> = match &b.token {
                    serde_json::Value::String(s) => Ok(s.as_bytes().to_vec()),
                    v => serde_json::to_vec(v).map_err(|e| format!("токен лицензии: {e}")),
                };
                let result = token_bytes.and_then(|token_bytes| {
                    if token_bytes.is_empty() || token_bytes.len() > 64 * 1024 {
                        return Err("файл лицензии пуст или слишком большой".into());
                    }
                    let sig_bytes = decode_license_signature(&b.signature)?;
                    let key = crate::device_key::DeviceKey::open_or_create()?;
                    let thumb = key.thumbprint()?;
                    crate::license::install_extension_token(
                        &crate::v2config::data_dir(),
                        &id,
                        &token_bytes,
                        &sig_bytes,
                        &pkg.version,
                        &thumb,
                    )
                });
                match result {
                    Ok(grant) => {
                        log::info(format!("Лицензия расширения принята: {} v{}", grant.id, pkg.version));
                        // Let the supervisor tick notice the epoch bump and publish
                        // the fresh `licensed` state before answering the UI.
                        std::thread::sleep(std::time::Duration::from_millis(140));
                        send_json(stream, 200, &json!({
                            "ok": true,
                            "grant": {
                                "id": grant.id,
                                "min_version": grant.min_version,
                                "max_version": grant.max_version,
                                "plan": grant.plan,
                            },
                            "extensions": crate::extensions::list_json(shared),
                        }));
                    }
                    Err(e) => send_json(stream, 200, &json!({"ok": false, "error": e})),
                }
            } else {
                send_json(stream, 200, &json!({"ok": false, "error": "Расширение не найдено: папка отсутствует или манифест некорректен"}));
            }
        }
        ("GET", "/api/stt/config") => {
            send_json(
                stream,
                200,
                &json!({"ok": true, "config": crate::stt_config::load_public()}),
            );
        }
        ("PUT", "/api/stt/config") => {
            let patch: serde_json::Value = parse_json(&req)?;
            match crate::stt_config::save_patch(&patch) {
                Ok(cfg) => {
                    let enabled = shared
                        .ext_enabled
                        .lock()
                        .map(|m| m.get("stt").copied().unwrap_or(false))
                        .unwrap_or(false);
                    let mut restarted = false;
                    if enabled {
                        match crate::extensions::restart(shared, "stt") {
                            Ok(_) => restarted = true,
                            Err(e) => log::warn(format!("STT: перезапуск после сохранения настроек не удался: {e}")),
                        }
                    }
                    let ext = crate::extensions::list_json(shared);
                    send_json(
                        stream,
                        200,
                        &json!({"ok": true, "config": cfg, "restarted": restarted, "extensions": ext}),
                    );
                }
                Err(e) => send_json(stream, 200, &json!({"ok": false, "error": e})),
            }
        }
        ("GET", "/api/swipe/config") => {
            send_json(
                stream,
                200,
                &json!({"ok": true, "config": crate::swipe_config::load_public()}),
            );
        }
        ("PUT", "/api/swipe/config") => {
            let patch: serde_json::Value = parse_json(&req)?;
            match crate::swipe_config::save_patch(&patch) {
                Ok((mut cfg, reset_requested)) => {
                    let enabled = shared
                        .ext_enabled
                        .lock()
                        .map(|m| m.get("swipe-keypad").copied().unwrap_or(false))
                        .unwrap_or(false);
                    let mut restarted = false;
                    if enabled {
                        match crate::extensions::restart(shared, "swipe-keypad") {
                            Ok(_) => restarted = true,
                            Err(e) => log::warn(format!(
                                "Swipe-KeyPad: перезапуск после сохранения настроек не удался: {e}"
                            )),
                        }
                    }
                    if reset_requested {
                        match crate::swipe_config::clear_reset() {
                            Ok(cleared) => cfg = cleared,
                            Err(e) => log::warn(format!(
                                "Swipe-KeyPad: не удалось сбросить флаг reset_adaptation: {e}"
                            )),
                        }
                    }
                    let ext = crate::extensions::list_json(shared);
                    send_json(
                        stream,
                        200,
                        &json!({
                            "ok": true,
                            "config": cfg,
                            "restarted": restarted,
                            "reset_adaptation": reset_requested,
                            "extensions": ext
                        }),
                    );
                }
                Err(e) => send_json(stream, 200, &json!({"ok": false, "error": e})),
            }
        }
        ("GET", "/api/wallpaper/status") => {
            send_json(stream, 200, &wallpaper_json(shared));
        }
        ("POST", "/api/wallpaper/unlock") => {
            // Secret code on the About screen (↑↑↓↓←→←→△) calls this.
            let result = shared
                .wallpaper
                .lock()
                .map_err(|_| "Хранилище обоев недоступно".to_string())
                .map(|mut store| {
                    store.unlock_secret();
                    store.status_json()
                });
            match result {
                Ok(status) => send_json(stream, 200, &json!({"ok": true, "wallpaper": status})),
                Err(error) => send_json(stream, 200, &json!({"ok": false, "error": error})),
            }
        }
        ("POST", "/api/wallpaper/custom") => {
            // Raw GIF/SVG/JPEG/PNG bytes in the body; optional percent-encoded
            // display name in X-DSM-Wallpaper-Name. The type is detected by
            // magic bytes, never by a client-supplied path or extension.
            let raw_name = req
                .headers
                .get("x-dsm-wallpaper-name")
                .map(|value| percent_decode(value))
                .unwrap_or_else(|| "wallpaper".to_string());
            let result = shared
                .wallpaper
                .lock()
                .map_err(|_| "Хранилище обоев недоступно".to_string())
                .and_then(|mut store| {
                    store.store_custom(&raw_name, &req.body)?;
                    Ok(store.status_json())
                });
            match result {
                Ok(status) => send_json(stream, 200, &json!({"ok": true, "wallpaper": status})),
                Err(error) => send_json(stream, 200, &json!({"ok": false, "error": error})),
            }
        }
        ("GET", "/api/wallpaper/custom") => {
            let image: Option<(String, Vec<u8>)> = shared
                .wallpaper
                .lock()
                .ok()
                .and_then(|store| store.custom_image());
            match image {
                Some((mime, bytes)) => {
                    // Even if opened directly in a tab, the SVG/HTML payload
                    // must not run scripts; the UI loads it through a blob URL.
                    let csp = "default-src 'none'; style-src 'unsafe-inline'; sandbox";
                    send_response(
                        stream,
                        200,
                        &mime,
                        &bytes,
                        &[
                            ("Content-Security-Policy", csp),
                            ("Content-Disposition", "inline"),
                        ],
                    );
                }
                None => send_json(
                    stream,
                    404,
                    &json!({"ok": false, "error": "Своя картинка не загружена"}),
                ),
            }
        }
        ("DELETE", "/api/wallpaper/custom") => {
            let result = shared
                .wallpaper
                .lock()
                .map_err(|_| "Хранилище обоев недоступно".to_string())
                .map(|mut store| {
                    store.remove_custom();
                    store.status_json()
                });
            match result {
                Ok(status) => send_json(stream, 200, &json!({"ok": true, "wallpaper": status})),
                Err(error) => send_json(stream, 200, &json!({"ok": false, "error": error})),
            }
        }
        ("GET", "/api/audio/status") => {
            send_json(stream, 200, &audio_status_response(shared));
        }
        ("GET", "/api/audio/visualizer") => {
            send_json(stream, 200, &audio_visualizer_response(shared));
        }
        ("POST", "/api/audio/load") => {
            // Raw WAV/MIDI bytes in the body; optional percent-encoded display
            // name in X-DSM-Audio-Name. The engine parses by magic, never by a
            // client-supplied path or extension.
            let raw_name = req
                .headers
                .get("x-dsm-audio-name")
                .map(|value| percent_decode(value))
                .unwrap_or_else(|| "audio".to_string());
            let result = match shared.audio.lock() {
                Ok(mut audio) => match audio.load(&raw_name, &req.body) {
                    Ok(()) => Ok(audio.status_json()),
                    Err(error) => Err(error),
                },
                Err(_) => Err("Audio Engine недоступен".to_string()),
            };
            match result {
                Ok(status) => send_json(
                    stream,
                    200,
                    &json!({"ok": true, "audio": status}),
                ),
                Err(error) => send_json(stream, 200, &json!({"ok": false, "error": error})),
            }
        }
        ("POST", "/api/audio/play") => {
            let result = shared
                .audio
                .lock()
                .map_err(|_| "Audio Engine недоступен".to_string())
                .and_then(|mut audio| {
                    audio.play()?;
                    Ok(audio.status_json())
                });
            send_audio_action(stream, result)?;
        }
        ("POST", "/api/audio/pause") => {
            let result = shared
                .audio
                .lock()
                .map_err(|_| "Audio Engine недоступен".to_string())
                .and_then(|mut audio| {
                    audio.pause()?;
                    Ok(audio.status_json())
                });
            send_audio_action(stream, result)?;
        }
        ("POST", "/api/audio/resume") => {
            let result = shared
                .audio
                .lock()
                .map_err(|_| "Audio Engine недоступен".to_string())
                .and_then(|mut audio| {
                    audio.resume()?;
                    Ok(audio.status_json())
                });
            send_audio_action(stream, result)?;
        }
        ("POST", "/api/audio/stop") => {
            let result = shared
                .audio
                .lock()
                .map_err(|_| "Audio Engine недоступен".to_string())
                .map(|mut audio| {
                    audio.stop();
                    audio.status_json()
                });
            send_audio_action(stream, result)?;
        }
        ("POST", "/api/audio/seek") => {
            #[derive(serde::Deserialize)]
            struct B {
                seconds: f64,
            }
            let body: B = parse_json(&req)?;
            let result = shared
                .audio
                .lock()
                .map_err(|_| "Audio Engine недоступен".to_string())
                .and_then(|mut audio| {
                    audio.seek(body.seconds)?;
                    Ok(audio.status_json())
                });
            send_audio_action(stream, result)?;
        }
        ("POST", "/api/audio/volume") => {
            #[derive(serde::Deserialize)]
            struct B {
                volume: f32,
            }
            let body: B = parse_json(&req)?;
            let result = shared
                .audio
                .lock()
                .map_err(|_| "Audio Engine недоступен".to_string())
                .and_then(|mut audio| {
                    audio.set_volume(body.volume)?;
                    Ok(audio.status_json())
                });
            send_audio_action(stream, result)?;
        }
        ("POST", "/api/audio/render") => {
            let selection = parse_audio_export_request(&req)?;
            let result = shared
                .audio
                .lock()
                .map_err(|_| "Audio Engine недоступен".to_string())
                .and_then(|mut audio| {
                    let (_bytes, meta) = audio.export_selected(
                        selection.container,
                        selection.format,
                        selection.bits,
                        selection.rate,
                        selection.channels,
                    )?;
                    Ok((audio.status_json(), meta))
                });
            match result {
                Ok((status, meta)) => send_json(
                    stream,
                    200,
                    &json!({"ok": true, "audio": status, "export": meta}),
                ),
                Err(error) => send_json(stream, 200, &json!({"ok": false, "error": error})),
            }
        }
        ("POST", "/api/audio/export") => {
            let selection = parse_audio_export_request(&req)?;
            let result = shared
                .audio
                .lock()
                .map_err(|_| "Audio Engine недоступен".to_string())
                .and_then(|mut audio| {
                    let (bytes, meta) = audio.export_selected(
                        selection.container,
                        selection.format,
                        selection.bits,
                        selection.rate,
                        selection.channels,
                    )?;
                    let status = audio.status_json();
                    Ok((bytes, meta, status))
                });
            match result {
                Ok((bytes, meta, _status)) => {
                    let flac = selection.container == crate::audio_service::AudioExportContainer::Flac;
                    let filename = meta["filename"]
                        .as_str()
                        .unwrap_or(if flac { "audio.flac" } else { "audio.wav" })
                        .to_string();
                    let disposition = format!("attachment; filename=\"{filename}\"");
                    send_response(
                        stream,
                        200,
                        if flac { "audio/flac" } else { "audio/wav" },
                        &bytes,
                        &[("Content-Disposition", &disposition)],
                    );
                }
                Err(error) => send_json(stream, 200, &json!({"ok": false, "error": error})),
            }
        }
        ("GET", "/api/music/status") => {
            let app_cfg = shared.cfg_arc().app.clone();
            let music = match shared.audio.lock() {
                Ok(mut audio) => Ok(audio.music_status_json()),
                Err(_) => Err("Audio Engine недоступен".to_string()),
            };
            let cfg_json = json!({
                "music_mode": app_cfg.music_mode.as_str(),
                "music_volume": app_cfg.music_volume,
                "music_layer_gain": app_cfg.music_layer_gain,
                "music_follow_tempo": app_cfg.music_follow_tempo,
                "music_auto_transitions": app_cfg.music_auto_transitions,
                "music_source": app_cfg.music_source.as_str(),
            });
            match music {
                Ok(music) => send_json(stream, 200, &json!({"ok": true, "music": music, "config": cfg_json})),
                Err(error) => send_json(stream, 200, &json!({"ok": false, "error": error})),
            }
        }
        ("POST", "/api/music/analyze") => {
            // Empty/JSON body analyzes the currently loaded source; raw audio
            // bytes (WAV/FLAC/MP3/MIDI) are loaded first, then analyzed.
            let trimmed_start = req.body.iter().position(|b| !b.is_ascii_whitespace());
            let raw_audio = match trimmed_start {
                // JSON bodies ({...} or [...]) keep the already loaded source;
                // anything else (RIFF/fLaC/ID3/MPEG/MThd magic) is raw audio.
                Some(i) => req.body[i] != b'{' && req.body[i] != b'[',
                None => false,
            };
            let result = shared
                .audio
                .lock()
                .map_err(|_| "Audio Engine недоступен".to_string())
                .and_then(|mut audio| {
                    if raw_audio {
                        audio.load("upload", &req.body)?;
                    }
                    audio.analyze_loaded_tempo()?;
                    Ok(audio.music_status_json())
                });
            match result {
                Ok(music) => send_json(stream, 200, &json!({"ok": true, "music": music})),
                Err(error) => send_json(stream, 200, &json!({"ok": false, "error": error})),
            }
        }
        ("POST", "/api/music/prepare") => {
            #[derive(Default, serde::Deserialize)]
            struct B {
                #[serde(default)]
                style: Option<String>,
                #[serde(default)]
                seed: Option<u64>,
                #[serde(default)]
                layers: Option<Vec<String>>,
                #[serde(default)]
                beats: Option<u32>,
                #[serde(default)]
                adaptive: Option<bool>,
                #[serde(default)]
                state: Option<String>,
            }
            let body: B = if req.body.iter().all(|b| b.is_ascii_whitespace()) {
                B::default()
            } else {
                parse_json(&req)?
            };
            let result = shared
                .audio
                .lock()
                .map_err(|_| "Audio Engine недоступен".to_string())
                .and_then(|mut audio| {
                    if body.adaptive.unwrap_or(false) {
                        audio.prepare_music_adaptive(
                            body.style.as_deref(),
                            body.seed,
                            body.state.as_deref(),
                        )
                    } else {
                        audio.prepare_music_layer(
                            body.style.as_deref(),
                            body.seed,
                            body.layers.as_deref(),
                            body.beats,
                        )?;
                        Ok(audio.music_status_json())
                    }
                });
            match result {
                Ok(music) => send_json(stream, 200, &json!({"ok": true, "music": music})),
                Err(error) => send_json(stream, 200, &json!({"ok": false, "error": error})),
            }
        }
        ("POST", "/api/music/play") => {
            #[derive(Default, serde::Deserialize)]
            struct B {
                #[serde(default)]
                target: Option<String>,
                #[serde(default)]
                state: Option<String>,
                #[serde(default)]
                volume: Option<f32>,
                #[serde(default)]
                layer_gain: Option<f32>,
                #[serde(default)]
                auto_transitions: Option<bool>,
            }
            let body: B = if req.body.iter().all(|b| b.is_ascii_whitespace()) {
                B::default()
            } else {
                parse_json(&req)?
            };
            let app_cfg = shared.cfg_arc().app.clone();
            let target = body
                .target
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| app_cfg.music_source.as_str().to_string());
            let volume = body
                .volume
                .unwrap_or(app_cfg.music_volume as f32 / 100.0);
            let gain = body.layer_gain.unwrap_or(app_cfg.music_layer_gain);
            let auto_transitions = body
                .auto_transitions
                .unwrap_or(app_cfg.music_auto_transitions);
            let state = body.state;
            let result = shared
                .audio
                .lock()
                .map_err(|_| "Audio Engine недоступен".to_string())
                .and_then(|mut audio| {
                    audio.music_sync(
                        None,
                        None,
                        None,
                        None,
                        None,
                        None,
                        Some(auto_transitions),
                        None,
                    )?;
                    audio.music_play(Some(&target), state.as_deref(), Some(volume), Some(gain))
                });
            match result {
                Ok(music) => send_json(stream, 200, &json!({"ok": true, "music": music})),
                Err(error) => send_json(stream, 200, &json!({"ok": false, "error": error})),
            }
        }
        ("POST", "/api/music/pause") => {
            let result = shared
                .audio
                .lock()
                .map_err(|_| "Audio Engine недоступен".to_string())
                .and_then(|mut audio| audio.music_pause());
            match result {
                Ok(music) => send_json(stream, 200, &json!({"ok": true, "music": music})),
                Err(error) => send_json(stream, 200, &json!({"ok": false, "error": error})),
            }
        }
        ("POST", "/api/music/resume") => {
            let result = shared
                .audio
                .lock()
                .map_err(|_| "Audio Engine недоступен".to_string())
                .and_then(|mut audio| audio.music_resume());
            match result {
                Ok(music) => send_json(stream, 200, &json!({"ok": true, "music": music})),
                Err(error) => send_json(stream, 200, &json!({"ok": false, "error": error})),
            }
        }
        ("POST", "/api/music/stop") => {
            let result = shared
                .audio
                .lock()
                .map_err(|_| "Audio Engine недоступен".to_string())
                .map(|mut audio| audio.music_stop());
            match result {
                Ok(music) => send_json(stream, 200, &json!({"ok": true, "music": music})),
                Err(error) => send_json(stream, 200, &json!({"ok": false, "error": error})),
            }
        }
        ("POST", "/api/music/sync") => {
            #[derive(Default, serde::Deserialize)]
            struct B {
                #[serde(default)]
                lock: Option<String>,
                #[serde(default)]
                octave: Option<String>,
                #[serde(default)]
                align: Option<String>,
                #[serde(default)]
                quantize: Option<String>,
                #[serde(default)]
                max_bpm_error_pct: Option<f32>,
                #[serde(default)]
                crossfade_ms: Option<u16>,
                #[serde(default)]
                auto_transitions: Option<bool>,
                #[serde(default)]
                tempo: Option<f32>,
            }
            let body: B = if req.body.iter().all(|b| b.is_ascii_whitespace()) {
                B::default()
            } else {
                parse_json(&req)?
            };
            let result = shared
                .audio
                .lock()
                .map_err(|_| "Audio Engine недоступен".to_string())
                .and_then(|mut audio| {
                    audio.music_sync(
                        body.lock.as_deref(),
                        body.octave.as_deref(),
                        body.align.as_deref(),
                        body.quantize.as_deref(),
                        body.max_bpm_error_pct,
                        body.crossfade_ms,
                        body.auto_transitions,
                        body.tempo,
                    )
                });
            match result {
                Ok(music) => send_json(stream, 200, &json!({"ok": true, "music": music})),
                Err(error) => send_json(stream, 200, &json!({"ok": false, "error": error})),
            }
        }
        ("POST", "/api/music/transition") => {
            #[derive(Default, serde::Deserialize)]
            struct B {
                #[serde(default)]
                kind: Option<String>,
                #[serde(default)]
                beats: Option<u8>,
                #[serde(default)]
                quantize: Option<String>,
                #[serde(default)]
                target: Option<String>,
                #[serde(default)]
                gain: Option<f32>,
            }
            let body: B = if req.body.iter().all(|b| b.is_ascii_whitespace()) {
                B::default()
            } else {
                parse_json(&req)?
            };
            let result = shared
                .audio
                .lock()
                .map_err(|_| "Audio Engine недоступен".to_string())
                .and_then(|mut audio| {
                    audio.music_transition(
                        body.kind.as_deref(),
                        body.beats,
                        body.quantize.as_deref(),
                        body.target.as_deref(),
                        body.gain,
                    )
                });
            match result {
                Ok(music) => {
                    let transition = music["transition"].clone();
                    send_json(stream, 200, &json!({"ok": true, "music": music, "transition": transition}))
                }
                Err(error) => send_json(stream, 200, &json!({"ok": false, "error": error})),
            }
        }
        ("POST", "/api/music/state") => {
            #[derive(Default, serde::Deserialize)]
            struct B {
                #[serde(default)]
                state: Option<String>,
            }
            let body: B = if req.body.iter().all(|b| b.is_ascii_whitespace()) {
                B::default()
            } else {
                parse_json(&req)?
            };
            let state = body.state.unwrap_or_else(|| "game".to_string());
            let result = shared
                .audio
                .lock()
                .map_err(|_| "Audio Engine недоступен".to_string())
                .and_then(|mut audio| audio.set_music_adaptive_state(&state));
            match result {
                Ok(music) => send_json(stream, 200, &json!({"ok": true, "music": music})),
                Err(error) => send_json(stream, 200, &json!({"ok": false, "error": error})),
            }
        }
        ("POST", "/api/music/export") => {
            #[derive(Default, serde::Deserialize)]
            struct B {
                #[serde(default)]
                container: Option<String>,
                #[serde(default)]
                format: Option<String>,
                #[serde(default)]
                bits: Option<u8>,
            }
            let body: B = if req.body.iter().all(|b| b.is_ascii_whitespace()) {
                B::default()
            } else {
                parse_json(&req)?
            };
            let container = crate::audio_service::AudioExportContainer::parse(
                body.container.as_deref().unwrap_or("wav"),
            )
            .map_err(|e| (400, e))?;
            let format = crate::audio_service::AudioExportFormat::parse(
                body.format.as_deref().unwrap_or("i16"),
            )
            .map_err(|e| (400, e))?;
            let result = shared
                .audio
                .lock()
                .map_err(|_| "Audio Engine недоступен".to_string())
                .and_then(|audio| audio.export_music_loop(container, format, body.bits));
            match result {
                Ok((bytes, meta)) => {
                    let flac = container == crate::audio_service::AudioExportContainer::Flac;
                    let filename = meta["filename"]
                        .as_str()
                        .unwrap_or(if flac { "tempo-layer.flac" } else { "tempo-layer.wav" })
                        .to_string();
                    let disposition = format!("attachment; filename=\"{filename}\"");
                    send_response(
                        stream,
                        200,
                        if flac { "audio/flac" } else { "audio/wav" },
                        &bytes,
                        &[("Content-Disposition", &disposition)],
                    );
                }
                Err(error) => send_json(stream, 200, &json!({"ok": false, "error": error})),
            }
        }
        ("GET", "/api/audio/studio/status") => {
            let result = shared
                .audio
                .lock()
                .map(|audio| audio.studio_status_json())
                .map_err(|_| "Audio Engine недоступен".to_string());
            match result {
                Ok(studio) => send_json(stream, 200, &json!({"ok": true, "studio": studio})),
                Err(error) => send_json(stream, 200, &json!({"ok": false, "error": error})),
            }
        }
        ("POST", "/api/audio/studio/render") => {
            #[derive(Default, serde::Deserialize)]
            struct B {
                #[serde(default)]
                style: Option<String>,
                #[serde(default)]
                seed: Option<u64>,
                #[serde(default)]
                bars: Option<u16>,
            }
            let body: B = if req.body.iter().all(|b| b.is_ascii_whitespace()) {
                B::default()
            } else {
                parse_json(&req)?
            };
            let style = body.style.unwrap_or_else(|| "racer".to_string());
            let result = shared
                .audio
                .lock()
                .map_err(|_| "Audio Engine недоступен".to_string())
                .and_then(|mut audio| {
                    let report = audio.render_studio_song(&style, body.seed, body.bars)?;
                    Ok((report, audio.studio_status_json()))
                });
            match result {
                Ok((report, status)) => send_json(stream, 200, &json!({"ok": true, "report": report, "studio": status})),
                Err(error) => send_json(stream, 200, &json!({"ok": false, "error": error})),
            }
        }
        ("POST", "/api/audio/studio/export") => {
            #[derive(Default, serde::Deserialize)]
            struct B {
                #[serde(default)]
                container: Option<String>,
                #[serde(default)]
                format: Option<String>,
                #[serde(default)]
                bits: Option<u8>,
            }
            let body: B = if req.body.iter().all(|b| b.is_ascii_whitespace()) {
                B::default()
            } else {
                parse_json(&req)?
            };
            let container = crate::audio_service::AudioExportContainer::parse(
                body.container.as_deref().unwrap_or("wav"),
            )
            .map_err(|e| (400, e))?;
            let format = crate::audio_service::AudioExportFormat::parse(
                body.format.as_deref().unwrap_or("i16"),
            )
            .map_err(|e| (400, e))?;
            let result = shared
                .audio
                .lock()
                .map_err(|_| "Audio Engine недоступен".to_string())
                .and_then(|audio| audio.export_studio_loop(container, format, body.bits));
            match result {
                Ok((bytes, meta)) => {
                    let flac = container == crate::audio_service::AudioExportContainer::Flac;
                    let filename = meta["filename"]
                        .as_str()
                        .unwrap_or(if flac { "studio.flac" } else { "studio.wav" })
                        .to_string();
                    let disposition = format!("attachment; filename=\"{filename}\"");
                    send_response(
                        stream,
                        200,
                        if flac { "audio/flac" } else { "audio/wav" },
                        &bytes,
                        &[("Content-Disposition", &disposition)],
                    );
                }
                Err(error) => send_json(stream, 200, &json!({"ok": false, "error": error})),
            }
        }
        ("GET", "/api/audio/ambient/status") => {
            let result = shared.audio.lock().map(|a| a.ambient_status_json()).map_err(|_| "Audio Engine недоступен".to_string());
            match result {
                Ok(v) => send_json(stream, 200, &json!({"ok": true, "ambient": v})),
                Err(e) => send_json(stream, 200, &json!({"ok": false, "error": e})),
            }
        }
        ("POST", "/api/audio/ambient/render") => {
            #[derive(Default, serde::Deserialize)]
            struct B {
                #[serde(default)] seed: Option<u64>,
                #[serde(default)] mode: Option<String>,
                #[serde(default)] duration_seconds: Option<f32>,
                #[serde(default)] density: Option<f32>,
                #[serde(default)] motion: Option<f32>,
                #[serde(default)] brightness: Option<f32>,
                #[serde(default)] lufs_target: Option<f32>,
            }
            let b: B = if req.body.iter().all(|x| x.is_ascii_whitespace()) { B::default() } else { parse_json(&req)? };
            let result = shared.audio.lock().map_err(|_| "Audio Engine недоступен".to_string()).and_then(|mut audio| {
                let report = audio.render_ambient_bed(b.seed, b.mode.as_deref(), b.duration_seconds, b.density, b.motion, b.brightness, b.lufs_target)?;
                Ok((report, audio.ambient_status_json()))
            });
            match result {
                Ok((report, status)) => send_json(stream, 200, &json!({"ok": true, "report": report, "ambient": status})),
                Err(e) => send_json(stream, 200, &json!({"ok": false, "error": e})),
            }
        }
        ("POST", "/api/audio/ambient/export") => {
            #[derive(Default, serde::Deserialize)]
            struct B { #[serde(default)] container: Option<String>, #[serde(default)] format: Option<String>, #[serde(default)] bits: Option<u8> }
            let b: B = if req.body.iter().all(|x| x.is_ascii_whitespace()) { B::default() } else { parse_json(&req)? };
            let container = crate::audio_service::AudioExportContainer::parse(b.container.as_deref().unwrap_or("wav")).map_err(|e| (400, e))?;
            let format = crate::audio_service::AudioExportFormat::parse(b.format.as_deref().unwrap_or("i16")).map_err(|e| (400, e))?;
            let result = shared.audio.lock().map_err(|_| "Audio Engine недоступен".to_string()).and_then(|audio| audio.export_ambient_bed(container, format, b.bits));
            match result {
                Ok((bytes, meta)) => {
                    let flac = container == crate::audio_service::AudioExportContainer::Flac;
                    let filename = meta["filename"].as_str().unwrap_or(if flac { "ambient-spatial.flac" } else { "ambient-spatial.wav" }).to_string();
                    let disposition = format!("attachment; filename=\"{filename}\"");
                    send_response(stream, 200, if flac { "audio/flac" } else { "audio/wav" }, &bytes, &[("Content-Disposition", &disposition)]);
                }
                Err(e) => send_json(stream, 200, &json!({"ok": false, "error": e})),
            }
        }
        ("GET", "/api/audio/waiting/status") => {
            let result = shared.audio.lock().map(|a| a.waiting_status_json()).map_err(|_| "Audio Engine недоступен".to_string());
            match result {
                Ok(v) => send_json(stream, 200, &json!({"ok": true, "waiting": v})),
                Err(e) => send_json(stream, 200, &json!({"ok": false, "error": e})),
            }
        }
        ("POST", "/api/audio/waiting/render") => {
            #[derive(Default, serde::Deserialize)]
            struct B {
                #[serde(default)] seed: Option<u64>,
                #[serde(default)] expected_seconds: Option<f32>,
                #[serde(default)] open_ended: Option<bool>,
                #[serde(default)] max_seconds: Option<f32>,
                #[serde(default)] urgency: Option<f32>,
                #[serde(default)] lufs_target: Option<f32>,
            }
            let b: B = if req.body.iter().all(|x| x.is_ascii_whitespace()) { B::default() } else { parse_json(&req)? };
            let result = shared.audio.lock().map_err(|_| "Audio Engine недоступен".to_string()).and_then(|mut audio| {
                let report = audio.render_waiting_bed(b.seed, b.expected_seconds, b.open_ended.unwrap_or(false), b.max_seconds, b.urgency, b.lufs_target)?;
                Ok((report, audio.waiting_status_json()))
            });
            match result {
                Ok((report, status)) => send_json(stream, 200, &json!({"ok": true, "report": report, "waiting": status})),
                Err(e) => send_json(stream, 200, &json!({"ok": false, "error": e})),
            }
        }
        ("POST", "/api/audio/waiting/export") => {
            #[derive(Default, serde::Deserialize)]
            struct B { #[serde(default)] container: Option<String>, #[serde(default)] format: Option<String>, #[serde(default)] bits: Option<u8> }
            let b: B = if req.body.iter().all(|x| x.is_ascii_whitespace()) { B::default() } else { parse_json(&req)? };
            let container = crate::audio_service::AudioExportContainer::parse(b.container.as_deref().unwrap_or("wav")).map_err(|e| (400, e))?;
            let format = crate::audio_service::AudioExportFormat::parse(b.format.as_deref().unwrap_or("i16")).map_err(|e| (400, e))?;
            let result = shared.audio.lock().map_err(|_| "Audio Engine недоступен".to_string()).and_then(|audio| audio.export_waiting_bed(container, format, b.bits));
            match result {
                Ok((bytes, meta)) => {
                    let flac = container == crate::audio_service::AudioExportContainer::Flac;
                    let filename = meta["filename"].as_str().unwrap_or(if flac { "waiting.flac" } else { "waiting.wav" }).to_string();
                    let disposition = format!("attachment; filename=\"{filename}\"");
                    send_response(stream, 200, if flac { "audio/flac" } else { "audio/wav" }, &bytes, &[("Content-Disposition", &disposition)]);
                }
                Err(e) => send_json(stream, 200, &json!({"ok": false, "error": e})),
            }
        }
        ("GET", "/api/audio/surround/status") => {
            let result = shared
                .audio
                .lock()
                .map_err(|_| "Audio Engine недоступен".to_string())
                .map(|mut audio| audio.surround_status_json());
            match result {
                Ok(v) => send_json(stream, 200, &json!({"ok": true, "surround": v})),
                Err(e) => send_json(stream, 200, &json!({"ok": false, "error": e})),
            }
        }
        ("POST", "/api/audio/surround/render") => {
            #[derive(Default, serde::Deserialize)]
            struct B {
                #[serde(default)] source: Option<String>,
                #[serde(default)] style: Option<String>,
                #[serde(default)] seed: Option<u64>,
                #[serde(default)] mode: Option<String>,
                #[serde(default)] bars: Option<u16>,
                #[serde(default)] duration_seconds: Option<f32>,
                #[serde(default)] urgency: Option<f32>,
                #[serde(default)] centre_gain_db: Option<f32>,
                #[serde(default)] surround_gain_db: Option<f32>,
                #[serde(default)] lfe_gain_db: Option<f32>,
                #[serde(default)] ambient_bleed_db: Option<f32>,
                #[serde(default)] bass_management: Option<bool>,
                #[serde(default)] bass_crossover_hz: Option<f32>,
                #[serde(default)] bass_route: Option<String>,
            }
            let b: B = if req.body.iter().all(|x| x.is_ascii_whitespace()) { B::default() } else { parse_json(&req)? };
            let opts = crate::audio_service::SurroundRenderOptions {
                source: b.source.unwrap_or_else(|| "song".to_string()),
                style: b.style,
                seed: b.seed,
                mode: b.mode,
                bars: b.bars,
                duration_seconds: b.duration_seconds,
                urgency: b.urgency,
                centre_gain_db: b.centre_gain_db,
                surround_gain_db: b.surround_gain_db,
                lfe_gain_db: b.lfe_gain_db,
                ambient_bleed_db: b.ambient_bleed_db,
                bass_management: b.bass_management.unwrap_or(false),
                bass_crossover_hz: b.bass_crossover_hz,
                bass_route: b.bass_route,
            };
            let result = shared
                .audio
                .lock()
                .map_err(|_| "Audio Engine недоступен".to_string())
                .and_then(|mut audio| {
                    let report = audio.render_surround_51(opts)?;
                    Ok((report, audio.surround_status_json()))
                });
            match result {
                Ok((report, status)) => send_json(stream, 200, &json!({"ok": true, "report": report, "surround": status})),
                Err(e) => send_json(stream, 200, &json!({"ok": false, "error": e})),
            }
        }
        ("POST", "/api/audio/surround/export") => {
            #[derive(Default, serde::Deserialize)]
            struct B { #[serde(default)] format: Option<String> }
            let b: B = if req.body.iter().all(|x| x.is_ascii_whitespace()) { B::default() } else { parse_json(&req)? };
            let result = shared
                .audio
                .lock()
                .map_err(|_| "Audio Engine недоступен".to_string())
                .and_then(|audio| audio.export_surround_51(b.format.as_deref()));
            match result {
                Ok((bytes, meta)) => {
                    let filename = meta["filename"].as_str().unwrap_or("surround-5.1-f32.wav").to_string();
                    let disposition = format!("attachment; filename=\"{filename}\"");
                    send_response(stream, 200, "audio/wav", &bytes, &[("Content-Disposition", &disposition)]);
                }
                Err(e) => send_json(stream, 200, &json!({"ok": false, "error": e})),
            }
        }
        ("POST", "/api/audio/surround/downmix") => {
            #[derive(Default, serde::Deserialize)]
            struct B { #[serde(default)] container: Option<String>, #[serde(default)] format: Option<String>, #[serde(default)] bits: Option<u8> }
            let b: B = if req.body.iter().all(|x| x.is_ascii_whitespace()) { B::default() } else { parse_json(&req)? };
            let container = crate::audio_service::AudioExportContainer::parse(b.container.as_deref().unwrap_or("wav")).map_err(|e| (400, e))?;
            let format = crate::audio_service::AudioExportFormat::parse(b.format.as_deref().unwrap_or("i16")).map_err(|e| (400, e))?;
            let result = shared
                .audio
                .lock()
                .map_err(|_| "Audio Engine недоступен".to_string())
                .and_then(|audio| audio.export_surround_downmix(container, format, b.bits));
            match result {
                Ok((bytes, meta)) => {
                    let flac = container == crate::audio_service::AudioExportContainer::Flac;
                    let filename = meta["filename"].as_str().unwrap_or(if flac { "surround-downmix.flac" } else { "surround-downmix.wav" }).to_string();
                    let disposition = format!("attachment; filename=\"{filename}\"");
                    send_response(stream, 200, if flac { "audio/flac" } else { "audio/wav" }, &bytes, &[("Content-Disposition", &disposition)]);
                }
                Err(e) => send_json(stream, 200, &json!({"ok": false, "error": e})),
            }
        }
        ("POST", "/api/audio/surround/play") => {
            let result = shared
                .audio
                .lock()
                .map_err(|_| "Audio Engine недоступен".to_string())
                .and_then(|mut audio| audio.surround_play_51());
            match result {
                Ok(playback) => send_json(stream, 200, &json!({"ok": true, "playback": playback})),
                Err(e) => send_json(stream, 200, &json!({"ok": false, "error": e})),
            }
        }
        ("POST", "/api/audio/surround/pause") => {
            let result = shared
                .audio
                .lock()
                .map_err(|_| "Audio Engine недоступен".to_string())
                .and_then(|mut audio| audio.surround_pause_51());
            match result {
                Ok(playback) => send_json(stream, 200, &json!({"ok": true, "playback": playback})),
                Err(e) => send_json(stream, 200, &json!({"ok": false, "error": e})),
            }
        }
        ("POST", "/api/audio/surround/resume") => {
            let result = shared
                .audio
                .lock()
                .map_err(|_| "Audio Engine недоступен".to_string())
                .and_then(|mut audio| audio.surround_resume_51());
            match result {
                Ok(playback) => send_json(stream, 200, &json!({"ok": true, "playback": playback})),
                Err(e) => send_json(stream, 200, &json!({"ok": false, "error": e})),
            }
        }
        ("POST", "/api/audio/surround/stop") => {
            let result = shared
                .audio
                .lock()
                .map_err(|_| "Audio Engine недоступен".to_string())
                .map(|mut audio| audio.surround_stop_51());
            match result {
                Ok(playback) => send_json(stream, 200, &json!({"ok": true, "playback": playback})),
                Err(e) => send_json(stream, 200, &json!({"ok": false, "error": e})),
            }
        }
        ("POST", "/api/audio/export-midi") => {
            let result = shared
                .audio
                .lock()
                .map_err(|_| "Audio Engine недоступен".to_string())
                .and_then(|mut audio| audio.export_midi());
            match result {
                Ok((bytes, meta)) => {
                    let filename = meta["filename"]
                        .as_str()
                        .unwrap_or("audio.mid")
                        .to_string();
                    let disposition = format!("attachment; filename=\"{filename}\"");
                    send_response(
                        stream,
                        200,
                        "audio/midi",
                        &bytes,
                        &[("Content-Disposition", &disposition)],
                    );
                }
                Err(error) => send_json(stream, 200, &json!({"ok": false, "error": error})),
            }
        }
        ("POST", "/api/autostart") => {
            #[derive(serde::Deserialize)]
            struct B {
                enabled: bool,
                #[serde(default = "default_true")]
                tray: bool,
            }
            fn default_true() -> bool {
                true
            }
            let b: B = parse_json(&req)?;
            match crate::win::autostart_set(b.enabled, b.tray) {
                Ok(info) => {
                    log::info(format!(
                        "Автозагрузка Windows: {} (трей: {})",
                        if info.enabled { "включена" } else { "выключена" },
                        if info.tray { "да" } else { "нет" }
                    ));
                    send_json(stream, 200, &json!({"ok": true, "autostart": autostart_json(&info)}));
                }
                Err(e) => send_json(stream, 200, &json!({"ok": false, "error": e})),
            }
        }
        ("POST", "/api/trim") => {
            let (_before, after) = memtrim::trim(shared, "кнопка «Выгрузить UI из памяти»");
            send_json(stream, 200, &json!({"ok": true, "memory": memory_json(&after)}));
        }
        ("POST", "/api/save/flush") => {
            // Called by the UI when the gamepad link drops: persist the latest
            // settings snapshot to disk immediately, without the auto-save debounce.
            shared.flush_save(true);
            send_json(stream, 200, &json!({"ok": true, "save": save_json(shared)}));
        }
        ("POST", "/api/config/relocate") => {
            #[derive(serde::Deserialize)]
            struct B { path: String }
            let b: B = parse_json(&req)?;
            let cfg = (*shared.cfg_arc()).clone();
            match v2config::relocate(&b.path, &cfg) {
                Ok(new_path) => {
                    shared.set_save_path(new_path.clone());
                    let v = json!({
                        "ok": true,
                        "path": new_path.to_string_lossy(),
                        "save": save_json(shared),
                        "config": serde_json::to_value(&*shared.cfg_arc()).unwrap_or(Value::Null),
                    });
                    send_json(stream, 200, &v);
                }
                Err(e) => {
                    send_json(stream, 200, &json!({"ok": false, "error": e}));
                }
            }
        }
        ("POST", "/api/config/browse") => match browse_for_folder() {
            Ok(path) => send_json(stream, 200, &json!({"ok": true, "path": path})),
            Err(e) => send_json(stream, 200, &json!({"ok": false, "error": e})),
        },
        ("POST", "/api/doom/launch") => {
            #[derive(serde::Deserialize)]
            struct B {
                #[serde(default, rename = "continue")]
                cont: bool,
            }
            let b: B = parse_json(&req).unwrap_or(B { cont: false });
            let passive = shared.anti_cheat.lock().map(|a| a.passive).unwrap_or(false);
            if passive {
                send_json(stream, 200, &json!({"ok": false, "error": "Пассивный режим (обнаружен античит): запуск DOOM недоступен"}));
            } else if shared.dry_run {
                send_json(stream, 200, &json!({"ok": false, "error": "Режим --dry-run: запуск DOOM отключён"}));
            } else if crate::doom::find_doom_assets().is_none() {
                send_json(stream, 200, &json!({"ok": false, "error": "Компонент DOOM не найден (doom.exe и DOOM1.WAD в папке рядом с программой)"}));
            } else if shared.doom_alive() {
                send_json(stream, 200, &json!({"ok": false, "error": "DOOM уже запущен"}));
            } else {
                let saves_available = !crate::doom::list_saves().is_empty();
                // Manual launch also reveals the DOOM card/controls on the
                // System screen (the secret stays hidden until first use).
                let cur = shared.cfg_arc();
                if !cur.doom.discovered {
                    let mut next = (*cur).clone();
                    next.doom.discovered = true;
                    shared.replace_cfg(next);
                }
                if let Ok(mut d) = shared.doom.lock() {
                    d.launch_requested = true;
                    d.continue_requested = b.cont && saves_available;
                    d.ready_until = None;
                    d.last_error = None;
                }
                log::info(if b.cont && saves_available {
                    "DOOM: запуск из веб-интерфейса — продолжить с сохранения"
                } else {
                    "DOOM: запуск из веб-интерфейса — новая игра"
                });
                send_json(stream, 200, &json!({"ok": true}));
            }
        }
        ("POST", "/api/doom/close") => {
            crate::doom::request_close(shared);
            send_json(stream, 200, &json!({"ok": true}));
        }
        ("POST", "/api/dev/updates") => {
            // QA-only (DSM_TEST_HOOKS=1): inject/clear a synthetic release so
            // the update UI can be checked without a published GitHub release.
            if !dev_hooks_enabled() {
                return Err((404, "Неизвестный метод API".into()));
            }
            let body: Value = parse_json(&req).unwrap_or_else(|_| json!({}));
            match crate::updater::dev_inject(shared, &body) {
                Ok(()) => send_json(stream, 200, &json!({"ok": true, "updates": crate::updater::json(shared)})),
                Err(e) => send_json(stream, 200, &json!({"ok": false, "error": e})),
            }
        }
        ("GET", "/api/updates") => {
            send_json(stream, 200, &json!({"ok": true, "updates": crate::updater::json(shared)}));
        }
        ("POST", "/api/updates/check") => {
            // Asynchronous: the dsm-updater thread performs the HTTPS request
            // and publishes progress via /api/stream. Ignore an optional body.
            shared.update_check.store(true, Ordering::Relaxed);
            send_json(stream, 200, &json!({"ok": true, "updates": crate::updater::json(shared)}));
        }
        ("POST", "/api/updates/install") => {
            #[derive(serde::Deserialize)]
            struct B {
                id: String,
            }
            let b: B = parse_json(&req)?;
            match crate::updater::request_install(shared, &b.id) {
                Ok(()) => send_json(stream, 200, &json!({"ok": true, "updates": crate::updater::json(shared)})),
                Err(e) => send_json(stream, 200, &json!({"ok": false, "error": e})),
            }
        }
        ("POST", "/api/updates/install-all") => {
            // Queue every available update ("Обновить всё"): extensions/driver
            // first, main app (MSI restart) last. Returns the queued ids.
            match crate::updater::request_install_all(shared) {
                Ok(queued) => send_json(
                    stream,
                    200,
                    &json!({"ok": true, "queued": queued, "updates": crate::updater::json(shared)}),
                ),
                Err(e) => send_json(stream, 200, &json!({"ok": false, "error": e})),
            }
        }
        ("GET", "/api/battery") => {
            send_json(stream, 200, &json!({"ok": true, "battery": crate::battery::json(shared)}));
        }
        ("GET", "/api/battery/history") => {
            send_json(
                stream,
                200,
                &json!({"ok": true, "history": crate::battery::history_json(shared)}),
            );
        }
        ("GET", "/api/steam/recent") => {
            let cfg = shared.cfg_arc();
            send_json(
                stream,
                200,
                &json!({"ok": true, "steam": crate::steam_art::api_json(cfg.app.ui_steam_wallpaper)}),
            );
        }
        ("GET", "/api/about") => {
            send_json(
                stream,
                200,
                &json!({"ok": true, "about": crate::about::json(&crate::v2config::data_dir())}),
            );
        }
        ("GET", "/api/license") => {
            send_json(
                stream,
                200,
                &json!({"ok": true, "license": crate::license::status_json(&crate::v2config::data_dir())}),
            );
        }
        ("GET", "/api/gamepad/find") => {
            send_json(stream, 200, &json!({"ok": true, "locator": crate::locator::json(shared)}));
        }
        ("POST", "/api/gamepad/find") => {
            // Start the SOS "Find gamepad" vibration (6 repeats × 5 s); any
            // controller button or DELETE stops it early.
            match crate::locator::start(shared) {
                Ok(()) => send_json(stream, 200, &json!({"ok": true, "locator": crate::locator::json(shared)})),
                Err(e) => send_json(
                    stream,
                    200,
                    &json!({"ok": false, "error": e, "locator": crate::locator::json(shared)}),
                ),
            }
        }
        ("DELETE", "/api/gamepad/find") => {
            crate::locator::cancel(shared, "отменено пользователем");
            send_json(stream, 200, &json!({"ok": true, "locator": crate::locator::json(shared)}));
        }
        ("GET", "/api/battery/export.csv") => {
            // Local CSV export: summary + full external-measurement history
            // (UTF-8 with BOM for Excel). Requires the usual bearer token.
            let csv = crate::battery::export_csv(shared);
            send_response(
                stream,
                200,
                "text/csv; charset=utf-8",
                csv.as_bytes(),
                &[
                    ("Content-Disposition", "attachment; filename=\"battery-telemetry.csv\""),
                    ("X-Content-Type-Options", "nosniff"),
                ],
            );
        }
        ("POST", "/api/battery/measurement") => {
            // External residual-capacity measurement (e.g. lab/service test):
            // the only source of a "% of original capacity" figure.
            #[derive(serde::Deserialize)]
            struct B {
                residual_percent: f64,
                #[serde(default)]
                method: String,
                #[serde(default)]
                note: String,
            }
            let b: B = parse_json(&req)?;
            match crate::battery::set_measurement(shared, b.residual_percent, &b.method, &b.note) {
                Ok(battery) => send_json(stream, 200, &json!({"ok": true, "battery": battery})),
                Err(e) => send_json(stream, 200, &json!({"ok": false, "error": e})),
            }
        }
        ("DELETE", "/api/battery/measurement") => {
            match crate::battery::clear_measurement(shared) {
                Ok(battery) => send_json(stream, 200, &json!({"ok": true, "battery": battery})),
                Err(e) => send_json(stream, 200, &json!({"ok": false, "error": e})),
            }
        }
        _ => return Err((404, "Неизвестный метод API".into())),
    }
    Ok(())
}

/// Native folder picker (SHBrowseForFolderW). Blocks the calling connection
/// thread until the user chooses or cancels.
fn browse_for_folder() -> Result<String, String> {
    use windows_sys::Win32::System::Com::{CoInitializeEx, CoTaskMemFree};
    use windows_sys::Win32::UI::Shell::{SHBrowseForFolderW, SHGetPathFromIDListW, BROWSEINFOW};
    unsafe {
        let _ = CoInitializeEx(std::ptr::null(), 0x2);
        let title: Vec<u16> = "Выберите папку для config.json".encode_utf16().chain(std::iter::once(0)).collect();
        let mut display = [0u16; 260];
        let bi = BROWSEINFOW {
            hwndOwner: windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow(),
            pidlRoot: std::ptr::null_mut(),
            pszDisplayName: display.as_mut_ptr(),
            lpszTitle: title.as_ptr(),
            ulFlags: 0x1 | 0x40, // BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE
            lpfn: None,
            lParam: 0,
            iImage: 0,
        };
        let pidl = SHBrowseForFolderW(&bi);
        if pidl.is_null() {
            return Err("Выбор папки отменён".into());
        }
        let mut path = [0u16; 260];
        let ok = SHGetPathFromIDListW(pidl, path.as_mut_ptr());
        CoTaskMemFree(pidl as *const std::ffi::c_void);
        if ok == 0 {
            return Err("Не удалось получить путь к папке".into());
        }
        let len = path.iter().position(|c| *c == 0).unwrap_or(path.len());
        let s = String::from_utf16_lossy(&path[..len]);
        if s.trim().is_empty() {
            return Err("Пустая папка".into());
        }
        Ok(s)
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Shared;

    #[test]
    fn token_is_64_hex_chars() {
        let t = random_token().expect("CSPRNG must be available on Windows");
        assert_eq!(t.len(), 64);
        assert!(t.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(t, random_token().expect("CSPRNG"));
    }

    #[test]
    fn constant_time_eq_works() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"ab"));
    }

    #[test]
    fn describe_actions_readable() {
        assert_eq!(describe_action(&Action::key(0x43, &["ctrl"])), "Ctrl+C");
        assert_eq!(describe_action(&Action::mouse(MouseButtonName::Left, MouseMode::Hold)), "ЛКМ (удержание)");
        assert_eq!(describe_action(&Action::Disabled), "Ничего");
        assert!(describe_action(&Action::launch("telegram")).contains("Telegram"));
        assert_eq!(describe_action(&Action::system("minimize_all")), "Свернуть все окна (Win+D)");
    }

    #[test]
    fn recommendations_offer_program_presets_for_existing_configs() {
        // Simulate an old config: strip the preset slots / scroll mode from Chrome.
        let mut cfg = ConfigV2::default();
        {
            let base = desktop_bindings();
            let p = cfg.find_profile_mut("chrome").unwrap();
            p.bindings = base;
            p.scroll.mode = ScrollMode::Horizontal;
        }
        let shared = Shared::new(cfg, std::env::temp_dir().join("x.json"), false, None);
        {
            let mut rt = shared.runtime.lock().unwrap();
            rt.active_profile = Some("chrome".into());
        }
        let recs = recommendations(&shared);
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0]["id"], "preset:chrome");
        assert_eq!(recs[0]["applied"], false);
        assert!(recs[0]["changes"].as_array().unwrap().len() >= 4, "{}", recs[0]["changes"]);
        // Apply the preset through the same helper the HTTP endpoint uses.
        let mut next = (*shared.cfg_arc()).clone();
        assert!(crate::presets::apply_preset(&mut next, "chrome"));
        shared.replace_cfg(next);
        let recs = recommendations(&shared);
        assert_eq!(recs[0]["id"], "preset:chrome");
        assert_eq!(recs[0]["applied"], true);
        assert!(recs[0]["changes"].as_array().unwrap().is_empty());

        {
            let mut rt = shared.runtime.lock().unwrap();
            rt.active_profile = Some("telegram".into());
        }
        let recs = recommendations(&shared);
        assert_eq!(recs[0]["id"], "preset:telegram");
        assert_eq!(recs[0]["applied"], true);
        {
            let mut rt = shared.runtime.lock().unwrap();
            rt.active_profile = Some("desktop".into());
        }
        assert!(recommendations(&shared).is_empty());
    }

    #[test]
    fn i18n_assets_are_embedded_and_wired() {
        let engine = embedded_asset("i18n.js").expect("i18n.js embedded");
        let dict = embedded_asset("i18n-en.js").expect("i18n-en.js embedded");
        let html = embedded_asset("index.html").expect("index.html embedded");
        assert!(engine.contains("window.DSM_I18N"), "engine export missing");
        assert!(engine.contains("MutationObserver"), "dynamic translation observer missing");
        assert!(dict.contains("window.DSM_I18N_EN"), "dictionary missing");
        assert!(dict.contains("\"Виртуальный геймпад\": \"Virtual gamepad\""), "gamepad label missing in EN dictionary");
        assert!(dict.contains("\"Геймпад\": \"Gamepad\""), "nav label missing in EN dictionary");
        assert!(html.contains("src=\"i18n-en.js\"") && html.contains("src=\"i18n.js\""), "scripts not included in index.html");
        assert!(html.contains("id=\"hdr-lang-seg\"") && html.contains("data-lang=\"en\""), "RU/EN switch missing in header");
        // 0.2.11 Audio Engine card: nav/screen wiring, English strings and JS renderer.
        assert!(html.contains("data-nav=\"audio\"") && html.contains("id=\"screen-audio\""), "audio nav/screen missing in index.html");
        assert!(dict.contains("\"Аудио\": \"Audio\""), "audio title missing in EN dictionary");
        assert!(dict.contains("Built-in dsm-audio"), "audio subtitle missing in EN dictionary");
        assert!(dict.contains("\"Обновить статус\": \"Refresh status\""), "audio refresh key missing in EN dictionary");
        let app = embedded_asset("app.js").expect("app.js embedded");
        assert!(app.contains("function renderAudioScreen") && app.contains("/api/audio/load"), "audio UI renderer missing in app.js");
        // 0.2.11 clock palette/lean/custom colours + renamed Settings/System tabs.
        assert!(html.contains("<span>Настройки</span>") && !html.contains("<span>Система</span>"), "left nav must say Настройки");
        assert!(app.contains("function clockControlsHtml") && app.contains("clock_colors") && app.contains("clock_lean"), "clock tuning renderer missing in app.js");
        assert!(dict.contains("\"Ультрафиолет\": \"Ultraviolet\""), "violet palette missing in EN dictionary");
        assert!(dict.contains("\"Закат\": \"Sunset\"") && dict.contains("\"Аврора\": \"Aurora\""), "saved clock presets missing in EN dictionary");
        assert!(dict.contains("\"Курсор вне фокуса\": \"Cursor out of focus\""), "live mismatch label missing in EN dictionary");
        assert!(dict.contains("\"Применить ко всему\": \"Apply to all\""), "apply-to-all caption missing in EN dictionary");
        assert!(dict.contains("\"Системные\": \"System\""), "renamed System tab missing in EN dictionary");
    }

    #[test]
    fn ps_shell_assets_are_embedded_and_scoped() {
        let css = embedded_asset("ps-shell.css").expect("ps-shell.css embedded");
        let js = embedded_asset("ps-shell.js").expect("ps-shell.js embedded");
        let app = embedded_asset("app.js").expect("app.js embedded");
        let html = embedded_asset("index.html").expect("index.html embedded");
        assert!(html.contains("href=\"ps-shell.css\"") && html.contains("src=\"ps-shell.js\""), "ps-shell assets not included in index.html");
        assert!(css.contains("body[data-ui-variant=\"playstation\"]") && css.contains("#home-tiles") && css.contains("scroll-snap-type"), "ps-shell css markers missing");
        assert!(js.contains("window.PSShell") && js.contains("home-tiles") && js.contains("data-perf-level"), "ps-shell runtime markers missing");
        assert!(app.contains("ui_variant") && app.contains("data-ui-variant") && app.contains("id=\"ps-home\""), "app.js variant wiring missing");
        // Classic stays default: PS rules must be scoped to the variant attribute.
        assert!(!css.contains("\n.home-tile {") && !css.contains("\n#home-tiles {"), "unscoped PS rules would leak into classic");
    }

    #[test]
    fn skins_v3_scene_renderer_asset_is_embedded_and_safe() {
        let r = embedded_asset("skins-renderer.js").expect("skins-renderer.js embedded");
        let html = embedded_asset("index.html").expect("index.html embedded");
        let css = embedded_asset("skins.css").expect("skins.css embedded");
        assert!(html.contains("src=\"skins-renderer.js\""), "renderer script missing in index.html");
        assert!(css.contains(".skin-scene-canvas"), "scene canvas CSS missing");
        assert!(r.contains("window.SkinRenderer") && r.contains("webgl2") && r.contains("webglcontextlost"), "renderer contract markers missing");
        assert!(!r.contains("new Function") && !r.contains("eval("), "renderer must not evaluate code");
        let m = crate::skins::builtin_manifest_for("liquid-glass").expect("liquid-glass builtin");
        assert_eq!(m.schema_version, 3);
        assert_eq!(m.renderer, crate::skins::SkinRenderer::Vector3d);
    }

    #[test]
    fn simple_gamepad_diagram_is_symmetric_and_has_full_shell() {
        let js = embedded_asset("app.js").expect("app.js embedded");
        let html = embedded_asset("index.html").expect("index.html embedded");
        let css = embedded_asset("style.css").expect("style.css embedded");
        // 0.2.11-beta.2: Simple mode reuses the Advanced live photo/vector pad
        // (photo skins + zone highlights) instead of the old schematic placeholder.
        assert!(js.contains("function mountSimplePad()"), "simple pad mount missing");
        assert!(
            js.contains("simple-pad-shape-seg") && js.contains("simple-pad-remember"),
            "simple pad mode/remember settings missing"
        );
        assert!(!js.contains("gamepadSvgHtml"), "old simple placeholder must be gone");
        // Advanced markup provides both photo skins and the neutral vector skin;
        // CSS generalises the wrapper selectors to .pad-wrap so Simple shows the same skins.
        assert!(
            html.contains("class=\"pad-photo\"") && html.contains("class=\"pad-photo pad-photo-xbox\""),
            "photo skins missing"
        );
        assert!(
            html.contains("data-shape=\"neutral\"") && html.contains("data-shape=\"dualsense\"") && html.contains("data-shape=\"xbox\""),
            "three pad skins missing"
        );
        assert!(
            css.contains(".pad-wrap[data-shape=\"dualsense\"] .pad-shape[data-shape=\"dualsense\"]"),
            "pad skin CSS must apply to .pad-wrap"
        );
        assert!(!css.contains("#pad-wrap[data-shape"), "old #pad-wrap selectors must be generalised");
        assert!(css.contains(".ds-pad .ds-dpad-hub"), "legacy .ds-pad CSS kept for asset checks");
    }

    #[test]
    fn ui_cache_drops_without_losing_disk_files() {
        drop_ui_cache();
        let a = asset("style.css");
        assert!(a.is_some());
        drop_ui_cache();
        let b = asset("style.css");
        assert!(b.is_some());
    }

    #[test]
    fn live_payload_reports_every_button_and_touch() {
        use crate::dualsense::{Battery, BatteryState, ControllerState, TouchPoint};
        let path = std::env::temp_dir().join(format!("dsm_live_test_{}.json", std::process::id()));
        let shared = Shared::new(ConfigV2::default(), path, false, None);
        {
            let mut live = shared.live.lock().unwrap();
            live.connected = true;
            live.has_state = true;
            live.state = ControllerState {
                lx: 10,
                ly: 20,
                rx: 30,
                ry: 40,
                l2: 111,
                r2: 222,
                cross: true,
                circle: true,
                square: true,
                triangle: true,
                l1: true,
                r1: true,
                l3: true,
                r3: true,
                create: true,
                options: true,
                ps: true,
                mute: true,
                touchpad_click: true,
                dpad_up: true,
                dpad_down: true,
                dpad_left: true,
                dpad_right: true,
                touch: [
                    TouchPoint { active: true, id: 1, x: 960, y: 540 },
                    TouchPoint::default(),
                ],
                gyro: [123, -456, 789],
                accel: [-100, 200, -300],
                sensor_timestamp: 987654,
                full: true,
                ..ControllerState::default()
            };
            live.stats.gyro_active = true;
            live.stats.gyro_speed = 12.345;
            live.stats.gyro_vx = -5.678;
            live.stats.gyro_vy = 3.214;
            live.stats.gyro_gain = 18.5;
            live.battery = Some(Battery { percent: 42, state: BatteryState::Discharging });
            live.full_mode = true;
        }
        let v = live_payload_json(&shared);
        let pressed: Vec<&str> = v["live"]["pressed"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_str().unwrap())
            .collect();
        let expected = [
            "cross", "circle", "square", "triangle", "l1", "r1", "l3", "r3",
            "create", "options", "ps", "mute", "touch_click",
            "dpad_up", "dpad_down", "dpad_left", "dpad_right", "l2", "r2",
        ];
        assert_eq!(pressed.len(), expected.len(), "{pressed:?}");
        for e in expected {
            assert!(pressed.contains(&e), "missing {e}: {pressed:?}");
        }
        // Skin API v2 live contract: connected + battery.state.
        assert_eq!(v["live"]["connected"], true);
        assert_eq!(v["live"]["battery"]["percent"], 42);
        assert_eq!(v["live"]["battery"]["state"], "discharging");
        assert_eq!(v["live"]["lx"], 10);
        assert_eq!(v["live"]["ly"], 20);
        assert_eq!(v["live"]["rx"], 30);
        assert_eq!(v["live"]["ry"], 40);
        assert_eq!(v["live"]["l2"], 111);
        assert_eq!(v["live"]["r2"], 222);
        assert_eq!(v["live"]["touch"][0]["active"], true);
        assert_eq!(v["live"]["touch"][0]["x"], 960);
        assert_eq!(v["live"]["touch"][0]["y"], 540);
        assert_eq!(v["live"]["motion"]["gyro"], serde_json::json!([123, -456, 789]));
        assert_eq!(v["live"]["motion"]["accel"], serde_json::json!([-100, 200, -300]));
        assert_eq!(v["live"]["motion"]["timestamp"], 987654);
        assert_eq!(v["live"]["motion"]["valid"], true);
        assert_eq!(v["live"]["aim"]["active"], true);
        assert_eq!(v["live"]["aim"]["speed_dps"], 12.35);
        assert_eq!(v["live"]["aim"]["vx_dps"], -5.68);
        assert_eq!(v["live"]["aim"]["vy_dps"], 3.21);
        assert_eq!(v["live"]["aim"]["gain"], 18.5);
        assert_eq!(v["display"]["connected"], true);
        assert_eq!(v["display"]["controller_name"], "DualSense");
        assert_eq!(v["display"]["controller_kind"], "dualsense");
        assert_eq!(v["display"]["transport"], "usb");
        assert_eq!(v["display"]["battery"]["percent"], 42);
        assert_eq!(v["display"]["battery"]["state"], "discharging");
        assert_eq!(v["display"]["full_mode"], true);
        assert_eq!(v["save"]["status"], "saved");
    }

    #[test]
    fn save_status_visible_while_dirty_and_after_write() {
        let dir = std::env::temp_dir().join(format!("dsm_save_live_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        let shared = Shared::new(ConfigV2::default(), path.clone(), true, None);
        let mut cfg = (*shared.cfg_arc()).clone();
        cfg.overlay.width = 55;
        shared.replace_cfg(cfg);
        let v = live_payload_json(&shared);
        assert_eq!(v["save"]["status"], "saving");
        shared.flush_save(false);
        let v = live_payload_json(&shared);
        assert_eq!(v["save"]["status"], "saved");
        assert!(v["save"]["at"].is_string(), "{}", v["save"]);
        assert!(path.is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn audio_name_percent_decode_is_byte_safe() {
        assert_eq!(
            percent_decode("%D0%9C%D0%BE%D1%82%D0%B8%D0%B2.mid"),
            "Мотив.mid"
        );
        assert_eq!(percent_decode("clip%20one.wav"), "clip one.wav");
        assert_eq!(percent_decode("%41%42"), "AB");
        // Raw non-ASCII after '%' used to slice across a UTF-8 boundary and
        // abort the release binary; malformed escapes must stay literal.
        assert_eq!(percent_decode("%=я"), "%=я");
        assert_eq!(percent_decode("100% ready"), "100% ready");
        assert_eq!(percent_decode("%2"), "%2");
        assert_eq!(percent_decode("%FF"), "\u{FFFD}");
    }

    #[test]
    fn audio_export_request_defaults_and_rejects_bad_ranges() {
        let req = |body: &str| Request {
            method: "POST".into(),
            path: "/api/audio/export".into(),
            headers: HashMap::new(),
            body: body.as_bytes().to_vec(),
        };
        let def = parse_audio_export_request(&req("")).expect("empty body uses defaults");
        assert_eq!(def.format.id(), "i16");
        assert_eq!(def.rate, 48_000);
        assert_eq!(def.channels, 2);
        let sel = parse_audio_export_request(&req(
            r#"{"format":"f32","rate":44100,"channels":1}"#,
        ))
        .expect("valid selection");
        assert_eq!(sel.format.id(), "f32");
        assert_eq!(sel.rate, 44_100);
        assert_eq!(sel.channels, 1);
        for bad in [
            r#"{"format":"mp3"}"#,
            r#"{"rate":22050}"#,
            r#"{"channels":3}"#,
            r#"{not json}"#,
        ] {
            let err = parse_audio_export_request(&req(bad)).expect_err("must reject");
            assert_eq!(err.0, 400, "{bad}: {}", err.1);
        }
    }
}
