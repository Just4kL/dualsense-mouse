//! Application catalog and safe launcher.
//!
//! Resolution order:
//!   1. user `app_aliases` from config (`"танки" -> "tanki.exe"`);
//!   2. built-in aliases (Telegram, Косынка/Solitaire Collection, notepad, …);
//!   3. Start Menu `.lnk` catalog (per-user + all-users) by normalized name;
//!   4. explicit `.exe`/`.lnk`/path/URI targets.
//!
//! Win32 shortcuts are opened with `ShellExecuteW("open", path)`, URIs with
//! `ShellExecuteW("open", uri)` and UWP apps with
//! `IApplicationActivationManager::ActivateApplication` (official API, no
//! PowerShell/cmd, no synthetic typing). Ambiguous names return all close
//! candidates so the router can ask the user instead of guessing.

use super::parser::normalize;
use crate::config::Config;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use windows_sys::core::{GUID, HRESULT, PCWSTR};
use windows_sys::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED,
};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LaunchKind {
    /// Start Menu shortcut, opened as-is so arguments/working dir stay intact.
    Shortcut(PathBuf),
    /// Executable name/path resolved by ShellExecute (PATH/App Paths).
    Exe(String),
    /// URI such as `ms-settings:` or a search URL.
    Uri(String),
    /// UWP Application User Model ID.
    Uwp(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppCandidate {
    pub display: String,
    pub kind: LaunchKind,
}

impl AppCandidate {
    pub fn target_label(&self) -> String {
        match &self.kind {
            LaunchKind::Shortcut(p) => p.to_string_lossy().to_string(),
            LaunchKind::Exe(p) => p.clone(),
            LaunchKind::Uri(u) => u.clone(),
            LaunchKind::Uwp(id) => id.clone(),
        }
    }
}

#[derive(Clone, Debug)]
struct Entry {
    display: String,
    norm: String,
    kind: LaunchKind,
}

pub struct AppCatalog {
    entries: Vec<Entry>,
}

impl AppCatalog {
    pub fn from_entries(entries: Vec<AppCandidate>) -> Self {
        let entries = entries
            .into_iter()
            .filter_map(|c| {
                let norm = normalize(&c.display);
                if norm.is_empty() {
                    None
                } else {
                    Some(Entry { display: c.display, norm, kind: c.kind })
                }
            })
            .collect();
        Self { entries }
    }

    /// Scan Start Menu shortcuts from the current user and all users.
    pub fn from_system() -> Self {
        let mut entries = Vec::new();
        let mut dirs = Vec::new();
        if let Ok(appdata) = std::env::var("APPDATA") {
            dirs.push(Path::new(&appdata).join("Microsoft\\Windows\\Start Menu\\Programs"));
        }
        if let Ok(programdata) = std::env::var("PROGRAMDATA") {
            dirs.push(Path::new(&programdata).join("Microsoft\\Windows\\Start Menu\\Programs"));
        }
        let mut visited = 0usize;
        for dir in dirs {
            scan_dir(&dir, 0, &mut entries, &mut visited);
        }
        // Stable order, and hide duplicate display+kind pairs (same shortcut in
        // per-user and all-users Start Menu).
        entries.sort_by(|a, b| a.norm.cmp(&b.norm).then(a.display.cmp(&b.display)));
        entries.dedup_by(|a, b| a.norm == b.norm && a.kind == b.kind);
        Self { entries }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Return scored matches; the caller decides ambiguity from the top score.
    fn scored(&self, q: &str) -> Vec<(u32, AppCandidate)> {
        let q_tokens: Vec<&str> = q.split_whitespace().collect();
        if q_tokens.is_empty() {
            return Vec::new();
        }
        let mut out: Vec<(u32, AppCandidate)> = Vec::new();
        for e in &self.entries {
            let Some(score) = score_entry(q, &q_tokens, e) else { continue };
            out.push((
                score,
                AppCandidate { display: e.display.clone(), kind: e.kind.clone() },
            ));
        }
        out.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.display.cmp(&b.1.display)));
        out
    }

    pub fn find(&self, query: &str) -> Resolution {
        let q = normalize(query);
        if q.is_empty() {
            return Resolution::NotFound;
        }
        let scored = self.scored(&q);
        let Some(&(top, _)) = scored.first() else {
            return Resolution::NotFound;
        };
        let floor = top.saturating_sub(10).max(60);
        let mut picked: Vec<AppCandidate> = Vec::new();
        for (score, cand) in scored {
            if score < floor || picked.len() >= 6 {
                break;
            }
            if !picked.iter().any(|p| p.kind == cand.kind) {
                // Prefer the exact display for the same launch target.
                picked.push(cand);
            }
        }
        match picked.len() {
            0 => Resolution::NotFound,
            1 => Resolution::One(picked.remove(0)),
            _ => Resolution::Many(picked),
        }
    }
}

fn score_entry(q: &str, q_tokens: &[&str], e: &Entry) -> Option<u32> {
    if e.norm == q {
        return Some(100);
    }
    if e.norm.starts_with(q) && e.norm.as_bytes().get(q.len()) == Some(&b' ') {
        return Some(82);
    }
    let e_tokens: Vec<&str> = e.norm.split_whitespace().collect();
    if q_tokens.iter().all(|t| e_tokens.contains(t)) {
        // All words of the query appear in the app name ("chrome" -> "Google Chrome").
        let extra = e_tokens.len().saturating_sub(q_tokens.len()) as u32;
        return Some(80u32.saturating_sub(extra.min(10)));
    }
    if e_tokens.iter().all(|t| q_tokens.contains(t)) {
        return Some(72);
    }
    // Conservative typo tolerance for ASR: one character edit on longer names.
    let maxlen = q.chars().count().max(e.norm.chars().count());
    if maxlen >= 5 && levenshtein(q, &e.norm) == 1 {
        return Some(62);
    }
    None
}

fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0usize; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        cur[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = if ca == cb { 0 } else { 1 };
            cur[j + 1] = (prev[j + 1] + 1).min(cur[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

fn scan_dir(dir: &Path, depth: usize, out: &mut Vec<Entry>, visited: &mut usize) {
    if depth > 6 || *visited >= 2500 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for ent in rd.flatten() {
        if *visited >= 2500 {
            return;
        }
        *visited += 1;
        let path = ent.path();
        let Ok(ft) = ent.file_type() else { continue };
        if ft.is_dir() {
            scan_dir(&path, depth + 1, out, visited);
        } else if ft.is_file() || ft.is_symlink() {
            let is_lnk = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("lnk"))
                .unwrap_or(false);
            if !is_lnk {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else { continue };
            // Skip uninstallers/help clutter from the start menu.
            let low = stem.to_lowercase();
            if low.contains("uninstall") || low.contains("деинсталл") || low.contains("удалить") || low.contains("readme") {
                continue;
            }
            let norm = normalize(stem);
            if norm.is_empty() {
                continue;
            }
            out.push(Entry {
                display: stem.to_string(),
                norm,
                kind: LaunchKind::Shortcut(path),
            });
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Resolution {
    NotFound,
    One(AppCandidate),
    Many(Vec<AppCandidate>),
}

enum AliasSpec {
    Lookup(&'static str),
    Exe(&'static str),
    Uri(&'static str),
    Uwp(&'static str, &'static str),
}

fn builtin_alias(q: &str) -> Option<AliasSpec> {
    let spec = match q {
        "телеграм" | "телеграмм" | "телеграмма" | "телега" | "тг" | "tg" | "telegram" => {
            AliasSpec::Lookup("telegram")
        }
        "танки" | "танки онлайн" | "tanki" | "tanki online" => AliasSpec::Exe("tanki.exe"),
        "косынка" | "косынку" | "косынке" | "солитер" | "пасьянс" | "пасьянс косынка" | "карты"
        | "solitaire" | "solitaire collection" | "spider solitaire" => AliasSpec::Uwp(
            "Microsoft.MicrosoftSolitaireCollection_8wekyb3d8bbwe!App",
            "Microsoft Solitaire Collection",
        ),
        "блокнот" | "notepad" => AliasSpec::Exe("notepad.exe"),
        "калькулятор" | "calculator" | "calc" => AliasSpec::Exe("calc.exe"),
        "проводник" | "explorer" | "файлы" | "мой компьютер" | "file explorer" => {
            AliasSpec::Exe("explorer.exe")
        }
        "параметры" | "настройки" | "settings" => AliasSpec::Uri("ms-settings:"),
        "paint" | "пейнт" | "рисование" | "mspaint" => AliasSpec::Exe("mspaint.exe"),
        "cmd" | "командная строка" | "консоль" | "command prompt" => AliasSpec::Exe("cmd.exe"),
        "powershell" | "павершелл" | "повершелл" | "pwsh" => AliasSpec::Exe("powershell.exe"),
        "steam" | "стим" => AliasSpec::Lookup("steam"),
        "discord" | "дискорд" => AliasSpec::Lookup("discord"),
        "chrome" | "хром" | "гугл хром" | "google chrome" => AliasSpec::Lookup("chrome"),
        "yandex" | "яндекс" | "яндекс браузер" => AliasSpec::Lookup("yandex"),
        "edge" | "эдж" | "microsoft edge" => AliasSpec::Lookup("edge"),
        "word" | "ворд" | "microsoft word" => AliasSpec::Lookup("word"),
        "excel" | "эксель" | "microsoft excel" => AliasSpec::Lookup("excel"),
        "vs code" | "code" | "вс код" | "visual studio code" => AliasSpec::Lookup("visual studio code"),
        _ => return None,
    };
    Some(spec)
}

fn expand_env_vars(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '%' {
            if let Some(end) = chars[i + 1..].iter().position(|c| *c == '%') {
                let name: String = chars[i + 1..i + 1 + end].iter().collect();
                if let Ok(v) = std::env::var(&name) {
                    out.push_str(&v);
                    i += end + 2;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn resolve_target(raw: &str, catalog: &AppCatalog) -> Resolution {
    let target = expand_env_vars(raw.trim());
    if target.is_empty() {
        return Resolution::NotFound;
    }
    let low = target.to_lowercase();
    if low.starts_with("http://") || low.starts_with("https://") || low.starts_with("ms-settings:") {
        return Resolution::One(AppCandidate { display: target.clone(), kind: LaunchKind::Uri(target) });
    }
    let has_sep = target.contains('\\') || target.contains('/');
    if low.ends_with(".lnk") {
        return Resolution::One(AppCandidate { display: target.clone(), kind: LaunchKind::Shortcut(PathBuf::from(target)) });
    }
    if low.ends_with(".exe") {
        let display = Path::new(&target)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(&target)
            .to_string();
        let _ = has_sep;
        return Resolution::One(AppCandidate { display, kind: LaunchKind::Exe(target) });
    }
    if has_sep {
        // Any other script/batch/document target from speech is rejected: only
        // .exe/.lnk/URI are launchable, shell scripts go through custom_commands.
        return Resolution::NotFound;
    }
    if target.contains('!') && target.contains('_') {
        return Resolution::One(AppCandidate { display: target.clone(), kind: LaunchKind::Uwp(target) });
    }
    let res = catalog.find(&target);
    if !matches!(res, Resolution::NotFound) {
        return res;
    }
    // Common Telegram install outside the Start Menu.
    if low == "telegram" {
        if let Ok(appdata) = std::env::var("APPDATA") {
            let p = Path::new(&appdata).join("Telegram Desktop").join("Telegram.exe");
            if p.is_file() {
                return Resolution::One(AppCandidate { display: "Telegram".into(), kind: LaunchKind::Exe(p.to_string_lossy().to_string()) });
            }
        }
    }
    Resolution::NotFound
}

/// Resolve a spoken application name to zero, one or several candidates.
pub fn resolve_app(query: &str, cfg: &Config, catalog: &AppCatalog) -> Resolution {
    let q = normalize(query);
    if q.is_empty() {
        return Resolution::NotFound;
    }
    // 1) User aliases (exact normalized key).
    for (k, v) in &cfg.app_aliases {
        if normalize(k) == q {
            return resolve_target(v, catalog);
        }
    }
    // 2) Built-in aliases.
    if let Some(spec) = builtin_alias(&q) {
        return match spec {
            AliasSpec::Lookup(name) => resolve_target(name, catalog),
            AliasSpec::Exe(exe) => Resolution::One(AppCandidate {
                display: exe.trim_end_matches(".exe").to_string(),
                kind: LaunchKind::Exe(exe.to_string()),
            }),
            AliasSpec::Uri(uri) => Resolution::One(AppCandidate { display: uri.to_string(), kind: LaunchKind::Uri(uri.to_string()) }),
            AliasSpec::Uwp(aumid, display) => Resolution::One(AppCandidate { display: display.to_string(), kind: LaunchKind::Uwp(aumid.to_string()) }),
        };
    }
    // 3) Direct target (path/exe/URI) or Start Menu catalog lookup.
    let direct = resolve_target(query.trim(), catalog);
    if !matches!(direct, Resolution::NotFound) {
        return direct;
    }
    catalog.find(&q)
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn shell_execute_open(file: &str, params: Option<&str>) -> Result<(), String> {
    let op = to_wide("open");
    let file_w = to_wide(file);
    let params_w = params.map(to_wide);
    let r = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            op.as_ptr(),
            file_w.as_ptr(),
            params_w.as_ref().map(|v| v.as_ptr()).unwrap_or(std::ptr::null()),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    let code = r as isize;
    if code > 32 {
        Ok(())
    } else {
        Err(format!("ShellExecuteW: код {code}"))
    }
}

/// Open a URL/document with the default Windows handler (used for search).
pub fn open_url(url: &str) -> Result<(), String> {
    shell_execute_open(url, None)
}

const CLSID_APPLICATION_ACTIVATION_MANAGER: GUID =
    GUID::from_u128(0x45BA127D_10A8_46EA_8AB7_56EA9078943C);
const IID_IAPPLICATION_ACTIVATION_MANAGER: GUID =
    GUID::from_u128(0x2E941141_7F97_4756_BA1D_9DECDE894A3D);

fn activate_uwp(aumid: &str) -> Result<(), String> {
    unsafe {
        let hr_init = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        // S_OK / S_FALSE mean we initialized COM; RPC_E_CHANGED_MODE means
        // another apartment is already active and we must not uninitialize.
        let initialized = hr_init >= 0;
        let mut mgr: *mut c_void = std::ptr::null_mut();
        let hr = CoCreateInstance(
            &CLSID_APPLICATION_ACTIVATION_MANAGER,
            std::ptr::null_mut(),
            CLSCTX_LOCAL_SERVER,
            &IID_IAPPLICATION_ACTIVATION_MANAGER,
            &mut mgr,
        );
        let mut result: Result<(), String> = Err(format!("CoCreateInstance: 0x{:08X}", hr as u32));
        if hr >= 0 && !mgr.is_null() {
            let vtbl = *(mgr as *const *const *const c_void);
            let release: unsafe extern "system" fn(*mut c_void) -> u32 =
                std::mem::transmute_copy(&*vtbl.add(2));
            let activate: unsafe extern "system" fn(*mut c_void, PCWSTR, PCWSTR, i32, *mut u32) -> HRESULT =
                std::mem::transmute_copy(&*vtbl.add(3));
            let w = to_wide(aumid);
            let mut pid: u32 = 0;
            let hr_act = activate(mgr, w.as_ptr(), std::ptr::null(), 0, &mut pid);
            release(mgr);
            if hr_act >= 0 {
                result = Ok(());
            } else {
                // Fallback to the shell AppsFolder protocol if direct activation
                // is blocked by policy; explorer is the shell host, not a script.
                let explorer = shell_execute_open("explorer.exe", Some(&format!("shell:AppsFolder\\{aumid}")));
                result = match explorer {
                    Ok(()) => Ok(()),
                    Err(_) => Err(format!("ActivateApplication: 0x{:08X}", hr_act as u32)),
                };
            }
        }
        if initialized {
            CoUninitialize();
        }
        result
    }
}

/// Launch a resolved candidate (no user speech is ever passed to a shell).
pub fn launch(candidate: &AppCandidate) -> Result<(), String> {
    match &candidate.kind {
        LaunchKind::Shortcut(p) => shell_execute_open(&p.to_string_lossy(), None),
        LaunchKind::Exe(p) => shell_execute_open(p, None),
        LaunchKind::Uri(u) => shell_execute_open(u, None),
        LaunchKind::Uwp(aumid) => activate_uwp(aumid),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cat(names: &[&str]) -> AppCatalog {
        AppCatalog::from_entries(
            names
                .iter()
                .map(|n| AppCandidate {
                    display: (*n).to_string(),
                    kind: LaunchKind::Shortcut(PathBuf::from(format!("C:\\Start\\{n}.lnk"))),
                })
                .collect(),
        )
    }

    fn cfg() -> Config {
        Config::default()
    }

    #[test]
    fn exact_match_wins_over_prefix_and_token_subset() {
        let c = cat(&["Telegram", "Telegram Desktop", "Google Chrome"]);
        match resolve_app("Telegram", &cfg(), &c) {
            Resolution::One(a) => assert_eq!(a.display, "Telegram"),
            other => panic!("expected one, got {other:?}"),
        }
        match resolve_app("Google Chrome", &cfg(), &c) {
            Resolution::One(a) => assert_eq!(a.display, "Google Chrome"),
            other => panic!("expected one, got {other:?}"),
        }
        match resolve_app("chrome", &cfg(), &c) {
            Resolution::One(a) => assert_eq!(a.display, "Google Chrome"),
            other => panic!("expected token-subset match, got {other:?}"),
        }
    }

    #[test]
    fn ambiguous_names_return_all_close_candidates() {
        let c = cat(&["Chrome Beta", "Chrome Canary", "Telegram"]);
        match resolve_app("chrome", &cfg(), &c) {
            Resolution::Many(list) => {
                let names: Vec<&str> = list.iter().map(|x| x.display.as_str()).collect();
                assert_eq!(names, vec!["Chrome Beta", "Chrome Canary"]);
            }
            other => panic!("expected ambiguity, got {other:?}"),
        }
    }

    #[test]
    fn builtin_aliases_and_user_aliases_resolve() {
        let c = cat(&["Telegram"]);
        let mut cfg = cfg();
        cfg.app_aliases.insert("танки".into(), "tanki.exe".into());
        match resolve_app("танки", &cfg, &c) {
            Resolution::One(a) => assert_eq!(a.kind, LaunchKind::Exe("tanki.exe".into())),
            other => panic!("expected tanki.exe, got {other:?}"),
        }
        match resolve_app("Косынка", &cfg, &c) {
            Resolution::One(a) => match a.kind {
                LaunchKind::Uwp(id) => assert!(id.starts_with("Microsoft.MicrosoftSolitaireCollection_")),
                other => panic!("expected UWP solitaire, got {other:?}"),
            },
            other => panic!("expected UWP solitaire, got {other:?}"),
        }
        match resolve_app("телеграм", &cfg, &c) {
            Resolution::One(a) => assert_eq!(a.display, "Telegram"),
            other => panic!("expected Telegram alias, got {other:?}"),
        }
        let empty = AppCatalog::from_entries(Vec::new());
        match resolve_app("параметры", &cfg, &empty) {
            Resolution::One(a) => assert_eq!(a.kind, LaunchKind::Uri("ms-settings:".into())),
            other => panic!("expected settings URI, got {other:?}"),
        }
    }

    #[test]
    fn explicit_pointers_and_scripts_are_restricted() {
        let c = AppCatalog::from_entries(Vec::new());
        let cfg = cfg();
        match resolve_app("C:\\Games\\tanki.exe", &cfg, &c) {
            Resolution::One(a) => assert_eq!(a.kind, LaunchKind::Exe("C:\\Games\\tanki.exe".into())),
            other => panic!("expected explicit exe, got {other:?}"),
        }
        assert_eq!(resolve_app("C:\\evil\\script.bat", &cfg, &c), Resolution::NotFound);
        assert_eq!(resolve_app("C:\\evil\\script.ps1", &cfg, &c), Resolution::NotFound);
        let mut cfg2 = cfg.clone();
        cfg2.app_aliases.insert("плохое".into(), "C:\\evil\\run.bat".into());
        assert_eq!(resolve_app("плохое", &cfg2, &c), Resolution::NotFound, "aliases cannot bypass exe/lnk/uri restriction");
    }

    #[test]
    fn one_char_typo_matches_unambiguously_long_name() {
        let c = cat(&["Telegram Desktop"]);
        match resolve_app("telegram desktp", &cfg(), &c) {
            Resolution::One(a) => assert_eq!(a.display, "Telegram Desktop"),
            other => panic!("unexpected: {other:?}"),
        }
        let c2 = cat(&["Telegram"]);
        match resolve_app("telegramm", &cfg(), &c2) {
            Resolution::One(a) => assert_eq!(a.display, "Telegram"),
            other => panic!("expected typo tolerance, got {other:?}"),
        }
    }
}
