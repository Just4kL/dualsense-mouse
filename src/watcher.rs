//! Window / process watcher, profile arbiter, Steam-game detection and
//! anti-cheat safety scan. Runs in its own low-priority thread.

use crate::log;
use crate::model::{normalize_rule, ConfigV2, ProfileKind, SelectionSource};
use crate::state::{AntiCheatStatus, Mode, Shared, TargetInfo};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM, POINT, RECT};
use windows_sys::Win32::Graphics::Dwm::DwmGetWindowAttribute;
use windows_sys::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, GetClassNameW, GetCursorPos, GetForegroundWindow, GetTopWindow, GetWindow,
    GetWindowLongPtrW, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IsIconic,
    IsWindowVisible, GWL_EXSTYLE, GW_HWNDNEXT, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
};

const SCAN_INTERVAL: Duration = Duration::from_millis(60);
/// Anti-cheat scan cadence: fast while the optional mouse driver is active
/// (auto-switch to SendInput quickly), relaxed otherwise.
const AC_INTERVAL: Duration = Duration::from_secs(2);
const AC_INTERVAL_DRIVER: Duration = Duration::from_millis(500);
const STEAM_RESCAN: Duration = Duration::from_secs(60);

// ---------------------------------------------------------------------------
// Win32 target resolution
// ---------------------------------------------------------------------------

fn hwnd_pid(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut pid);
    }
    pid
}

fn window_title(hwnd: HWND) -> String {
    let mut buf = [0u16; 160];
    let n = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if n <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..n as usize]).trim().chars().take(120).collect()
}

fn class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if n <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..n as usize])
}

fn process_image(pid: u32) -> Option<(String, String)> {
    if pid == 0 {
        return None;
    }
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let mut buf = [0u16; 520];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len);
        CloseHandle(h);
        if ok == 0 || len == 0 {
            return None;
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        let exe = std::path::Path::new(&path)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        Some((exe, path))
    }
}

fn is_cloaked(hwnd: HWND) -> bool {
    let mut cloaked: u32 = 0;
    let hr = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            14, // DWMWA_CLOAKED
            &mut cloaked as *mut u32 as *mut std::ffi::c_void,
            std::mem::size_of::<u32>() as u32,
        )
    };
    hr >= 0 && cloaked != 0
}

fn window_rect(hwnd: HWND) -> Option<RECT> {
    let mut r: RECT = unsafe { std::mem::zeroed() };
    if unsafe { GetWindowRect(hwnd, &mut r) } != 0 && r.right > r.left && r.bottom > r.top {
        Some(r)
    } else {
        None
    }
}

/// Resolve the real process of a UWP window (ApplicationFrameHost -> CoreWindow).
fn resolve_uwp(hwnd: HWND, pid: u32, exe: &str) -> (u32, String) {
    if exe != "applicationframehost.exe" {
        return (pid, exe.to_string());
    }
    struct Ctx {
        pid: u32,
    }
    unsafe extern "system" fn cb(child: HWND, lparam: LPARAM) -> i32 {
        let ctx = &mut *(lparam as *mut Ctx);
        let cls = class_name(child);
        if cls == "Windows.UI.Core.CoreWindow" {
            let p = hwnd_pid(child);
            if p != 0 {
                ctx.pid = p;
                return 0; // stop enumeration
            }
        }
        1
    }
    let mut ctx = Ctx { pid };
    unsafe {
        EnumChildWindows(hwnd, Some(cb), &mut ctx as *mut Ctx as LPARAM);
    }
    if ctx.pid != pid {
        if let Some((exe2, _)) = process_image(ctx.pid) {
            return (ctx.pid, exe2);
        }
    }
    (pid, exe.to_string())
}

fn target_from_hwnd(hwnd: HWND, skip_own: bool) -> Option<TargetInfo> {
    if hwnd.is_null() {
        return None;
    }
    let pid0 = hwnd_pid(hwnd);
    if pid0 == 0 || (skip_own && pid0 == std::process::id()) {
        return None;
    }
    let (exe0, path0) = match process_image(pid0) {
        Some(v) => v,
        None => {
            // Elevated/protected processes can deny path access. We still can
            // identify the window for the mismatch guard, without a path.
            let (pid1, exe1) = resolve_uwp(hwnd, pid0, "");
            if exe1.is_empty() {
                return Some(TargetInfo {
                    pid: pid1,
                    hwnd: hwnd as isize,
                    exe: String::new(),
                    path: String::new(),
                    title: window_title(hwnd),
                    fullscreen: false,
                    game_hint: game_window_class_hint(&class_name(hwnd)),
                });
            }
            (exe1, String::new())
        }
    };
    let (pid, exe) = resolve_uwp(hwnd, pid0, &exe0);
    let path = if pid == pid0 {
        path0
    } else {
        process_image(pid).map(|(_, p)| p).unwrap_or_default()
    };
    if skip_own && pid == std::process::id() {
        return None;
    }
    let rect = window_rect(hwnd)?;
    let fullscreen = is_window_fullscreen(hwnd, &rect);
    let game_hint = game_path_hint(&path) || game_window_class_hint(&class_name(hwnd));
    Some(TargetInfo {
        pid,
        hwnd: hwnd as isize,
        exe,
        path,
        title: window_title(hwnd),
        fullscreen,
        game_hint,
    })
}

/// Launcher/store folders where windowed games live. A windowed title from
/// these folders still gets game handoff (× and the rest of the pad stay with
/// the game; the program must not turn × into a mouse click).
pub fn game_path_hint(path: &str) -> bool {
    let p = norm_path(path);
    if p.is_empty() {
        return false;
    }
    [
        "\\steamapps\\common\\",
        "\\epic games\\",
        "\\gog games\\",
        "\\gog galaxy\\games\\",
        "\\ea games\\",
        "\\origin games\\",
        "\\ubisoft game launcher\\games\\",
        "\\battle.net\\",
        "\\riot games\\",
        "\\rockstar games\\",
        "\\xboxgames\\",
        "\\minecraft\\",
        "\\games\\",
    ]
    .iter()
    .any(|needle| p.contains(needle))
}

/// Window classes used by popular game engines: a windowed Unity/Unreal/SDL/
/// GLFW/Godot title outside known store folders is still treated as a game.
pub fn game_window_class_hint(class: &str) -> bool {
    matches!(
        class,
        "UnityWndClass" | "UnrealWindow" | "SDL_app" | "GLFW30" | "Godot"
    )
}

/// Heuristic: window covers its monitor (borderless/fullscreen) — used only as
/// an additional hint, unless the process is a known browser/shell.
fn is_window_fullscreen(hwnd: HWND, rect: &RECT) -> bool {
    use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO};
    let mon = unsafe { MonitorFromWindow(hwnd, 2 /* MONITOR_DEFAULTTONEAREST */) };
    if mon.is_null() {
        return false;
    }
    let mut mi: MONITORINFO = unsafe { std::mem::zeroed() };
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    if unsafe { GetMonitorInfoW(mon, &mut mi) } == 0 {
        return false;
    }
    let mr = mi.rcMonitor;
    let tolerance = 2;
    rect.left <= mr.left + tolerance
        && rect.top <= mr.top + tolerance
        && rect.right >= mr.right - tolerance
        && rect.bottom >= mr.bottom - tolerance
}

fn shell_class(class: &str) -> bool {
    matches!(
        class,
        "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "Windows.UI.Core.CoreWindow" | "MultitaskingViewFrame" | "ForegroundStaging"
    )
}

/// Topmost visible, non-minimized, non-cloaked application window containing
/// the mouse cursor.
pub fn cursor_target() -> Option<TargetInfo> {
    let mut pt = POINT { x: 0, y: 0 };
    if unsafe { GetCursorPos(&mut pt) } == 0 {
        return None;
    }
    let own = std::process::id();
    unsafe {
        let mut h = GetTopWindow(std::ptr::null_mut());
        let mut guard = 0;
        while !h.is_null() && guard < 400 {
            guard += 1;
            let next = GetWindow(h, GW_HWNDNEXT);
            if IsWindowVisible(h) != 0 && IsIconic(h) == 0 && !is_cloaked(h) {
                let pid = hwnd_pid(h);
                if pid != own && pid != 0 {
                    let exstyle = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
                    let cls = class_name(h);
                    let skip_style = exstyle & (WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW) != 0;
                    if !skip_style && !shell_class(&cls) {
                        if let Some(r) = window_rect(h) {
                            if pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom {
                                if let Some(t) = target_from_hwnd(h, true) {
                                    return Some(t);
                                }
                            }
                        }
                    }
                }
            }
            h = next;
        }
    }
    None
}

/// Standard keyboard-focus target.
pub fn foreground_target() -> Option<TargetInfo> {
    let h = unsafe { GetForegroundWindow() };
    if h.is_null() {
        return None;
    }
    if unsafe { IsWindowVisible(h) } == 0 {
        return None;
    }
    // Desktop/taskbar (Progman/WorkerW/Shell_TrayWnd, all owned by
    // explorer.exe) is not Windows Explorer; don't let the explorer profile
    // swallow the desktop.
    if shell_class(&class_name(h)) {
        return None;
    }
    target_from_hwnd(h, true)
}

// ---------------------------------------------------------------------------
// Anti-cheat safety scan (rules: assets/anticheat_rules.json, src/anticheat.rs)
// ---------------------------------------------------------------------------

/// Process-only matcher kept as a thin wrapper around the shared rule list
/// (used by unit tests and diagnostics).
#[allow(dead_code)]
pub fn match_anticheat_names<'a>(names: impl Iterator<Item = &'a str>) -> Vec<String> {
    crate::anticheat::match_process_names(names)
}

/// Run one anti-cheat scan round: processes + running services + loaded
/// drivers, QA mocks (CLI or `/api/dev/anticheat`, with optional TTL) and the
/// hysteresis tracker. Publishes `Shared::anti_cheat` and returns the status.
fn update_anticheat(shared: &Shared, tracker: &mut crate::anticheat::Tracker, now_ms: u64) -> AntiCheatStatus {
    let snap = crate::anticheat::scan_snapshot();
    let mut found = crate::anticheat::evaluate(&snap, crate::anticheat::rules());
    let mock = {
        let now = Instant::now();
        match shared.mock_anticheat.lock() {
            Ok(mut g) => {
                if let Some(m) = g.as_ref() {
                    if m.until.map(|u| now >= u).unwrap_or(false) {
                        *g = None;
                        None
                    } else {
                        Some(m.clone())
                    }
                } else {
                    None
                }
            }
            Err(_) => None,
        }
    };
    let has_mock = mock.is_some();
    if let Some(m) = mock {
        found.push(crate::anticheat::Detection {
            rule_id: format!("mock:{}", m.name.to_ascii_lowercase()),
            label: format!("{} (симуляция)", m.name),
            kind: "mock",
            name: m.source,
        });
    }
    // A QA mock keeps working even if one of the real collectors failed.
    let effective_ok = snap.scan_ok || has_mock;
    tracker.update(now_ms, found, effective_ok);
    let detections = tracker.detections().to_vec();
    let detected = crate::anticheat::labels(&detections);
    let active = !detections.is_empty();
    let action = shared.cfg_arc().app.anticheat_action;
    let passive = active && action == crate::model::AntiCheatAction::Passive;
    let status = AntiCheatStatus {
        detected,
        passive,
        active,
        scan_ok: snap.scan_ok,
        rules_version: crate::anticheat::rules().rules_version,
        detections,
    };
    if let Ok(mut ac) = shared.anti_cheat.lock() {
        let was_active = ac.active;
        let was_passive = ac.passive;
        let was_scan_ok = ac.scan_ok;
        let details_changed = ac.detections != status.detections;
        *ac = status.clone();
        if active && !was_active {
            let names: Vec<String> = status
                .detections
                .iter()
                .map(|d| format!("{}: {} ({})", d.label, d.name, d.kind))
                .collect();
            if passive {
                log::warn(format!(
                    "Safety switch: обнаружен античит ({}). Ввод и оверлей приостановлены — пассивный режим.",
                    names.join(", ")
                ));
            } else {
                log::warn(format!(
                    "Обнаружен античит ({}). Драйвер мыши отключён; ввод продолжает работать через SendInput (политика anticheat_action=sendinput).",
                    names.join(", ")
                ));
            }
        } else if !active && was_active {
            log::info("Safety switch: античиты не обнаружены (после гистерезиса), можно вернуться к обычной работе");
        } else if active && was_passive != passive {
            log::info(if passive {
                "Античит активен: политика изменена на пассивный режим"
            } else {
                "Античит активен: политика изменена на SendInput (драйвер остаётся отключён)"
            });
        } else if details_changed && active {
            log::info(format!(
                "Античит: набор обнаружений обновлён ({})",
                status.detected.join(", ")
            ));
        }
        if was_scan_ok && !status.scan_ok {
            log::warn("Не удалось прочитать список процессов/служб/драйверов: драйвер мыши остаётся отключённым до успешного сканирования");
        }
    }
    status
}

// ---------------------------------------------------------------------------
// Steam library detection
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct SteamGames {
    pub roots: Vec<String>,
    pub steam_dir: Option<String>,
}

fn norm_path(p: &str) -> String {
    p.trim()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

fn quoted_value_after(line: &str, key: &str) -> Option<String> {
    let low = line.to_ascii_lowercase();
    let needle = format!("\"{}\"", key.to_ascii_lowercase());
    let kpos = low.find(&needle)?;
    let rest = &line[kpos + needle.len()..];
    let first = rest.find('"')?;
    let after = &rest[first + 1..];
    let end = after.find('"')?;
    Some(after[..end].replace("\\\\", "\\"))
}

/// Parse library folders from `libraryfolders.vdf` content.
pub fn parse_library_paths(vdf: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in vdf.lines() {
        if let Some(p) = quoted_value_after(line, "path") {
            let p = p.trim();
            if !p.is_empty() {
                out.push(p.to_string());
            }
        }
    }
    out
}

/// Parse `installdir` from an `appmanifest_*.acf` content.
pub fn parse_installdir(acf: &str) -> Option<String> {
    for line in acf.lines() {
        if line.to_ascii_lowercase().contains("\"installdir\"") {
            return quoted_value_after(line, "installdir");
        }
    }
    None
}

impl SteamGames {
    pub fn scan() -> Self {
        let mut steam_dirs: Vec<std::path::PathBuf> = Vec::new();
        for var in ["ProgramFiles(x86)", "ProgramFiles"] {
            if let Ok(dir) = std::env::var(var) {
                steam_dirs.push(std::path::Path::new(&dir).join("Steam"));
            }
        }
        steam_dirs.push(std::path::PathBuf::from("C:\\Steam"));
        let mut out = Self::default();
        for sd in steam_dirs {
            let vdf_path = sd.join("steamapps").join("libraryfolders.vdf");
            if !vdf_path.is_file() {
                continue;
            }
            out.steam_dir = Some(sd.to_string_lossy().to_string());
            let libs = std::fs::read_to_string(&vdf_path)
                .map(|t| parse_library_paths(&t))
                .unwrap_or_default();
            let mut all_libs = libs;
            all_libs.push(sd.to_string_lossy().to_string());
            for lib in all_libs {
                let apps = std::path::Path::new(&lib).join("steamapps");
                if let Ok(rd) = std::fs::read_dir(&apps) {
                    for e in rd.flatten() {
                        let name = e.file_name().to_string_lossy().to_ascii_lowercase();
                        if !(name.starts_with("appmanifest_") && name.ends_with(".acf")) {
                            continue;
                        }
                        if let Ok(acf) = std::fs::read_to_string(e.path()) {
                            if let Some(installdir) = parse_installdir(&acf) {
                                let root = norm_path(
                                    &apps.join("common").join(installdir).to_string_lossy(),
                                );
                                if !root.is_empty() && !out.roots.contains(&root) {
                                    out.roots.push(root);
                                }
                            }
                        }
                    }
                }
            }
            break;
        }
        out
    }

    pub fn is_game_path(&self, path: &str) -> bool {
        if path.is_empty() {
            return false;
        }
        let p = norm_path(path);
        self.roots.iter().any(|r| p.starts_with(r) && p.as_bytes().get(r.len()) == Some(&b'\\'))
    }
}

// ---------------------------------------------------------------------------
// Profile matching and arbitration
// ---------------------------------------------------------------------------

fn rule_matches(rule: &str, target: &TargetInfo) -> bool {
    let r = normalize_rule(rule);
    if r.is_empty() || r.starts_with('@') {
        return false;
    }
    if r.contains('\\') {
        let p = norm_path(&target.path);
        if p.is_empty() {
            return false;
        }
        p == r || p.starts_with(&format!("{r}\\"))
    } else {
        target.exe.eq_ignore_ascii_case(&r)
            || (!r.ends_with(".exe") && target.exe.eq_ignore_ascii_case(&format!("{r}.exe")))
    }
}

fn browser_exe(exe: &str) -> bool {
    matches!(
        exe,
        "chrome.exe" | "msedge.exe" | "firefox.exe" | "opera.exe" | "browser.exe" | "yandex.exe" | "brave.exe" | "vivaldi.exe"
    )
}

/// Desktop shells (e.g. Smooth, https://github.com/fursonek/smooth) paint
/// topmost/fullscreen overlays (bar, Start, home panel, window switcher) that
/// can briefly become the foreground window while the user works in another
/// app. They are transparent for profile selection and never treated as games.
pub fn is_shell_exe(exe: &str) -> bool {
    exe.eq_ignore_ascii_case("smooth.exe")
}

/// Replace a shell/overlay foreground or cursor target with the last real
/// application target, so opening the shell panel does not flip the active
/// profile (and does not trigger a scene-change rumble pulse).
fn keep_real_target(raw: Option<TargetInfo>, last: &mut Option<TargetInfo>) -> Option<TargetInfo> {
    match raw {
        Some(t) if is_shell_exe(&t.exe) => last.clone(),
        Some(t) => {
            if !t.exe.is_empty() {
                *last = Some(t.clone());
            }
            Some(t)
        }
        None => None,
    }
}

fn non_game_exe(exe: &str) -> bool {
    is_shell_exe(exe)
        || browser_exe(exe)
        || matches!(
            exe,
            "explorer.exe" | "telegram.exe" | "discord.exe" | "notepad.exe" | "code.exe" | "winword.exe" | "excel.exe" | "powerpnt.exe" | "zoom.exe" | "vlc.exe" | "wmplayer.exe" | "music.ui.exe" | "steam.exe" | "steamwebhelper.exe"
        )
}

pub fn resolve_profile_id(cfg: &ConfigV2, target: Option<&TargetInfo>, steam_game: bool) -> String {
    if let Some(t) = target {
        // Prefer specific profiles over the generic "browser" catch-all.
        for p in cfg.profiles.iter().filter(|p| p.enabled && p.kind != ProfileKind::Game && p.id != "browser") {
            if p.rules.iter().any(|r| rule_matches(r, t)) {
                return p.id.clone();
            }
        }
        for p in cfg.profiles.iter().filter(|p| p.enabled && p.kind != ProfileKind::Game && p.id == "browser") {
            if p.rules.iter().any(|r| rule_matches(r, t)) {
                return p.id.clone();
            }
        }
        if steam_game {
            if let Some(g) = cfg.games_profile() {
                return g.id.clone();
            }
        }
    }
    cfg.desktop_profile().id.clone()
}

fn game_profile_for(cfg: &ConfigV2, target: Option<&TargetInfo>, steam_game: bool) -> Option<String> {
    let t = target?;
    for p in cfg
        .profiles
        .iter()
        .filter(|p| p.enabled && p.kind == ProfileKind::Game)
    {
        if p.rules.iter().any(|r| rule_matches(r, t)) {
            return Some(p.id.clone());
        }
    }
    if steam_game {
        if let Some(g) = cfg.games_profile() {
            return Some(g.id.clone());
        }
    }
    // Heuristic: fullscreen/borderless non-browser window, plus windowed games
    // from known launcher folders or engine window classes (Unity/Unreal/...).
    if (t.fullscreen || t.game_hint) && !non_game_exe(&t.exe) && !t.exe.is_empty() {
        if let Some(g) = cfg.games_profile() {
            return Some(g.id.clone());
        }
    }
    None
}

fn same_window(a: &Option<TargetInfo>, b: &Option<TargetInfo>) -> bool {
    match (a, b) {
        (Some(x), Some(y)) => x.hwnd == y.hwnd || (x.pid == y.pid && x.exe == y.exe && !x.exe.is_empty()),
        _ => true,
    }
}

/// True when the profile is chosen by the window under the cursor but that
/// window is not the keyboard-focus window (profile bindings are blocked).
fn selection_mismatch(cfg: &ConfigV2, cursor: &Option<TargetInfo>, fg: &Option<TargetInfo>) -> bool {
    cfg.app.selection_source == SelectionSource::Cursor
        && cursor.is_some()
        && fg.is_some()
        && !same_window(cursor, fg)
}

/// Entry point of the watcher thread.
pub fn run(shared: Arc<Shared>) {
    let mut steam = SteamGames::scan();
    if !steam.roots.is_empty() {
        log::info(format!("Steam: найдено игровых папок: {}", steam.roots.len()));
    }
    let mut last_ac = Instant::now() - AC_INTERVAL;
    let mut last_steam = Instant::now();
    let mut last_key = String::new();
    let mut last_fg: Option<TargetInfo> = None;
    let mut last_real_cursor: Option<TargetInfo> = None;
    let mut ac = AntiCheatStatus::default();
    let mut ac_tracker = crate::anticheat::Tracker::new(
        crate::anticheat::CLEAR_HOLD_MS,
        crate::anticheat::CLEAR_MIN_SCANS,
    );
    let ac_clock = Instant::now();

    while shared.running.load(Ordering::Relaxed) {
        crate::reporter::beat_watcher();
        if last_steam.elapsed() >= STEAM_RESCAN {
            steam = SteamGames::scan();
            last_steam = Instant::now();
        }
        let driver_active = shared
            .input_backend
            .lock()
            .ok()
            .map(|b| b.active == "driver")
            .unwrap_or(false);
        let ac_interval = if driver_active { AC_INTERVAL_DRIVER } else { AC_INTERVAL };
        if last_ac.elapsed() >= ac_interval {
            ac = update_anticheat(&shared, &mut ac_tracker, ac_clock.elapsed().as_millis() as u64);
            last_ac = Instant::now();
        }

        // While the hidden DOOM is running, the watcher and profile system
        // must not interfere with its input at all (see Mode::Doom in engine).
        if shared.doom_alive() {
            if let Ok(mut rt) = shared.runtime.lock() {
                rt.mode = Mode::Doom;
                rt.reason = "DOOM запущен: геймпад управляет игрой (стрелки, огонь, использование, меню), а шорткаты и курсор DualSense Mouse отключены до выхода из DOOM".into();
                rt.manual = false;
            }
            let until = Instant::now() + SCAN_INTERVAL;
            while shared.running.load(Ordering::Relaxed) && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(15));
            }
            continue;
        }

        let cfg = shared.cfg_arc();
        // Shell overlays (Smooth) are ignored for profile selection: keep the
        // last real foreground/cursor target while the shell panel is open.
        let cursor = keep_real_target(cursor_target(), &mut last_real_cursor);
        let fg = keep_real_target(foreground_target(), &mut last_fg);

        // Switching target clears a manual profile pin.
        let key = match (&cursor, &fg) {
            (Some(c), _) => format!("{}|{}|{}", c.pid, c.exe, c.hwnd),
            (None, Some(f)) => format!("{}|{}|{}", f.pid, f.exe, f.hwnd),
            _ => "none".to_string(),
        };
        if key != last_key {
            last_key = key;
            if let Ok(mut m) = shared.manual_profile.lock() {
                *m = None;
            }
        }

        let primary: Option<TargetInfo> = match cfg.app.selection_source {
            SelectionSource::Cursor => cursor.clone().or_else(|| fg.clone()),
            SelectionSource::Foreground => fg.clone().or_else(|| cursor.clone()),
        };

        let steam_game = primary
            .as_ref()
            .map(|t| steam.is_game_path(&t.path))
            .unwrap_or(false);

        let manual = shared
            .manual_profile
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .filter(|id| cfg.find_profile(id).is_some());
        let game_id = if manual.is_some() {
            None
        } else {
            game_profile_for(&cfg, primary.as_ref(), steam_game)
        };
        let resolved_id = if let Some(m) = manual.clone() {
            m
        } else if let Some(g) = game_id.clone() {
            g
        } else {
            resolve_profile_id(&cfg, primary.as_ref(), steam_game)
        };
        let profile = cfg.find_profile(&resolved_id).cloned();
        let is_game_profile = profile.as_ref().map(|p| p.kind == ProfileKind::Game).unwrap_or(false);
        let mismatch = selection_mismatch(&cfg, &cursor, &fg);

        let (mode, active_id, reason) = if ac.passive {
            (
                Mode::Passive,
                Some(resolved_id.clone()),
                format!("Пассивный режим: обнаружен античит ({})", ac.detected.join(", ")),
            )
        } else if !shared.enabled.load(Ordering::Relaxed) {
            (
                Mode::Paused,
                Some(resolved_id.clone()),
                "Пауза: ввод не отправляется".to_string(),
            )
        } else if mismatch {
            let c = cursor.as_ref().map(|t| t.exe.clone()).unwrap_or_default();
            let f = fg.as_ref().map(|t| t.exe.clone()).unwrap_or_default();
            (
                Mode::Mismatch,
                Some(resolved_id.clone()),
                format!("Курсор над {c}, фокус в {f}: работают движение курсора, клики мыши и системные слоты; клавиатурные бинды ждут активации окна"),
            )
        } else if is_game_profile {
            let name = profile.as_ref().map(|p| p.name.clone()).unwrap_or_else(|| "Игра".into());
            (
                Mode::Handoff,
                Some(resolved_id.clone()),
                format!("Игровой режим: мышь и клавиатура у игры/Steam ({name}); работают системные слоты (L3+R3, стрелки+свайпы) и виртуальный HID-геймпад, если он включён"),
            )
        } else {
            let name = profile.as_ref().map(|p| p.name.as_str()).unwrap_or("—");
            (
                Mode::Normal,
                Some(resolved_id.clone()),
                format!(
                    "Профиль: {} ({})",
                    name,
                    if manual.is_some() { "вручную" } else { "авто" }
                ),
            )
        };

        let name = active_id
            .as_deref()
            .and_then(|id| cfg.find_profile(id))
            .map(|p| p.name.clone())
            .unwrap_or_else(|| "—".into());

        if let Ok(mut rt) = shared.runtime.lock() {
            rt.mode = mode;
            rt.reason = reason;
            rt.active_profile = active_id;
            rt.active_profile_name = name;
            rt.manual = manual.is_some();
            rt.cursor_target = cursor;
            rt.foreground_target = fg;
            rt.target_is_game = game_id.is_some() || steam_game || is_game_profile;
        }

        // Interruptible short sleep.
        let until = Instant::now() + SCAN_INTERVAL;
        while shared.running.load(Ordering::Relaxed) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(15));
        }
    }
    log::info("Watcher остановлен");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anti_cheat_name_matching_dedupes() {
        let names = ["EasyAntiCheat.exe", "chrome.exe", "vgc.exe", "vgtray.exe", "start_protected_game.exe"];
        let found = match_anticheat_names(names.iter().copied());
        assert!(found.contains(&"Easy Anti-Cheat".to_string()));
        assert!(found.contains(&"Riot Vanguard".to_string()));
        assert_eq!(found.iter().filter(|x| *x == "Riot Vanguard").count(), 1);
        assert!(!found.iter().any(|x| x.to_ascii_lowercase().contains("chrome")));
        // Ordinary processes never trigger the safety switch.
        assert!(match_anticheat_names(["steam.exe", "steamservice.exe", "explorer.exe", "chrome.exe"].into_iter()).is_empty());
    }

    #[test]
    fn steam_vdf_and_manifest_parsing() {
        let vdf = r#"
"libraryfolders"
{
    "0"
    {
        "path"      "C:\\Program Files (x86)\\Steam"
    }
    "1"
    {
        "path"      "D:\\SteamLibrary"
    }
}
"#;
        let libs = parse_library_paths(vdf);
        assert_eq!(libs.len(), 2);
        assert_eq!(libs[1], "D:\\SteamLibrary");
        let acf = "\"AppState\"\n{\n\t\"appid\"\t\t\"1091500\"\n\t\"installdir\"\t\t\"Cyberpunk 2077\"\n}\n";
        assert_eq!(parse_installdir(acf).as_deref(), Some("Cyberpunk 2077"));
        let sg = SteamGames {
            roots: vec![norm_path("D:\\SteamLibrary\\steamapps\\common\\Cyberpunk 2077")],
            steam_dir: None,
        };
        assert!(sg.is_game_path("D:\\SteamLibrary\\steamapps\\common\\Cyberpunk 2077\\bin\\x64\\Cyberpunk2077.exe"));
        assert!(!sg.is_game_path("D:\\SteamLibrary\\steamapps\\common\\Cyberpunk 2077 Other\\x.exe"));
    }

    #[test]
    fn selection_mismatch_only_in_cursor_mode_with_different_windows() {
        let mut cfg = ConfigV2::default();
        let chrome = Some(TargetInfo { pid: 10, hwnd: 100, exe: "chrome.exe".into(), ..TargetInfo::default() });
        let telegram = Some(TargetInfo { pid: 20, hwnd: 200, exe: "telegram.exe".into(), ..TargetInfo::default() });
        let chrome_child = Some(TargetInfo { pid: 10, hwnd: 101, exe: "chrome.exe".into(), ..TargetInfo::default() });
        assert!(selection_mismatch(&cfg, &chrome, &telegram));
        assert!(!selection_mismatch(&cfg, &chrome, &chrome_child));
        assert!(!selection_mismatch(&cfg, &None, &telegram));
        assert!(!selection_mismatch(&cfg, &chrome, &None));
        cfg.app.selection_source = SelectionSource::Foreground;
        assert!(!selection_mismatch(&cfg, &chrome, &telegram));
    }

    #[test]
    fn steam_big_picture_and_office_fullscreen_are_not_games() {
        let cfg = ConfigV2::default();
        let big_picture = TargetInfo {
            exe: "steamwebhelper.exe".into(),
            path: "C:\\Steam\\bin\\cef\\cef.win64\\steamwebhelper.exe".into(),
            title: "Steam Big Picture".into(),
            fullscreen: true,
            hwnd: 10,
            ..TargetInfo::default()
        };
        assert_eq!(resolve_profile_id(&cfg, Some(&big_picture), false), "steam");
        assert_eq!(game_profile_for(&cfg, Some(&big_picture), false), None);

        let powerpoint_show = TargetInfo {
            exe: "powerpnt.exe".into(),
            title: "Презентация — PowerPoint".into(),
            fullscreen: true,
            hwnd: 11,
            ..TargetInfo::default()
        };
        assert_eq!(resolve_profile_id(&cfg, Some(&powerpoint_show), false), "powerpoint");
        assert_eq!(game_profile_for(&cfg, Some(&powerpoint_show), false), None);

        let real_game = TargetInfo {
            exe: "game.exe".into(),
            path: "C:\\Games\\game.exe".into(),
            fullscreen: true,
            hwnd: 12,
            ..TargetInfo::default()
        };
        assert_eq!(game_profile_for(&cfg, Some(&real_game), false), Some("games".to_string()));
    }

    #[test]
    fn smooth_shell_is_transparent_for_profile_and_never_a_game() {
        let cfg = ConfigV2::default();
        let smooth = TargetInfo {
            exe: "smooth.exe".into(),
            path: "C:\\Users\\test\\Downloads\\smooth.exe".into(),
            title: "Smooth".into(),
            fullscreen: true,
            hwnd: 30,
            ..TargetInfo::default()
        };
        assert!(is_shell_exe("Smooth.EXE"));
        assert!(non_game_exe("smooth.exe"));
        assert_eq!(game_profile_for(&cfg, Some(&smooth), false), None);
        // With no matching rule it resolves to desktop, never to the game profile.
        assert_eq!(resolve_profile_id(&cfg, Some(&smooth), false), "desktop");
        // Opening the shell panel keeps the previously active real app target.
        let browser = TargetInfo { exe: "browser.exe".into(), hwnd: 1, ..TargetInfo::default() };
        let mut last = Some(browser);
        let kept = keep_real_target(Some(smooth.clone()), &mut last);
        assert_eq!(kept.as_ref().map(|t| t.exe.as_str()), Some("browser.exe"));
        // A real fullscreen game still replaces the retained target and enters Handoff.
        let game = TargetInfo {
            exe: "game.exe".into(),
            path: "C:\\Games\\game.exe".into(),
            fullscreen: true,
            hwnd: 31,
            ..TargetInfo::default()
        };
        let updated = keep_real_target(Some(game.clone()), &mut last);
        assert_eq!(updated.as_ref().map(|t| t.exe.as_str()), Some("game.exe"));
        assert_eq!(game_profile_for(&cfg, Some(&game), false), Some("games".to_string()));
    }

    #[test]
    fn profile_resolution_prefers_specific_then_game() {
        let cfg = ConfigV2::default();
        let chrome = TargetInfo {
            exe: "chrome.exe".into(),
            path: "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe".into(),
            hwnd: 1,
            ..TargetInfo::default()
        };
        assert_eq!(resolve_profile_id(&cfg, Some(&chrome), false), "chrome");
        let unknown = TargetInfo { exe: "game.exe".into(), path: "C:\\Games\\game.exe".into(), hwnd: 2, ..TargetInfo::default() };
        assert_eq!(resolve_profile_id(&cfg, Some(&unknown), true), "games");
        assert_eq!(resolve_profile_id(&cfg, None, false), "desktop");
    }

    #[test]
    fn windowed_games_from_launchers_and_engines_get_game_handoff() {
        let cfg = ConfigV2::default();
        // Windowed Steam/Epic/GOG title: folder hint even when fullscreen=false.
        let windowed_steam = TargetInfo {
            exe: "Game.exe".into(),
            path: "D:\\SteamLibrary\\steamapps\\common\\MyGame\\Game.exe".into(),
            fullscreen: false,
            game_hint: true,
            hwnd: 41,
            ..TargetInfo::default()
        };
        assert!(game_path_hint(&windowed_steam.path));
        assert_eq!(game_profile_for(&cfg, Some(&windowed_steam), false), Some("games".to_string()));
        // Windowed engine title outside store folders (Unity/Unreal classes).
        let unity = TargetInfo {
            exe: "MyGame.exe".into(),
            path: "C:\\Unknown\\MyGame.exe".into(),
            game_hint: true,
            hwnd: 42,
            ..TargetInfo::default()
        };
        assert_eq!(game_profile_for(&cfg, Some(&unity), false), Some("games".to_string()));
        // Known non-game apps stay with their own profiles even with a hint.
        let notepad = TargetInfo {
            exe: "notepad.exe".into(),
            path: "C:\\Windows\\System32\\notepad.exe".into(),
            game_hint: true,
            hwnd: 43,
            ..TargetInfo::default()
        };
        assert_eq!(game_profile_for(&cfg, Some(&notepad), false), None);
        assert!(game_path_hint("C:\\Program Files (x86)\\GOG Galaxy\\Games\\Witcher\\game.exe"));
        assert!(game_path_hint("C:\\Program Files\\Epic Games\\Fortnite\\Fortnite.exe"));
        assert!(!game_path_hint("C:\\Windows\\explorer.exe"));
        assert!(game_window_class_hint("UnityWndClass"));
        assert!(game_window_class_hint("UnrealWindow"));
        assert!(game_window_class_hint("GLFW30"));
        assert!(!game_window_class_hint("Notepad"));
    }
}
