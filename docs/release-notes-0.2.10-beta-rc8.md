# Just4Sense Mouse 0.2.10-beta-rc8 (Бета, RC8) — заметки к релизу

Дата: 2026-12-25. Тег: `v0.2.10-beta-rc8`. База: 0.2.10-beta-rc7. Состав:
ядро/UI **0.2.10-beta-rc8**, голосовой оператор **STT 0.2.3**,
**Swipe-KeyPad 0.3.1**, драйвер HID **1.0.0** (без пересборки). Схема настроек
ядра — **v11** (без изменений); журнал батареи — v2.

RC8 — второй релиз цикла RC7–RC10: отдельный экран **Credit (О программе)**,
исправленное управление **DOOM**, подготовка к мини-игре «Электроника СССР»
после готовности собственного аудиодвижка.

## Главное

- **Credit / «О программе»:**
  - новый отдельный пункт навигации «О программе» (`data-nav="about"`),
    доступный и в простом, и в расширенном режиме;
  - SVG-заставка (в репозитории — оригинальная заглушка
    `assets/credit-splash.svg`, загружается с `/credit-splash.svg`; файл можно
    заменить один в один);
  - встроенные офлайн-документы через `/api/about`: **Release notes** текущей
    версии, **Third-party components** (`THIRD-PARTY-NOTICES.md`),
    **Пользовательское соглашение** (`EULA.md`), **Лицензионная политика**
    (`LICENSE-POLICY.md`), текст `LICENSE` и статус лицензии (`/api/license`);
  - версия/редакция в шапке экрана, внизу — `© 2026 Just4Sense. All rights
    reserved.`;
  - старый свёрнутый блок «О программе и лицензия» убран из «Системы»;
  - безопасный рендер markdown на клиенте (без inline-скриптов и внешних
    запросов; ссылки открываются только по явному клику).
- **DOOM — исправленное управление:**
  - новая стандартная раскладка: **левый стик** — вперёд/назад/стрейф
    влево-вправо, **правый стик** — поворот влево/вправо (в оригинальном Doom
    нет обзора вверх-вниз), **D-pad** дублирует движение, **□** — огонь,
    **×** — прыжок, **L1/R1** — предыдущее/следующее оружие, **L2** —
    использовать/открыть, **R2** — огонь, **L3** — бег, **○/Options** — меню,
    **△** — карта, **Create** — подтвердить, **PS (удержание)** — закрыть DOOM;
  - в `doomgeneric` добавлен прыжок по `key_jump` (`p_user.c`), `G_KeyDown` и
    фиксированные клавиши `[`/`]` для смены оружия (`g_game.c`/`g_game.h`) —
    работают даже со старым `default.cfg`; `doom.exe` пересобран;
  - в `model.rs`/UI добавлены действия `jump`, `prev_weapon`, `next_weapon`;
    пресеты «Классика»/«Современная» объединены в «Стандарт»; старые
    сохранённые пресеты получают новую раскладку автоматически, ручные
    (`custom`) раскладки не меняются; схема конфига остаётся v11;
  - в редакторе DOOM доступны новые действия и подсказка по стандартной
    раскладке.
- **Аудиодвижок и «Электроника СССР»:**
  - реализация мини-игры и звука **не входит в RC8**: собственный аудиодвижок
    (`Open Audio engine`) ещё разрабатывается другой сессией и не затрагивался;
  - план: оригинальные LCD-«картриджи» в духе «Электроники» (лови яйца,
    баскетбол, рыбалка и т.п.) со случайным выбором, своими звуками через
    `dsm-audio` и демонстрацией триггеров/вибрации; оригинальные графика и
    звуки (без копирования «Ну, погоди!»/Союзмультфильма). См.
    `docs/ROUNDTABLE-0.2.10-rc8.md`.
- **Документация:** `docs/ROUNDTABLE-0.2.10-rc8.md`, `LICENSE-POLICY.md`,
  README/TRUST/UPDATES/TODO, `docs/release-notes-0.2.10-beta-rc8.md`,
  `doom/README.md`, changelog rc8.

## Технические детали

- `src/about.rs` (новый): встроенные тексты (`include_str!`, release notes по
  `CARGO_PKG_VERSION`), `json(data_dir)` с версией, редакцией, copyright,
  лицензией и секциями; `src/edition.rs`: `Edition::title()`.
- `src/web.rs`: `GET /api/about` (за токеном), статический
  `/credit-splash.svg`, ассет `credit-splash.svg` в `embedded_asset`.
- `src/model.rs`: `DOOM_ACTIONS` + `jump`/`prev_weapon`/`next_weapon`,
  `doom_bindings_classic()` — новая стандартная раскладка, `clamped()` сводит
  `modern` к `classic`; `src/engine2.rs`: `DK_JUMP='/'`, `DK_PREV_WEAPON='['`,
  `DK_NEXT_WEAPON=']'`, `DOOM_KEY_ORDER`, обработка действий и тесты.
- `doom/doomgeneric`: `p_user.c` (импульс прыжка при `onground && momz==0`),
  `g_game.c` (`G_KeyDown`, фиксированные `[`/`]`), `g_game.h`, `m_controls.c`
  (дефолты `key_prevweapon`/`key_nextweapon`); `dist/doom.exe` пересобран.
- UI: `src/ui/app.js` — `SCREENS.about`, `renderAboutScreen`, `loadAbout`,
  `aboutMdToHtml`, `DOOM_ACTIONS`/`DOOM_CLASSIC`/редактор DOOM, удаление
  `sys-about-fold`; `src/ui/index.html` — пункт навигации и `#screen-about`;
  `src/ui/style.css` — блок `.about-*`/`.md-body`; `assets/credit-splash.svg`.
- `EULA.md`/`THIRD-PARTY-NOTICES.md`/`LICENSE` встраиваются в бинарник; файлы
  в репозитории остаются источниками истины.

## Проверки

- Unit: `dualsense-mouse` **271 passed, 4 ignored**; `dsm-security` **16 passed, 1 ignored**;
  STT **72 passed**, Swipe-KeyPad **65 + 2 passed**, `dsm-reporter` 11;
  `cargo check --bins` — 0 предупреждений.
- Host QA (`tests\qa\run-qa.ps1`): **227 passed, 0 failed, 0 critical** (web-ui 136/136).
- VM QA (Windows 11, `run-qa.ps1 -Vm`): **375 passed, 0 failed, 0 critical** (включая `windows-vm` 148/148).
- Ручные проверки: финальный MSI `DualSenseMouse-0.2.10-beta-rc8-x64.msi` установлен на хост поверх rc7 (`msiexec /i … /qn AUTOSTART=0 TRAYSTART=0`, exit=0); SHA-256 установленных `DualSenseMouse.exe`, `dsm-security.exe`, `doom.exe` (RC8-патч) и `doom1.wad` совпали с `dist`; `/api/bootstrap` установленного приложения: `version=0.2.10-beta-rc8`, `ui_theme=auto`, `ui_effects=auto`, `ui_effect_theme=auto`, `ui_steam_wallpaper=false`, `auto_update=false`, `update_pin_required=false`, `energy_saver=true`, `game_haptics.enabled=false`, `gyro_enabled=false`/`gyro_activation=l3`, `doom.layout=classic`; `/api/license`: `edition=direct`, `gating_enabled=false`, `source=none`; модули обновлений: app/swipe-keypad/stt/hid-driver; рабочий набор при старте 21,6 МБ (UI не выгружен). DOOM shared-memory smoke: `doom.exe` запущен, принял held/taps (движение, прыжок `/`, оружие `[`/`]`) без падения, PrintWindow-скриншот получен. Скриншоты Credit (1440×900 тёмная/светлая, 390×844 simple) проверены визуально, внешних запросов нет. `Open Audio engine` не затрагивался.
- Артефакты: `DualSenseMouse-0.2.10-beta-rc8-x64.msi`, `DualSenseMouse-0.2.10-beta-rc8-win64.zip`, `stt-0.2.3.zip`, `swipe-keypad-0.3.1.zip`, `dsmvmouse-1.0.0.zip`, `update-manifest.json` + `.sig`, `SHA256SUMS.txt`; SHA-256 и размеры — в `SHA256SUMS.txt` и GitHub Release.

## Осознанные ограничения

- Мини-игра «Электроника СССР» и звук не реализованы: ждём готовности
  аудиодвижка (`Open Audio engine`); в RC8 только план и подготовка UI.
- Оригинальные SVG-заставка владельца в репозиторий не добавлялась (файл не
  найден); используется оригинальная заглушка `assets/credit-splash.svg`.
- DOOM: правый стик поворачивает по горизонтали (вертикального обзора в
  оригинальном Doom нет); `×`-прыжок — особенность встроенного порта
  (в ванильном Doom прыжка не было); живая проверка на DualSense — за
  владельцем.
- Аудиодвижок, Steamworks/AppID, коммерческая подпись драйвера, English
  EULA/UI и живые проверки железа остаются внешними блокерами RC9–RC10.
