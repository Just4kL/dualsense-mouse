# TODO / План развития Just4Sense Mouse (DualSense Mouse v2)

Обновлено: 2026-12-26 (RC9.7 — закрытие хвостов: STT 0.2.7, запись «ВКЛ / ВЫКЛ» и `max_record_secs` до 300 с; цифровые часы RETRO CHRONO в шапке и на Главной с гаммой `app.clock_palette` («Авто»: серебро с золотым кантом ночью, зелёный отлив днём); живой микрофонный тест RU/EN пройден владельцем; доступность темы подтверждена QA; TODO переструктурирован; проведён стол переговоров 0.2.11 — три самостоятельных ядра Input / Audio / Command, слияние Audio Engine с Just4Sense, план и открытые вопросы владельцу; код 0.2.11 не начат). Статусы:
`идея` → `стол` (обсуждено) → `план rc3/rc4` → `в работе` → `сделано`.
Порядок — приоритет/ближайший релиз; крупные пункты ведутся через столы
переговоров.

## A. Сделано в 0.2.10-beta-rc3

- [x] **UX-тема (стол `ROUNDTABLE-0.2.10-rc3-UX.md`):** выбор
  «Авто (как в системе) / Светлая / Тёмная» на первом запуске (системная
  предпочтительна и выбрана по умолчанию, с превью), сохранение в
  `app.ui_theme` (схема v11 не меняется), аудит контраста/палитры светлой
  темы, скриншоты 1440×900 и 390×844.
- [x] **«Что за окно»:** SVG-виджет в шапке (4 состояния: утро/день/вечер/ночь +
  12 вариантов неба/светила по 2-часовым слотам, позиция солнца/луны по
  локальному времени, тултип, `data-daypart`, статика при
  `prefers-reduced-motion`).
- [x] **Слои эффектов:** нижний слой (`#fx-under`, фон-небо по времени суток;
  позже — обои Steam) + верхний слой (`#fx-over`, canvas-снежинки в стиле
  Telegram: 18–24 медленных частицы, случайный спавн, без перехвата кликов,
  пауза в скрытой вкладке, `prefers-reduced-motion`); тумблер «Эффекты»
  (`app.ui_effects`: `auto|on|off`, при необходимости схема v12).
- [x] **Хвосты rc2 (закрыто/вынесено):** тренды/напоминания внешних измерений,
  полная история и бенчмарк автономности реализованы в rc4 и покрыты unit/QA;
  повторный живой тест батареи на физическом контроллере — в разделе
  «Остаётся владельцу / внешние блокеры 0.3.0».
- [x] **Драйвер (закрыто/вынесено):** откат `pnputil` + health-check и
  fail-closed валидация INF реализованы в rc2/rc7 и проверены unit/VM-тестами
  (`docs/ROLLBACK.md`, `docs/HID-DRIVER.md`); драйвер 1.2.0 / ABI 3 (RumblePad 2
  + HID PID FFB, OEMForceFeedback) — VM `dsmtest.exe` 32/32; WDFWAITLOCK не
  требует сужения. Остаётся: стресс сна/`WUDFHost` (владелец) и коммерческая
  подпись/attestation (0.3.0) — раздел «Остаётся владельцу».
- [x] **Steam/лицензии (закрыто/вынесено):** `THIRD-PARTY-NOTICES.md` и
  `LICENSE-POLICY.md` есть в корне (сверка с `Cargo.lock`/вендорами — при
  обновлении зависимостей); English EULA с реквизитами юриста, реальный
  Steamworks-провайдер (`steam_api64.dll`, `SteamAPI_Init`, `BIsSubscribedApp`,
  `BIsDlcInstalled`, офлайн-режим) при наличии AppID и политика автообновлений
  в Steam-сборке — внешние блокеры 0.3.0 (раздел «Остаётся владельцу»).
- [x] **STT 0.2.6/0.2.7 (закрыто в RC9.6–RC9.7):** hotwords до 128 фраз + 34
  встроенные команды RU/EN, tinyasr `MAX_PHRASES` 64, ENG-локализация карточки
  и сообщений — RC9.6; живой микрофонный тест владельца (2026-12-26): хорошие
  результаты RU/EN; по замечанию об ограниченном времени записи в STT 0.2.7
  добавлен режим «ВКЛ / ВЫКЛ» (`toggle=true`: первое нажатие — старт, второе —
  стоп и распознавание, без авто-останова и предела 12 с) и `max_record_secs`
  до 300 с (в UI 30/60/120/300 с); подробности — `docs/ROUNDTABLE-0.2.10-rc9.7.md`.
  Планировщик будильников с пробуждением из сна/выключенного ПК (Task Scheduler)
  отнесён к 0.2.11+ (Command Engine, `docs/ROUNDTABLE-0.2.11.md`).
  «75 000 RU + 65 000 EN» — словарь Swipe-KeyPad 0.3.2 (у STT фиксированного
  словаря нет).
- [x] **QA/гигиена (закрыто/вынесено):** актуальные замеры памяти/CPU —
  `docs/PERFORMANCE.md` (rc9.6: трей ~26 МБ WS / ~6.2 МБ private, с UI ~30 МБ /
  ~8.2 МБ, STT selftest пик ~45 МБ) и README; история 0.2.1 — `docs/MEMORY.md`;
  очистка истории git от старых MSI (filter-repo/BFG) и Windows Hello/PIN
  Windows — по желанию/при появлении устройства (раздел «Остаётся владельцу»).

## A2. Сделано в 0.2.10-beta-rc4

- [x] **12 мини-сценок «что за окно»:** 12 SVG/CSS-сценок по 2-часовым слотам,
  светила по локальному времени, звёзды/облака/силуэты, `?scene=0..11`,
  `prefers-reduced-motion`.
- [x] **Сезонные эффекты:** снег/дождь/листья/пыльца; `app.ui_effect_theme`
  (`auto/snow/rain/leaves/pollen`), авто по месяцу, «Вкл+Авто» — снег;
  canvas `#fx-over`, лимиты частиц, пауза в скрытой вкладке.
- [x] **Обои Steam локально (opt-in):** `app.ui_steam_wallpaper=false` по
  умолчанию; только `localconfig.vdf`/`appmanifest`/`librarycache`, без сети и
  Web API; `GET /api/steam/recent`; blur/вуаль в `#fx-under`.
- [x] **Батарея:** `GET /api/battery/history`, полная история в UI, тренд и
  напоминание о повторном внешнем измерении (180/90/60 дней).
- [x] **Контраст:** токены `--faint`/`--amber-ink` до WCAG AA, QA-проверка
  контраста (минимум 4,62:1).

## A3. RC5 — полировка кода и UX/UI (сделано)

Основной план и итоги: `docs/ROUNDTABLE-0.2.10-rc5-POLISH.md`.

- [x] **Полировка кода всех компонентов:** 0 предупреждений компилятора,
  удалён мёртвый `http_begin`, исправлены COM-утечка (`CoUninitialize`),
  границы буфера пути драйвера, проверка WinHTTP-редиректов, ротация
  `app.log`, закрытие single-instance mutex, `expect` в HID, мёртвые JS-вызовы
  (`sizeSnow`, `simple-scenarios-more`), QA-скрипты и документация.
- [x] **Глобальный переключатель день/ночь:** компактный seg **Авто / Солнце /
  Полумесяц** в шапке (тёплый янтарный / холодный серебристый акценты,
  `.is-resolved` в авто), доступен с любого экрана, синхронизирован с
  `ui_theme`/онбордингом/авто; дубли темы в simple/«Вводе» убраны.
- [x] **Меню и подменю:** вкладки «Система» → `Ввод`, `Устройство` (id
  `gamepad`), `Гироскоп`, `Расширения`, `Обновления`, `Задачи` (id `system`);
  подключение/энергия → «Устройство», драйвер+безопасность → fold «Ввода»,
  файл/автозапуск/память/о программе → «Задачи», `log_level` → «Журнал».
- [x] **UX/UI-ревью дизайнеров:** два отчёта (визуальный и IA) + аудит кода;
  внедрены P0: мобильная шапка, баннеры без дублей паузы, компактный
  simple-герой, лёгкие обновления в simple, заметные обои Steam, эффекты под
  контентом, контрастные токены, forced-colors.
- [x] **RC5:** unit 240/4 ignored + helper 11/1, STT 62, reporter 11, Swipe 43;
  0 предупреждений сборки; host QA 191/191 (`qa-20261225-055820`), VM QA
  338/338 (`windows-vm` 146/146, `qa-20261225-055940`); MSI установлен и
  проверен; релиз `0.2.10-beta-rc5` опубликован.

## A4. RC6 — Xbox Wireless Controller, оформление и закрытие долгов (сделано)

План и итоги: `docs/ROUNDTABLE-0.2.10-rc6.md`.

- [x] **Xbox Wireless Controller:** Xbox One / One S / Series X|S / Elite по проводу
  (XInput 1.4: `XInputGetState`, `XInputSetState`, `XInputGetBatteryInformation`) и
  Bluetooth (XInput или HID-фолбэк 0x01); маппинг A/B/X/Y, View, Menu, Guide, Share,
  стики/триггеры/D-pad; транспорт и примерный заряд; SOS-вибрация; 11 unit-тестов
  (XInput-маппинг, BT HID layouts, загрузка XInput DLL).
- [x] **Вкладка «Оформление»:** эффекты, набор и обои Steam вынесены из «Ввода» в
  отдельную вкладку «Системы»; превью выбранной обложки в простом режиме и в
  «Оформлении»; синхронизация превью после отрисовки экрана.
- [x] **Legacy-долги:** удалены 6 мёртвых файлов (`app.rs`, `config.rs`, `engine.rs`,
  `inject.rs`, `shared.rs`, `hid_worker.rs`, ~4000 строк), `wide()` сведён к
  `win::to_wide`, HKCU-чтение — к `win::reg_query_hkcu_sz`, удалены мёртвые заглушки,
  добавлены unit-тесты `state` HTTP-слотов и `memtrim`; 7 мёртвых CSS-переменных
  удалены, декоративные SVG получили `aria-hidden`.
- [x] **QA-долги:** CDP-хелпер `tests/qa/cdp-eval.ps1` (точный viewport 390×844,
  скриншоты, JS-метрики); QA проверяет `scrollWidth<=390`, hit-test слоёв
  `#fx-over`/обоев, синтетический локальный Steam-фикстур (обои + превью);
  де-хардкод путей/версий в `tests/vm` (версия из Cargo.toml → `version.txt`),
  Python через `DSM_PYTHON`/стандартные пути, автоочистка старых отчётов
  (`-KeepReports`, по умолчанию 12).
- [x] **UX-тест обоев:** вставлена картинка из стандартной папки тем Windows (через
  временный Steam-фикстур; путь и хвосты после теста удалены); 2 скриншота 1440×900
  (тёмная/светлая) + мобильный 390×844 и вкладка «Оформление»; перекрытий нет
  (карточки непрозрачны, слои под `.app`, hit-test OK), контраст текста
  6.17–17.77:1, переполнения нет.
- [x] **RC6:** unit 253/4 ignored + helper 11/1 ignored, STT 62, reporter 11,
  Swipe 43; 0 предупреждений сборки; host QA 199/199 (`qa-20261225-084702`), VM QA
  347/347 (`windows-vm` 147/147 + агрегированная строка, `qa-20261225-084809`); MSI
  установлен и проверен; релиз `0.2.10-beta-rc6` опубликован.

## A5. RC7 — тонкая настройка, закрывающие QA #1 и подготовка к Steam / User Market (сделано)

Стол переговоров и дорожная карта RC7–RC10: `docs/ROUNDTABLE-0.2.10-rc7.md`.

- [x] **Архитектура:** `src/version.rs` (числовой prerelease-компаратор
  `beta-rc6 < rc7 < rc10`, общий для updater/extension min_app);
  `src/edition.rs` (compile-time Direct/Free/Shareware/Steam, `UpdatePolicy`);
  mock-энтайтлменты только test/debug; `feature="steam"` гейтит провайдер;
  `/api/license` отдаёт `edition`; манифест — необязательное поле `edition`.
- [x] **Драйвер:** fail-closed снимок Driver Store, валидация INF перед
  удалением, пауза handle движка, проверка отката (пакет + PING),
  `DriverError::Abi`/подсказки Win32, безопасный парсер INF; драйвер 1.0.0 не
  пересобирался; docs/TRUST/ROLLBACK/HID-DRIVER/README-COMMERCIAL-CERT
  согласованы.
- [x] **UX/UI:** компактные «Обновления» в simple, баланс обоев, единые высоты
  контролов 38 px, Xbox-схема в simple, контраст шеврона select, чистый
  копирайт, планшет ≤1080, компактная мобильная шапка, scroll-padding, стрелки
  ARIA-вкладок, aria-live, баннеры, theme-early.js, логи со скроллом, skip
  ретро-заставки DOOM.
- [x] **STT 0.2.3:** сырой `--check-config`, группировка/стоп будильников, DST,
  чистка кода/expect, EN/RU ошибки и overlay, 72 теста; host preflight
  `package`, резервная копия битого конфига + предупреждение, подтверждение
  shell-команд, версия из manifest; `stt-0.2.3.zip`.
- [x] **Swipe-KeyPad 0.3.1:** атрибуция `SOURCES.md` + `THIRD_PARTY_NOTICES.md` в
  пакете/zip и root notices; `swipe/config.json` + `/api/swipe/config` + карточка
  настроек; EN/RU подписи; preflight/backoff; UIA LMB-reopen; исправления
  предсказаний; 65+2 теста; `swipe-keypad-0.3.1.zip`.
- [x] **QA/релиз:** host QA 220/220 (`qa-20261225-142849`); VM QA 368/368, включая `windows-vm` 148/148 (`qa-20261225-144849`); unit 269/4
  ignored + helper 16/1 ignored, STT 72, Swipe 65+2, reporter 11;
  `cargo check --bins` (+ `--features steam`, `edition-shareware`,
  `edition-steam`) — 0 предупреждений; MSI установлен и проверен; релиз
  `v0.2.10-beta-rc7` опубликован.
- [x] **RC8+ (закрыто в RC8–RC9.7):** i18n-каркас и полная ENG-локализация
  (RC9.1/RC9.6, 0 остатков), `prefers-reduced-motion`/`:focus-visible`/
  `forced-colors` и клавиатурная навигация (QA `rc97_theme_a11y_focus_motion`),
  эталонные скриншоты, экран DOOM и макеты «Электроники», оптимизация декодера
  Swipe (0.3.2). Декомпозиция `updater.rs`/`web.rs` и будущие ядра
  (`dsm-input`/`dsm-command`) — в плане 0.2.11 (`docs/ROUNDTABLE-0.2.11.md`).

## A6. RC8 — Credit, управление DOOM и подготовка к «Электронике» (сделано)

Стол переговоров: `docs/ROUNDTABLE-0.2.10-rc8.md`.

- [x] **Credit / «О программе»:** отдельный пункт навигации (доступен в simple и advanced),
  SVG-заставка (`assets/credit-splash.svg` — оригинальная заглушка, маршрут `/credit-splash.svg`),
  API `/api/about` с встроенными офлайн-документами (release notes, `THIRD-PARTY-NOTICES.md`,
  `EULA.md`, `LICENSE-POLICY.md`, `LICENSE`), статус лицензии, копирайт
  `© 2026 Just4Sense. All rights reserved.`; безопасный markdown-рендер; старый
  `sys-about-fold` убран из «Системы».
- [x] **DOOM:** новая стандартная раскладка (LS — вперёд/назад/стрейф, RS — поворот,
  `□` — огонь, `×` — прыжок, `L1/R1` — оружие, `L2` — использовать, `R2` — огонь, `L3` — бег);
  действия `jump`/`prev_weapon`/`next_weapon`; патч `doomgeneric` (`p_user.c` — прыжок,
  `G_KeyDown` и фиксированные `[`/`]` в `g_game.c/h`, дефолты в `m_controls.c`), пересобран
  `dist/doom.exe`; старые пресеты `classic`/`modern` сводятся к «Стандарту», `custom` сохраняется;
  схема v11 без изменений.
- [x] **Документы/QA:** `docs/ROUNDTABLE-0.2.10-rc8.md`, `docs/release-notes-0.2.10-beta-rc8.md`,
  `LICENSE-POLICY.md`, README/TRUST/UPDATES/BATTERY/TODO, `doom/README.md`, changelog rc8;
  host QA 227/227 (`qa-20261225-160025`, web-ui 136/136); VM QA 375/375, включая `windows-vm` 148/148 (`qa-20261225-160211`); unit 271/4 ignored + helper 16/1 ignored, STT 72,
  Swipe 65+2, reporter 11; MSI установлен и проверен; релиз `v0.2.10-beta-rc8` опубликован.
- [x] **«Электроника СССР» (выполнено в RC9/RC9.5; звук — 0.2.11):** оригинальные
  LCD-«картриджи» (Автослалом, Ну погоди!, Весёлый повар, Тайны океана), движок
  1.1.0, управление с геймпада через live-поток (RC9.5); звук и синтез — только
  через собственный аудиодвижок `dsm-audio` после слияния в 0.2.11
  (`docs/ROUNDTABLE-0.2.11.md`), без копирования авторских персонажей/мелодий.

## A7. RC9 — Credit-копирайт, «Электроника СССР»: движок, парсер, 4 игры (сделано)

Стол переговоров: `docs/ROUNDTABLE-0.2.10-rc9.md`, техдок: `docs/ELECTRONIKA.md`.

- [x] **Credit-копирайт:** `© 2026 Just4Sense product of Just4KL brand. All rights reserved.`
  в `src/about.rs` (`/api/about`), фолбэке Credit-страницы и SVG-заставке.
- [x] **Лёгкий движок и парсер:** `src/ui/electronika.js` — `parseCartridge` (валидация и
  нормализация «кода картриджа»), `Game` (детерминированный тик, ввод held/edge, `sfx`,
  `end`, `snapshot`), `Frame` (rect/rrect/line/circle/ellipse/poly/text/7-seg digits),
  Canvas-рендер корпуса и LCD (760×480, LCD 480×280), панель «Парсер картриджа и состояние»,
  self-тесты `Electronika.__test.run()`.
- [x] **Картриджи:** `src/ui/electronika-games.js` — Автослалом, Ну погоди!, Весёлый повар,
  Тайны океана (оригинальная векторная графика, без копирования спрайтов/мелодий; названия —
  рабочие обозначения механик).
- [x] **Интеграция:** ассеты `electronika.css/js/games.js` в `web.rs`, скрипты/стили в
  `index.html`, экран и пункт навигации «Электроника» (simple + advanced), управление
  клавиатурой/кнопками, локальные рекорды; CDP-проверки RC9 (web-ui 140).
- [x] **QA/релиз:** host QA 231/231 (`qa-20261225-171246`, web-ui 140/140); VM QA 379/379, включая `windows-vm` 148/148 (`qa-20261225-171501`); unit 271/4 ignored +
  helper 16/1 ignored, STT 72, Swipe 65+2, reporter 11; MSI установлен и проверен; релиз
  `v0.2.10-beta-rc9` опубликован.
- [x] **Следующий шаг (перенесено в 0.2.11):** `dsm-audio` вырос до
  `0.2.0-alpha.11` (+ maturity-фикс hybrid ASR) в отдельной папке; интеграция —
  0.2.11: `crates/dsm-audio`, `/api/audio/*`, WASAPI-вывод, звуковые события
  «Электроники» и opt-in звуковые/тактильные события v1; полный план —
  `docs/ROUNDTABLE-0.2.11.md` (код не начат).

## A8. RC9.1 — драйвер 1.1.0 (HID-геймпад), ENG-версия (бета), подготовка аудио/STT (сделано)

Стол переговоров: `docs/ROUNDTABLE-0.2.10-rc9.1.md`, техдок: `docs/LEGACY-GAMEPAD.md`,
подготовка: `docs/AUDIO-STT-PREP.md`.

- [x] **Драйвер 1.1.0 (ABI 2):** в один VHF-дескриптор `ROOT\DSMVMOUSE` добавлена
  HID Game Pad TLC (Report ID 2: 16 кнопок, POV hat, 6 абсолютных 16-битных осей
  X/Y/Z/Rx/Ry/Rz) рядом с мышью (Report ID 1); IOCTL `IOCTL_DSM_VMOUSE_GAMEPAD`
  (`0x0022200C`, 16 байт), `PING` → 2, `RESET` центрирует геймпад; тот же
  WDFWAITLOCK, ACL/INF-политики без изменений; INF/rc 1.1.0.0.
- [x] **Сборка/подпись:** воспроизводимый `02-build-driver.ps1` (MinGW + WDK NuGet
  UMDF 2.15, `wdk-compat/`), `03-sign-package.ps1` (DLL → Inf2Cat → CAT),
  `verify.ps1` — пакет `driver\vmouse\x64\Release` подписан и проверен.
- [x] **Приложение:** `src/driver.rs` (ABI 1..2, `DsmGamepadInput`, `send_gamepad`,
  `gamepad_from_state`, тесты), `engine2.rs`/`inject2.rs` (мост `virtual_gamepad`,
  отправка при изменении; активен в `Normal`/`Mismatch`/`Handoff`, нейтраль в
  guard/паузе/пассивном режиме/Doom/расширениях/tester-move/сбое),
  `app.legacy_gamepad` (по умолчанию вкл., переключатель и статус в карточке
  драйвера), `/api/live` + `/api/dev/state` поля, `updater.rs` (BUNDLED 1.1.0,
  ABI-детект).
- [x] **Исправления по замечаниям владельца (живая проверка):**
  - **Mismatch (курсор над нефокусным окном):** при `selection_source = cursor`
    («Окно под курсором») курсор/геймпад замирали при уходе на другое окно
    (подтверждено на DualSense и DualShock 4; обход — «Активное окно»). Теперь
    в `Mismatch` профиль выбирается по окну под курсором (`main.rs`), а движок
    оставляет активными движение курсора, клики мыши и системные слоты;
    клавиатурные бинды, макросы, запуск, прокрутка, жесты и гироскоп ждут
    активации окна. Тексты RU/EN обновлены.
  - **Handoff и виртуальный геймпад:** handoff (полноэкранная/Steam-игра) теперь
    отключает только эмуляцию мыши/клавиатуры; мост геймпада остаётся активным
    в `Normal`/`Mismatch`/`Handoff` (раньше нейтрализовался и в fullscreen-играх
    не работал).
  - **Xbox по Bluetooth:** порядок бэкендов приведён к `Sony HID → XInput →
    Xbox Bluetooth HID` (XInput проверяется раньше HID-фолбэка; Windows 11
    видит Xbox Series X|S по BT как XInput-устройство). Требуется живое
    подтверждение на Xbox-геймпаде владельца.
- [x] **ENG-версия (бета):** `app.ui_lang` + переключатель RU/EN в шапке;
  `src/ui/i18n.js` (DOM/атрибуты, MutationObserver, возврат на ru) и
  `src/ui/i18n-en.js` (каркас/навигация/шапка, драйвер/геймпад, «Электроника»,
  ключевые статусы/подсказки); ассеты в `web.rs`/`index.html`; словарь
  расширяемый (полное покрытие — цель 0.3.0).
- [x] **Аудио/STT pre-prep:** `docs/AUDIO-STT-PREP.md` — границы, контракт
  событий «Электроники», opt-in/отказоустойчивость, связка `app.ui_lang` ↔
  `stt.config.language` (`tinyasr`, auto/ru/en); внешний `Open Audio engine`
  не изменялся, звук/`/api/audio/*` не добавлялись.
- [x] **0.2.11 зарегистрирован:** `docs/ROUNDTABLE-0.2.11.md` — стек защиты
  RAM/DoS и разбиение `app.js`; старт только после общей оценки рисков.
- [x] **Живой тест на старых играх (вынесено владельцу):** NFS Underground 2 и
  др. на реальном железе + реальная FFB-вибрация на физическом геймпаде
  (DirectInput8/`joyGetPosEx` проверены в VM: драйвер 1.2.0/ABI 3, `dsmtest.exe`
  32/32); возможная корректировка раскладки/дескриптора — без смены архитектуры.
  См. раздел «Остаётся владельцу / внешние блокеры 0.3.0».
- [x] **0.2.10-rc9.5 — «Электроника» с геймпада, THE END, картриджи (выполнено):**
  `docs/ROUNDTABLE-0.2.10-rc9.5.md`, `docs/release-notes-0.2.10-beta-rc9.5.md`:
  движок 1.1.0 — `app.js` (`pushElectronikaPad`/`syncElectronikaCapture`)
  передаёт live-снимок `/api/stream` в `Electronika.setPad()`, `padStateFromLive`
  (D-pad/левый стик ±34, ×/Options/L1/R1 по рёбрам), `POST /api/electronika/active`
  (TTL 5 с, продление 2 с, `electronika_capture_until` в `Shared`,
  `capture_input = extension_capture || electronika_capture`,
  `electronika_capture_active` + unit-тест, `display.electronika_capture`);
  `overlayRect()` в локальных координатах LCD (70,78,340×124) — пузырь THE END
  по центру; `electronika-games.js` переписан с детальной векторной графикой
  (4 картриджа, механика/бот сохранены), сетка LCD 4 px и корпус; легенда/статус
  геймпада; звук — только события `g.sfx` (внешний аудиодвижок не подключён).
  Проверки: ядро 280 passed (+`electronika_capture_window_is_bounded`),
  Electronika `__test.run()` (4 картриджа, бот 520 тиков, overlayRect,
  padStateFromLive), host QA 248/248 (`qa-20261226-003957`), VM QA PASS 168/168 (163 с) на
  быстром overlay `appbase.qcow2` (`DSM_OLD_MSI=RC9.4`, обновление
  RC9.4 → RC9.5, `vm-smooth-shell` 8/8; `tests/vm/last-run-serial.txt`);
  скриншоты `docs/screenshots/` (main, electronika, electronika-ocean,
  electronika-mobile). Релиз `v0.2.10-beta-rc9.5` — коммит/тег/push/GitHub
  Release (8 ассетов). 0.2.11 не начата.
- [x] **0.2.10-rc9.4 — исправления после живого теста (выполнено):**
  `docs/ROUNDTABLE-0.2.10-rc9.4.md`, `docs/release-notes-0.2.10-beta-rc9.4.md`:
  STT 0.2.5 (`min_record_ms` 500–5000, default 1500; tap-latch — короткое
  нажатие Mute/Ctrl+Alt+Pause не сбрасывает запись, стоп по паузе ≥0.7 с /
  6 с тишины / пределу 12 с / повторному нажатию; удержание дольше окна —
  немедленный стоп; оверлей «мин. окно · ещё N с» / «жду команду…»; PCM и
  промежуточные буферы `zeroize` после распознавания/ошибок/выхода, аудио
  только в RAM; 74 unit-теста; `stt-0.2.5.zip`). Smooth-оболочка:
  `is_shell_exe`/`keep_real_target` в `watcher.rs` (smooth.exe прозрачен для
  профиля, не игра/Handoff), `RUMBLE_COOLDOWN` 1.8 с в `feedback.rs`
  (+2 unit-теста, ядро 279); эффекты погоды `.fx-over { z-index: 40; }`;
  VM-этап `25-smooth-shell.ps1` с установленной Smooth 0.4.1 (8/8). Проверки:
  host QA 245/245 PASS (`qa-20261225-233737`, финальные артефакты), VM QA
  PASS 168/168 на быстром overlay `appbase.qcow2` (165 с; `vm-install-security`
  42 — 12 `upgrade_*` RC9.3 → RC9.4, `vm-app-buttons` 66, `vm-updates-pin` 35,
  `vm-reporter` 10, `vm-rollback` 7, `vm-smooth-shell` 8;
  `tests/vm/last-run-serial.txt`). Быстрый VM: `build_app_base.py` +
  `run_app_vm.py` (overlay, 2–4 мин вместо 12–15); устаревшие прогоны и
  старые артефакты удалены. Релиз `v0.2.10-beta-rc9.4` — коммит/тег/push/
  GitHub Release (8 ассетов).
- [x] **0.2.10-rc9.3 — STT 0.2.4 + иконка (выполнено):** `docs/ROUNDTABLE-0.2.10-rc9.3.md`,
  `docs/release-notes-0.2.10-beta-rc9.3.md`: STT 0.2.4 (`wake_word_required=false`
  по умолчанию, тумблер строгого режима в карточке; `set_single_piece` ≤20 с,
  хвостовая тишина 0.2 с, hotwords, до 4 потоков; `VolumeUpBy`/`VolumeDownBy`
  для «прибавь/убавь звук на N процентов»; оверлей 700 px с осциллограммой,
  пиком/RMS, предупреждением тишины; без отмены записи при смене фокуса; явные
  итоги, длительность уведомлений, `--mic-test` с dBFS/ASR ms; 73 unit-теста,
  `stt-0.2.4.zip`). Иконка: `assets/dualsense_icon.png` 512×512 (52 761 байт),
  `installer/assets/dsm.ico` 9 размеров 16–256 px (71 903 байта), ресурс EXE
  (`build.rs` + `windres`) + `VERSIONINFO`, трей/ярлыки через `include_bytes!`,
  `/favicon.ico`, MSI/ARP; `scripts/build-icon.py`. Проверки: host QA
  243/243 PASS (`qa-20261225-224139`, финальные артефакты), VM QA PASS 160/160
  (свежая Windows 11 24H2, `DSM_OLD_MSI=RC9.1`: `vm-install-security` 42 — 12
  `upgrade_*` RC9.1 → RC9.3, `vm-app-buttons` 66, `vm-updates-pin` 35,
  `vm-reporter` 10, `vm-rollback` 7; `tests/vm/last-run-serial.txt`); релиз
  `v0.2.10-beta-rc9.3` — коммит/тег/push/GitHub Release (8 ассетов).
- [x] **0.2.10-rc9.2 — установщик (выполнено):** `docs/ROUNDTABLE-0.2.10-rc9.2.md`,
  `docs/release-notes-0.2.10-beta-rc9.2.md`: `UpgradeDlg` при обнаружении старой
  версии (старая полная версия из реестра после RC9.2 / числовая из ARP для более
  ранних; новая полная версия; список 6 заменяемых payload-файлов; сохранность
  `%LOCALAPPDATA%\DualSenseMouse`; кнопки Назад/Установить/Отмена; начальный фокус
  на «Установить»); Major Upgrade (`afterInstallValidate` — старые управляемые файлы
  удаляются по кэшированному MSI, затем свежие; без слепого удаления папки и без
  `afterInstallFinalize`); `Version`/`ProductVersion`/`PreviousVersion`/`TrayStart`
  в реестре; `AUTOSTART`/`InstallDir` сохраняются при ручном обновлении; в
  тихом/пассивном режиме UI нет — событие в журнале MSI. Проверки: host QA
  238/238 PASS (`qa-20261225-221209`, включая `rc92_msi_upgrade_dialog_and_metadata`), VM silent RC9.1→RC9.2
  29/29, интерактивный UI-прогон в VM (скриншоты `UpgradeDlg`), VM QA приложения
  с `DSM_OLD_MSI=RC9.1` — PASS 159/159 (`tests/vm/last-run-serial.txt`); релиз
  `v0.2.10-beta-rc9.2` — коммит/тег/push/GitHub Release (8 ассетов).
- [x] **QA/релиз RC9.1:** unit 277/4 ignored (+helper 16/1, STT 72, Swipe 65+2, reporter 11);
  host QA 237/237 PASS (`qa-20261225-203643`, финальные артефакты); VM драйвера PASS 17/17
  (ABI 2, DirectInput8, RESET, курсор); VM QA приложения PASS 147/147 (`tests/vm/last-run-serial.txt`);
  артефакты/подписи/`SHA256SUMS.txt` пересобраны; релиз `v0.2.10-beta-rc9.1` — коммит/тег/push/
  GitHub Release (8 ассетов).

## A9. RC9.6 — ENG, драйвер 1.2.0 (RumblePad 2 + FFB), STT 0.2.6, Swipe 0.3.2, курсор, макросы, замеры, VM (сделано)

Стол переговоров: `docs/ROUNDTABLE-0.2.10-rc9.6.md`, заметки: `docs/release-notes-0.2.10-beta-rc9.6.md`,
замеры: `docs/PERFORMANCE.md`, драйвер: `docs/HID-DRIVER.md`, `docs/LEGACY-GAMEPAD.md`.

- [x] **ENG-локализация:** аудит 539 русских строк → **0** в английском режиме
  (динамика, карточка драйвера, макросы, «Электроника», обновления, батарея,
  Steam-обои, DOOM); `i18n.js` — до 3 проходов шаблонов, `i18n-en.js` ~209 КБ;
  QA `rc96_english_ui_no_russian_leftovers` (headless Edge, все экраны/вкладки).
- [x] **Драйвер 1.2.0 / ABI 3:** эмуляция Logitech RumblePad 2 (`VID 046D`/`PID C218`,
  Joystick TLC Usage `0x04`, 12 кнопок, POV hat, 4 оси), канонический HID PID 1.0
  (выходы `0x11..0x1E`, feature `0x11..0x14` на Usage Page `0x0F`), INF
  `[DsmVmouse_FFB_AddReg]` (`OEMForceFeedback`, CLSID `{EEC6993A-B3FD-11D2-A916-00C04FB98638}`,
  12 эффектов), IOCTL `SET_MODE`/`GET_MODE`/`GET_FEEDBACK`; хост опрашивает FFB 60 Гц
  и передаёт вибрацию на физический геймпад (Normal/Mismatch/Handoff, будит Eco/Deep);
  переключатель `rumblepad2`/`generic` в «Система → Драйвер»; диагностический
  хак `SET_MODE` снят, `dsmvmouse.inf` 1.2.0.0, `BUNDLED_DRIVER_VERSION=1.2.0`.
  VM-тест `dsmtest.exe`: **32/32 PASS** (`driver/safe-zone/vm-test/last-run-serial.txt`).
- [x] **STT 0.2.6:** hotwords до 128 фраз + 34 встроенные команды RU/EN, tinyasr
  `MAX_PHRASES` 64; 75 тестов; `stt-0.2.6.zip` (36 752 388 Б, sha256 `1bedcf80…4d5a`);
  `--selftest` 0.21 с, пик 45.3 МБ WS / 41.9 МБ private.
- [x] **Swipe-KeyPad 0.3.2:** словарь 75 000 RU + 65 000 EN слов (`lexicon.bin`
  2 418 095 Б, 19 523 RU / 19 099 EN биграмм), 65+2 теста;
  `swipe-keypad-0.3.2.zip` (1 443 715 Б, sha256 `3fa1cfd2…3334`).
- [x] **Курсор:** boost наклона стика `stick_boost_strength=0.5`, `stick_boost_max=2.0`,
  `stick_boost_exp=1.6` (clamp 0–3 / 1–4 / 0.3–4), множитель `1 + strength·scaled^exp`;
  unit-тест, QA-дефолты.
- [x] **Макросы:** `MAX_MACRO_STEPS = 64`, удержание ≤ 2000 мс, пауза ≤ 5000 мс,
  макрос ≤ 30 с; кнопки ↑/↓ (`macro-up`/`macro-down`), «Записать заново» очищает шаги;
  unit/QA.
- [x] **Замеры (`docs/PERFORMANCE.md`, `docs/performance-0.2.10-rc9.6.json`):**
  трей 26.01 МБ WS (25.99–26.14) / 6.18 МБ private (6.03–6.74) / 4.7–5.9% одного ядра
  (0.29–0.37% системы, 29 потоков); с веб-UI сервис 29.91 МБ WS (29.75–30.17) /
  8.23 МБ private (7.90–8.36) / 4.3–7.4% одного ядра, Edge ×15 819 МБ WS / 360 МБ
  private; STT `--selftest` 0.21 с (пик 45.3 / 41.9 МБ).
- [x] **Уборка:** удалены устаревшие артефакты `dist` (rc9.4/rc9.5 MSI и portable zip,
  `stt-0.2.5.zip`, `swipe-keypad-0.3.1.zip`, `dsmvmouse-1.1.0.zip`) и старые
  QA-отчёты; база VM `appbase.qcow2` переиспользуется.
- [x] **VM QA без переустановки Windows:** быстрый overlay (`DSM_OLD_MSI=RC9.5`,
  обновление rc9.5 → rc9.6) — **168/168 PASS** (167 с; `vm-install-security` 42,
  `vm-app-buttons` 66, `vm-updates-pin` 35, `vm-reporter` 10, `vm-rollback` 7,
  `vm-smooth-shell` 8/8; `tests/vm/last-run-serial.txt`).
- [x] **Доки/версии/чейнджлог:** `Cargo.toml`/`Cargo.lock` → `0.2.10-beta-rc9.6`,
  `release/update-changelog.json` (app, stt, swipe-keypad, hid-driver), README,
  TRUST, UPDATES, HID-DRIVER, LEGACY-GAMEPAD, EXTENSIONS, ELECTRONIKA, STT,
  VOICE-OPERATOR, SWIPE-KEYPAD, driver/README, QA/VM README; скриншоты
  `main/gamepad/electronika/electronika-ocean/electronika-mobile/driver-rumblepad`.
- [x] **Сборка/подписи/манифест:** EXE 3 636 224 Б (`52b15a82…2642`), MSI 4 034 560 Б
  (`888abaf2…2fa0`), portable zip 3 690 840 Б (`86c70599…5f01`), `stt-0.2.6.zip`,
  `swipe-keypad-0.3.2.zip`, `dsmvmouse-1.2.0.zip` 36 030 Б (`7e5d41cb…9a6c`),
  `update-manifest.json` 128 210 Б (`cb4a54b6…d4965`) + `.sig`, `SHA256SUMS.txt`.
- [x] **Host QA:** 255/255 PASS (`qa-20261226-060548`); артефакты/подписи/`sha256sums_verify` PASS.
- [x] **Релиз `v0.2.10-beta-rc9.6`:** коммит/тег/push/GitHub Release (8 ассетов),
  приложение перезапущено. 0.2.11 не начата; `docs/ROUNDTABLE-AUDIO-ENGINE.md` и
  `Open Audio engine` не затрагивались.
- [x] **Остаётся владельцу (обновлено в RC9.7):** живой микрофонный тест STT
  0.2.6 выполнен владельцем (2026-12-26, RU/EN — хорошо), замечание по времени
  записи закрыто в STT 0.2.7; живой тест старых игр/FFB и блокеры 0.3.0 — в
  разделе «Остаётся владельцу / внешние блокеры 0.3.0».

## A10. RC9.7 — закрытие хвостов, STT 0.2.7 (запись «ВКЛ / ВЫКЛ»), цифровые часы, план 0.2.11 (сделано)

Стол: `docs/ROUNDTABLE-0.2.10-rc9.7.md`, заметки: `docs/release-notes-0.2.10-beta-rc9.7.md`.

- [x] **Цифровые часы RETRO CHRONO (7 сегментов):** чип `#hdr-clock` в шапке рядом
  с «Время суток» и крупная карточка «Ретро-часы» на Главной (полный день
  недели/дата, выбор гаммы); CSS-сегменты `clip-path` без шрифтов/картинок/сети,
  секунды акцентным цветом, тик раз в секунду (пауза в скрытой вкладке);
  `app.clock_palette` (`auto` по умолчанию, `silver`/`green`/`amber`/`ice`/`red`,
  additive-поле схемы v11 без миграции; также «Система → Оформление»); «Авто» —
  серебро с золотым кантом в тёмной/ночной теме, зелёный отлив в светлой/дневной;
  ARIA `role="timer"`, RU/EN, `forced-colors`, `prefers-reduced-motion`; QA
  `rc97_clock_*`, `edge_*clock*`, unit/DOM-тест в `v2config.rs`.
- [x] **STT 0.2.7:** режим записи «ВКЛ / ВЫКЛ» (`toggle=true`: первое нажатие — старт,
  второе — стоп и распознавание; без авто-останова по паузе и 12-секундного предела)
  и «Максимальная длина записи» 30/60/120/300 с (`MAX_RECORD_SECS` 300,
  `DEFAULT_RECORD_SECS` 60); host `/api/stt/config` (`toggle`, `max_record_secs` 1–300);
  `--check-config` выводит оба поля; UI-сегменты в карточке Jarvis; EN-переводы;
  75 тестов; `stt-0.2.7.zip`.
- [x] **Живой микрофонный тест (владелец, 2026-12-26):** RU/EN — хорошие результаты;
  замечание по времени записи закрыто режимом «ВКЛ / ВЫКЛ».
- [x] **Тема/a11y:** QA `rc97_theme_a11y_focus_motion` (focus-visible, reduced motion,
  forced-colors, клавиатурная навигация вкладок, RU/EN).
- [x] **Хвосты TODO закрыты/переклассифицированы:** см. раздел F.
- [x] **Стол 0.2.11 проведён:** `docs/ROUNDTABLE-0.2.11.md` (код 0.2.11 не начат).
- [x] **Сборка/подписи/манифест/QA/релиз:** `DualSenseMouse-0.2.10-beta-rc9.7-x64.msi`
  4 042 752 Б (`e65b9bc5…d6837`), portable zip 3 697 374 Б (`ad606bec…f265`),
  `stt-0.2.7.zip` 36 752 468 Б (`a2b914ba…c816`), `swipe-keypad-0.3.2.zip`
  1 443 715 Б, `dsmvmouse-1.2.0.zip` 36 030 Б, `update-manifest.json` 134 343 Б
  (`cf50a4e3…31e1`) + `.sig`, `SHA256SUMS.txt`; unit 285 + 16 + 11 + 67 + 75;
  Host QA 266/266 PASS (`qa-20261226-074854`); VM QA 169/169 PASS (upgrade
  rc9.6 → rc9.7); релиз `v0.2.10-beta-rc9.7` (8 ассетов); приложение перезапущено.
  0.2.11 не начата; `docs/ROUNDTABLE-AUDIO-ENGINE.md` и `Open Audio engine` не
  затрагивались.

## F. Остаётся владельцу / внешние блокеры 0.3.0

- [ ] **Живые тесты на физическом железе:** старые игры (NFS Underground 2 и др.,
  DirectInput8/`joyGetPosEx`) + реальная FFB-вибрация на физическом геймпаде;
  повторный живой тест батареи/автономности; стресс сна/`WUDFHost` драйвера;
  живой тест STT 0.2.7 (режим «ВКЛ / ВЫКЛ», длинная диктовка) после обновления;
  визуальная проверка цифровых часов в реальном UI (шапка и Главная, обе темы и
  гаммы).
- [ ] **0.3.0 / внешние блокеры:** коммерческая подпись драйвера/attestation;
  Authenticode EXE/MSI; Steamworks/AppID (реальный провайдер, политика
  автообновлений Steam-сборки, Steam Workshop); English EULA + юрист; живой
  Xbox BT; Windows Hello/PIN Windows, TPM-путь ключа, GitVerse — при
  необходимости; очистка истории git (filter-repo/BFG) — по желанию.

## B. UX/UI-фишки (после rc3, кандидаты в rc4/0.2.11)

- [x] **«Найти геймпад» (SOS-вибрация)** *(сделано в rc3)*: кнопка в простом/продвинутом
  режиме. Если контроллер подключён и ввод разрешён (не античит/не handoff),
  отправить на геймпад серию вибраций в стиле SOS (азбука Морзе: `... --- ...`)
  — всего **6 повторов с периодом 5 секунд**; остановить досрочно по **любой
  кнопке** геймпада (и повторным нажатием кнопки в UI). Показывать статус
  «Поиск геймпада…», не конфликтовать с эффектами игры; юнит-тесты таймингов
  паттерна, проверка на живом контроллере. Если геймпад не подключён —
  понятная подсказка (USB/Bluetooth).
- [x] **12 эскизов «что за окно»** *(сделано в rc4)*: расширить виджет до 12 мини-сценок
  (2-часовые слоты или 4 состояния × 3 варианта) — кодом (SVG/CSS), без
  внешних картинок; плавные, но дешёвые анимации; `prefers-reduced-motion`.
- [x] **Изображение геймпада в простом режиме** *(сделано в rc3)*: понятная SVG-схема DualSense
  (кнопки/стики/триггеры/тачпад) с подсветкой нажатий для настройки клавиш и
  макросов; адаптивность, доступность (ARIA/подписи), не ломать сетку.
- [x] **Обои из топ-игр Steam за 2 недели (нижний слой)** *(сделано в rc4, локальный источник)*: опционально,
  приглушение яркости/блюр, локальный кэш; источник — локальные файлы Steam
  (`localconfig.vdf`/`librarycache`) без сети или Steam Web API
  (`IPlayerService/GetRecentlyPlayedGames`) с ключом/SteamID; только opt-in,
  без отправки данных; не в базовой поставке до решения по приватности.
- [x] **Тематические наборы эффектов** *(сделано в rc4)*: снег (зима, уже в rc3), дождь/листья/пыльца — по
  сезону/выбору; лимит частиц и энергии; настройка «Эффекты: Авто/Вкл/Выкл».
- [x] **Светлая/тёмная тема (закрыто в RC9.7):** контраст токенов проверен в
  rc4 (WCAG AA); `:focus-visible`, `prefers-reduced-motion` (8 правил),
  `forced-colors`, клавиатурная навигация по вкладкам (←/→/Home/End) и
  RU/EN-локализация подтверждены QA `rc97_theme_a11y_focus_motion`.

## C. Драйвер и совместимость со старыми играми

- [x] **Legacy-эмуляция для старых игр (база — RC9.1):** в драйвере 1.1.0 (ABI 2)
  добавлена HID Game Pad TLC (16 кнопок, POV, 6 осей) и IOCTL GAMEPAD; приложение
  транслирует физический контроллер в неё через `app.legacy_gamepad` — DirectInput8 /
  `joyGetPosEx` игры видят стандартный совместимый геймпад; **без ViGEmBus и сторонних
  kernel-драйверов**, без обхода античитов. Проверено в VM (DirectInput8 перечисление
  и чтение состояния); XInput-only игры — вне области; см. `docs/LEGACY-GAMEPAD.md`.
- [x] **Legacy-эмуляция (перенесено владельцу):** NFS Underground 2 / другие старые
  игры на реальном железе и реальная FFB-вибрация — раздел «Остаётся владельцу»;
  драйвер 1.2.0/ABI 3 (RumblePad 2, HID PID 1.0, OEMForceFeedback) проверен в VM
  (`dsmtest.exe` 32/32).
- [x] **Микрофонные/хоррор-эффекты (исследование → 0.2.11+, гейты):** разобрано
  в `docs/ROUNDTABLE-v0.2.0-alpha.12-MATURITY.md` (в `Open Audio engine`):
  PC-версия Alien: Isolation не подтверждена как носитель механики PS Camera /
  Kinect; до любых работ — гейты `G-MIC-1..4` (факты, фикстуры, privacy/
  lifecycle, отдельный WASAPI capture), явный opt-in, индикатор активности;
  политика «микрофон только во время записи STT» по умолчанию сохраняется.
  Парсинг конфигов DualSense (адаптивные триггеры/подсветка) — кандидат 0.2.11+
  после юридической/форматной проверки (в `docs/ROUNDTABLE-0.2.11.md`).
- [x] **Steam-сообщество и маркет конфигов игр (вынесено в 0.3.0):** публикация/
  подписка на профили через Steam Workshop/UGC — после Steamworks-интеграции
  (AppID), модерация, только данные; внешний блокер 0.3.0.

## D. Тесты/безопасность/инфраструктура (постоянно)

- [x] **Регрессионный контур:** unit + host QA + VM QA на каждый RC; живые
  тесты на контроллере (батарея USB/BT, микрофон STT) — по согласованию с
  владельцем; в RC9.6–RC9.7: живой микрофонный тест RU/EN пройден, host QA
  255/255 + новые проверки RC9.7, VM QA 168/168, драйвер VM 32/32.
- [x] **Безопасность:** без инъекций/хуков/чтения памяти; обновления только по
  подписанному манифесту (RSA-3072) + SHA-256 + Defender; PIN по умолчанию
  выключен (выбор пользователя); античит-предохранитель и отключение драйвера;
  Forza только loopback. Стек защиты RAM/DoS — по плану 0.2.11
  (`docs/ROUNDTABLE-0.2.11.md`, раздел 7).
- [x] **Инфраструктура:** 7-Zip 26.06 (в сборках не используется), `zip` 9.10.1;
  числовое сравнение prerelease-суффиксов в `version.rs` (тест
  `prerelease_rc_numbers_sort_numerically`).
- [x] **EULA/лицензии (внешняя часть — 0.3.0):** `EULA.md` (черновик),
  `LICENSE-POLICY.md`, `THIRD-PARTY-NOTICES.md` в корне; юридическая проверка,
  English EULA, Steamworks и DOOM вне платной Steam-сборки — раздел «Остаётся
  владельцу / внешние блокеры 0.3.0».

## E. 0.2.11 — план готов, код НЕ начат (ждём решений владельца)

Стол переговоров: `docs/ROUNDTABLE-0.2.11.md` (вход владельца 2026-12-25 и
2026-12-26). План/стол — [x]; код 0.2.11 — не начинать до решений владельца по
разделу 8 стола.

- [x] **План 0.2.11:** три самостоятельных ядра — **Input Engine**
  (`crates/dsm-input`), **Audio Engine** (`crates/dsm-audio`), **Command Engine
  (STT)** (`crates/dsm-command`); Just4Sense — оболочка-координатор; слияние
  Audio Engine в 0.2.11 (in-process, ленивый сервис, `/api/audio/*`, карточка
  «Аудио» в Advanced, WASAPI, экспорт 8/16/32-bit/MIDI, звуковые события
  «Электроники» и opt-in звуковые/тактильные события v1); инвентаризация,
  контракты, этапы 0–7, ворота, риски и 10 открытых вопросов владельцу — в
  `docs/ROUNDTABLE-0.2.11.md`.
- [ ] **Код 0.2.11 (после решений владельца):** этапы 1–3 — workspace +
  `crates/dsm-audio`, Audio Engine в оболочке, UI «Аудио», звуковые события v1.
- [ ] **0.2.11.x / 0.2.12:** извлечение Input Engine и Command Engine, разбиение
  `src/ui/app.js` (~515 КБ) на модули без сборщика, RAM/DoS-стек (модель угрозы
  + rate limit/очереди/нагрузочные тесты; честные границы гарантий; без
  kernel-хуков/обходов античитов).
