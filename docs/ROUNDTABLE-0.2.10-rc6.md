# RC6 (`0.2.10-beta-rc6`) — основной план: Xbox Wireless Controller, «Оформление» и закрытие долгов

Дата: 2026-12-25. База: `0.2.10-beta-rc5` (`ed3696c`). Статус: **выпущено** (`v0.2.10-beta-rc6`, 2026-12-25).

## 1. Цель RC6

1. Добавить поддержку **Xbox Wireless Controller последних поколений** (Xbox One /
   One S / Series X|S / Elite) **по проводу и Bluetooth**.
2. Вынести эффекты и обои Steam из «Системы → Ввод» в отдельную вкладку
   **«Оформление»** и показывать превью выбранной обложки.
3. Провести UX/UI-тест обоев с реальной картинкой из стандартной папки тем Windows
   (2 скриншота: тёмная и светлая тема + мобильный вид и вкладка «Оформление»),
   проверить перекрытия и другие QA-замеры; после теста удалить хвосты и путь.
4. Закрыть legacy-долги (6 мёртвых файлов Rust, дубли `wide()`/HKCU, мёртвые
   заглушки) и QA-долги (CDP-проверка 390 px и hit-test слоёв, синтетический
   Steam-фикстур, де-хардкод путей/версий VM-скриптов, автоочистка отчётов).

Схема настроек ядра — **v11** (без изменений), драйвер HID `1.0.0`, STT `0.2.2`,
Swipe-KeyPad `0.3.0` не пересобирались.

## 2. Xbox Wireless Controller

### 2.1. Бэкенды

- **XInput 1.4** загружается динамически (`LoadLibraryW("xinput1_4.dll")`, фолбэк
  `xinput1_3.dll` / `xinput9_1_0.dll`; `GetProcAddress`), поэтому нет жёсткой
  зависимости импорт-таблицы. Используются `XInputGetState` (слоты 0–3, опрос
  ~250 Гц), `XInputSetState` (вибрация/SOS), `XInputGetBatteryInformation` и
  `XInputGetCapabilities`. Это покрывает проводные Xbox One / One S / Series X|S /
  Elite и беспроводные геймпады, которые Windows показывает как XInput (Series X|S
  по Bluetooth).
- **Bluetooth HID-фолбэк** (`hidapi`) — для геймпадов, которые Windows отдаёт
  только как HID-геймпад (например Xbox One S по Bluetooth): gamepad-коллекция
  Microsoft (`VID 0x045E`, usage page 1 / usage 5, Bluetooth), известные PID
  (`0x02D1, 0x02DD, 0x02E0, 0x02E3, 0x02EA, 0x02FD, 0x0B00, 0x0B05, 0x0B12,
  0x0B13, 0x0B20, 0x0B22`). Разбор отчёта `0x01` (16+ байт): стики 16-бит
  (0…65535 → 0…255), триггеры 10-бит (0…1023 → 0…255), hat 1…8, кнопки; layouts:
  - Series X|S (`0x0B12/0x0B13/0x0B20`) — разреженный 15-кнопочный (A/B/X/Y,
    LB/RB, View 0x04, Menu 0x08, Guide 0x10, LS 0x20, RS 0x40, Share = байт 16
    бит 0);
  - Elite Series 2 (`0x0B00/0x0B05/0x0B22`) — компактный 10-кнопочный, Guide в
    байте 15 бит 2 на длинных отчётах (20/39 байт);
  - One S и остальные — компактный на 16-байтном отчёте, разреженный на более
    длинном.
  Вибрация/SOS — выходной отчёт `0x03` (9 байт, magnitudes 0…100, как в SDL).
- **Приоритет:** Sony HID (полный набор функций) → Xbox Bluetooth HID (если
  Windows отдаёт геймпад как HID-геймпад) → XInput (проводные и оставшиеся
  XInput-геймпады). При одновременном подключении DualSense/DualShock 4 и Xbox
  используется Sony.

### 2.2. Маппинг в общее состояние

| Xbox | `ControllerState` |
| --- | --- |
| A / B / X / Y | `cross` / `circle` / `square` / `triangle` |
| View (Back) | `create` |
| Menu (Start) | `options` |
| Guide (Xbox) | `ps` (в XInput 1.4 недоступен, есть в HID) |
| Share | `mute` (HID Series; в XInput недоступен) |
| LB / RB | `l1` / `r1` |
| LT / RT | `l2` / `r2` + цифровой порог ≥ 32 |
| LS / RS | `l3` / `r3` |
| D-pad / hat | `dpad_up/right/down/left` |
| Стики | `lx/ly/rx/ry` (0 = лево/верх, 128 = центр, 255 = право/низ) |

Транспорт и заряд: `BATTERY_TYPE_WIRED` → USB + 100% «заряжен»; alkaline/NiMH/
unknown → Bluetooth + 5/25/60/100% «разряжается» (приблизительно); если данных
батареи нет — транспорт по `XINPUT_CAPS_WIRELESS`. Тачпада и гироскопа у Xbox
нет; `ControllerKind::XboxWireless` (`xbox_wireless`, «Xbox Wireless Controller»)
добавлен в `dualsense.rs`, `feedback`/`game_feedback` для Xbox не формируют
DualSense-пакеты, `find_gamepad`/SOS работает через XInputSetState или HID 0x03.

### 2.3. UI

- Заголовок подключения, онбординг, boot-оверлей и подсказка «геймпад не
  подключён» упоминают DualSense, DualShock 4 и Xbox Wireless Controller.
- В карточке «Подключение» описание стало общим («Живое состояние геймпада…»).
- `controller_name`/`controller_kind` в `/api/bootstrap` и `/api/live` отдают
  выбранный тип; иконка/цвет статуса работают как раньше.

### 2.4. Тесты

11 unit-тестов в `src/xbox.rs`: маппинг осей/кнопок/триггеров XInput, заряд и
транспорт, фильтр HID-кандидатов, разреженный отчёт Series (включая Share),
компактный 16-байтный One S, Guide у Elite на длинном отчёте, разреженный
One S, отклонение служебных/коротких пакетов, масштаб rumble 0…100, загрузка
`xinput1_4.dll` и безопасный опрос слотов 0–3. Живая проверка на физическом
Xbox-геймпаде на хосте не выполнялась (устройства нет) — вынесено в остаток.

## 3. Вкладка «Оформление» и превью обложки

- В `SYSTEM_TABS` добавлена вкладка `look` — **«Оформление»** (между «Гироскоп»
  и «Расширения»); `sys-look-card` перенесён из `sys-look-fold` под «Вводом».
- В карточке: эффекты оформления, набор эффектов, переключатель «Обои Steam
  (локально)», подпись источника и **превью выбранной обложки**
  (`.steam-preview`, `#sys-steam-preview`).
- Превью также показывается в простом режиме (`#simple-steam-preview`,
  карточка «Оформление»); `applySteamWallpaperDom()` обновляет все
  `.steam-preview` и вызывается после отрисовки экрана «Система», чтобы
  превью появлялось и при первом открытии вкладки.
- Подзаголовок экрана «Система» обновлён под новый состав вкладок.

## 4. UX/UI-тест обоев с картинкой из стандартной папки тем Windows

**Сценарий (временный, не входит в репозиторий).** В синтетический локальный
Steam-фикстур (`DSM_TEST_HOOKS=1` + `DSM_STEAM_ROOT`) положена картинка из
стандартной папки тем Windows как `library_hero.jpg` (1 111 289 байт, JPEG);
приложение запущено с временным `DUALSENSE_MOUSE_DATA`/`CONFIG` (рабочий конфиг
хоста не тронут), включены `ui_steam_wallpaper=true`, `ui_effects=off`,
`onboarding=done`. Скриншоты и метрики сняты headless Edge через
`tests/qa/cdp-eval.ps1` (CDP, точный viewport). После теста временный Steam-фикстур,
данные приложения, скрипты и метрики удалены; путь к картинке в репозиторий не
попал.

**Скриншоты (в `%TEMP%\opencode`, не в git):**

- `rc6-wallpaper-dark.png` — 1440×900, тёмная тема, простой режим;
- `rc6-wallpaper-light.png` — 1440×900, светлая тема, простой режим;
- `rc6-wallpaper-mobile-dark.png` — 390×844, тёмная тема;
- `rc6-look-tab-dark.png` — 1440×900, «Система → Оформление» с превью.

**Замеры:**

| Сценарий | viewport | scrollWidth | обои | превью | карточки | hit-test | контраст текста |
| --- | --- | ---: | --- | --- | --- | --- | --- |
| Тёмная, простой | 1440×900 | 1430 | on, opacity 0.86 | `simple-steam-preview`, appid 4162040 | непрозрачны | card → `.app` | title 15.38, hint 8.81, conn 16.57, mode-chip 9.93 |
| Светлая, простой | 1440×900 | 1430 | on, opacity 0.50 | `simple-steam-preview`, appid 4162040 | непрозрачны | card → `.app` | title 17.77, hint 6.17, conn 15.81, mode-chip 6.32 |
| Тёмная, мобильный | 390×844 | 390 | on, opacity 0.86 | `simple-steam-preview` | непрозрачны | card → `.app` | 15.38 / 8.81 / 16.57 / 9.93 |
| Тёмная, «Оформление» | 1440×900 | 1440 | on, opacity 0.86 | `sys-steam-preview`, appid 4162040 | непрозрачны | card → `.app` | title 15.38, hint 8.17 |

- Слои: `.app` z-index 1, `#fx-over` z-index 0 (`pointer-events: none`),
  `.fx-wallpaper` `pointer-events: none`; `elementFromPoint` в центре
  переключателя темы и внутри первой видимой карточки возвращает элементы
  внутри `.app` — обои/эффекты не перехватывают клики и не перекрывают текст.
- Пиксельный анализ (Pillow): тёмная/светлая — средняя яркость 34.2 / 237.0;
  в сайдбаре (полупрозрачном) std 2.2 / 1.3 и chroma 10.1 / 10.8 — обои видны
  сквозь хром; топбар и зазоры между карточками также содержат цвет обоев.
- Визуально: сайдбар, топбар и фон между карточками показывают размытую
  картинку (горы/озеро), карточки остаются непрозрачными, заголовки/подписи
  читаемы, перекрытий нет; в «Оформлении» видно превью обложки с названием.

**Вердикт:** UX/UI-валидация пройдена; перекрытий и горизонтального
переполнения нет, контраст текста ≥ 6.17:1, обои заметны, но не мешают
интерфейсу.

## 5. Закрытие legacy-долгов

- Удалены 6 мёртвых файлов Rust (не входили в дерево модулей): `src/app.rs`,
  `src/config.rs`, `src/engine.rs`, `src/inject.rs`, `src/shared.rs`,
  `src/hid_worker.rs` (~4000 строк).
- `wide()` в `tray.rs`, `overlay.rs`, `shortcut.rs`, `tester.rs`, `updater.rs`
  сведён к `win::to_wide`; дублирующее чтение HKCU в `updater.rs` — к
  `win::reg_query_hkcu_sz`; удалены `read_hkcu_string`, дублирующие импорты.
- Удалены мёртвые заглушки `_unused` (`overlay.rs`), `_assert_handle`
  (`memtrim.rs`), `ARROW_DEADZONE_UNITS` (`engine2.rs`), `is_foreground_window`
  (`win.rs`); добавлены unit-тесты `state::try_http_begin/http_end` и
  `memtrim::memory_info`.
- CSS: удалены 7 определений неиспользуемых переменных (`--hud-amber`,
  `--pad-muted`, `--r-md`, `--surface-hover`); декоративным SVG в `index.html`
  добавлен `aria-hidden="true"` (24 из 27; 3 интерактивные схемы геймпада
  сохранили `role="group"`/`aria-label`).

## 6. Закрытие QA-долгов

- `tests/qa/cdp-eval.ps1` — переиспользуемый CDP-хелпер (PowerShell +
  `ClientWebSocket`, без Python/Node): точный viewport (`Emulation.
  setDeviceMetricsOverride`), ожидание загрузки, `PreExpression`, вычисление
  JS-метрик, PNG-скриншот.
- `suite-web-ui.ps1`: проверки `edge_cdp_mobile_390_no_horizontal_overflow`
  (`innerWidth=390`, `scrollWidth<=390`, переключатель темы в пределах экрана)
  и `edge_cdp_layers_and_wallpaper_hit_test` (hit-test, z-index, `pointer-events`,
  обои включены, превью видимо).
- Синтетический локальный Steam-фикстур (`New-QaSteamFixture` в `common.ps1`):
  создаёт `localconfig.vdf`, `appmanifest`, `library_hero.png` (>8 КБ) без
  внешних файлов; `DSM_STEAM_ROOT`
  (только при `DSM_TEST_HOOKS=1`) направляет `steam_roots()` на фикстур. QA
  проверяет реальный контракт `/api/steam/recent` (игра, имя, `library_hero.png`,
  `data:image/png;base64,`) и рендер обоев/превью в Edge (`data-steam-wallpaper="on"`,
  `data-steam-appid="4162040"`, `fx-wallpaper is-on`, превью не скрыто).
- Де-хардкод VM-скриптов: `build_app_media.py` берёт `REPO`/`VM`/`pylibs` из
  `DSM_REPO_ROOT`/`DSM_VM_DIR`/`DSM_PYLIBS` (по умолчанию — из расположения
  скрипта и `%LOCALAPPDATA%\Temp\opencode\vm`), версию — из `Cargo.toml` (или
  `DSM_VERSION`) и кладёт `version.txt` в ISO; `stage2.ps1` читает `$version`, все
  stage-скрипты используют его вместо литерала RC; `run_app_vm.py` — `DSM_VM_DIR`,
  порты из `VM_MON_PORT`/`VM_SER_PORT`.
- `run-qa.ps1`: Python ищется через `DSM_PYTHON`, стандартные per-user пути или
  `PATH`; серийный файл VM — из `DSM_VM_DIR`; автоочистка старых отчётов
  (`-KeepReports`, по умолчанию 12, текущий прогон не удаляется).
- В `suite-web-ui.ps1` добавлены RC6-проверки вкладки «Оформление» (JS/CSS),
  Xbox-текстов и Edge-рендера `sys-tab-look`/`sys-panel-look`/`sys-look-card`;
  `sys-look-fold` удалён из проверок.

## 7. Проверки RC6

- `cargo check --bins` — 0 предупреждений.
- Unit: `dualsense-mouse` **253 passed, 4 ignored** (включая 11 `xbox::tests`);
  `dsm-security` **11 passed, 1 ignored**; STT 62; `dsm-reporter` 11; Swipe 43.
- Host QA (`tests\qa\run-qa.ps1`): **199 passed, 0 failed, 0 critical** (unit 4, artifacts 27, web-ui 111, buttons-smoke 10, reporter-smoke 13, stt-smoke 34); отчёт `tests/qa/reports/qa-20261225-084702/qa-report.md`.
- VM QA (`tests\qa\run-qa.ps1 -Vm`): **347 passed, 0 failed, 0 critical** (включая `windows-vm` **147 passed, 0 failed**); отчёт `tests/qa/reports/qa-20261225-084809/qa-report.md`.
- Финальный MSI установлен на хост и проверен; детали — в release notes.

## 8. Осознанные ограничения и остаток

- Живая проверка Xbox-геймпада (USB и Bluetooth) на физическом устройстве не
  выполнялась — на хосте его нет; логика XInput/HID покрыта unit-тестами,
  `xinput1_4.dll` загружается и опрашивает слоты. Кандидат на ручную проверку
  владельцем.
- `XInputGetBatteryInformation` даёт только 4 градации заряда; у HID-фолбэка
  батарея не читается (нет в отчёте 0x01). Guide/Share недоступны через XInput.
- Приоритет Sony → Xbox HID → XInput фиксируется в момент открытия;
  автоматическое переключение между одновременно подключёнными Xbox и Sony не
  реализовано (Sony выигрывает при следующем открытии HID).
- Не входили в RC6: разбиение `web.rs::handle_inner` и крупных функций
  `updater.rs`; прод-`unwrap/expect` в STT/Swipe и общий `crates/dsm-uia`
  (вместе со следующими версиями расширений); отдельный экран DOOM; полная
  консолидация 7 блоков `prefers-reduced-motion`; попиксельный регресс
  скриншотов (хелпер скриншотов готов, эталонных diff-порогов нет).
- STT/Swipe-KeyPad и драйвер 1.0.0 не пересобирались; внешние ограничения
  (EULA/English, Steamworks, Windows Hello/WinRT, Authenticode, реальный
  `pnputil`-откат, BT/DS4 SOS живьём) сохраняются.
