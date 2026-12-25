//! Localized user-facing strings (RU / EN) for the overlay and startup
//! diagnostics. Pure helpers (no Win32 calls except `os_ui_langid`) so the
//! localization rules are unit-testable.
//!
//! `language = "auto"` in `<data_dir>\swipe\config.json` resolves through the
//! Windows UI language: Russian (`LANGID` primary language 0x19) → RU, any
//! other known language → EN, unavailable/zero → RU fallback. Explicit
//! `"ru"`/`"en"` overrides the OS locale.

use crate::model::{
    K_BACK, K_COMMA, K_ENTER, K_LANG, K_LETTERS, K_PERIOD, K_SHIFT, K_SPACE, K_123,
};
use std::borrow::Cow;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiLang {
    Ru,
    En,
}

impl UiLang {
    pub fn tag(self) -> &'static str {
        match self {
            UiLang::Ru => "ru",
            UiLang::En => "en",
        }
    }

    /// Map a Win32 LANGID to the UI language: Russian primary language
    /// (0x19) → RU, any other non-zero language → EN, 0 (unknown) → RU fallback.
    pub fn from_langid(langid: u16) -> UiLang {
        if langid == 0 {
            UiLang::Ru
        } else if langid & 0x03FF == 0x0019 {
            UiLang::Ru
        } else {
            UiLang::En
        }
    }
}

/// Windows user UI language id (`GetUserDefaultUILanguage`), or `None` when
/// the API returns 0 (unavailable).
pub fn os_ui_langid() -> Option<u16> {
    let id = unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() };
    if id == 0 {
        None
    } else {
        Some(id)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UiStrings {
    lang: UiLang,
}

impl UiStrings {
    pub const fn new(lang: UiLang) -> Self {
        Self { lang }
    }

    pub fn lang(&self) -> UiLang {
        self.lang
    }

    fn ru(&self) -> bool {
        self.lang == UiLang::Ru
    }

    /// Hint line drawn along the bottom of the overlay.
    pub fn hint(&self) -> &'static str {
        if self.ru() {
            "□ + свайп — слово  ·  D-pad — выбор  ·  × — нажать  ·  ○ — стереть  ·  L1/R1 — подсказки  ·  △ — закрыть"
        } else {
            "□ + swipe — word  ·  D-pad — select  ·  × — press  ·  ○ — delete  ·  L1/R1 — suggestions  ·  △ — close"
        }
    }

    /// Caption of a key label on the overlay; character keys stay unchanged.
    pub fn key_caption<'a>(&'a self, label: &'a str) -> Cow<'a, str> {
        match label {
            K_SHIFT => Cow::Borrowed("⇧"),
            K_BACK => Cow::Borrowed("⌫"),
            K_123 => Cow::Borrowed("123"),
            K_LETTERS => Cow::Borrowed(if self.ru() { "АБВ" } else { "ABC" }),
            K_LANG => Cow::Borrowed(if self.ru() { "РУ/EN" } else { "RU/EN" }),
            K_SPACE => Cow::Borrowed(if self.ru() { "пробел" } else { "space" }),
            K_PERIOD => Cow::Borrowed("."),
            K_COMMA => Cow::Borrowed(","),
            K_ENTER => Cow::Borrowed(if self.ru() { "Ввод" } else { "Enter" }),
            other => Cow::Borrowed(other),
        }
    }

    pub fn status_swiping(&self) -> &'static str {
        if self.ru() { "Свайп…" } else { "Swiping…" }
    }

    pub fn status_candidates(&self) -> &'static str {
        if self.ru() { "Кандидаты" } else { "Candidates" }
    }

    pub fn status_draw_hint(&self) -> &'static str {
        if self.ru() { "Ведите по тачпаду" } else { "Swipe on the touchpad" }
    }

    pub fn page_words(&self) -> &'static str {
        if self.ru() { "Подсказки" } else { "Suggestions" }
    }

    pub fn page_replies(&self) -> &'static str {
        if self.ru() { "Быстрые ответы" } else { "Quick replies" }
    }

    pub fn status_focus_lost(&self) -> &'static str {
        if self.ru() {
            "Поле ввода потеряло фокус — ввод отменён"
        } else {
            "Input field lost focus — input cancelled"
        }
    }

    pub fn status_swipe_cancelled(&self) -> &'static str {
        if self.ru() { "Свайп отменён" } else { "Swipe cancelled" }
    }

    pub fn status_too_short(&self) -> &'static str {
        if self.ru() { "Слишком короткий свайп" } else { "Swipe too short" }
    }

    pub fn status_not_recognized(&self) -> &'static str {
        if self.ru() { "Не распознано" } else { "Not recognized" }
    }

    pub fn status_candidates_help(&self) -> &'static str {
        if self.ru() {
            "Кандидаты: L1/R1 — выбрать, □ — вставить"
        } else {
            "Candidates: L1/R1 — choose, □ — insert"
        }
    }

    pub fn status_inject_failed(&self, code: u32) -> String {
        if self.ru() {
            format!("Не удалось ввести текст (код {code}; окно повышено?)")
        } else {
            format!("Text input failed (code {code}; elevated window?)")
        }
    }

    pub fn status_inserted(&self, word: &str) -> String {
        if self.ru() {
            format!("Вставлено: {word}")
        } else {
            format!("Inserted: {word}")
        }
    }

    /// Localized base text for a startup error code (details are appended by
    /// the caller / reported separately).
    pub fn startup_base(&self, code: &str) -> String {
        let text = if self.ru() {
            match code {
                "E_API" => "несовместимый API хоста (нужен API 2)",
                "E_SHM_ARG" => "не задан --shm <имя> (запускается хостом DualSense Mouse)",
                "E_SHM_OPEN" => "не удалось открыть канал shared memory",
                "E_MODEL_MISSING" => "не найден model.json рядом с расширением",
                "E_MODEL_TOO_BIG" => "model.json больше допустимого размера",
                "E_MODEL_READ" => "model.json не читается",
                "E_MODEL_UTF8" => "model.json не является UTF-8",
                "E_MODEL_PARSE" => "битый model.json",
                "E_LEXICON_MISSING" => "не найден lexicon.bin рядом с расширением",
                "E_LEXICON_TOO_BIG" => "lexicon.bin больше допустимого размера",
                "E_LEXICON_READ" => "lexicon.bin не читается",
                "E_LEXICON_PARSE" => "битый lexicon.bin",
                "E_OVERLAY" => "не удалось создать окно оверлея",
                _ => "ошибка запуска",
            }
        } else {
            match code {
                "E_API" => "incompatible host API (API 2 required)",
                "E_SHM_ARG" => "--shm <name> is not set (started by the DualSense Mouse host)",
                "E_SHM_OPEN" => "failed to open the shared-memory channel",
                "E_MODEL_MISSING" => "model.json is missing next to the extension",
                "E_MODEL_TOO_BIG" => "model.json exceeds the allowed size",
                "E_MODEL_READ" => "model.json cannot be read",
                "E_MODEL_UTF8" => "model.json is not valid UTF-8",
                "E_MODEL_PARSE" => "model.json is malformed",
                "E_LEXICON_MISSING" => "lexicon.bin is missing next to the extension",
                "E_LEXICON_TOO_BIG" => "lexicon.bin exceeds the allowed size",
                "E_LEXICON_READ" => "lexicon.bin cannot be read",
                "E_LEXICON_PARSE" => "lexicon.bin is invalid or incomplete",
                "E_OVERLAY" => "failed to create the overlay window",
                _ => "startup error",
            }
        };
        text.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{resolve_language, LanguageSetting};

    #[test]
    fn key_captions_follow_ui_language() {
        let ru = UiStrings::new(UiLang::Ru);
        let en = UiStrings::new(UiLang::En);
        assert_eq!(ru.key_caption(K_SPACE), "пробел");
        assert_eq!(en.key_caption(K_SPACE), "space");
        assert_eq!(ru.key_caption(K_ENTER), "Ввод");
        assert_eq!(en.key_caption(K_ENTER), "Enter");
        assert_eq!(ru.key_caption(K_LETTERS), "АБВ");
        assert_eq!(en.key_caption(K_LETTERS), "ABC");
        assert_eq!(ru.key_caption(K_LANG), "РУ/EN");
        assert_eq!(en.key_caption(K_LANG), "RU/EN");
        // Symbols and plain character keys are language-independent.
        for ui in [ru, en] {
            assert_eq!(ui.key_caption(K_SHIFT), "⇧");
            assert_eq!(ui.key_caption(K_BACK), "⌫");
            assert_eq!(ui.key_caption(K_123), "123");
            assert_eq!(ui.key_caption(K_PERIOD), ".");
            assert_eq!(ui.key_caption(K_COMMA), ",");
            assert_eq!(ui.key_caption("й"), "й");
            assert_eq!(ui.key_caption("q"), "q");
        }
    }

    #[test]
    fn hint_and_status_strings_are_localized_and_non_empty() {
        let ru = UiStrings::new(UiLang::Ru);
        let en = UiStrings::new(UiLang::En);
        assert!(ru.hint().contains("свайп") && ru.hint().contains("закрыть"));
        assert!(en.hint().contains("swipe") && en.hint().contains("close"));
        assert_ne!(ru.hint(), en.hint());
        assert_eq!(ru.status_swiping(), "Свайп…");
        assert_eq!(en.status_swiping(), "Swiping…");
        assert_eq!(ru.status_candidates(), "Кандидаты");
        assert_eq!(en.status_candidates(), "Candidates");
        assert_eq!(ru.page_words(), "Подсказки");
        assert_eq!(en.page_words(), "Suggestions");
        assert_eq!(ru.page_replies(), "Быстрые ответы");
        assert_eq!(en.page_replies(), "Quick replies");
        assert_ne!(ru.status_focus_lost(), en.status_focus_lost());
        assert_eq!(ru.status_too_short(), "Слишком короткий свайп");
        assert_eq!(en.status_too_short(), "Swipe too short");
        assert_eq!(ru.status_not_recognized(), "Не распознано");
        assert_eq!(en.status_not_recognized(), "Not recognized");
        assert_eq!(ru.status_swipe_cancelled(), "Свайп отменён");
        assert_eq!(en.status_swipe_cancelled(), "Swipe cancelled");
        assert!(ru.status_candidates_help().starts_with("Кандидаты:"));
        assert!(en.status_candidates_help().starts_with("Candidates:"));
        assert_eq!(ru.status_inject_failed(5), "Не удалось ввести текст (код 5; окно повышено?)");
        assert_eq!(en.status_inject_failed(5), "Text input failed (code 5; elevated window?)");
        assert_eq!(ru.status_inserted("привет"), "Вставлено: привет");
        assert_eq!(en.status_inserted("hello"), "Inserted: hello");
        // EN overlay strings contain no Cyrillic.
        for s in [
            en.hint(),
            en.status_swiping(),
            en.status_candidates(),
            en.status_draw_hint(),
            en.page_words(),
            en.page_replies(),
            en.status_focus_lost(),
            en.status_swipe_cancelled(),
            en.status_too_short(),
            en.status_not_recognized(),
            en.status_candidates_help(),
        ] {
            assert!(s.chars().all(|c| !('А'..='я').contains(&c) && !('А'..='Я').contains(&c)), "{s}");
        }
    }

    #[test]
    fn language_resolution_auto_ru_en_and_os_fallback() {
        // Explicit settings never depend on the OS locale.
        assert_eq!(resolve_language(LanguageSetting::Ru, Some(0x0409)), UiLang::Ru);
        assert_eq!(resolve_language(LanguageSetting::En, Some(0x0419)), UiLang::En);
        // auto: Russian OS locale → RU, any other known locale → EN.
        assert_eq!(resolve_language(LanguageSetting::Auto, Some(0x0419)), UiLang::Ru);
        assert_eq!(resolve_language(LanguageSetting::Auto, Some(0x0409)), UiLang::En);
        assert_eq!(resolve_language(LanguageSetting::Auto, Some(0x0407)), UiLang::En);
        // auto with unavailable (0 / None) detection falls back to RU.
        assert_eq!(resolve_language(LanguageSetting::Auto, Some(0)), UiLang::Ru);
        assert_eq!(resolve_language(LanguageSetting::Auto, None), UiLang::Ru);
    }

    #[test]
    fn startup_messages_exist_for_every_code_in_both_languages() {
        let ru = UiStrings::new(UiLang::Ru);
        let en = UiStrings::new(UiLang::En);
        for code in [
            "E_API",
            "E_SHM_ARG",
            "E_SHM_OPEN",
            "E_MODEL_MISSING",
            "E_MODEL_TOO_BIG",
            "E_MODEL_READ",
            "E_MODEL_UTF8",
            "E_MODEL_PARSE",
            "E_LEXICON_MISSING",
            "E_LEXICON_TOO_BIG",
            "E_LEXICON_READ",
            "E_LEXICON_PARSE",
            "E_OVERLAY",
        ] {
            let r = ru.startup_base(code);
            let e = en.startup_base(code);
            assert!(!r.is_empty() && !e.is_empty(), "{code}");
            assert_ne!(r, e, "{code} must be localized");
            assert!(!e.contains("ошибка запуска") && !e.contains("запуска"), "{code}: {e}");
        }
    }
}
