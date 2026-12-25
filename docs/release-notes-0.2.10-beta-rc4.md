# Just4Sense Mouse 0.2.10-beta-rc4 (Бета, RC4) — заметки к релизу

Дата: 2026-12-25. Тег: `v0.2.10-beta-rc4`. База: 0.2.10-beta-rc3. Состав:
ядро/UI **0.2.10-beta-rc4**, голосовой оператор **STT 0.2.2**,
**Swipe-KeyPad 0.3.0**, драйвер HID **1.0.0** (без изменений). Схема настроек
ядра — **v11** (поля `app.ui_effect_theme` и `app.ui_steam_wallpaper` добавлены
аддитивно, без миграции); журнал батареи — v2.

## Главное

- **«Что за окно» — 12 мини-сценок:** в шапке теперь 12 разных SVG-сценок по
  2-часовым слотам (`midnight`, `starlit`, `predawn`, `sunrise`, `morning`,
  `late-morning`, `noon`, `afternoon`, `golden-hour`, `sunset`, `dusk`,
  `night`): своя палитра неба, светило (солнце/луна) на дуге по локальному
  времени, звёзды/облака и силуэт (город, холмы, море). Всё кодом (SVG/CSS), без
  внешних картинок; звёзды мерцают и замирают при `prefers-reduced-motion`.
  Предпросмотр: `?scene=0..11`. Подсказка: «За окном: … · время · название сценки».
- **Сезонные эффекты оформления:** новый параметр `app.ui_effect_theme`
  (`auto/snow/rain/leaves/pollen`). В режиме «Авто» набор выбирается по месяцу:
  декабрь–февраль — снег, март–май — дождь, июнь–август — пыльца,
  сентябрь–ноябрь — листья. «Вкл» + «Авто» — снег круглый год (как в rc3),
  явный набор — круглый год, пока эффекты не выключены. Снежинки, дождь, листья
  и пыльца рисуются на фиксированном canvas `#fx-over` (z-index 40,
  `pointer-events: none`, пауза в скрытой вкладке, DPR ≤ 2,
  `prefers-reduced-motion` отключает анимацию). Выбор набора — в простом режиме
  и в «Система → Ввод».
- **Обои Steam (локально, opt-in):** новый тумблер «Обои Steam (локально)»
  (`app.ui_steam_wallpaper`, по умолчанию **выключен**). При включении приложение
  читает **только локальные файлы Steam** (`localconfig.vdf`, `appmanifest`,
  `appcache/librarycache`), без сети и без Steam Web API: берёт игры за последние
  2 недели, находит обложку (`library_hero`, `library_header`, `header`,
  `library_capsule`, `library_600x900`) и показывает её в нижнем слое `#fx-under`
  с размытием, затемнением и вуалью, чтобы не мешать тексту. API:
  `GET /api/steam/recent`. Если Steam или обложек в кэше нет — фон остаётся
  неброским, в подсказке объясняется причина.
- **Батарея — история, тренд и напоминание:** `GET /api/battery/history` отдаёт
  полную историю внешних измерений; в карточке батареи появился раскрывающийся
  список истории, строка тренда к предыдущему измерению и плашка-напоминание
  повторить внешний тест (≥ 90% — через 180 дней, 80–89,9% — 90 дней, < 80% —
  60 дней). `/api/battery`, `/api/bootstrap` и `/api/live` дополнены полями
  `trend` и `reminder`. Оценки по HID по-прежнему честно помечены как оценка;
  остаточная ёмкость — только из внешнего измерения.
- **Контраст и доступность:** токены `--faint` (тёмная/светлая) и `--amber-ink`
  (светлая) подтянуты до WCAG AA на всех поверхностях; в QA добавлен расчёт
  контраста всех текстовых/акцентных токенов (минимум 4,62:1). Тёмная палитра не
  деградировала.

## Технические детали

- `src/model.rs`: `UiEffectTheme` (`Auto/Snow/Rain/Leaves/Pollen`),
  `AppSettings.ui_effect_theme` (default `Auto`), `AppSettings.ui_steam_wallpaper`
  (default `false`); поля аддитивны, схема v11.
- `src/steam_art.rs` (новый): `parse_localconfig_apps`, `parse_acf_name`,
  `steam_roots` (реестр `HKCU\Software\Valve\Steam\SteamPath`, Program Files,
  `C:\Steam`), рекурсивный выбор обложки в `librarycache` (приоритет wide →
  header → capsule → cover; файлы < 8 КБ игнорируются), `base64_encode`,
  `api_json_for`/`api_json`; 4 unit-теста (`base64`, парсер, `acf`, фильтр
  14 дней/обложка/`data:` URL/выключенное состояние). `src/win.rs`:
  `reg_query_hkcu_sz`.
- `src/battery.rs`: `measurement_interval_days`, `measurement_reminder_at`,
  `measurement_trend`, `history_view`, `history_json`; поля `trend`/`reminder`
  в `view()`; unit-тест `measurement_trend_reminder_and_history_view`.
- `src/web.rs`: `GET /api/battery/history` и `GET /api/steam/recent` (под обычным
  bearer-токеном; при выключенных обоях Steam файлы не читаются).
- UI (`src/ui/app.js`, `src/ui/style.css`): `DAYPART_SCENES` 12 шт.,
  `daypartIconSvg` (viewBox 96×48, `data-scene`, `data-scene-index`, `?scene=N`),
  `makeFxParticle`/`seedFx`/`stepFxPart`/`drawFxPart`/`startFx`/`stopFx`,
  `seasonEffectsKind`/`effectsKind`/`updateEffectsNotes`, `refreshSteamWallpaper`/
  `applySteamWallpaperDom`/`updateSteamWallpaperNote`, `batteryTrendHtml`/
  `batteryReminderHtml`/`batteryHistoryHtml`/`loadBatteryHistory`; контролы в
  простом и продвинутом режимах; исправлена синхронизация кнопок эффектов в
  `updateSimpleDom()`. CSS-блок rc4: иконка 56×28, `.dp-star`, `.fx-wallpaper`
  (+вуаль `.fx-under::after`), `.battery-history`, `.simple-effects-row`.
- `docs/ROUNDTABLE-0.2.10-rc4-UX.md`, `docs/TODO.md`, `docs/BATTERY.md`,
  `README.md`, `docs/TRUST.md`, `docs/UPDATES.md`: решения, API и ограничения rc4.

## Проверки

- Unit: `dualsense-mouse` **240 passed, 4 ignored** (+5 к rc3: `steam_art` 4,
  `battery` 1); `dsm-security` **11 passed, 1 ignored**; STT 62;
  `dsm-reporter` 11; Swipe-KeyPad 43.
- Host QA (`tests\qa\run-qa.ps1`): **188 passed, 0 failed, 0 critical**;
  отчёт `tests/qa/reports/qa-20261225-050317/qa-report.md`. Новые проверки web-ui: `ui_effect_theme_default_auto`,
  `ui_steam_wallpaper_default_off`, `steam_recent_disabled_by_default`,
  `rc4_scenes_seasonal_steam_battery_js_present` (12 сценок),
  `rc4_scenes_steam_battery_css_present`, `rc4_theme_contrast_tokens_aa`,
  `ui_effect_theme_roundtrip_rain`, `ui_steam_wallpaper_roundtrip_on`,
  `steam_recent_enabled_local_contract`, `ui_effect_theme_restored_auto`,
  `ui_steam_wallpaper_restored_off`, `steam_recent_disabled_again`,
  `battery_history_api_and_reminder_fields`,
  `battery_history_newest_first_and_trend`, `battery_history_empty_after_clear`,
  Edge: `edge_rc4_scenes_steam_battery_rendered`,
  `edge_advanced_rc4_effects_steam_controls`.
- VM QA (Windows 11, `run-qa.ps1 -Vm`): **335 passed, 0 failed, 0
  critical** (включая `windows-vm` **146 passed, 0 failed**; новые
  проверки `ui_effect_theme_default_auto_in_vm`,
  `ui_steam_wallpaper_default_off_in_vm`, `steam_recent_disabled_in_vm`,
  `battery_history_endpoint_in_vm`); отчёт `tests/qa/reports/qa-20261225-050433/qa-report.md`.
- Живые/ручные проверки: финальный MSI установлен на хост (`msiexec /i … /qn`, exit=0); SHA-256
  установленных `DualSenseMouse.exe`/`dsm-security.exe` совпали с `dist`
  (`839248bf…` / `2992b49a…`); `/api/bootstrap` установленного приложения:
  `version=0.2.10-beta-rc4`, DualSense USB подключён, `ui_effects=auto`,
  `ui_effect_theme=auto`, `ui_steam_wallpaper=false`, `/api/steam/recent` →
  выключено. Headless Edge (1440×900 тёмная/светлая, 390×844): simple-дашборд,
  12-сценный виджет, снег, обои Steam (Zenless Zone Zero, `library_hero.jpg`,
  407 674 байт из локального `librarycache`), селектор набора эффектов; контраст
  токенов AA (min 4.62:1)..
- Артефакты: MSI `b07cfb950e34f802…9cc6295410` (3 698 688 байт), portable
  `9eb7f3c20e8f80fd…fb87021087` (3 421 334), `stt-0.2.2.zip`
  `0ed2bab83b8023b5…7a9670a62c` (36 714 686), `swipe-keypad-0.3.0.zip`
  `d63356c67a8d5554…f05f42c89a` (1 219 661), `dsmvmouse-1.0.0.zip`
  `8feb0a174b3b3f1f…a8a4a57db0` (31 495), `update-manifest.json`
  `394450ef98b29119…41ccd4b422` + `.sig` `87394f6a3df2fd02…06334c457e`
  (RSA-3072 PSS/SHA-256), `SHA256SUMS.txt` `94bae9acd8ea74c3…21d310d921`..

## Осознанные ограничения

- 12 сценок — компактные SVG-миниатюры в шапке, не полноэкранные иллюстрации;
  `?scene=0..11` — предпросмотр для QA/скриншотов.
- Эффекты разреженные (canvas 2D, DPR ≤ 2) и полностью отключаются при
  `prefers-reduced-motion`.
- Обои Steam — только локальный кэш Steam: если игра не установлена и Steam ещё
  не скачал обложку в `librarycache`, обложки для неё не будет; имя игры без
  `appmanifest` — «Игра <appid>». Сеть/Steam Web API не используются, опция
  выключена по умолчанию; в VM Steam нет — проверяется только контракт
  «выключено/пусто».
- Тренд и напоминание батареи — консервативная эвристика по датам/порогам, не
  медицинская рекомендация; остаточная ёмкость — только внешнее измерение.
- Драйвер 1.0.0, STT 0.2.2, Swipe-KeyPad 0.3.0 без изменений; остальные
  ограничения rc2/rc3 сохраняются (EULA — черновик, English EULA/юр. проверка,
  Steamworks — скелет, Windows Hello, Authenticode, реальный откат `pnputil` на
  Driver Store, Bluetooth/DS4 SOS-вибрация живьём не проверялась).
