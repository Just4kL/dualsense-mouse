//! Allowlisted voice actions and their execution. Only actions in this enum
//! can be performed by the command router; recognized speech is never passed
//! to a shell. User PowerShell/cmd scripts come exclusively from validated
//! `custom_commands` entries and run only when `shell_enabled` is true and the
//! confirmation gate was passed.

use super::alarm::{AlarmKind, AlarmStore};
use super::apps::{self, AppCandidate};
use super::windows::{CloseResult, WindowTarget};
use super::{tr, Lang};
use crate::config::Config;
use crate::inject::Injector;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    VolumeUp,
    VolumeDown,
    VolumeUpBy(u8),
    VolumeDownBy(u8),
    VolumeSet(u8),
    Mute,
    Unmute,
    MinimizeWindow,
    MinimizeAll,
    CloseWindow(WindowTarget),
    Copy,
    Paste,
    Cut,
    DeleteSelection,
    Undo,
    Launch(AppCandidate),
    SearchWeb { query: String },
    Timer { seconds: u64 },
    AlarmAt { hour: u8, minute: u8 },
    CancelTimers,
    CancelAlarms,
    ListAlarms,
    CustomShell { kind: String, script: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecOutcome {
    pub ok: bool,
    pub title: String,
    pub subtitle: String,
}

fn truncate_chars(s: &str, max: usize) -> String {
    let mut out: String = s.chars().take(max).collect();
    if s.chars().count() > max {
        out.push('…');
    }
    out
}

pub fn format_duration(seconds: u64, lang: Lang) -> String {
    let h = seconds / 3600;
    let m = (seconds % 3600) / 60;
    let s = seconds % 60;
    let mut parts: Vec<String> = Vec::new();
    if h > 0 {
        parts.push(match lang {
            Lang::Ru => format!("{h} ч"),
            Lang::En => format!("{h} h"),
        });
    }
    if m > 0 {
        parts.push(match lang {
            Lang::Ru => format!("{m} мин"),
            Lang::En => format!("{m} min"),
        });
    }
    if s > 0 && h == 0 {
        parts.push(match lang {
            Lang::Ru => format!("{s} с"),
            Lang::En => format!("{s} s"),
        });
    }
    if parts.is_empty() {
        match lang {
            Lang::Ru => "0 с".into(),
            Lang::En => "0 s".into(),
        }
    } else {
        parts.join(" ")
    }
}

/// Human-readable description used by dry-run and confirmation prompts.
pub fn describe(action: &Action, cfg: &Config, lang: Lang) -> String {
    let hhmm = |h: u8, m: u8| format!("{h:02}:{m:02}");
    match action {
        Action::VolumeUp => match lang {
            Lang::Ru => format!("Прибавить громкость на {}%", cfg.volume_step),
            Lang::En => format!("Volume up {}%", cfg.volume_step),
        },
        Action::VolumeDown => match lang {
            Lang::Ru => format!("Убавить громкость на {}%", cfg.volume_step),
            Lang::En => format!("Volume down {}%", cfg.volume_step),
        },
        Action::VolumeUpBy(n) => match lang {
            Lang::Ru => format!("Прибавить громкость на {n}%"),
            Lang::En => format!("Volume up {n}%"),
        },
        Action::VolumeDownBy(n) => match lang {
            Lang::Ru => format!("Убавить громкость на {n}%"),
            Lang::En => format!("Volume down {n}%"),
        },
        Action::VolumeSet(n) => match lang {
            Lang::Ru => format!("Громкость {n}%"),
            Lang::En => format!("Volume {n}%"),
        },
        Action::Mute => tr(lang, "Выключить звук", "Mute sound").to_string(),
        Action::Unmute => tr(lang, "Включить звук", "Unmute sound").to_string(),
        Action::MinimizeWindow => tr(lang, "Свернуть активное окно", "Minimize the active window").to_string(),
        Action::MinimizeAll => tr(lang, "Свернуть все окна (показать рабочий стол)", "Minimize all windows (show desktop)").to_string(),
        Action::CloseWindow(target) => match target.title_label() {
            Some(title) => match lang {
                Lang::Ru => format!("Закрыть окно «{}»", truncate_chars(title, 60)),
                Lang::En => format!("Close window \"{}\"", truncate_chars(title, 60)),
            },
            None => tr(lang, "Закрыть активное окно", "Close the active window").to_string(),
        },
        Action::Copy => tr(lang, "Скопировать выделенное", "Copy selection").to_string(),
        Action::Paste => tr(lang, "Вставить из буфера", "Paste from clipboard").to_string(),
        Action::Cut => tr(lang, "Вырезать выделенное", "Cut selection").to_string(),
        Action::DeleteSelection => tr(lang, "Удалить выделенное", "Delete selection").to_string(),
        Action::Undo => tr(lang, "Отменить последнее действие", "Undo last action").to_string(),
        Action::Launch(c) => match lang {
            Lang::Ru => format!("Запустить «{}»", c.display),
            Lang::En => format!("Launch \"{}\"", c.display),
        },
        Action::SearchWeb { query } => match lang {
            Lang::Ru => format!("Найти в интернете: «{}»", truncate_chars(query, 60)),
            Lang::En => format!("Search the web: \"{}\"", truncate_chars(query, 60)),
        },
        Action::Timer { seconds } => match lang {
            Lang::Ru => format!("Таймер на {}", format_duration(*seconds, lang)),
            Lang::En => format!("Timer for {}", format_duration(*seconds, lang)),
        },
        Action::AlarmAt { hour, minute } => match lang {
            Lang::Ru => format!("Будильник на {}", hhmm(*hour, *minute)),
            Lang::En => format!("Alarm at {}", hhmm(*hour, *minute)),
        },
        Action::CancelTimers => tr(lang, "Отменить все таймеры", "Cancel all timers").to_string(),
        Action::CancelAlarms => tr(lang, "Отменить все будильники", "Cancel all alarms").to_string(),
        Action::ListAlarms => tr(lang, "Показать активные будильники и таймеры", "List active alarms and timers").to_string(),
        Action::CustomShell { kind, script } => {
            let label = if kind == "cmd" { "cmd" } else { "PowerShell" };
            format!("{label}: {}", truncate_chars(script, 90))
        }
    }
}

fn base64_encode(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((data.len() + 2) / 3 * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 { TABLE[((n >> 6) & 63) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[(n & 63) as usize] as char } else { '=' });
    }
    out
}

/// PowerShell `-EncodedCommand` expects UTF-16LE bytes encoded as Base64.
/// This avoids all command-line quoting/escaping problems for scripts that
/// contain spaces, quotes, pipes, `$` variables or Cyrillic text.
fn encode_powershell(script: &str) -> String {
    let bytes: Vec<u8> = script
        .encode_utf16()
        .flat_map(|u| u.to_le_bytes())
        .collect();
    base64_encode(&bytes)
}

fn url_encode(input: &str) -> String {
    let mut out = String::new();
    for b in input.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(*b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn done(lang: Lang, ru_title: &'static str, en_title: &'static str, ru_sub: String, en_sub: String) -> ExecOutcome {
    ExecOutcome {
        ok: true,
        title: tr(lang, ru_title, en_title).to_string(),
        subtitle: match lang {
            Lang::Ru => ru_sub,
            Lang::En => en_sub,
        },
    }
}

fn fail(lang: Lang, ru_title: &'static str, en_title: &'static str, detail: String) -> ExecOutcome {
    ExecOutcome {
        ok: false,
        title: tr(lang, ru_title, en_title).to_string(),
        subtitle: detail,
    }
}

fn send_key(lang: Lang, action: &Action, inj: &mut Injector) -> ExecOutcome {
    const VK_CONTROL: u16 = 0x11;
    const VK_C: u16 = 0x43;
    const VK_V: u16 = 0x56;
    const VK_X: u16 = 0x58;
    const VK_Z: u16 = 0x5A;
    const VK_DELETE: u16 = 0x2E;
    let (ok, ru_title, en_title, ru_sub, en_sub) = match action {
        Action::Copy => (inj.chord(VK_CONTROL, VK_C), "Скопировано", "Copied", "Выделение в буфере обмена", "Selection copied"),
        Action::Paste => (inj.chord(VK_CONTROL, VK_V), "Вставлено", "Pasted", "Из буфера обмена", "Pasted from clipboard"),
        Action::Cut => (inj.chord(VK_CONTROL, VK_X), "Вырезано", "Cut", "Выделение вырезано", "Selection cut"),
        Action::DeleteSelection => (inj.tap_key(VK_DELETE), "Удалено", "Deleted", "Выделение удалено", "Selection deleted"),
        Action::Undo => (inj.chord(VK_CONTROL, VK_Z), "Отменено", "Undone", "Ctrl+Z", "Ctrl+Z"),
        _ => (false, "Готово", "Done", "", ""),
    };
    if ok {
        done(lang, ru_title, en_title, ru_sub.to_string(), en_sub.to_string())
    } else {
        let code = inj.last_error();
        let detail = match lang {
            Lang::Ru => format!("SendInput отклонён (код 0x{code:08X})"),
            Lang::En => format!("SendInput failed (code 0x{code:08X})"),
        };
        fail(lang, "Не удалось отправить ввод", "Input failed", detail)
    }
}

/// Execute one allowlisted action (no confirmation logic here; the router
/// handles pending confirmation before calling this).
pub fn execute(action: &Action, cfg: &Config, lang: Lang, alarms: &mut AlarmStore, now_unix: u64, journal: Option<&Path>) -> ExecOutcome {
    match action {
        Action::VolumeUp | Action::VolumeDown | Action::VolumeUpBy(_) | Action::VolumeDownBy(_) | Action::VolumeSet(_) => {
            let step = cfg.volume_step as i32;
            let target = match action {
                Action::VolumeSet(n) => Ok((*n).min(100)),
                Action::VolumeUp => super::volume::get_percent().map(|cur| (cur as i32 + step).clamp(0, 100) as u8),
                Action::VolumeDown => super::volume::get_percent().map(|cur| (cur as i32 - step).clamp(0, 100) as u8),
                Action::VolumeUpBy(n) => super::volume::get_percent().map(|cur| (cur as i32 + *n as i32).clamp(0, 100) as u8),
                Action::VolumeDownBy(n) => super::volume::get_percent().map(|cur| (cur as i32 - *n as i32).clamp(0, 100) as u8),
                _ => Err(tr(lang, "Недопустимое действие громкости", "Invalid volume action").to_string()),
            };
            let res = target.and_then(|p| super::volume::set_percent(p));
            match res {
                Ok(p) => done(
                    lang,
                    "Громкость изменена",
                    "Volume changed",
                    format!("Громкость: {p}%"),
                    format!("Volume: {p}%"),
                ),
                Err(e) => fail(lang, "Ошибка громкости", "Volume error", e),
            }
        }
        Action::Mute | Action::Unmute => {
            let muted = matches!(action, Action::Mute);
            match super::volume::set_mute(muted) {
                Ok(()) => {
                    if muted {
                        done(lang, "Звук выключен", "Sound muted", "Mute".into(), "Muted".into())
                    } else {
                        done(lang, "Звук включён", "Sound on", "Unmute".into(), "Unmuted".into())
                    }
                }
                Err(e) => fail(lang, "Ошибка звука", "Sound error", e),
            }
        }
        Action::MinimizeWindow => {
            if super::windows::minimize_foreground() {
                done(lang, "Окно свёрнуто", "Window minimized", String::new(), String::new())
            } else {
                fail(lang, "Нет активного окна", "No active window", String::new())
            }
        }
        Action::MinimizeAll => {
            let count = super::windows::minimize_all_windows();
            done(
                lang,
                "Рабочий стол",
                "Desktop shown",
                format!("Свёрнуто окон: {count}"),
                format!("Windows minimized: {count}"),
            )
        }
        Action::CloseWindow(target) => match super::windows::close_window(target) {
            CloseResult::Closed => {
                let sub = target.title_label().unwrap_or("").to_string();
                done(lang, "Окно закрыто", "Window closed", sub.clone(), sub)
            }
            CloseResult::Gone => fail(
                lang,
                "Окно уже закрыто",
                "Window is gone",
                tr(
                    lang,
                    "Окно, для которого запрошено закрытие, больше не существует — ничего не закрыто",
                    "The window you confirmed is no longer open — nothing was closed",
                )
                .into(),
            ),
            CloseResult::Changed => fail(
                lang,
                "Окно изменилось",
                "Window changed",
                tr(
                    lang,
                    "Окно с тем же дескриптором теперь имеет другой заголовок — ничего не закрыто",
                    "The window with that handle now has a different title — nothing was closed",
                )
                .into(),
            ),
        },
        Action::Copy | Action::Paste | Action::Cut | Action::DeleteSelection | Action::Undo => {
            let mut inj = Injector::new();
            send_key(lang, action, &mut inj)
        }
        Action::Launch(candidate) => match apps::launch(candidate) {
            Ok(()) => done(
                lang,
                "Запущено",
                "Launched",
                candidate.display.clone(),
                candidate.display.clone(),
            ),
            Err(e) => fail(lang, "Не удалось запустить", "Launch failed", format!("{}: {e}", candidate.display)),
        },
        Action::SearchWeb { query } => {
            let encoded = url_encode(query);
            let url = match lang {
                Lang::Ru => format!("https://yandex.ru/search/?text={encoded}"),
                Lang::En => format!("https://www.google.com/search?q={encoded}"),
            };
            match apps::open_url(&url) {
                Ok(()) => done(
                    lang,
                    "Поиск открыт в браузере",
                    "Web search opened",
                    truncate_chars(query, 70),
                    truncate_chars(query, 70),
                ),
                Err(e) => fail(lang, "Не удалось открыть браузер", "Could not open browser", e),
            }
        }
        Action::Timer { seconds } => {
            let label = format_duration(*seconds, lang);
            alarms.add_timer(*seconds, now_unix, label.clone());
            done(lang, "Таймер установлен", "Timer set", label.clone(), label)
        }
        Action::AlarmAt { hour, minute } => {
            let label = format!("{hour:02}:{minute:02}");
            alarms.add_clock(*hour, *minute, now_unix, label.clone());
            done(lang, "Будильник установлен", "Alarm set", label.clone(), label)
        }
        Action::CancelTimers | Action::CancelAlarms => {
            let kind = if matches!(action, Action::CancelTimers) { AlarmKind::Timer } else { AlarmKind::Alarm };
            let n = alarms.cancel_kind(kind);
            done(
                lang,
                if matches!(action, Action::CancelTimers) { "Таймеры отменены" } else { "Будильники отменены" },
                if matches!(action, Action::CancelTimers) { "Timers cancelled" } else { "Alarms cancelled" },
                if n == 0 { "Активных не было".into() } else { format!("Отменено: {n}") },
                if n == 0 { "There were none active".into() } else { format!("Cancelled: {n}") },
            )
        }
        Action::ListAlarms => {
            if alarms.list().is_empty() {
                done(
                    lang,
                    "Активных напоминаний нет",
                    "No active reminders",
                    tr(lang, "Будильники и таймеры не установлены", "No alarms or timers are set").into(),
                    tr(lang, "Будильники и таймеры не установлены", "No alarms or timers are set").into(),
                )
            } else {
                let labels: Vec<&str> = alarms.list().iter().map(|a| a.label.as_str()).collect();
                let text = truncate_chars(&labels.join(" · "), 110);
                done(lang, "Активные напоминания", "Active reminders", text.clone(), text)
            }
        }
        Action::CustomShell { kind, script } => {
            if !cfg.shell_enabled {
                return fail(
                    lang,
                    "Shell-команды отключены",
                    "Shell commands are disabled",
                    tr(lang, "Включите «Разрешить PowerShell/cmd» в настройках", "Enable \"Allow PowerShell/cmd\" in settings").into(),
                );
            }
            let mut cmd = if kind == "cmd" {
                let mut c = Command::new("cmd.exe");
                c.arg("/C");
                #[cfg(windows)]
                {
                    use std::os::windows::process::CommandExt;
                    // raw_arg keeps the user's script as one cmd command line
                    // (standard Rust quoting would escape inner quotes and break
                    // redirection/quotes in cmd.exe).
                    c.raw_arg(script);
                }
                #[cfg(not(windows))]
                {
                    c.arg(script);
                }
                c
            } else {
                let mut c = Command::new("powershell.exe");
                let encoded = encode_powershell(script);
                c.args(["-NoProfile", "-NonInteractive", "-EncodedCommand", &encoded]);
                c
            };
            cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                cmd.creation_flags(CREATE_NO_WINDOW);
            }
            match cmd.spawn() {
                Ok(mut child) => {
                    // 0.2.2: wait in the background with a timeout and append
                    // the result (exit code / timeout) to stt/command-journal.log.
                    let journal: Option<PathBuf> = journal.map(|p| p.to_path_buf());
                    let kind_s = kind.clone();
                    let script_s = script.clone();
                    std::thread::spawn(move || {
                        const SHELL_TIMEOUT: Duration = Duration::from_secs(10);
                        let started = Instant::now();
                        let mut exit: Option<i32> = None;
                        let mut timed_out = false;
                        loop {
                            match child.try_wait() {
                                Ok(Some(st)) => {
                                    exit = Some(st.code().unwrap_or(-1));
                                    break;
                                }
                                Ok(None) => {
                                    if started.elapsed() >= SHELL_TIMEOUT {
                                        let _ = child.kill();
                                        let _ = child.wait();
                                        timed_out = true;
                                        break;
                                    }
                                    std::thread::sleep(Duration::from_millis(50));
                                }
                                Err(_) => break,
                            }
                        }
                        if let Some(path) = journal {
                            let line = format_shell_journal_line(&kind_s, &script_s, exit, timed_out, now_unix);
                            append_journal_line(&path, &line);
                        }
                    });
                    done(
                        lang,
                        "Команда запущена",
                        "Command started",
                        describe(action, cfg, lang),
                        describe(action, cfg, lang),
                    )
                }
                Err(e) => fail(lang, "Не удалось запустить команду", "Could not start command", e.to_string()),
            }
        }
    }
}

/// One line for `<data_dir>/stt/command-journal.log`: unix seconds, shell
/// kind, result (`exit:N` / `timeout` / `exit:unknown`) and a sanitized,
/// truncated script preview (tabs/newlines removed, at most 160 chars).
pub fn format_shell_journal_line(
    kind: &str,
    script: &str,
    exit_code: Option<i32>,
    timed_out: bool,
    now_unix: u64,
) -> String {
    let clean: String = script
        .chars()
        .map(|c| if c == '\n' || c == '\r' || c == '\t' { ' ' } else { c })
        .take(160)
        .collect();
    let result = if timed_out {
        "timeout".to_string()
    } else {
        match exit_code {
            Some(c) => format!("exit:{c}"),
            None => "exit:unknown".to_string(),
        }
    };
    format!("{now_unix}\t{}\t{}\t{}", kind.trim(), result, clean.trim())
}

fn append_journal_line(path: &Path, line: &str) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{line}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn duration_formatting_ru_en() {
        assert_eq!(format_duration(45, Lang::Ru), "45 с");
        assert_eq!(format_duration(600, Lang::Ru), "10 мин");
        assert_eq!(format_duration(5400, Lang::Ru), "1 ч 30 мин");
        assert_eq!(format_duration(600, Lang::En), "10 min");
        assert_eq!(format_duration(5400, Lang::En), "1 h 30 min");
    }

    #[test]
    fn powershell_encoded_command_is_utf16le_base64() {
        // "echo ok" in UTF-16LE = 65 00 63 00 68 00 6f 00 20 00 6f 00 6b 00
        assert_eq!(base64_encode(&[0x65, 0, 0x63, 0, 0x68, 0, 0x6f, 0]), "ZQBjAGgAbwA=");
        assert_eq!(encode_powershell("echo ok"), "ZQBjAGgAbwAgAG8AawA=");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
    }

    #[test]
    fn url_encoding_is_utf8_percent_encoded() {
        assert_eq!(url_encode("погода в Москве"), "%D0%BF%D0%BE%D0%B3%D0%BE%D0%B4%D0%B0%20%D0%B2%20%D0%9C%D0%BE%D1%81%D0%BA%D0%B2%D0%B5");
        assert_eq!(url_encode("rust-lang_1.0~a b"), "rust-lang_1.0~a%20b");
    }

    #[test]
    fn describe_mentions_targets_and_step() {
        let cfg = Config::default();
        assert!(describe(&Action::VolumeUp, &cfg, Lang::Ru).contains("10%"));
        assert!(describe(&Action::VolumeUp, &cfg, Lang::En).contains("10%"));
        assert_eq!(describe(&Action::VolumeUpBy(20), &cfg, Lang::Ru), "Прибавить громкость на 20%");
        assert_eq!(describe(&Action::VolumeDownBy(15), &cfg, Lang::En), "Volume down 15%");
        let launch = Action::Launch(AppCandidate {
            display: "Microsoft Solitaire Collection".into(),
            kind: apps::LaunchKind::Uwp("id".into()),
        });
        assert!(describe(&launch, &cfg, Lang::En).contains("Microsoft Solitaire Collection"));
        let shell = Action::CustomShell { kind: "powershell".into(), script: "Get-Date".into() };
        assert_eq!(describe(&shell, &cfg, Lang::En), "PowerShell: Get-Date");
    }

    #[test]
    fn shell_action_refuses_when_disabled_and_dry_alarm_store() {
        let cfg = Config::default();
        let mut alarms = AlarmStore::load(PathBuf::from(std::env::temp_dir()).join("dsm_stt_actions_unused.json"));
        let out = execute(
            &Action::CustomShell { kind: "cmd".into(), script: "echo hi".into() },
            &cfg,
            Lang::Ru,
            &mut alarms,
            1000,
            None,
        );
        assert!(!out.ok);
        assert!(out.title.contains("отключены"));
        // Listing the (empty) store is read-only and succeeds without files.
        let list = execute(&Action::ListAlarms, &cfg, Lang::En, &mut alarms, 1000, None);
        assert!(list.ok);
        assert!(list.subtitle.contains("No alarms"));
    }

    #[test]
    fn shell_journal_line_is_sanitized_and_appendable() {
        let line = format_shell_journal_line("cmd", "echo a\tб\nвторой\r\n", Some(3), false, 1234);
        assert_eq!(line, "1234\tcmd\texit:3\techo a б второй");
        let to = format_shell_journal_line("powershell", "Start-Sleep 99", None, true, 99);
        assert!(to.ends_with("\tpowershell\ttimeout\tStart-Sleep 99"));
        let p = std::env::temp_dir()
            .join(format!("dsm_stt_journal_{}", std::process::id()))
            .join("stt")
            .join("command-journal.log");
        let _ = std::fs::remove_dir_all(p.parent().unwrap().parent().unwrap());
        append_journal_line(&p, &line);
        append_journal_line(&p, &to);
        let text = std::fs::read_to_string(&p).unwrap();
        assert_eq!(text.lines().count(), 2);
        assert!(text.lines().next().unwrap().contains("exit:3"));
        let _ = std::fs::remove_dir_all(p.parent().unwrap().parent().unwrap());
    }
}
