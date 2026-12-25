//! Local Steam "recently played" wallpaper source (0.2.10-beta-rc4).
//!
//! Strictly local and opt-in (`app.ui_steam_wallpaper`, default off): no
//! network, no Steam Web API, no API keys. Reads only local Steam files:
//!
//! * `<steam>/userdata/*/config/localconfig.vdf` — appid -> `LastPlayed`;
//! * `<steam>/steamapps/appmanifest_<appid>.acf` — game name;
//! * `<steam>/appcache/librarycache/<appid>/**` — cached library art
//!   (`library_hero.jpg` preferred, then header/capsule/cover).
//!
//! The API response embeds one selected cover as a `data:` URL; the UI applies
//! it to the lower fixed layer with blur/dimming so text contrast is kept.

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// "Last 2 weeks" for the recent-games list, in seconds.
pub const RECENT_WINDOW_SECS: i64 = 14 * 86_400;
/// Maximum number of recent games returned (newest first).
pub const MAX_RECENT_GAMES: usize = 5;
const MAX_ART_BYTES: u64 = 4 * 1024 * 1024;
/// Smaller files are Steam UI icons/placeholders, not covers.
const MIN_ART_BYTES: u64 = 8 * 1024;

/// Cover candidates in priority order: (lowercase filename, mime, rank, label).
/// Wide covers are preferred for the blurred full-screen lower layer.
const ART_CANDIDATES: &[(&str, &str, u8)] = &[
    ("library_hero.jpg", "image/jpeg", 0),
    ("library_hero.png", "image/png", 1),
    ("library_header.jpg", "image/jpeg", 2),
    ("library_header.png", "image/png", 3),
    ("header.jpg", "image/jpeg", 4),
    ("library_capsule.jpg", "image/jpeg", 5),
    ("library_600x900.jpg", "image/jpeg", 6),
    ("library_600x900.png", "image/png", 7),
];

#[derive(Clone, Debug)]
pub struct LocalArt {
    pub mime: &'static str,
    pub kind: &'static str,
    pub path: PathBuf,
    pub bytes: u64,
}

#[derive(Clone, Debug)]
pub struct RecentGame {
    pub appid: u32,
    pub name: String,
    pub last_played: i64,
    pub age_days: i64,
    pub art: Option<LocalArt>,
}

fn parse_quoted_u32(t: &str) -> Option<u32> {
    let inner = t.strip_prefix('"')?.strip_suffix('"')?;
    if inner.is_empty() || !inner.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    inner.parse::<u32>().ok()
}

fn parse_last_played(t: &str) -> Option<i64> {
    let low = t.to_ascii_lowercase();
    if !low.starts_with("\"lastplayed\"") {
        return None;
    }
    let rest = &t["\"LastPlayed\"".len()..];
    let q1 = rest.find('"')?;
    let after = &rest[q1 + 1..];
    let q2 = after.find('"')?;
    after[..q2].trim().parse::<i64>().ok()
}

/// Parse the top-level `apps` blocks of a Steam `localconfig.vdf`:
/// returns `(appid, LastPlayed unix seconds)`. Pure line/brace parser; tolerant
/// of extra nesting inside each app block (only direct children are read).
pub fn parse_localconfig_apps(text: &str) -> Vec<(u32, i64)> {
    let lines: Vec<&str> = text.lines().collect();
    let Some(start) = lines.iter().position(|l| l.trim() == "\"apps\"") else {
        return Vec::new();
    };
    let mut i = start + 1;
    while i < lines.len() && lines[i].trim().is_empty() {
        i += 1;
    }
    if i >= lines.len() || lines[i].trim() != "{" {
        return Vec::new();
    }
    i += 1;
    let mut depth = 1i32;
    let mut body: Vec<&str> = Vec::new();
    while i < lines.len() {
        let t = lines[i].trim();
        if t == "{" {
            depth += 1;
        } else if t == "}" {
            depth -= 1;
            if depth == 0 {
                break;
            }
        }
        body.push(t);
        i += 1;
    }

    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut cur_app: Option<u32> = None;
    let mut cur_ts: i64 = 0;
    for t in body {
        if t == "{" {
            depth += 1;
            continue;
        }
        if t == "}" {
            if depth == 1 {
                if let Some(id) = cur_app.take() {
                    if cur_ts > 0 {
                        out.push((id, cur_ts));
                    }
                }
                cur_ts = 0;
            }
            depth -= 1;
            if depth < 0 {
                break;
            }
            continue;
        }
        if depth == 0 {
            if let Some(id) = parse_quoted_u32(t) {
                cur_app = Some(id);
                cur_ts = 0;
            }
            continue;
        }
        if cur_app.is_some() {
            if let Some(ts) = parse_last_played(t) {
                if ts > cur_ts {
                    cur_ts = ts;
                }
            }
        }
    }
    if let (Some(id), ts) = (cur_app, cur_ts) {
        if ts > 0 {
            out.push((id, ts));
        }
    }
    out
}

fn quoted_after_key(line: &str, key_lower: &str) -> Option<String> {
    let low = line.to_ascii_lowercase();
    let needle = format!("\"{key_lower}\"");
    let kpos = low.find(&needle)?;
    let rest = &line[kpos + needle.len()..];
    let first = rest.find('"')?;
    let after = &rest[first + 1..];
    let mut val = String::new();
    let mut chars = after.chars();
    while let Some(c) = chars.next() {
        if c == '"' {
            return Some(val);
        }
        if c == '\\' {
            if let Some(n) = chars.next() {
                val.push(n);
            }
        } else {
            val.push(c);
        }
    }
    None
}

/// Parse the `name` field from an `appmanifest_<appid>.acf`.
pub fn parse_acf_name(text: &str) -> Option<String> {
    for line in text.lines() {
        if let Some(name) = quoted_after_key(line, "name") {
            return Some(name);
        }
    }
    None
}

/// Steam install roots to probe: registry `HKCU\Software\Valve\Steam\SteamPath`,
/// Program Files locations and `C:\Steam`, existing directories only, deduped.
pub fn steam_roots() -> Vec<PathBuf> {
    let mut raw: Vec<PathBuf> = Vec::new();
    // QA/dev hook: DSM_TEST_HOOKS=1 + DSM_STEAM_ROOT lets automated tests point
    // the local-Steam reader at a temporary fixture without touching the registry.
    if std::env::var("DSM_TEST_HOOKS").map(|v| v == "1").unwrap_or(false) {
        if let Ok(dir) = std::env::var("DSM_STEAM_ROOT") {
            let trimmed = dir.trim();
            if !trimmed.is_empty() {
                raw.push(PathBuf::from(trimmed));
            }
        }
    }
    if let Some(p) = crate::win::reg_query_hkcu_sz("Software\\Valve\\Steam", "SteamPath") {
        raw.push(PathBuf::from(p.replace('/', "\\")));
    }
    for var in ["ProgramFiles(x86)", "ProgramFiles"] {
        if let Ok(dir) = std::env::var(var) {
            raw.push(Path::new(&dir).join("Steam"));
        }
    }
    raw.push(PathBuf::from("C:\\Steam"));
    let mut seen: Vec<String> = Vec::new();
    let mut out = Vec::new();
    for p in raw {
        let key = p
            .to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_ascii_lowercase();
        if key.is_empty() || seen.iter().any(|s| s == &key) {
            continue;
        }
        seen.push(key);
        if p.is_dir() {
            out.push(p);
        }
    }
    out
}

fn find_art(dir: &Path) -> Option<LocalArt> {
    if !dir.is_dir() {
        return None;
    }
    let mut stack: Vec<(PathBuf, u8)> = vec![(dir.to_path_buf(), 0)];
    let mut best: Option<(u8, u64, &'static str, &'static str, PathBuf)> = None;
    let mut visited = 0usize;
    while let Some((d, dep)) = stack.pop() {
        let Ok(rd) = fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            visited += 1;
            if visited > 4000 {
                break;
            }
            let p = e.path();
            let Ok(ft) = e.file_type() else {
                continue;
            };
            if ft.is_dir() {
                if dep < 3 {
                    stack.push((p, dep + 1));
                }
                continue;
            }
            let fname = e.file_name().to_string_lossy().to_ascii_lowercase();
            let Some(&(name, mime, rank)) = ART_CANDIDATES.iter().find(|&&(n, _, _)| n == fname) else {
                continue;
            };
            let Ok(md) = e.metadata() else {
                continue;
            };
            let len = md.len();
            if len < MIN_ART_BYTES || len > MAX_ART_BYTES {
                continue;
            }
            let better = match &best {
                None => true,
                Some((brank, blen, ..)) => rank < *brank || (rank == *brank && len > *blen),
            };
            if better {
                best = Some((rank, len, name, mime, p));
            }
        }
    }
    best.map(|(_, bytes, kind, mime, path)| LocalArt {
        mime,
        kind,
        path,
        bytes,
    })
}

fn read_manifest_name(libraries: &[PathBuf], appid: u32) -> Option<String> {
    let fname = format!("appmanifest_{appid}.acf");
    for lib in libraries {
        let p = lib.join("steamapps").join(&fname);
        let Ok(text) = fs::read_to_string(&p) else {
            continue;
        };
        if let Some(name) = parse_acf_name(&text) {
            let trimmed: String = name.trim().chars().take(120).collect();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
    }
    None
}

/// Recent games (last 14 days) for a Steam root, newest first, at most
/// `MAX_RECENT_GAMES`. Missing/unreadable files simply yield fewer results.
pub fn recent_games_in(steam: &Path, now: i64) -> Vec<RecentGame> {
    let mut latest: BTreeMap<u32, i64> = BTreeMap::new();
    if let Ok(rd) = fs::read_dir(steam.join("userdata")) {
        for e in rd.flatten() {
            let p = e.path().join("config").join("localconfig.vdf");
            let Ok(text) = fs::read_to_string(&p) else {
                continue;
            };
            for (id, ts) in parse_localconfig_apps(&text) {
                let ent = latest.entry(id).or_insert(ts);
                if ts > *ent {
                    *ent = ts;
                }
            }
        }
    }
    let min_ts = now.saturating_sub(RECENT_WINDOW_SECS);
    let max_ts = now.saturating_add(86_400);
    let mut recent: Vec<(u32, i64)> = latest
        .into_iter()
        .filter(|&(_, ts)| ts >= min_ts && ts <= max_ts)
        .collect();
    recent.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    recent.truncate(MAX_RECENT_GAMES);
    if recent.is_empty() {
        return Vec::new();
    }

    let mut libraries: Vec<PathBuf> = vec![steam.to_path_buf()];
    if let Ok(vdf) = fs::read_to_string(steam.join("steamapps").join("libraryfolders.vdf")) {
        for p in crate::watcher::parse_library_paths(&vdf) {
            let pb = PathBuf::from(p.replace('/', "\\"));
            if tf_eq(&pb, steam)
                || libraries
                    .iter()
                    .any(|x| x.to_string_lossy().eq_ignore_ascii_case(&pb.to_string_lossy()))
            {
                continue;
            }
            libraries.push(pb);
        }
    }
    let cache = steam.join("appcache").join("librarycache");
    recent
        .into_iter()
        .map(|(appid, last_played)| {
            let name = read_manifest_name(&libraries, appid).unwrap_or_else(|| format!("Игра {appid}"));
            let art = find_art(&cache.join(appid.to_string()));
            RecentGame {
                appid,
                name,
                last_played,
                age_days: (now.saturating_sub(last_played)).max(0) / 86_400,
                art,
            }
        })
        .collect()
}

fn tf_eq(a: &Path, b: &Path) -> bool {
    a.to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .eq_ignore_ascii_case(
            b.to_string_lossy()
                .replace('/', "\\")
                .trim_end_matches('\\'),
        )
}

/// Base64 (RFC 4648, with padding) without external crates.
pub fn base64_encode(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((data.len() + 2) / 3 * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(T[((n >> 18) & 63) as usize] as char);
        out.push(T[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            T[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            T[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// Build the `/api/steam/recent` payload for a known root (testable entry).
pub fn api_json_for(enabled: bool, steam_root: Option<&Path>, now: i64) -> Value {
    if !enabled {
        return json!({
            "enabled": false,
            "steam_found": false,
            "available": false,
            "games": [],
            "wallpaper": Value::Null,
            "note": "Обои Steam выключены (opt-in): включите переключатель «Обои Steam».",
        });
    }
    let Some(root) = steam_root else {
        return json!({
            "enabled": true,
            "steam_found": false,
            "available": false,
            "games": [],
            "wallpaper": Value::Null,
            "note": "Steam не найден: локальные файлы Steam недоступны.",
        });
    };
    let steam_found = root.is_dir();
    let games = if steam_found {
        recent_games_in(root, now)
    } else {
        Vec::new()
    };
    let has_recent = !games.is_empty();
    let mut wallpaper = Value::Null;
    let mut chosen = false;
    for g in &games {
        let Some(art) = &g.art else {
            continue;
        };
        if art.bytes == 0 || art.bytes > MAX_ART_BYTES {
            continue;
        }
        let Ok(bytes) = fs::read(&art.path) else {
            continue;
        };
        if bytes.is_empty() || bytes.len() as u64 > MAX_ART_BYTES {
            continue;
        }
        wallpaper = json!({
            "appid": g.appid,
            "name": g.name,
            "last_played": g.last_played,
            "age_days": g.age_days,
            "art_kind": art.kind,
            "mime": art.mime,
            "bytes": art.bytes,
            "data_url": format!("data:{};base64,{}", art.mime, base64_encode(&bytes)),
        });
        chosen = true;
        break;
    }
    let games_json: Vec<Value> = games
        .iter()
        .map(|g| {
            json!({
                "appid": g.appid,
                "name": g.name,
                "last_played": g.last_played,
                "age_days": g.age_days,
                "has_art": g.art.is_some(),
            })
        })
        .collect();
    let note = if !steam_found {
        "Steam не найден: локальные файлы Steam недоступны."
    } else if !has_recent {
        "В локальных файлах Steam нет игр за последние 14 дней."
    } else if !chosen {
        "Недавние игры найдены, но в локальном кэше Steam нет обложек — откройте библиотеку Steam, чтобы Steam загрузил обложки."
    } else if games.len() == 1 {
        "Источник: локальные файлы Steam (localconfig.vdf и librarycache), без сети. Показана игра за последние 2 недели."
    } else {
        "Источник: локальные файлы Steam (localconfig.vdf и librarycache), без сети. Показан топ недавних игр за 2 недели."
    };
    json!({
        "enabled": true,
        "steam_found": steam_found,
        "available": chosen,
        "games": games_json,
        "wallpaper": wallpaper,
        "note": note,
    })
}

/// `/api/steam/recent` payload for the live configuration. When disabled the
/// local files are not read at all.
pub fn api_json(enabled: bool) -> Value {
    if !enabled {
        return api_json_for(false, None, 0);
    }
    let roots = steam_roots();
    let now = crate::battery::now_unix();
    let root = roots
        .iter()
        .find(|r| r.join("userdata").is_dir())
        .or_else(|| roots.first());
    api_json_for(true, root.map(|p| p.as_path()), now)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "dsm_steam_art_{}_{}_{}",
            tag,
            std::process::id(),
            crate::win::now_hms().replace(':', "")
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn base64_known_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foob"), "Zm9vYg==");
        assert_eq!(base64_encode(b"fooba"), "Zm9vYmE=");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64_encode(&[0xfb, 0xff]), "+/8=");
    }

    #[test]
    fn localconfig_apps_parser_reads_nested_blocks() {
        let vdf = r#"
"UserLocalConfigStore"
{
    "software"
    {
        "valve"
        {
            "Steam"
            {
                "apps"
                {
                    "4162040"
                    {
                        "LastPlayed"		"1798150000"
                        "cloud"
                        {
                            "last_sync_state"		"synchronized"
                        }
                    }
                    "1715130"
                    {
                        "LastPlayed"		"1797000000"
                    }
                    "NotAnApp"
                    {
                        "LastPlayed"		"1798000000"
                    }
                }
                "other"
                {
                    "LastPlayed"		"1"
                }
            }
        }
    }
}
"#;
        let mut got = parse_localconfig_apps(vdf);
        got.sort();
        assert_eq!(got, vec![(1715130, 1797000000), (4162040, 1798150000)]);
    }

    #[test]
    fn acf_name_parser() {
        let acf = "\"AppState\"\n{\n\t\"appid\"\t\t\"4162040\"\n\t\"name\"\t\t\"Zenless Zone Zero\"\n}\n";
        assert_eq!(parse_acf_name(acf).as_deref(), Some("Zenless Zone Zero"));
        assert_eq!(parse_acf_name("\"AppState\" {}"), None);
    }

    #[test]
    fn recent_games_filter_art_and_wallpaper_api() {
        let root = temp_root("api");
        let now: i64 = 1_800_000_000;
        let appid = 4162040u32;
        let ud = root.join("userdata").join("170988330").join("config");
        fs::create_dir_all(&ud).unwrap();
        let ts_now = now - 3600;
        let ts_old = now - RECENT_WINDOW_SECS - 86_400;
        fs::write(
            ud.join("localconfig.vdf"),
            format!(
                "\"UserLocalConfigStore\"\n{{\n \"software\"\n {{\n  \"valve\"\n  {{\n   \"Steam\"\n   {{\n    \"apps\"\n    {{\n     \"{appid}\"\n     {{\n      \"LastPlayed\" \"{ts_now}\"\n     }}\n     \"999999\"\n     {{\n      \"LastPlayed\" \"{ts_old}\"\n     }}\n    }}\n   }}\n  }}\n }}\n}}\n"
            ),
        )
        .unwrap();
        let sapp = root.join("steamapps");
        fs::create_dir_all(&sapp).unwrap();
        fs::write(
            sapp.join(format!("appmanifest_{appid}.acf")),
            "\"AppState\"\n{\n\t\"name\"\t\t\"Test Game\"\n}\n",
        )
        .unwrap();
        let artdir = root
            .join("appcache")
            .join("librarycache")
            .join(appid.to_string())
            .join("abc123");
        fs::create_dir_all(&artdir).unwrap();
        let art = artdir.join("library_hero.jpg");
        let mut bytes = vec![0xFFu8, 0xD8, 0xFF, 0xE0];
        bytes.resize(9_000, 7);
        fs::write(&art, &bytes).unwrap();

        let games = recent_games_in(&root, now);
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].appid, appid);
        assert_eq!(games[0].name, "Test Game");
        assert!(games[0].art.is_some());
        assert_eq!(games[0].age_days, 0);

        let v = api_json_for(true, Some(&root), now);
        assert_eq!(v["enabled"], true);
        assert_eq!(v["steam_found"], true);
        assert_eq!(v["available"], true);
        assert_eq!(v["wallpaper"]["appid"], appid);
        assert_eq!(v["wallpaper"]["name"], "Test Game");
        let url = v["wallpaper"]["data_url"].as_str().unwrap();
        assert!(url.starts_with("data:image/jpeg;base64,"));
        assert_eq!(v["games"].as_array().unwrap().len(), 1);

        // Disabled: nothing is read and the payload is inert.
        let off = api_json_for(false, Some(&root), now);
        assert_eq!(off["enabled"], false);
        assert_eq!(off["available"], false);
        assert!(off["wallpaper"].is_null());

        // Missing art -> recent game listed, no wallpaper.
        fs::remove_file(&art).unwrap();
        let no_art = api_json_for(true, Some(&root), now);
        assert_eq!(no_art["available"], false);
        assert!(no_art["wallpaper"].is_null());
        assert_eq!(no_art["games"][0]["has_art"], false);

        let _ = fs::remove_dir_all(&root);
    }
}
