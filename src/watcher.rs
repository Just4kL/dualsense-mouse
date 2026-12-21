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
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, GetClassNameW, GetCursorPos, GetForegroundWindow, GetTopWindow, GetWindow,
    GetWindowLongPtrW, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IsIconic,
    IsWindowVisible, GWL_EXSTYLE, GW_HWNDNEXT, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
};

const SCAN_INTERVAL: Duration = Duration::from_millis(60);
const AC_INTERVAL: Duration = Duration::from_secs(2);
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
    Some(TargetInfo {
        pid,
        hwnd: hwnd as isize,
        exe,
        path,
        title: window_title(hwnd),
        fullscreen,
    })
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
// Anti-cheat safety scan
// ---------------------------------------------------------------------------

const AC_PROCESSES: &[(&str, &str)] = &[
    ("easyanticheat.exe", "EasyAntiCheat"),
    ("easyanticheat_eos.exe", "EasyAntiCheat EOS"),
    ("start_protected_game.exe", "EasyAntiCheat (запуск игры)"),
    ("beservice.exe", "BattlEye"),
    ("beservice_x64.exe", "BattlEye"),
    ("vgc.exe", "Riot Vanguard"),
    ("vgtray.exe", "Riot Vanguard"),
    ("faceitclient.exe", "FACEIT"),
    ("faceitservice.exe", "FACEIT"),
    ("eseaclient.exe", "ESEA"),
];

/// Pure matcher, unit-testable without real anti-cheat software.
pub fn match_anticheat_names<'a>(names: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for n in names {
        let low = n.to_ascii_lowercase();
        for (proc_name, label) in AC_PROCESSES {
            if low == *proc_name && !found.iter().any(|f| f == label) {
                found.push((*label).to_string());
            }
        }
    }
    found
}

/// Enumerate running processes and return known anti-cheat labels.
pub fn scan_anticheat_processes() -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if !snap.is_null() && snap != windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
            let mut pe: PROCESSENTRY32W = std::mem::zeroed();
            pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            if Process32FirstW(snap, &mut pe) != 0 {
                loop {
                    let end = pe.szExeFile.iter().position(|c| *c == 0).unwrap_or(pe.szExeFile.len());
                    let name = String::from_utf16_lossy(&pe.szExeFile[..end]);
                    names.push(name);
                    if Process32NextW(snap, &mut pe) == 0 {
                        break;
                    }
                }
            }
            CloseHandle(snap);
        }
    }
    match_anticheat_names(names.iter().map(|s| s.as_str()))
}

fn update_anticheat(shared: &Shared) -> AntiCheatStatus {
    let mut detected = scan_anticheat_processes();
    if let Ok(mock) = shared.mock_anticheat.lock() {
        if let Some(name) = mock.as_ref() {
            let label = format!("{name} (симуляция)");
            if !detected.iter().any(|d| d == &label) {
                detected.push(label);
            }
        }
    }
    let passive = !detected.is_empty();
    if let Ok(mut ac) = shared.anti_cheat.lock() {
        let changed = ac.detected != detected;
        ac.detected = detected.clone();
        ac.passive = passive;
        if changed {
            if passive {
                log::warn(format!(
                    "Safety switch: обнаружен античит ({}). Ввод и оверлей приостановлены — пассивный режим.",
                    detected.join(", ")
                ));
            } else {
                log::info("Safety switch: античиты не обнаружены, можно вернуться к обычной работе");
            }
        }
    }
    AntiCheatStatus { detected, passive }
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

fn non_game_exe(exe: &str) -> bool {
    browser_exe(exe)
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
    // Optional heuristic: fullscreen/borderless non-browser window.
    if t.fullscreen && !non_game_exe(&t.exe) && !t.exe.is_empty() {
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
    let mut ac = AntiCheatStatus::default();

    while shared.running.load(Ordering::Relaxed) {
        if last_steam.elapsed() >= STEAM_RESCAN {
            steam = SteamGames::scan();
            last_steam = Instant::now();
        }
        if last_ac.elapsed() >= AC_INTERVAL {
            ac = update_anticheat(&shared);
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
        let cursor = cursor_target();
        let fg = foreground_target();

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
                format!("Курсор над {c}, фокус в {f}: профильные бинды ждут активации окна; работают только системные слоты"),
            )
        } else if is_game_profile {
            let name = profile.as_ref().map(|p| p.name.clone()).unwrap_or_else(|| "Игра".into());
            (
                Mode::Handoff,
                Some(resolved_id.clone()),
                format!("Игровой режим: управление у игры/Steam ({name}); работают только системные слоты (L3+R3, стрелки+свайпы)"),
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
        assert!(found.contains(&"EasyAntiCheat".to_string()));
        assert!(found.contains(&"Riot Vanguard".to_string()));
        assert_eq!(found.iter().filter(|x| *x == "Riot Vanguard").count(), 1);
        assert!(!found.iter().any(|x| x.contains("chrome")));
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
}
