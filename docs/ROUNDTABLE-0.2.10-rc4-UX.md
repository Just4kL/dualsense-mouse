# Стол 0.2.10-beta-rc4: 12 сценок «что за окно», сезонные эффекты, локальные обои Steam и батарея

Дата: 2026-12-25. База: `0.2.10-beta-rc3` (`78dd8ef`). Статус: реализовано;
хост-QA и VM-QA — см. §4.

## 1. Решения стола

- **«Что за окно» — 12 мини-сценок.** Вместо одного градиентного слота — 12
  разных SVG-сценок по 2-часовым слотам: `midnight`, `starlit`, `predawn`,
  `sunrise`, `morning`, `late-morning`, `noon`, `afternoon`, `golden-hour`,
  `sunset`, `dusk`, `night`. Всё генерируется кодом (SVG/CSS), без внешних
  картинок и шрифтов. Позиция солнца/луны по-прежнему считается по локальному
  времени; у каждой сцены свои палитра неба, светило, звёзды/облака и силуэт
  (город, холмы, море). Звёзды мерцают CSS-анимацией и замирают при
  `prefers-reduced-motion`. Для предпросмотра/QA добавлен параметр
  `?scene=0..11` (показывает выбранный слот, не меняя системное время).
- **Сезонные эффекты.** `app.ui_effects` (`auto/on/off`) дополнен аддитивным
  `app.ui_effect_theme` (`auto/snow/rain/leaves/pollen`; схема ядра остаётся
  v11, миграция не нужна). `auto` выбирает набор по месяцу: декабрь–февраль —
  снег, март–май — дождь, июнь–август — пыльца, сентябрь–ноябрь — листья.
  «Вкл» + «Авто» сохраняет поведение rc3 (снег круглый год), явный набор
  показывается круглый год, пока эффекты не выключены. Все наборы рисуются на
  том же фиксированном canvas `#fx-over` (z-index 40, `pointer-events: none`):
  снежинки 22 частицы, дождь 34 штриха, листья 16, пыльца 30. Пауза в скрытой
  вкладке, DPR ≤ 2, `prefers-reduced-motion` полностью отключает анимацию.
- **Обои Steam (opt-in, только локально).** Новый параметр
  `app.ui_steam_wallpaper` (по умолчанию `false`). Источник — только локальные
  файлы Steam, без сети и без Steam Web API: `userdata/*/config/localconfig.vdf`
  (appid → `LastPlayed`, игры за последние 14 дней), `appmanifest_<appid>.acf`
  (название установленной игры), `appcache/librarycache/<appid>/**` (обложки,
  приоритет `library_hero.jpg/png` → `library_header` → `header` → `library_capsule`
  → `library_600x900`). API `GET /api/steam/recent` отдаёт список недавних игр и
  одну выбранную обложку как `data:` URL; UI кладёт её в `#fx-wallpaper` внутри
  нижнего слоя `#fx-under`, размывает/затемняет и накрывает вуалью, чтобы
  сохранить контраст текста. Если обложек в кэше нет — слой остаётся неброским
  фоном-небом, в подсказке объясняется, что открыть библиотеку Steam.
- **Батарея.** Добавлены `GET /api/battery/history` (полная история внешних
  измерений, новые сверху) и поля `trend`/`reminder` в `/api/battery`,
  `/api/bootstrap`, `/api/live`. Напоминание о повторном внешнем измерении —
  консервативная эвристика по возрасту последнего результата: ≥ 90% — 180 дней,
  80–89,9% — 90 дней, < 80% — 60 дней. Тренд — разница последнего измерения с
  предыдущим в п.п. В карточке батареи появились блок тренда, плашка напоминания
  и раскрывающийся список истории.
- **Контраст.** Токены `--faint` (тёмная/светлая тема) и `--amber-ink`
  (светлая) подтянуты до WCAG AA на всех поверхностях; в QA добавлен расчёт
  контраста всех текстовых/акцентных токенов против `--bg`, `--bg-soft`,
  `--surface`, `--surface-2`, `--surface-3` (минимум 4,62:1 на `green-ink`/surface-3).

## 2. Реализация

- `src/model.rs`: `UiEffectTheme` (`Auto/Snow/Rain/Leaves/Pollen`),
  поля `AppSettings.ui_effect_theme` (default `Auto`) и `ui_steam_wallpaper`
  (default `false`).
- `src/steam_art.rs` (новый): парсер `localconfig.vdf` (`parse_localconfig_apps`),
  `parse_acf_name`, поиск Steam (`steam_roots`: реестр `HKCU\Software\Valve\Steam\SteamPath`,
  Program Files, `C:\Steam`), рекурсивный выбор обложки в `librarycache`,
  `base64_encode`, `api_json`/`api_json_for`; unit-тесты (4).
- `src/win.rs`: `reg_query_hkcu_sz` (read-only чтение `REG_SZ` из HKCU).
- `src/battery.rs`: `measurement_interval_days`, `measurement_reminder_at`,
  `measurement_trend`, `history_view`, `history_json`; поля `trend`/`reminder`
  в `view()`; unit-тест (1).
- `src/web.rs`: маршруты `GET /api/battery/history` и `GET /api/steam/recent`
  (оба под обычным bearer-токеном; при выключенных обоях Steam файлы не читаются).
- `src/ui/app.js`:
  - `DAYPART_SCENES` (12), `daypartStarsSvg`, `daypartCloudsSvg`,
    `daypartHorizonSvg`, `daypartOrbSvg`, новый `daypartIconSvg` (viewBox 96×48,
    `data-scene`, `data-scene-index`), `?scene=N`;
  - `makeFxParticle`/`seedFx`/`stepFxPart`/`drawFxPart`/`startFx`/`stopFx`
    (снег/дождь/листья/пыльца), `seasonEffectsKind`, `effectsKind`,
    `updateEffectsNotes`; `data-fx` = вид эффекта, `data-fx-theme` = набор;
  - `refreshSteamWallpaper`, `applySteamWallpaperDom`, `updateSteamWallpaperNote`,
    `data-steam-wallpaper="off|empty|on"`, `#fx-wallpaper`;
  - `batteryTrendHtml`, `batteryReminderHtml`, `batteryHistoryHtml`,
    `loadBatteryHistory`; `data-battery-trend`, `data-battery-reminder`,
    `data-battery-history`;
  - простой режим: селектор набора эффектов, тумблер «Обои Steam (локально)»;
    продвинутый: `data-app-select="ui_effect_theme"`,
    `data-app-toggle="ui_steam_wallpaper"` в «Система → Ввод»;
  - исправлена синхронизация кнопок `data-simple-effects` в `updateSimpleDom()`.
- `src/ui/style.css`: блок rc4 (иконка сценки 56×28, звёзды, `.fx-wallpaper`
  с blur/brightness и вуалью для тёмной/светлой темы, `.battery-history`,
  селекторы эффектов); токены контраста.
- `tests/qa/suite-web-ui.ps1`: новые проверки rc4 (JS/CSS-маркеры, 12 сценок,
  контраст AA, `/api/steam/recent` выкл/вкл, `/api/battery/history`, тренд,
  Edge-рендер сцены/обоев/истории, контролы продвинутого режима).
- `tests/vm/stages/20-app-smoke.ps1`: версия rc4, дефолты `ui_effect_theme=auto`,
  `ui_steam_wallpaper=false`, `/api/steam/recent` выключен, `/api/battery/history`.
- Версия: `0.2.10-beta-rc4`; STT 0.2.2, Swipe-KeyPad 0.3.0, драйвер 1.0.0 не
  менялись; `release/update-changelog.json` дополнен записью rc4.

## 3. Проверки

- Unit: `dualsense-mouse` **240 passed, 4 ignored** (+5 к rc3: `steam_art` 4,
  `battery` 1); `dsm-security` 11 passed, 1 ignored; STT 62; `dsm-reporter` 11;
  Swipe-KeyPad 43.
- Host QA (`tests\qa\run-qa.ps1`): **188 passed, 0 failed, 0 critical** (unit 4, artifacts 27, web-ui 100,
  buttons-smoke 10, reporter-smoke 13, stt-smoke 34); отчёт
  `tests/qa/reports/qa-20261225-050317/qa-report.md`..
- VM QA (`tests\qa\run-qa.ps1 -Vm`): **335 passed, 0 failed, 0 critical** (включая `windows-vm`
  **146 passed, 0 failed**, новые проверки `ui_effect_theme_default_auto_in_vm`,
  `ui_steam_wallpaper_default_off_in_vm`, `steam_recent_disabled_in_vm`,
  `battery_history_endpoint_in_vm`); отчёт
  `tests/qa/reports/qa-20261225-050433/qa-report.md`..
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

## 4. Осознанные ограничения

- 12 сценок — компактные SVG-миниатюры в шапке (не полноэкранные иллюстрации);
  `?scene=0..11` — предпросмотр для QA/скриншотов, не отдельный экран.
- Сезонные эффекты разреженные и лёгкие (canvas 2D, DPR ≤ 2); при
  `prefers-reduced-motion` анимация полностью отключается.
- Обои Steam работают только с локальным кэшем Steam: если игра не установлена
  и обложка ещё не скачана Steam в `librarycache`, для неё не будет обложки;
  название не установленной игры без `appmanifest` — «Игра <appid>». Steam Web
  API и сеть не используются; опция выключена по умолчанию. В VM Steam нет —
  проверяется только контракт «выключено/пусто».
- Напоминание и тренд батареи — консервативная эвристика по датам и порогам, не
  медицинская и не гарантийная рекомендация; реальная остаточная ёмкость — только
  из внешнего измерения.
- Старые ограничения rc2/rc3 сохраняются (драйвер 1.0.0 и его коммерческая
  подпись, EULA/English-версия, Steamworks-скелет, Windows Hello, реальный откат
  `pnputil` на Driver Store, Bluetooth/DS4 SOS-вибрация живьём не проверялись).
