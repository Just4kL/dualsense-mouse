//! Ready-made per-program presets: practical bindings layered on top of the
//! common desktop layer (cursor, LMB/RMB, Enter, Esc, Tab, copy/paste, system
//! slots). Used both by `default_profiles()` for fresh configs and by the
//! "Recommendations" cards / apply endpoint for existing configs.

use crate::model::{
    Action, ConfigV2, MouseButtonName, MouseMode, ProfileKind, ScrollMode,
};
use std::collections::BTreeMap;

pub struct ProfilePreset {
    pub title: &'static str,
    pub description: &'static str,
    pub bindings: BTreeMap<String, Action>,
    pub scroll: ScrollMode,
}

fn put(b: &mut BTreeMap<String, Action>, source: &str, action: Action) {
    b.insert(source.to_string(), action);
}

fn key(vk: u16, mods: &[&str]) -> Action {
    Action::key(vk, mods)
}

const VK_TAB: u16 = 0x09;
const VK_RETURN: u16 = 0x0D;
const VK_SPACE: u16 = 0x20;
const VK_DELETE: u16 = 0x2E;
const VK_PRIOR: u16 = 0x21;
const VK_NEXT: u16 = 0x22;
const VK_LEFT: u16 = 0x25;
const VK_UP: u16 = 0x26;
const VK_RIGHT: u16 = 0x27;
const VK_DOWN: u16 = 0x28;
const VK_F2: u16 = 0x71;
const VK_F5: u16 = 0x74;
const VK_COMMA: u16 = 0xBC;
const VK_PERIOD: u16 = 0xBE;
const VK_PLUS: u16 = 0xBB;
const VK_TILDE: u16 = 0xC0;

fn browser_template(b: &mut BTreeMap<String, Action>) {
    // Tab switching lives on the □ layer (□ + D-pad ←/→) so bare D-pad
    // arrows stay free for the page, the live pad test and the hidden
    // Konami sequence on the settings tab (bare ←/→ used to switch tabs
    // mid-sequence and broke the secret code).
    put(b, "dpad_left", Action::Disabled);
    put(b, "dpad_right", Action::Disabled);
    put(b, "dpad_up", key(VK_PRIOR, &[]));
    put(b, "dpad_down", key(VK_NEXT, &[]));
    put(b, "square+dpad_left", key(VK_TAB, &["ctrl", "shift"])); // previous tab
    put(b, "square+dpad_right", key(VK_TAB, &["ctrl"])); // next tab
    put(b, "r1", key(0x54, &["ctrl"])); // Ctrl+T
    put(b, "options", key(0x4C, &["ctrl"])); // Ctrl+L
    put(b, "touch_click", key(0x54, &["ctrl", "shift"])); // Ctrl+Shift+T
    put(b, "create", key(0x48, &["ctrl"])); // Ctrl+H
}

pub fn preset_for(profile_id: &str) -> Option<ProfilePreset> {
    let mut b = BTreeMap::new();
    let (title, description, scroll) = match profile_id {
        "browser" | "chrome" | "edge" | "firefox" | "opera" | "yandex" | "brave" | "vivaldi" => {
            browser_template(&mut b);
            (
                "Браузер: вкладки, страницы и поиск",
                "Готовый набор для браузера: □ + D-pad ←/→ листает вкладки, D-pad ↑/↓ — PageUp/PageDown, R1 — новая вкладка, Options — адресная строка, клик тачпада — вернуть закрытую вкладку, Create — история, стик прокрутки — вертикальная прокрутка. Жесты (как в Яндекс Браузере): удерживайте □ и ведите левый стик — ← назад, → вперёд, →← вернуть закрытую вкладку, ↓→ закрыть вкладку, ↓↑ обновить, ↑ новая вкладка (Табло). Голые D-pad ←/→ отключены, чтобы случайно не переключать вкладки; стик курсора, ЛКМ/ПКМ и системные слоты не меняются.",
                ScrollMode::Vertical,
            )
        }
        "telegram" => {
            put(&mut b, "l2", Action::Disabled); // launching Telegram from inside Telegram is pointless
            put(&mut b, "dpad_left", key(VK_TAB, &["ctrl", "shift"]));
            put(&mut b, "dpad_right", key(VK_TAB, &["ctrl"]));
            put(&mut b, "dpad_up", key(VK_PRIOR, &[]));
            put(&mut b, "dpad_down", key(VK_NEXT, &[]));
            put(&mut b, "r1", key(0x46, &["ctrl"])); // Ctrl+F
            (
                "Telegram: чаты, поиск и прокрутка",
                "D-pad ←/→ переключает чаты, D-pad ↑/↓ листает страницы, R1 открывает поиск по чату, стик прокрутки прокручивает вертикальным колесом. L2 освобождена (запуск Telegram из самого Telegram не нужен).",
                ScrollMode::Vertical,
            )
        }
        "discord" => {
            put(&mut b, "r1", key(0x4B, &["ctrl"])); // Ctrl+K
            put(&mut b, "options", key(0x4D, &["ctrl", "shift"])); // Ctrl+Shift+M
            put(&mut b, "create", key(0x44, &["ctrl", "shift"])); // Ctrl+Shift+D
            put(&mut b, "touch_click", key(0x46, &["ctrl"])); // Ctrl+F
            put(&mut b, "dpad_up", key(VK_PRIOR, &[]));
            put(&mut b, "dpad_down", key(VK_NEXT, &[]));
            (
                "Discord: быстрый переход и микрофон",
                "R1 — быстрый переход Ctrl+K, Options — микрофон Ctrl+Shift+M, Create — наушники Ctrl+Shift+D, клик тачпада — поиск Ctrl+F, D-pad ↑/↓ — PageUp/PageDown, стик прокрутки — вертикальная прокрутка.",
                ScrollMode::Vertical,
            )
        }
        "explorer" => {
            put(&mut b, "dpad_left", key(VK_LEFT, &["alt"]));
            put(&mut b, "dpad_right", key(VK_RIGHT, &["alt"]));
            put(&mut b, "dpad_up", key(VK_UP, &["alt"]));
            put(&mut b, "dpad_down", key(VK_F5, &[]));
            put(&mut b, "r1", key(0x4E, &["ctrl", "shift"])); // Ctrl+Shift+N
            put(&mut b, "touch_click", key(VK_F2, &[]));
            put(&mut b, "create", key(0x4C, &["ctrl"]));
            put(&mut b, "options", key(VK_DELETE, &[]));
            (
                "Проводник: навигация и файлы",
                "D-pad ←/→ — назад/вперёд (Alt+←/→), D-pad ↑ — на уровень выше (Alt+↑), D-pad ↓ — обновить F5, R1 — новая папка Ctrl+Shift+N, клик тачпада — переименовать F2, Create — адресная строка Ctrl+L, Options — удалить, стик прокрутки — прокрутка.",
                ScrollMode::Vertical,
            )
        }
        "word" => {
            put(&mut b, "dpad_up", key(VK_PRIOR, &[]));
            put(&mut b, "dpad_down", key(VK_NEXT, &[]));
            put(&mut b, "dpad_left", key(VK_COMMA, &["ctrl", "shift"]));
            put(&mut b, "dpad_right", key(VK_PERIOD, &["ctrl", "shift"]));
            put(&mut b, "r1", key(0x53, &["ctrl"])); // Ctrl+S
            put(&mut b, "options", key(0x46, &["ctrl"])); // Ctrl+F
            put(&mut b, "create", key(0x5A, &["ctrl"])); // Ctrl+Z
            (
                "Word: страницы, поиск и сохранение",
                "D-pad ↑/↓ — PageUp/PageDown, D-pad ←/→ — размер шрифта Ctrl+Shift+«,» / «.», R1 — сохранить Ctrl+S, Options — поиск Ctrl+F, Create — отменить Ctrl+Z, стик прокрутки — вертикальная прокрутка.",
                ScrollMode::Vertical,
            )
        }
        "excel" => {
            put(&mut b, "dpad_up", key(VK_UP, &[]));
            put(&mut b, "dpad_down", key(VK_DOWN, &[]));
            put(&mut b, "dpad_left", key(VK_LEFT, &[]));
            put(&mut b, "dpad_right", key(VK_RIGHT, &[]));
            put(&mut b, "r1", key(0x53, &["ctrl"])); // Ctrl+S
            put(&mut b, "options", key(VK_F2, &[]));
            put(&mut b, "create", key(0x4C, &["ctrl", "shift"])); // Ctrl+Shift+L
            put(&mut b, "l2", key(VK_PLUS, &["alt"])); // Alt+=
            (
                "Excel: ячейки, фильтр и сумма",
                "D-pad — стрелки по ячейкам, R1 — сохранить Ctrl+S, Options — правка ячейки F2, Create — фильтр Ctrl+Shift+L, L2 — автосумма Alt+=, D-pad ←/→ и стик прокрутки прокручивают лист, Options/Enter работают как обычно.",
                ScrollMode::Both,
            )
        }
        "powerpoint" => {
            put(&mut b, "dpad_left", key(VK_PRIOR, &[]));
            put(&mut b, "dpad_right", key(VK_NEXT, &[]));
            put(&mut b, "r1", key(VK_F5, &[]));
            put(&mut b, "options", key(VK_F5, &["shift"]));
            put(&mut b, "touch_click", key(0x53, &["ctrl"])); // Ctrl+S
            put(&mut b, "create", key(0x4D, &["ctrl"])); // Ctrl+M
            (
                "PowerPoint: слайды и показ",
                "D-pad ←/→ — предыдущий/следующий слайд (PageUp/PageDown), R1 — показ с начала F5, Options — показ с текущего слайда Shift+F5, клик тачпада — сохранить Ctrl+S, Create — новый слайд Ctrl+M, стик прокрутки — прокрутка.",
                ScrollMode::Vertical,
            )
        }
        "notepad" => {
            put(&mut b, "dpad_up", key(VK_PRIOR, &[]));
            put(&mut b, "dpad_down", key(VK_NEXT, &[]));
            put(&mut b, "r1", key(0x53, &["ctrl"])); // Ctrl+S
            put(&mut b, "options", key(0x46, &["ctrl"])); // Ctrl+F
            put(&mut b, "create", key(0x48, &["ctrl"])); // Ctrl+H
            put(&mut b, "touch_click", key(VK_F5, &[]));
            (
                "Блокнот: поиск, замена и дата",
                "D-pad ↑/↓ — PageUp/PageDown, R1 — сохранить Ctrl+S, Options — поиск Ctrl+F, Create — замена Ctrl+H, клик тачпада — вставить дату и время F5, стик прокрутки — вертикальная прокрутка.",
                ScrollMode::Vertical,
            )
        }
        "vscode" => {
            put(&mut b, "r1", key(0x50, &["ctrl", "shift"])); // Ctrl+Shift+P
            put(&mut b, "options", key(0x50, &["ctrl"])); // Ctrl+P
            put(&mut b, "create", key(VK_TILDE, &["ctrl"])); // Ctrl+`
            put(&mut b, "touch_click", key(0x53, &["ctrl"])); // Ctrl+S
            put(&mut b, "dpad_left", key(VK_PRIOR, &["ctrl"]));
            put(&mut b, "dpad_right", key(VK_NEXT, &["ctrl"]));
            put(&mut b, "dpad_up", key(VK_UP, &["alt"]));
            put(&mut b, "dpad_down", key(VK_DOWN, &["alt"]));
            (
                "VS Code: команды, файлы и редакторы",
                "R1 — палитра команд Ctrl+Shift+P, Options — быстрый переход к файлу Ctrl+P, Create — терминал Ctrl+`, клик тачпада — сохранить Ctrl+S, D-pad ←/→ — соседние редакторы, D-pad ↑/↓ — переместить строку Alt+↑/↓, стик прокрутки — прокрутка.",
                ScrollMode::Vertical,
            )
        }
        "zoom" => {
            put(&mut b, "l2", key(0x41, &["alt"])); // Alt+A
            put(&mut b, "r1", key(0x56, &["alt"])); // Alt+V
            put(&mut b, "options", key(0x53, &["alt"])); // Alt+S
            put(&mut b, "dpad_up", key(VK_PRIOR, &[]));
            put(&mut b, "dpad_down", key(VK_NEXT, &[]));
            (
                "Zoom: микрофон, камера, показ экрана",
                "L2 — микрофон Alt+A, R1 — камера Alt+V, Options — демонстрация экрана Alt+S (в некоторых версиях Zoom сочетание может отличаться), D-pad ↑/↓ — PageUp/PageDown, стик прокрутки — прокрутка списка участников/чата.",
                ScrollMode::Vertical,
            )
        }
        "vlc" => {
            put(&mut b, "r1", key(VK_SPACE, &[]));
            put(&mut b, "dpad_left", key(VK_LEFT, &["ctrl"]));
            put(&mut b, "dpad_right", key(VK_RIGHT, &["ctrl"]));
            put(&mut b, "dpad_up", key(VK_UP, &["ctrl"]));
            put(&mut b, "dpad_down", key(VK_DOWN, &["ctrl"]));
            put(&mut b, "options", key(0x4D, &[])); // M
            put(&mut b, "touch_click", key(0x46, &[])); // F
            put(&mut b, "create", key(0x4E, &[])); // N
            (
                "VLC: воспроизведение и перемотка",
                "R1 — пауза/воспроизведение (Space), D-pad ←/→ — перемотка Ctrl+←/→, D-pad ↑/↓ — громкость Ctrl+↑/↓, Options — без звука (M), клик тачпада — полный экран (F), Create — следующий трек (N), стик прокрутки — прокрутка плейлиста.",
                ScrollMode::Vertical,
            )
        }
        "media" => {
            put(&mut b, "r1", Action::system("media_play_pause"));
            put(&mut b, "dpad_left", Action::system("media_prev"));
            put(&mut b, "dpad_right", Action::system("media_next"));
            put(&mut b, "dpad_up", Action::system("volume_up"));
            put(&mut b, "dpad_down", Action::system("volume_down"));
            put(&mut b, "options", Action::system("volume_mute"));
            (
                "Проигрыватель: музыка и громкость",
                "R1 — play/pause, D-pad ←/→ — предыдущий/следующий трек, D-pad ↑/↓ — громкость, Options — без звука. Используются системные медиаклавиши, поэтому набор работает и в «Проигрывателе», и в других плеерах.",
                ScrollMode::Vertical,
            )
        }
        "steam" => {
            // Steam (обычный клиент и Big Picture): короткий тап вместо
            // удержания, чтобы Big Picture не отменял клик из-за drag/двойного
            // ввода; физическая × остаётся нативной A, но наш ЛКМ-тап по
            // курсору срабатывает как отдельный короткий клик.
            put(&mut b, "cross", Action::mouse(MouseButtonName::Left, MouseMode::Tap));
            put(&mut b, "circle", Action::mouse(MouseButtonName::Right, MouseMode::Tap));
            put(&mut b, "touch_click", Action::mouse(MouseButtonName::Left, MouseMode::Tap));
            put(&mut b, "r3", Action::mouse(MouseButtonName::Left, MouseMode::Tap));
            put(&mut b, "r2", key(VK_RETURN, &[]));
            put(&mut b, "l2", Action::Disabled);
            put(&mut b, "options", Action::system("screenshot"));
            (
                "Steam: лаунчер и Big Picture",
                "Для Steam и Big Picture: ×, клик тачпада и R3 — короткий клик ЛКМ (тап, а не удержание), ○ — короткий ПКМ, R2 — Enter без повтора, L2 освобождена (чтобы случайно не запустить Telegram), Options — скриншот. D-pad и левый стик остаются нативными для навигации Steam, курсор двигается стиком курсора (по умолчанию левым) или тачпадом. Если в Big Picture кнопка «Выйти» не срабатывает от ×, наведите курсор и нажмите клик тачпада или R3.",
                ScrollMode::Vertical,
            )
        }
        _ => return None,
    };
    Some(ProfilePreset { title, description, bindings: b, scroll })
}

/// Apply the preset for `profile_id` into an existing config (only the preset's
/// own slots and scroll mode are touched). Returns false for game profiles and
/// unknown ids.
pub fn apply_preset(cfg: &mut ConfigV2, profile_id: &str) -> bool {
    let Some(preset) = preset_for(profile_id) else { return false; };
    let Some(p) = cfg.find_profile_mut(profile_id) else { return false; };
    if p.kind == ProfileKind::Game {
        return false;
    }
    for (k, a) in preset.bindings {
        p.bindings.insert(k, a);
    }
    p.scroll.mode = preset.scroll;
    true
}

/// True when every binding and scroll mode of the profile already matches its preset.
#[cfg(test)]
pub fn preset_applied(cfg: &ConfigV2, profile_id: &str) -> bool {
    let Some(preset) = preset_for(profile_id) else { return false; };
    let Some(p) = cfg.find_profile(profile_id) else { return false; };
    p.scroll.mode == preset.scroll
        && preset.bindings.iter().all(|(k, a)| p.binding(k) == *a)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_cover_all_normal_apps_and_skip_games_desktop() {
        for id in [
            "browser", "chrome", "edge", "firefox", "opera", "yandex", "brave", "vivaldi",
            "telegram", "discord", "explorer", "word", "excel", "powerpoint", "notepad",
            "vscode", "zoom", "vlc", "media", "steam",
        ] {
            let p = preset_for(id).unwrap_or_else(|| panic!("no preset for {id}"));
            assert!(!p.bindings.is_empty(), "{id}");
            assert!(
                !p.bindings.contains_key("l3") && !p.bindings.contains_key("r3") || id == "steam",
                "{id} must not occupy L3 (reserved for L3+R3 system hold)"
            );
            assert!(!p.bindings.contains_key("ps") && !p.bindings.contains_key("mute"), "{id}");
        }
        assert!(preset_for("desktop").is_none());
        assert!(preset_for("games").is_none());
    }

    #[test]
    fn defaults_have_presets_and_existing_config_can_apply_them() {
        let cfg = ConfigV2::default();
        for id in ["chrome", "telegram", "discord", "word", "excel", "vscode", "vlc", "steam"] {
            assert!(preset_applied(&cfg, id), "{id} default does not match preset");
        }
        let mut old = ConfigV2::default();
        // Simulate an old config: strip the preset-specific slots and reset scroll.
        let old_base = crate::model::desktop_bindings();
        {
            let p = old.find_profile_mut("discord").unwrap();
            p.bindings = old_base.clone();
            p.scroll.mode = ScrollMode::Horizontal;
        }
        assert!(!preset_applied(&old, "discord"));
        assert!(apply_preset(&mut old, "discord"));
        assert!(preset_applied(&old, "discord"));
        assert!(!apply_preset(&mut old, "games"));
        assert!(!apply_preset(&mut old, "missing"));
    }
}
