# Стол переговоров RC9.7 — закрытие хвостов списка задач, STT 0.2.7 (запись «ВКЛ / ВЫКЛ»), цифровые часы, план 0.2.11

Дата: 2026-12-26. База: `0.2.10-beta-rc9.6` (`a929f2c`). Цель:
**`0.2.10-beta-rc9.7`** (закрытие хвостов перед 0.2.11). Владелец прошёл живой
микрофонный тест (RU/EN — хорошо), остальное не трогал; код 0.2.11 не начинался.

## 1. Список задач (галочка = выполнено И проверено)

- [x] **STT 0.2.7 — запись «ВКЛ / ВЫКЛ» и длинная диктовка:**
  - `toggle=true`: первое нажатие Mute / Ctrl+Alt+Pause включает запись, второе —
    выключает микрофон и запускает распознавание; авто-остановка по паузе и
    предел tap-latch 12 с в этом режиме не действуют (только жёсткий предел
    `max_record_secs`). Режим «Удержание» (`toggle=false`, по умолчанию) не
    изменён (push-to-talk + tap-latch 1.5 с / пауза 0.7 с / 6 с тишины / 12 с).
  - `MAX_RECORD_SECS` 60 → **300 с** (`DEFAULT_RECORD_SECS = 60 с`); в карточке UI
    сегменты «Режим записи» (`Удержание` / `ВКЛ / ВЫКЛ`) и «Максимальная длина
    записи» (`30 / 60 / 120 / 300 с`); `--check-config` выводит `toggle` и
    `max_record_secs`; host `/api/stt/config` сохраняет `toggle` и
    `max_record_secs` (кламп 1–300); новые строки переведены на английский.
  - 75 unit-тестов STT; `stt-0.2.7.zip`.
- [x] **Цифровые часы (запрос владельца, RETRO CHRONO, 7 сегментов):**
  - чип `#hdr-clock` в шапке рядом с «Время суток» (`HH:MM:SS` + короткий
    день/дата; на узких экранах — только цифры) и крупная карточка
    `#simple-clock-card` «Ретро-часы» на Главной (простой режим) с полным днём
    недели/датой и селектором гаммы;
  - CSS-сегменты (`clip-path`, кант + ядро, без шрифтов/картинок/сети), секунды
    акцентным цветом, двоеточия без мигания, тик раз в секунду с паузой в
    скрытой вкладке; время только из системных часов;
  - `app.clock_palette` (`ClockPalette`: `auto`/`silver`/`green`/`amber`/`ice`/`red`,
    serde snake_case, по умолчанию `auto`, additive-поле схемы v11 без миграции);
    «Авто» = серебро с золотым кантом в тёмной/ночной теме, зелёный отлив
    (ретро-палитра) в светлой/дневной; выбор на карточке и в «Система →
    Оформление» (`data-app-select="clock_palette"`), применяется сразу;
  - ARIA `role="timer"` + озвучиваемое время/дата, RU/EN, `forced-colors`,
    `prefers-reduced-motion`, фокус;
  - проверки: unit `clock_palette_defaults_to_auto_and_roundtrips_additively`,
    QA `rc97_clock_palette_default_auto`, `rc97_clock_palette_config_roundtrip`,
    `rc97_clock_ui_css_i18n_static`, `edge_rc97_clock_header_and_home_card_rendered`,
    `edge_cdp_rc97_clock_digits_auto_theme_and_palette_switch`, VM
    `rc97_clock_palette_default_auto_in_vm`.
- [x] **Живой микрофонный тест (владелец, 2026-12-26):** STT 0.2.6 — хорошие
  результаты на русском и английском; замечание об ограниченном времени записи
  закрыто режимом «ВКЛ / ВЫКЛ» в 0.2.7.
- [x] **Тема (фокус/клавиатура/reduced motion/локализация):** подтверждено QA
  `rc97_theme_a11y_focus_motion` (`:focus-visible`, `prefers-reduced-motion`,
  `forced-colors`, стрелки/Home/End на вкладках, RU/EN-словарь).
- [x] **`docs/TODO.md` переструктурирован:** выполненные хвосты закрыты; живые
  тесты батареи/старых игр/FFB, коммерческая подпись, Steamworks/AppID, English
  EULA/юрист, Windows Hello и очистка истории git сведены в «Остаётся владельцу /
  внешние блокеры 0.3.0»; планировщик будильников с пробуждением из сна,
  микрофонные/хоррор-эффекты (Alien Isolation, гейты G-MIC) и Steam Workshop
  отнесены к 0.2.11+; раздел E обновлён под новый стол 0.2.11.
- [x] **Стол переговоров 0.2.11 (`docs/ROUNDTABLE-0.2.11.md`):** вход владельца
  (3 самостоятельных ядра — Input Engine, Audio Engine, Command Engine (STT);
  Just4Sense — оболочка-координатор; слияние Audio Engine; генерация
  MIDI/8/16/32-bit сэмплов на лету для игровых событий, уведомлений, эффектов и
  тактильной отдачи; ранее — RAM/DoS-стек и разбиение `app.js`), инвентаризация
  Just4Sense rc9.7 и `dsm-audio 0.2.0-alpha.11/12`, целевая архитектура и
  контракты, этапы 0.2.11 и ворота, риски, открытые вопросы владельцу (раздел 8).
  Код 0.2.11 не начинался.
- [x] **Сборка/подписи/манифест:** EXE, MSI, portable zip, `stt-0.2.7.zip`,
  `update-manifest.json` + `.sig`, `SHA256SUMS.txt` — см. раздел 4.
- [x] **Host QA:** 266/266 PASS, 0 failed, 0 critical (`qa-20261226-074854`).
- [x] **VM QA приложения:** 169/169 PASS, 0 failed, 0 critical (обновление
  rc9.6 → rc9.7, STT 0.2.7, `clock_palette=auto`).
- [x] **Релиз `v0.2.10-beta-rc9.7`:** коммит/тег/push/GitHub Release (8 ассетов),
  приложение перезапущено. 0.2.11 не начата.

## 2. Журнал

- 2026-12-26 07:10 — старт RC9.7: разбор `TODO.md`, живого теста владельца и
  внешнего аудиодвижка (только чтение), план 0.2.11.
- 07:15–07:25 — STT 0.2.7: `DEFAULT_RECORD_SECS=60`, `MAX_RECORD_SECS=300`,
  `--check-config` (+`toggle`, `max_record_secs`), host `stt_config.rs`
  (`toggle`, `max_record_secs` в UI_KEYS, кламп 1–300), UI-карточка STT
  (сегменты «Режим записи» и «Максимальная длина записи»), i18n EN; QA
  `rc97_stt_recording_mode_ui_static`, `rc97_stt_toggle_recording_config_roundtrip`,
  `stt_0_2_7_record_cap_300_default_60`, `stt_0_2_7_check_config_toggle_300_ok`,
  `stt_0_2_7_check_config_rejects_cap_301`, `rc97_theme_a11y_focus_motion`.
- 07:2x — написан `docs/ROUNDTABLE-0.2.11.md`; хвосты TODO закрыты.
- 07:3x — цифровые часы: `ClockPalette` + `app.clock_palette` в `src/model.rs`
  (unit-тест в `src/v2config.rs`), разметка чипа в `src/ui/index.html`, 7-сегментные
  стили и 6 гамм в `src/ui/style.css`, логика/тик/карточка/селекторы в
  `src/ui/app.js`, EN-строки в `src/ui/i18n-en.js`; QA `rc97_clock_*` +
  `edge_*clock*` и VM-проверка `rc97_clock_palette_default_auto_in_vm`.
- 07:4x — сборка rc9.7 (`cargo build --release`), подписи, MSI 4 042 752 Б,
  portable zip 3 697 374 Б, `update-manifest.json` (app rc9.7, stt 0.2.7,
  swipe-keypad 0.3.2, hid-driver 1.2.0). Первый прогон Host QA: 264/266 — мобильная
  шапка 390 px (часы добавили третью строку) и 2 EN-остатка; исправлено: чип часов
  `--ck-h: 14px` на ≤560 px, EN-строки подсказки профиля «Браузер» и «применено»;
  пересобрано/подписано/пересобран MSI и манифест.
- 07:48–07:51 — Host QA **266/266 PASS** (`qa-20261226-074854`), EN-аудит 0,
  mobile 390/390, `edge_cdp_rc97_clock_digits_auto_theme_and_palette_switch` PASS.
- 07:53–07:56 — VM QA **169/169 PASS** (fast overlay, 165 с, `DSM_OLD_MSI=rc9.6`):
  upgrade rc9.6 → rc9.7, `rc97_clock_palette_default_auto_in_vm`, STT 0.2.7;
  серийный лог скопирован в `tests/vm/last-run-serial.txt`.
- 07:5x — релиз `v0.2.10-beta-rc9.7`: коммит, тег, push, GitHub Release (8 ассетов),
  приложение перезапущено; старые артефакты rc9.6 и `stt-0.2.6.zip` удалены из `dist`.

## 3. Изменения по файлам

- `extensions/stt/src/config.rs`, `src/main.rs`, `Cargo.toml`, `extension.json`,
  `README.md` — STT 0.2.7.
- `src/stt_config.rs`, `src/ui/app.js`, `src/ui/i18n-en.js` — UI/API записи
  «ВКЛ / ВЫКЛ» и максимальной длины.
- `src/model.rs`, `src/v2config.rs`, `src/ui/index.html`, `src/ui/style.css`,
  `src/ui/app.js`, `src/ui/i18n-en.js` — цифровые часы (7 сегментов, шапка +
  Главная, `app.clock_palette`, «Авто»: серебро ночью / зелёный днём).
- `tests/qa/suite-web-ui.ps1`, `tests/qa/suite-stt-smoke.ps1`,
  `tests/vm/stages/20-app-smoke.ps1` — проверки RC9.7 (STT и часы).
- `docs/ROUNDTABLE-0.2.11.md` — новый стол 0.2.11 (план, без кода).
- `docs/TODO.md`, `docs/STT.md`, `docs/VOICE-OPERATOR.md`, `docs/EXTENSIONS.md`,
  `docs/TRUST.md`, `docs/UPDATES.md`, `README.md`,
  `release/update-changelog.json`.
- `docs/release-notes-0.2.10-beta-rc9.7.md`, этот файл, `tests/qa/README.md`,
  `tests/vm/README.md`.

## 4. Проверки

- Unit: ядро 285 passed / 0 failed / 4 ignored, helper 16/1 ignored, reporter 11,
  Swipe-KeyPad 65+2, STT 75.
- Host QA: 266/266 PASS, 0 failed, 0 critical (`qa-20261226-074854`).
- VM QA: 169/169 PASS, 0 failed, 0 critical (`tests/vm/last-run-serial.txt`).
- Драйвер VM: 32/32 PASS (без изменений).
- Артефакты: `DualSenseMouse-0.2.10-beta-rc9.7-x64.msi` 4 042 752 Б
  (`e65b9bc5…d6837`), portable zip 3 697 374 Б (`ad606bec…f265`),
  `stt-0.2.7.zip` 36 752 468 Б (`a2b914ba…c816`), `swipe-keypad-0.3.2.zip`
  1 443 715 Б (`3fa1cfd2…3334`), `dsmvmouse-1.2.0.zip` 36 030 Б (`7e5d41cb…9a6c`),
  `update-manifest.json` 134 343 Б (`cf50a4e3…31e1`) + `.sig`, `SHA256SUMS.txt`.

## 5. Риски/ограничения

- Живой тест 0.2.7 (режим «ВКЛ / ВЫКЛ», длинная диктовка) — за владельцем: в 0.2.6
  RU/EN прошли хорошо, 0.2.7 меняет только режим записи/лимит и UI.
- Визуальная проверка цифровых часов в реальном UI (шапка и Главная, обе темы и
  гаммы) — за владельцем; автоматически проверены разметка, горение сегментов,
  разрешение «Авто» по теме и переключение гамм в headless Edge/CDP.
- Живой тест старых игр/FFB — за владельцем; коммерческая подпись/Steamworks/
  живой Xbox BT — 0.3.0.
- 0.2.11 не начата: `docs/ROUNDTABLE-0.2.11.md` ждёт решений владельца (раздел 8).
- `docs/ROUNDTABLE-AUDIO-ENGINE.md` и `Open Audio engine` не изменялись и не
  стейджились.
