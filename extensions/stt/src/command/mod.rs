//! Voice-operator router (Jarvis / Джарвис): mode gating, wake word,
//! pending confirmations/choice, adaptive dictionary, allowlisted actions and
//! dry-run reporting. All parsing/execution is local and offline.

pub mod actions;
pub mod alarm;
pub mod apps;
pub mod parser;
pub mod volume;
pub mod windows;

use crate::config::{Config, CustomCommand};
use actions::Action;
use alarm::{Alarm, AlarmStore};
use apps::{AppCatalog, Resolution};
use parser::{Parsed, PendingReply};
use std::path::{Path, PathBuf};

/// Seconds a confirmation / application-choice prompt stays valid.
pub const PENDING_TTL_SECS: u64 = 15;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    Ru,
    En,
}

impl Lang {
    pub fn from_code(code: &str) -> Self {
        if code.eq_ignore_ascii_case("ru") {
            Lang::Ru
        } else {
            Lang::En
        }
    }
}

pub fn tr(lang: Lang, ru: &'static str, en: &'static str) -> &'static str {
    match lang {
        Lang::Ru => ru,
        Lang::En => en,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutcomeKind {
    Dictation,
    Done,
    Hint,
    Error,
    Prompt,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Outcome {
    pub kind: OutcomeKind,
    pub title: String,
    pub subtitle: String,
    /// How long the overlay should stay visible (notices/prompts).
    pub hold_ms: u64,
}

impl Outcome {
    pub fn dictation() -> Self {
        Self { kind: OutcomeKind::Dictation, title: String::new(), subtitle: String::new(), hold_ms: 0 }
    }

    fn done(lang: Lang, ru_title: &'static str, en_title: &'static str, sub: impl Into<String>) -> Self {
        Self {
            kind: OutcomeKind::Done,
            title: tr(lang, ru_title, en_title).to_string(),
            subtitle: sub.into(),
            hold_ms: 2300,
        }
    }

    fn hint(lang: Lang, ru_title: &'static str, en_title: &'static str, sub: impl Into<String>) -> Self {
        Self {
            kind: OutcomeKind::Hint,
            title: tr(lang, ru_title, en_title).to_string(),
            subtitle: sub.into(),
            hold_ms: 2600,
        }
    }

    fn error(lang: Lang, ru_title: &'static str, en_title: &'static str, sub: impl Into<String>) -> Self {
        Self {
            kind: OutcomeKind::Error,
            title: tr(lang, ru_title, en_title).to_string(),
            subtitle: sub.into(),
            hold_ms: 3400,
        }
    }

    fn prompt(lang: Lang, ru_title: &'static str, en_title: &'static str, sub: impl Into<String>) -> Self {
        Self {
            kind: OutcomeKind::Prompt,
            title: tr(lang, ru_title, en_title).to_string(),
            subtitle: sub.into(),
            hold_ms: PENDING_TTL_SECS * 1000,
        }
    }
}

enum Pending {
    Confirm { action: Action, expires_unix: u64 },
    ChooseApp { candidates: Vec<apps::AppCandidate>, expires_unix: u64 },
}

impl Pending {
    fn expires_unix(&self) -> u64 {
        match self {
            Pending::Confirm { expires_unix, .. } | Pending::ChooseApp { expires_unix, .. } => *expires_unix,
        }
    }
}

pub struct Router {
    alarms: AlarmStore,
    pending: Option<Pending>,
    catalog: Option<AppCatalog>,
    /// Directory for the local shell-command journal (`<data_dir>/stt/command-journal.log`).
    data_dir: PathBuf,
}

fn truncate_chars(s: &str, max: usize) -> String {
    let mut out: String = s.chars().take(max).collect();
    if s.chars().count() > max {
        out.push('…');
    }
    out
}

fn invalid_detail(code: &str, lang: Lang) -> String {
    match code {
        "volume_range" => tr(lang, "Громкость должна быть от 0 до 100 процентов", "Volume must be between 0 and 100 percent").into(),
        "timer_range" => tr(lang, "Таймер: от 1 секунды до 24 часов", "Timer: from 1 second to 24 hours").into(),
        "time_range" => tr(lang, "Время будильника: от 00:00 до 23:59", "Alarm time must be between 00:00 and 23:59").into(),
        _ => tr(lang, "Недопустимый параметр команды", "Invalid command parameter").into(),
    }
}

fn parsed_to_action(p: Parsed) -> Option<Action> {
    Some(match p {
        Parsed::VolumeUp => Action::VolumeUp,
        Parsed::VolumeDown => Action::VolumeDown,
        Parsed::VolumeUpBy(n) => Action::VolumeUpBy(n),
        Parsed::VolumeDownBy(n) => Action::VolumeDownBy(n),
        Parsed::VolumeSet(n) => Action::VolumeSet(n),
        Parsed::Mute => Action::Mute,
        Parsed::Unmute => Action::Unmute,
        Parsed::MinimizeWindow => Action::MinimizeWindow,
        Parsed::MinimizeAll => Action::MinimizeAll,
        Parsed::CloseWindow | Parsed::Launch { .. } => return None,
        Parsed::Copy => Action::Copy,
        Parsed::Paste => Action::Paste,
        Parsed::Cut => Action::Cut,
        Parsed::DeleteSelection => Action::DeleteSelection,
        Parsed::Undo => Action::Undo,
        Parsed::SearchWeb { query, .. } => Action::SearchWeb { query },
        Parsed::Timer { seconds } => Action::Timer { seconds },
        Parsed::AlarmAt { hour, minute } => Action::AlarmAt { hour, minute },
        Parsed::CancelTimersAll => Action::CancelTimers,
        Parsed::CancelAlarmsAll => Action::CancelAlarms,
        Parsed::ListAlarms => Action::ListAlarms,
        Parsed::Cancel | Parsed::Invalid(_) => return None,
    })
}

fn choice_list(candidates: &[apps::AppCandidate]) -> String {
    candidates
        .iter()
        .take(4)
        .enumerate()
        .map(|(i, c)| format!("{}) {}", i + 1, c.display))
        .collect::<Vec<_>>()
        .join(" · ")
}

fn find_custom(body_norm: &str, cleaned: &str, cfg: &Config) -> Option<CustomCommand> {
    for cmd in &cfg.custom_commands {
        for phrase in &cmd.phrases {
            let pn = parser::normalize(phrase);
            let pc = parser::clean_body(&pn);
            if pn == body_norm || pn == cleaned || pc == cleaned || pc == body_norm {
                return Some(cmd.clone());
            }
        }
    }
    None
}

impl Router {
    /// Router with persistent alarms at `<data_dir>/stt/alarms.json`; the
    /// Start Menu catalog is scanned lazily on first app lookup.
    pub fn new(data_dir: &Path) -> Self {
        let alarms = AlarmStore::load(data_dir.join("stt").join("alarms.json"));
        Self { alarms, pending: None, catalog: None, data_dir: data_dir.to_path_buf() }
    }

    /// Router with an explicit catalog (unit tests only).
    #[cfg(test)]
    pub fn with_catalog(data_dir: &Path, catalog: AppCatalog) -> Self {
        let mut r = Self::new(data_dir);
        r.catalog = Some(catalog);
        r
    }

    #[cfg(test)]
    pub fn alarms(&self) -> &AlarmStore {
        &self.alarms
    }

    pub fn pending_kind(&self) -> Option<&'static str> {
        match &self.pending {
            Some(Pending::Confirm { .. }) => Some("confirm"),
            Some(Pending::ChooseApp { .. }) => Some("choose"),
            None => None,
        }
    }

    fn resolve_query(&mut self, query: &str, cfg: &Config) -> Resolution {
        let catalog = self.catalog.get_or_insert_with(AppCatalog::from_system);
        apps::resolve_app(query, cfg, catalog)
    }

    /// Earliest pending alarm trigger (Unix seconds), or None when none.
    pub fn next_alarm_unix(&self) -> Option<u64> {
        self.alarms.next_trigger_unix()
    }

    /// Remove and return ALL due alarms as one group (overdue alarms after
    /// boot/sleep ring once, never as a storm). One per signal. Dry-run never
    /// fires or removes persisted alarms.
    pub fn tick_group(&mut self, now_unix: u64, dry_run: bool) -> Vec<Alarm> {
        if dry_run {
            return Vec::new();
        }
        self.alarms.take_due_group(now_unix)
    }

    /// Main entry: route one recognized phrase.
    pub fn on_text(&mut self, raw: &str, cfg: &Config, lang: Lang, now_unix: u64) -> Outcome {
        self.on_text_with_alarm(raw, cfg, lang, now_unix, false)
    }

    /// Same as `on_text`, plus `alarm_ringing`: when an alarm signal/overlay is
    /// active, «Jarvis, стоп/отмена» (Parsed::Cancel) stops it and reports a
    /// truthful Done instead of "nothing to cancel".
    pub fn on_text_with_alarm(
        &mut self,
        raw: &str,
        cfg: &Config,
        lang: Lang,
        now_unix: u64,
        alarm_ringing: bool,
    ) -> Outcome {
        let mode = cfg.voice_mode.as_str();
        if mode == "dictation" {
            return Outcome::dictation();
        }
        let norm = parser::normalize(raw);
        if norm.is_empty() {
            return Outcome::error(lang, "Ничего не распознано", "Nothing recognized", tr(lang, "Повторите фразу", "Please repeat"));
        }
        if self.pending.as_ref().map(|p| now_unix >= p.expires_unix()).unwrap_or(false) {
            self.pending = None;
        }
        // 0.2.4: the wake word is optional by default (`wake_word_required =
        // false`). If it was spoken («Jarvis, …», «Джарвист, …») it is still
        // stripped; otherwise the whole phrase is the command body.
        let (body_norm, had_wake) = match parser::strip_wake(&norm, cfg) {
            Some(body) => (body, true),
            None if !cfg.wake_word_required => (norm.clone(), false),
            None => {
                // Strict legacy mode: wake word required.
                if mode == "commands" {
                    return Outcome::hint(
                        lang,
                        "Нужно кодовое слово",
                        "Wake word required",
                        tr(lang, "Начните команду со слова «Jarvis»", "Start the command with \"Jarvis\""),
                    );
                }
                // auto mode: a clear command shape without wake word is not inserted
                // into the document and is not executed — show a short hint instead.
                self.pending = None;
                let whole = parser::clean_body(&norm);
                if !whole.is_empty() && self.looks_like_strong_command(&whole, cfg) {
                    return Outcome::hint(
                        lang,
                        "Похоже на команду",
                        "Looks like a command",
                        tr(
                            lang,
                            "Скажите: «Jarvis, …» — в текст не вставлено",
                            "Say: \"Jarvis, …\" — not inserted into text",
                        ),
                    );
                }
                return Outcome::dictation();
            }
        };
        let cleaned = parser::clean_body(&body_norm);
        if self.pending.is_some() {
            // Check the pending reply against the raw body first: confirm
            // words like "давай"/"ок"/"ok" are fillers removed by clean_body,
            // so checking only `cleaned` turned "Jarvis, давай" into an empty
            // "Listening" hint instead of a confirmation. The cleaned form
            // still covers phrases like "подтверди, пожалуйста".
            let reply = match parser::parse_pending_reply(&body_norm) {
                PendingReply::None => parser::parse_pending_reply(&cleaned),
                raw => raw,
            };
            match reply {
                PendingReply::Confirm => return self.resolve_pending_confirm(cfg, lang, now_unix),
                PendingReply::Cancel => {
                    self.pending = None;
                    if alarm_ringing {
                        return Outcome::done(
                            lang,
                            "Отменено",
                            "Cancelled",
                            tr(lang, "Сигнал будильника остановлен", "Alarm signal stopped"),
                        );
                    }
                    return Outcome::done(lang, "Отменено", "Cancelled", "");
                }
                PendingReply::Choice(n) => return self.resolve_pending_choice(n, cfg, lang, now_unix),
                PendingReply::None => {
                    if cleaned.is_empty() {
                        if had_wake {
                            return Outcome::hint(
                                lang,
                                "Слушаю",
                                "Listening",
                                tr(lang, "Скажите команду", "Say a command"),
                            );
                        }
                        return if mode == "auto" {
                            Outcome::dictation()
                        } else {
                            Outcome::hint(lang, "Скажите команду", "Say a command", "")
                        };
                    }
                    // A different command replaces the pending prompt.
                    self.pending = None;
                }
            }
        } else if cleaned.is_empty() {
            if had_wake {
                return Outcome::hint(
                    lang,
                    "Слушаю",
                    "Listening",
                    tr(lang, "Скажите команду", "Say a command"),
                );
            }
            return if mode == "auto" {
                Outcome::dictation()
            } else {
                Outcome::hint(lang, "Скажите команду", "Say a command", "")
            };
        }
        // Without a spoken wake word in `auto` mode only clear command shapes
        // (built-in/custom commands, known apps) are executed; ordinary speech
        // stays dictation. `commands` mode routes every phrase as a command.
        if !had_wake && mode == "auto" && !self.looks_like_strong_command(&cleaned, cfg) {
            return Outcome::dictation();
        }
        self.handle_command(&body_norm, &cleaned, cfg, lang, now_unix, alarm_ringing)
    }

    fn looks_like_strong_command(&mut self, clean: &str, cfg: &Config) -> bool {
        if find_custom(clean, clean, cfg).is_some() {
            return true;
        }
        match parser::parse_builtin(clean) {
            Some(Parsed::Launch { query }) => !matches!(self.resolve_query(&query, cfg), Resolution::NotFound),
            _ => parser::looks_like_non_launch_command(clean),
        }
    }

    fn handle_command(
        &mut self,
        body_norm: &str,
        cleaned: &str,
        cfg: &Config,
        lang: Lang,
        now_unix: u64,
        alarm_ringing: bool,
    ) -> Outcome {
        if let Some(cmd) = find_custom(body_norm, cleaned, cfg) {
            let confirm = cmd.requires_confirm();
            let action = match cmd.kind.as_str() {
                "launch" => {
                    let query = cmd.target.clone();
                    match self.resolve_query(&query, cfg) {
                        Resolution::NotFound => {
                            return Outcome::error(
                                lang,
                                "Приложение не найдено",
                                "Application not found",
                                format!("«{}»", truncate_chars(&query, 70)),
                            );
                        }
                        Resolution::Many(list) => return self.prompt_choose(list, lang, now_unix),
                        Resolution::One(cand) => Action::Launch(cand),
                    }
                }
                "powershell" | "cmd" => {
                    if !cfg.shell_enabled {
                        return Outcome::error(
                            lang,
                            "Shell-команды отключены",
                            "Shell commands are disabled",
                            tr(
                                lang,
                                "Включите «Разрешить PowerShell/cmd» в настройках",
                                "Enable \"Allow PowerShell/cmd\" in settings",
                            ),
                        );
                    }
                    Action::CustomShell { kind: cmd.kind.clone(), script: cmd.target.clone() }
                }
                _ => {
                    return Outcome::error(
                        lang,
                        "Некорректная команда в config.json",
                        "Invalid command in config.json",
                        format!("«{}»", truncate_chars(&cmd.kind, 40)),
                    );
                }
            };
            if confirm {
                return self.prompt_confirm(action, cfg, lang, now_unix);
            }
            return self.execute_action(action, cfg, lang, now_unix);
        }
        let Some(parsed) = parser::parse_builtin(cleaned) else {
            return Outcome::error(
                lang,
                "Команда не распознана",
                "Unknown command",
                format!("«{}»", truncate_chars(cleaned, 80)),
            );
        };
        match parsed {
            Parsed::Invalid(code) => Outcome::error(
                lang,
                "Недопустимое значение",
                "Invalid value",
                invalid_detail(code, lang),
            ),
            Parsed::Cancel => {
                if alarm_ringing {
                    Outcome::done(
                        lang,
                        "Сигнал остановлен",
                        "Alarm stopped",
                        tr(lang, "Будильник/таймер выключен", "Alarm/timer silenced"),
                    )
                } else {
                    Outcome::hint(
                        lang,
                        "Нечего отменять",
                        "Nothing to cancel",
                        tr(lang, "Нет активного подтверждения", "No pending confirmation"),
                    )
                }
            }
            Parsed::Launch { query } => self.launch_query(&query, cfg, lang, now_unix),
            Parsed::CloseWindow => {
                // Bind the confirmation to the window that was active when the
                // user asked to close it. Dry-run stays deterministic and uses
                // a synthetic placeholder that can never be closed.
                let target = if cfg.dry_run {
                    Some(windows::WindowTarget::synthetic())
                } else {
                    windows::capture_foreground()
                };
                match target {
                    Some(target) => {
                        self.prompt_confirm(Action::CloseWindow(target), cfg, lang, now_unix)
                    }
                    None => Outcome::error(
                        lang,
                        "Нет активного окна",
                        "No active window",
                        tr(lang, "Нечего закрывать", "Nothing to close"),
                    ),
                }
            }
            other => {
                if let Some(action) = parsed_to_action(other) {
                    self.execute_action(action, cfg, lang, now_unix)
                } else {
                    Outcome::error(lang, "Команда не распознана", "Unknown command", "")
                }
            }
        }
    }

    fn launch_query(&mut self, query: &str, cfg: &Config, lang: Lang, now_unix: u64) -> Outcome {
        match self.resolve_query(query, cfg) {
            Resolution::NotFound => Outcome::error(
                lang,
                "Приложение не найдено",
                "Application not found",
                format!(
                    "«{}» · {}",
                    truncate_chars(query, 60),
                    tr(
                        lang,
                        "добавьте псевдоним в app_aliases",
                        "add an alias in app_aliases"
                    )
                ),
            ),
            Resolution::Many(list) => self.prompt_choose(list, lang, now_unix),
            Resolution::One(candidate) => self.execute_action(Action::Launch(candidate), cfg, lang, now_unix),
        }
    }

    fn execute_action(&mut self, action: Action, cfg: &Config, lang: Lang, now_unix: u64) -> Outcome {
        if cfg.dry_run {
            let desc = actions::describe(&action, cfg, lang);
            return Outcome::done(
                lang,
                "Пробный режим (dry-run)",
                "Dry run",
                format!("{}: {}", tr(lang, "будет выполнено", "would run"), desc),
            );
        }
        let journal = self.data_dir.join("stt").join("command-journal.log");
        let out = actions::execute(&action, cfg, lang, &mut self.alarms, now_unix, Some(journal.as_path()));
        Outcome {
            kind: if out.ok { OutcomeKind::Done } else { OutcomeKind::Error },
            title: out.title,
            subtitle: out.subtitle,
            hold_ms: if out.ok { 2300 } else { 3400 },
        }
    }

    fn prompt_confirm(&mut self, action: Action, cfg: &Config, lang: Lang, now_unix: u64) -> Outcome {
        let desc = actions::describe(&action, cfg, lang);
        self.pending = Some(Pending::Confirm { action, expires_unix: now_unix.saturating_add(PENDING_TTL_SECS) });
        // Keep the voice instruction in the title so it stays visible even
        // when a long PowerShell/cmd script is ellipsized in the subtitle.
        Outcome::prompt(
            lang,
            "Подтвердите: «Jarvis, подтверди» / «отмена»",
            "Confirm: \"Jarvis, confirm\" / \"cancel\"",
            desc,
        )
    }

    fn prompt_choose(&mut self, mut candidates: Vec<apps::AppCandidate>, lang: Lang, now_unix: u64) -> Outcome {
        // Only the four displayed options are selectable; previously the
        // overlay showed 4 but numbers 5/6 could still pick hidden candidates.
        candidates.truncate(4);
        let list = choice_list(&candidates);
        self.pending = Some(Pending::ChooseApp {
            candidates,
            expires_unix: now_unix.saturating_add(PENDING_TTL_SECS),
        });
        Outcome::prompt(
            lang,
            "Уточните: «Jarvis, первый/второй/отмена»",
            "Choose: \"Jarvis, first/second/cancel\"",
            list,
        )
    }

    fn resolve_pending_confirm(&mut self, cfg: &Config, lang: Lang, now_unix: u64) -> Outcome {
        match self.pending.take() {
            Some(Pending::Confirm { action, .. }) => self.execute_action(action, cfg, lang, now_unix),
            Some(Pending::ChooseApp { candidates, expires_unix }) => {
                // Keep the original deadline: a mismatched reply must not
                // extend the confirmation/choice window indefinitely.
                self.pending = Some(Pending::ChooseApp { candidates, expires_unix });
                Outcome::hint(
                    lang,
                    "Нужно выбрать вариант",
                    "Choose an option",
                    tr(lang, "Скажите: «Jarvis, первый» или «Jarvis, отмена»", "Say: \"Jarvis, first\" or \"Jarvis, cancel\""),
                )
            }
            None => Outcome::hint(
                lang,
                "Нечего подтверждать",
                "Nothing to confirm",
                tr(lang, "Нет активного действия", "No pending action"),
            ),
        }
    }

    fn resolve_pending_choice(&mut self, n: usize, cfg: &Config, lang: Lang, now_unix: u64) -> Outcome {
        match self.pending.take() {
            Some(Pending::ChooseApp { candidates, expires_unix }) => {
                if n >= 1 && n <= candidates.len() {
                    let candidate = candidates[n - 1].clone();
                    self.execute_action(Action::Launch(candidate), cfg, lang, now_unix)
                } else {
                    let count = candidates.len();
                    let list = choice_list(&candidates);
                    // Restore the same pending choice with its original expiry
                    // instead of starting a fresh 15 s prompt.
                    self.pending = Some(Pending::ChooseApp { candidates, expires_unix });
                    let detail = match lang {
                        Lang::Ru => format!("Доступно вариантов: {count} ({list}). Скажите номер или «отмена»"),
                        Lang::En => format!("Available options: {count} ({list}). Say a number or \"cancel\""),
                    };
                    Outcome::hint(lang, "Нет такого варианта", "No such option", detail)
                }
            }
            Some(Pending::Confirm { action, expires_unix }) => {
                self.pending = Some(Pending::Confirm { action, expires_unix });
                Outcome::hint(
                    lang,
                    "Нужно подтверждение",
                    "Confirmation required",
                    tr(lang, "Скажите: «Jarvis, подтверди» или «Jarvis, отмена»", "Say: \"Jarvis, confirm\" or \"Jarvis, cancel\""),
                )
            }
            None => Outcome::hint(
                lang,
                "Нет активного выбора",
                "Nothing to choose",
                tr(lang, "Сначала вызовите команду", "Run a command first"),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::CustomCommand;
    use apps::{AppCandidate, LaunchKind};
    use std::path::PathBuf;

    fn tmp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dsm_stt_router_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn catalog() -> AppCatalog {
        AppCatalog::from_entries(vec![
            AppCandidate { display: "Telegram".into(), kind: LaunchKind::Shortcut(PathBuf::from("C:\\Start\\Telegram.lnk")) },
            AppCandidate { display: "Chrome Beta".into(), kind: LaunchKind::Shortcut(PathBuf::from("C:\\Start\\Chrome Beta.lnk")) },
            AppCandidate { display: "Chrome Canary".into(), kind: LaunchKind::Shortcut(PathBuf::from("C:\\Start\\Chrome Canary.lnk")) },
        ])
    }

    fn dry_cfg() -> Config {
        Config { dry_run: true, ..Config::default() }
    }

    #[test]
    fn auto_mode_separates_dictation_commands_and_guard_hints() {
        // Strict legacy mode: wake word required (opt-in since 0.2.4).
        let dir = tmp_dir("auto_strict");
        let mut r = Router::with_catalog(&dir, catalog());
        let cfg = Config { wake_word_required: true, ..dry_cfg() };
        let o = r.on_text("обычная фраза для документа", &cfg, Lang::Ru, 1000);
        assert_eq!(o.kind, OutcomeKind::Dictation);
        // Strong command without the wake word: hint, never dictation.
        let o = r.on_text("прибавь звук", &cfg, Lang::Ru, 1000);
        assert_eq!(o.kind, OutcomeKind::Hint);
        assert!(o.title.contains("Похоже на команду"));
        // Known app without wake word: hint too.
        let o = r.on_text("открой telegram", &cfg, Lang::Ru, 1000);
        assert_eq!(o.kind, OutcomeKind::Hint);
        // Ordinary sentence starting with a launch verb stays dictation.
        let o = r.on_text("открой письмо", &cfg, Lang::Ru, 1000);
        assert_eq!(o.kind, OutcomeKind::Dictation);
        // Commands mode never dictates and hints at the wake word.
        let cmds = Config { voice_mode: "commands".into(), ..cfg };
        let o = r.on_text("обычная фраза", &cmds, Lang::Ru, 1000);
        assert_eq!(o.kind, OutcomeKind::Hint);
        assert!(o.title.contains("кодовое слово"));
        // Dictation mode ignores even a wake word.
        let dict = Config { voice_mode: "dictation".into(), ..dry_cfg() };
        let o = r.on_text("Jarvis, прибавь звук", &dict, Lang::Ru, 1000);
        assert_eq!(o.kind, OutcomeKind::Dictation);
    }

    #[test]
    fn optional_wake_word_executes_commands_and_keeps_dictation() {
        // Default 0.2.4: `wake_word_required = false` — commands work without
        // «Jarvis»; the wake word is still accepted (and tolerant to ASR
        // trailing sounds like «Джарвист»).
        let dir = tmp_dir("auto_optional");
        let mut r = Router::with_catalog(&dir, catalog());
        let cfg = dry_cfg();
        assert!(!cfg.wake_word_required, "wake word must be optional by default");
        let o = r.on_text("обычная фраза для документа", &cfg, Lang::Ru, 1000);
        assert_eq!(o.kind, OutcomeKind::Dictation);
        let o = r.on_text("прибавь звук", &cfg, Lang::Ru, 1000);
        assert_eq!(o.kind, OutcomeKind::Done, "{o:?}");
        assert!(o.subtitle.contains("10%"));
        // ASR text «прибавь звук на 20%» normalizes to "на 20" and must be a
        // relative command, not dictation.
        let o = r.on_text("прибавь звук на 20%", &cfg, Lang::Ru, 1000);
        assert_eq!(o.kind, OutcomeKind::Done, "{o:?}");
        assert!(o.subtitle.contains("20%"), "{}", o.subtitle);
        let o = r.on_text("Джарвист, убавь звук на 10 процентов", &cfg, Lang::Ru, 1000);
        assert_eq!(o.kind, OutcomeKind::Done, "{o:?}");
        let o = r.on_text("открой telegram", &cfg, Lang::Ru, 1000);
        assert_eq!(o.kind, OutcomeKind::Done, "{o:?}");
        // Ordinary speech starting with a launch verb still stays dictation.
        let o = r.on_text("открой письмо", &cfg, Lang::Ru, 1000);
        assert_eq!(o.kind, OutcomeKind::Dictation);
        // The wake word is optional, not forbidden; ASR trailing sounds are tolerated.
        let o = r.on_text("Джарвист, прибавь звук", &cfg, Lang::Ru, 1000);
        assert_eq!(o.kind, OutcomeKind::Done, "{o:?}");
        let o = r.on_text("Jarvis, volume up", &cfg, Lang::En, 1000);
        assert_eq!(o.kind, OutcomeKind::Done, "{o:?}");
        // Commands mode routes every phrase as a command (no wake-word hint).
        let cmds = Config { voice_mode: "commands".into(), ..dry_cfg() };
        let o = r.on_text("обычная фраза", &cmds, Lang::Ru, 1000);
        assert_eq!(o.kind, OutcomeKind::Error);
        assert!(o.title.contains("не распознана"));
        let o = r.on_text("прибавь звук", &cmds, Lang::Ru, 1000);
        assert_eq!(o.kind, OutcomeKind::Done, "{o:?}");
    }

    #[test]
    fn wake_word_commands_route_and_dry_run() {
        let dir = tmp_dir("wake");
        let mut r = Router::with_catalog(&dir, catalog());
        let cfg = dry_cfg();
        let o = r.on_text("Jarvis, прибавь звук", &cfg, Lang::Ru, 1000);
        assert_eq!(o.kind, OutcomeKind::Done);
        assert!(o.title.contains("dry-run"));
        assert!(o.subtitle.contains("10%"));
        let o = r.on_text("Jarvis, volume up", &cfg, Lang::En, 1000);
        assert_eq!(o.kind, OutcomeKind::Done);
        assert!(o.title.contains("Dry run"));
        // Unknown command after wake word is an error, never dictation.
        let o = r.on_text("Джарвис, сделай что-то непонятное", &cfg, Lang::Ru, 1000);
        assert_eq!(o.kind, OutcomeKind::Error);
        assert!(o.title.contains("не распознана"));
        // Empty body is a hint.
        let o = r.on_text("Джарвис", &cfg, Lang::Ru, 1000);
        assert_eq!(o.kind, OutcomeKind::Hint);
        // App launch dry-run resolves Telegram.
        let o = r.on_text("Jarvis, открой Telegram", &cfg, Lang::Ru, 1000);
        assert_eq!(o.kind, OutcomeKind::Done);
        assert!(o.subtitle.contains("Telegram"));
        // Unknown app is rejected.
        let o = r.on_text("Jarvis, открой свет", &cfg, Lang::Ru, 1000);
        assert_eq!(o.kind, OutcomeKind::Error);
        assert!(o.title.contains("не найдено"));
    }

    #[test]
    fn profanity_alias_and_shell_controls() {
        let dir = tmp_dir("alias");
        let mut r = Router::with_catalog(&dir, AppCatalog::from_entries(Vec::new()));
        let mut cfg = dry_cfg();
        cfg.app_aliases.insert("танки".into(), "tanki.exe".into());
        let o = r.on_text("Джарвис, ебани-ка танки", &cfg, Lang::Ru, 1000);
        assert_eq!(o.kind, OutcomeKind::Done, "dry-run launch of tanki.exe: {o:?}");
        assert!(o.subtitle.to_lowercase().contains("tanki"));
        // Custom phrase maps to a shell script, but shell must be enabled first.
        cfg.custom_commands.push(CustomCommand {
            phrases: vec!["почисти мусор".into(), "вынеси мусор".into()],
            kind: "powershell".into(),
            target: "Remove-Item $env:TEMP\\dsm_stt_test".into(),
            confirm: None,
        });
        let o = r.on_text("Джарвис, вынеси мусор", &cfg, Lang::Ru, 1000);
        assert_eq!(o.kind, OutcomeKind::Error);
        assert!(o.title.contains("отключены"));
        cfg.shell_enabled = true;
        let o = r.on_text("Джарвис, почисти мусор", &cfg, Lang::Ru, 1000);
        assert_eq!(o.kind, OutcomeKind::Prompt, "shell requires confirmation: {o:?}");
        assert!(o.title.contains("Подтвердите"));
        let o = r.on_text("Джарвис, подтверди", &cfg, Lang::Ru, 1001);
        assert_eq!(o.kind, OutcomeKind::Done);
        assert!(o.subtitle.contains("PowerShell"));
        // Cancel path.
        let _ = r.on_text("Джарвис, почисти мусор", &cfg, Lang::Ru, 1002);
        assert_eq!(r.pending_kind(), Some("confirm"));
        let o = r.on_text("Jarvis, cancel", &cfg, Lang::Ru, 1003);
        assert_eq!(o.kind, OutcomeKind::Done);
        assert!(o.subtitle.is_empty() || o.title.contains("Отменено"));
        assert_eq!(r.pending_kind(), None);
    }

    #[test]
    fn ambiguous_app_prompts_and_choice_executes_candidate() {
        let dir = tmp_dir("choose");
        let mut r = Router::with_catalog(&dir, catalog());
        let cfg = dry_cfg();
        let o = r.on_text("Jarvis, открой chrome", &cfg, Lang::Ru, 1000);
        assert_eq!(o.kind, OutcomeKind::Prompt, "{o:?}");
        assert!(o.subtitle.contains("Chrome Beta"));
        assert!(o.subtitle.contains("Chrome Canary"));
        assert_eq!(r.pending_kind(), Some("choose"));
        let o = r.on_text("Jarvis, второй", &cfg, Lang::Ru, 1001);
        assert_eq!(o.kind, OutcomeKind::Done);
        assert!(o.subtitle.contains("Chrome Canary"));
        // Out-of-range choice keeps the pending prompt.
        let _ = r.on_text("Jarvis, открой chrome", &cfg, Lang::Ru, 1010);
        let o = r.on_text("Jarvis, девятый", &cfg, Lang::Ru, 1011);
        assert_eq!(r.pending_kind(), Some("choose"));
        assert!(o.kind == OutcomeKind::Hint || o.kind == OutcomeKind::Prompt);
        let o = r.on_text("Jarvis, отмена", &cfg, Lang::Ru, 1012);
        assert_eq!(o.kind, OutcomeKind::Done);
        assert_eq!(r.pending_kind(), None);
    }

    #[test]
    fn close_window_requires_confirmation_and_pending_expires() {
        let dir = tmp_dir("confirm");
        let mut r = Router::with_catalog(&dir, catalog());
        let cfg = dry_cfg();
        let o = r.on_text("Джарвис, закрой окно", &cfg, Lang::Ru, 5000);
        assert_eq!(o.kind, OutcomeKind::Prompt);
        assert_eq!(r.pending_kind(), Some("confirm"));
        let o = r.on_text("Джарвис, подтверди", &cfg, Lang::Ru, 5001);
        assert_eq!(o.kind, OutcomeKind::Done);
        assert!(o.subtitle.contains("Закрыть активное окно"));
        // Pending expires after TTL and is not executed.
        let _ = r.on_text("Джарвис, закрой окно", &cfg, Lang::Ru, 6000);
        assert_eq!(r.pending_kind(), Some("confirm"));
        let o = r.on_text("Джарвис, подтверди", &cfg, Lang::Ru, 6000 + PENDING_TTL_SECS);
        assert_eq!(r.pending_kind(), None);
        assert_eq!(o.kind, OutcomeKind::Error); // "подтверди" is not a standalone command
    }

    #[test]
    fn alarms_are_not_stored_in_dry_run_and_tick_fires_one_shot() {
        let dir = tmp_dir("alarms");
        let mut r = Router::with_catalog(&dir, catalog());
        let cfg = dry_cfg();
        let o = r.on_text("Джарвис, абракадабра", &cfg, Lang::Ru, 1000);
        assert_eq!(o.kind, OutcomeKind::Error);
        let o = r.on_text("Джарвис, будильник на 7:30", &cfg, Lang::Ru, 1000);
        assert_eq!(o.kind, OutcomeKind::Done);
        assert!(o.subtitle.contains("07:30"));
        assert_eq!(r.alarms().count(), 0, "dry-run must not persist alarms");

        let real = Config { dry_run: false, ..Config::default() };
        let o = r.on_text("Джарвис, таймер на 1 минуту", &real, Lang::Ru, 2000);
        assert_eq!(o.kind, OutcomeKind::Done);
        assert_eq!(r.alarms().count(), 1);
        assert!(r.tick_group(2059, false).is_empty());
        let fired = r.tick_group(2060, false);
        assert_eq!(fired.len(), 1, "timer fires at due time");
        assert_eq!(fired[0].kind, alarm::AlarmKind::Timer);
        assert_eq!(r.alarms().count(), 0);
        assert!(r.tick_group(2061, false).is_empty(), "one-shot");
        // List and cancel.
        let _ = r.on_text("Джарвис, будильник на 23:59", &real, Lang::Ru, 3000);
        assert_eq!(r.alarms().count(), 1);
        let o = r.on_text("Джарвис, какие будильники", &real, Lang::Ru, 3001);
        assert_eq!(o.kind, OutcomeKind::Done);
        assert!(o.subtitle.contains("23:59"));
        let o = r.on_text("Джарвис, отмени будильник", &real, Lang::Ru, 3002);
        assert_eq!(o.kind, OutcomeKind::Done);
        assert_eq!(r.alarms().count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn router_groups_overdue_alarms_into_a_single_tick_result() {
        let dir = tmp_dir("group_router");
        let mut r = Router::with_catalog(&dir, catalog());
        let real = Config { dry_run: false, ..Config::default() };
        let o = r.on_text("Джарвис, таймер на 1 минуту", &real, Lang::Ru, 1000);
        assert_eq!(o.kind, OutcomeKind::Done);
        let o = r.on_text("Джарвис, таймер на 2 минуты", &real, Lang::Ru, 1000);
        assert_eq!(o.kind, OutcomeKind::Done);
        assert_eq!(r.next_alarm_unix(), Some(1060));
        // At t=1600 both timers are overdue: they fire as ONE group, never one
        // per tick (which caused the overlapping alarm storm after boot).
        let due = r.tick_group(1600, false);
        assert_eq!(due.len(), 2);
        assert_eq!(due[0].due_unix, 1060);
        assert_eq!(due[1].due_unix, 1120);
        assert!(r.tick_group(1600, false).is_empty(), "no second wave");
        assert_eq!(r.next_alarm_unix(), None);
        // Dry-run never removes anything.
        let _ = r.on_text("Джарвис, таймер на 1 минуту", &real, Lang::Ru, 2000);
        assert_eq!(r.next_alarm_unix(), Some(2060));
        assert!(r.tick_group(9999, true).is_empty());
        assert_eq!(r.alarms().count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancel_stops_ringing_alarm_and_reports_honestly() {
        let dir = tmp_dir("alarm_stop");
        let mut r = Router::with_catalog(&dir, catalog());
        let cfg = dry_cfg();
        // Nothing ringing and no pending prompt: unchanged honest hint.
        let o = r.on_text_with_alarm("Jarvis, отмена", &cfg, Lang::Ru, 1000, false);
        assert_eq!(o.kind, OutcomeKind::Hint);
        assert!(o.title.contains("Нечего отменять"));
        let o = r.on_text_with_alarm("Jarvis, cancel", &cfg, Lang::En, 1000, false);
        assert_eq!(o.kind, OutcomeKind::Hint);
        assert_eq!(o.title, "Nothing to cancel");

        // Ringing: «Jarvis, стоп/отмена» and English equivalents report Done.
        for (phrase, lang, expect_title) in [
            ("Jarvis, стоп", Lang::Ru, "Сигнал остановлен"),
            ("Джарвис, отмена", Lang::Ru, "Сигнал остановлен"),
            ("Jarvis, cancel", Lang::En, "Alarm stopped"),
            ("Jarvis, stop", Lang::En, "Alarm stopped"),
        ] {
            let o = r.on_text_with_alarm(phrase, &cfg, lang, 1000, true);
            assert_eq!(o.kind, OutcomeKind::Done, "{phrase}: {o:?}");
            assert_eq!(o.title, expect_title, "{phrase}");
            assert!(!o.subtitle.is_empty(), "{phrase}");
            assert_eq!(o.hold_ms, 2300, "{phrase}");
        }

        // Pending confirmation + ringing: cancel clears both and says so.
        let o = r.on_text("Джарвис, закрой окно", &cfg, Lang::Ru, 1000);
        assert_eq!(o.kind, OutcomeKind::Prompt);
        let o = r.on_text_with_alarm("Джарвис, отмена", &cfg, Lang::Ru, 1001, true);
        assert_eq!(o.kind, OutcomeKind::Done);
        assert_eq!(o.title, "Отменено");
        assert!(o.subtitle.contains("остановлен"), "{o:?}");
        assert_eq!(r.pending_kind(), None);
        // Pending without ringing: original empty subtitle preserved.
        let _ = r.on_text("Джарвис, закрой окно", &cfg, Lang::Ru, 1002);
        let o = r.on_text_with_alarm("Джарвис, отмена", &cfg, Lang::Ru, 1003, false);
        assert_eq!(o.kind, OutcomeKind::Done);
        assert_eq!(o.title, "Отменено");
        assert!(o.subtitle.is_empty());
        assert_eq!(r.pending_kind(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn english_messages_and_undo_cancel_semantics() {
        let dir = tmp_dir("en");
        let mut r = Router::with_catalog(&dir, catalog());
        let cfg = dry_cfg();
        let o = r.on_text("Jarvis, громкость 30 процентов", &cfg, Lang::En, 1000);
        assert_eq!(o.kind, OutcomeKind::Done);
        assert!(o.title.contains("Dry run"));
        let o = r.on_text("Jarvis, undo", &cfg, Lang::En, 1000);
        assert_eq!(o.kind, OutcomeKind::Done);
        assert!(o.subtitle.contains("Undo"));
        let o = r.on_text("Jarvis, cancel", &cfg, Lang::En, 1000);
        assert_eq!(o.kind, OutcomeKind::Hint);
        assert!(o.title.contains("Nothing to cancel"));
        let o = r.on_text("Jarvis, alarm at 7:30", &cfg, Lang::En, 1000);
        assert_eq!(o.kind, OutcomeKind::Done);
        assert!(o.subtitle.contains("07:30"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn confirm_accepts_filler_words_davai_ok_and_polite_fallback() {
        let dir = tmp_dir("confirm_fillers");
        let mut r = Router::with_catalog(&dir, catalog());
        let cfg = dry_cfg();
        for reply in ["Jarvis, давай", "Jarvis, ок", "Jarvis, ok", "Jarvis, подтверди, пожалуйста"] {
            let o = r.on_text("Джарвис, закрой окно", &cfg, Lang::Ru, 1000);
            assert_eq!(o.kind, OutcomeKind::Prompt, "prompt before {reply}");
            let o = r.on_text(reply, &cfg, Lang::Ru, 1001);
            assert_eq!(o.kind, OutcomeKind::Done, "{reply} must confirm: {o:?}");
            assert_eq!(r.pending_kind(), None);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pending_ttl_is_not_extended_by_mismatched_replies() {
        let dir = tmp_dir("pending_ttl");
        let mut r = Router::with_catalog(&dir, catalog());
        let cfg = dry_cfg();
        // Choose-app prompt at t=1000 expires at 1015; "подтверди" does not reset it.
        let o = r.on_text("Jarvis, открой chrome", &cfg, Lang::Ru, 1000);
        assert_eq!(o.kind, OutcomeKind::Prompt);
        let o = r.on_text("Jarvis, подтверди", &cfg, Lang::Ru, 1005);
        assert_eq!(o.kind, OutcomeKind::Hint);
        assert_eq!(r.pending_kind(), Some("choose"));
        assert_eq!(o.hold_ms, 2600, "hint must not extend TTL");
        let o = r.on_text("Jarvis, первый", &cfg, Lang::Ru, 1000 + PENDING_TTL_SECS);
        assert_eq!(r.pending_kind(), None, "choice expired at the original deadline");
        assert_eq!(o.kind, OutcomeKind::Error, "expired confirmation is not executed");

        // Confirm prompt at t=2000 expires at 2015; a wrong choice does not reset it.
        let o = r.on_text("Джарвис, закрой окно", &cfg, Lang::Ru, 2000);
        assert_eq!(o.kind, OutcomeKind::Prompt);
        let o = r.on_text("Jarvis, первый", &cfg, Lang::Ru, 2005);
        assert_eq!(o.kind, OutcomeKind::Hint);
        assert_eq!(r.pending_kind(), Some("confirm"));
        let o = r.on_text("Jarvis, подтверди", &cfg, Lang::Ru, 2000 + PENDING_TTL_SECS);
        assert_eq!(r.pending_kind(), None);
        assert_eq!(o.kind, OutcomeKind::Error, "expired close confirmation is not executed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn choice_overlay_and_selection_are_limited_to_four() {
        let dir = tmp_dir("choice4");
        let apps: Vec<AppCandidate> = ["A", "B", "C", "D", "E", "F"]
            .iter()
            .map(|n| AppCandidate {
                display: format!("Chrome {n}"),
                kind: LaunchKind::Shortcut(PathBuf::from(format!("C:\\Start\\Chrome {n}.lnk"))),
            })
            .collect();
        let mut r = Router::with_catalog(&dir, AppCatalog::from_entries(apps));
        let cfg = dry_cfg();
        let o = r.on_text("Jarvis, открой chrome", &cfg, Lang::Ru, 1000);
        assert_eq!(o.kind, OutcomeKind::Prompt);
        assert!(o.subtitle.contains("Chrome A") && o.subtitle.contains("Chrome D"));
        assert!(!o.subtitle.contains("Chrome E"), "only 4 options are shown: {}", o.subtitle);
        let o = r.on_text("Jarvis, пятый", &cfg, Lang::Ru, 1001);
        assert_eq!(o.kind, OutcomeKind::Hint, "fifth option is not selectable");
        assert_eq!(r.pending_kind(), Some("choose"));
        assert!(o.subtitle.contains("Chrome D"), "hint repeats the visible list");
        let o = r.on_text("Jarvis, четвёртый", &cfg, Lang::Ru, 1002);
        assert_eq!(o.kind, OutcomeKind::Done);
        assert!(o.subtitle.contains("Chrome D"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
