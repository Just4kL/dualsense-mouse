# Стол переговоров RC9.6 — ENG, драйвер (старые игры / Rumblepad 2 / вибрация), STT 75k+65k, курсор, макросы, замеры, VM

Дата: 2026-12-26. База: `0.2.10-beta-rc9.5` (`73afdad`). Цель:
**`0.2.10-beta-rc9.6`**. Владелец ушёл спать; работаем автономно, компьютер
не выключаем, экран можно погасить. `docs/ROUNDTABLE-AUDIO-ENGINE.md` и
`C:\Open Code projects\Open Audio engine` не трогались; 0.2.11 не начата.

## 1. Итог

- **ENG-локализация:** аудит английского режима выявил 539 русских строк, после
  исправлений — **0** (динамика, карточки «Системы», батарея, обновления, Steam-
  обои, редактор DOOM, «Электроника»); QA-проверка
  `rc96_english_ui_no_russian_leftovers` проходит на расширенном состоянии QA
  (синтетические обновления, внешнее измерение батареи, раскрытая карточка DOOM).
- **Драйвер 1.2.0 / ABI 3:** эмуляция **Logitech RumblePad 2** (`VID 046D` /
  `PID C218`), канонический блок HID PID 1.0, `OEMForceFeedback` в INF; Force
  Feedback от DirectInput-игр передаётся на моторы физического геймпада. VM-тест
  драйвера — **32/32 PASS**.
- **STT 0.2.6:** hotwords до **128** фраз + **34** встроенные команды RU/EN,
  tinyasr `MAX_PHRASES` 32 → 64; 75 unit-тестов.
- **Swipe-KeyPad 0.3.2:** словарь **75 000 RU + 65 000 EN** слов
  (`lexicon.bin` 2 418 095 байт, 19 523 RU / 19 099 EN биграмм); 65+2 теста.
- **Курсор:** boost наклона стика (`stick_boost_strength=0.5`, `max=2.0`,
  `exp=1.6`) с ограничениями и unit-тестом.
- **Макросы:** до 64 шагов, удержание ≤ 2000 мс, пауза ≤ 5000 мс, макрос ≤ 30 с;
  кнопки ↑/↓ для порядка шагов, «Записать заново» очищает шаги.
- **Замеры:** `docs/PERFORMANCE.md` + `docs/performance-0.2.10-rc9.6.json`:
  трей ~26 МБ WS / ~6 МБ private, с веб-UI ~30 МБ / ~8.4 МБ, STT selftest 0.21 с
  (пик ~45 МБ).
- **VM без переустановки:** быстрый overlay-прогон на базе `appbase.qcow2`
  (обновление rc9.5 → rc9.6) — **168/168 PASS** (167 с); драйверный VM-тест 32/32.
- **Релиз:** host QA **255/255 PASS** (`qa-20261226-060548`); артефакты подписаны и проверены
  (`suite-artifacts`, `SHA256SUMS`), коммит/тег `v0.2.10-beta-rc9.6`/push/GitHub
  Release, приложение перезапущено.

## 2. ENG-локализация

- `src/ui/i18n.js`: до 3 проходов шаблонов (`translateCore`), чтобы частично
  переведённые составные строки дорабатывались более точными правилами; словарь и
  шаблоны — `src/ui/i18n-en.js` (~209 КБ), подписи Canvas «Электроники» —
  `uiEn`/`uiT` в `src/ui/electronika.js`.
- Закрыты оставшиеся категории: баннер и панель обновлений (сводка, статусы,
  «Установленная версия»/«Обновить до», «доступно обновление», «Доступны
  обновления — нажмите «Обновить всё»…»), подсказка темы («Дневной/Ночной режим
  включён»), таймер простоя («Без ввода: N мин M с»), здоровье батареи
  (рекомендации, напоминание, тренд, история измерений, удаление последнего
  измерения), заметка Steam-обоев, карточка DOOM (статусы, сохранения, кнопки),
  полная таблица управления DOOM (группы, названия кнопок, действия, aria-label
  «Действие в DOOM для …») и подсказки.
- Диагностические строки журнала (`#logs-body`, `#logs-status`) — данные, а не
  UI; в аудите исключены вместе с документами (`data-about-body`, `.md-body`,
  `.upd-changelog`, `pre`, `code`).
- QA: `rc96_english_ui_no_russian_leftovers` (headless Edge обходит все
  экраны/вкладки/«Электронику» в EN-режиме; 0 кириллицы) +
  `audit_i18n_rc96.ps1` на чистом состоянии (0).

## 3. Драйвер 1.2.0 / ABI 3 (RumblePad 2 + Force Feedback)

- **Корень проблемы FFB (найдено в VM):** (1) top-level коллекция Joystick должна
  иметь Usage `0x04` (Game Pad `0x05` DirectInput-PID-маппер отвергает);
  (2) вложенный канонический блок HID PID 1.0 + feature-отчёты, объявленные в
  дескрипторе (`0x11` Create New Effect 3 Б, `0x12` Block Load 4 Б, `0x13` Pool
  4 Б, `0x14` PID State 2 Б), с явной установкой Usage Page `0x05 0x0F` перед
  каждым; (3) INF пишет
  `HKLM\SYSTEM\CurrentControlSet\Control\MediaProperties\PrivateProperties\Joystick\OEM\VID_046D&PID_C218`
  (`OEMName`, `OEMForceFeedback` с CLSID `{EEC6993A-B3FD-11D2-A916-00C04FB98638}`,
  `CreatedBy 00 08 00 00`, `Attributes 00,00,00,00,40,42,0f,00,40,42,0f,00`, 12
  эффектов DirectInput) через `[DsmVmouse_FFB_AddReg]` — без неё DirectInput8 не
  выставляет `DIDC_FORCEFEEDBACK`.
- `driver/vmouse/dsm_pid_descriptor.h` — `g_DsmRumblepadDescriptor` (1375 Б):
  мышь (Report ID 1) + Joystick TLC (Report ID 2: 12 кнопок, POV hat, 4 оси
  X/Y/Z/Rz), выходные PID-отчёты `0x11..0x1E`, feature `0x11..0x14`.
- `dsmvmouse.c`: ABI 3, `DsmSwitchMode` (пересоздание VHF-девайса с откатом),
  декодирование PID-отчётов (Constant/Ramp → сильный мотор, Periodic → слабый,
  Device Gain, Effect Operation start/solo/stop, Block Free, Device Control,
  Create New Effect) в `DSM_VMOUSE_FEEDBACK`; `GET_FEATURE` для State/Pool/
  BlockLoad; `SET_MODE` возвращает реальный статус (диагностический хак снят).
- `dsmvmouse.inf`: `DriverVer = 12/25/2026,1.2.0.0`, `[DsmVmouse_FFB_AddReg]`,
  OEM-строки; пакет `driver/vmouse/x64/Release` (`dsmvmouse.dll` 73 360 Б,
  `dsmvmouse.cat` 8 478 Б, `dsmvmouse.inf` 6 229 Б) собран и подписан.
- Хост: `legacy_gamepad_emulation` (`rumblepad2` по умолчанию / `generic`,
  `IOCTL_DSM_VMOUSE_SET_MODE/GET_MODE 0x00222010/0x00222014`,
  `GET_FEEDBACK 0x00222018`), `feedback.rs` (`ffb_rumble`), `inject2.rs`
  (`set_gamepad_emulation`, опрос 60 Гц, нейтраль в guard/паузе/пассивном
  режиме), `driver.rs` (ABI 1..3, handle открывается и при выключенном драйвере
  мыши, если выбран геймпад; не зависит от физического геймпада/профилей/паузы),
  `web.rs` (`display.legacy_gamepad_emulation`, `display.ffb_rumble`),
  `updater.rs` (`BUNDLED_DRIVER_VERSION = "1.2.0"`, `probe_driver_version`:
  ABI 3 → 1.2.0, ABI 2 → 1.1.0, ABI 1 → 1.0.0), UI-селектор в «Система → Драйвер»
  и скриншот `docs/screenshots/driver-rumblepad.png`.
- VM-стенд `driver/safe-zone/vm-test`: `DsmTestResume` ONLOGON + `AutoLogonCount`
  в `stage2.ps1`; `dsmtest.c` (exclusive acquire, `set_mode_rumblepad2` без
  отладочных буферов/диагностики) — **32/32 PASS**, серийный лог
  `driver/safe-zone/vm-test/last-run-serial.txt` обновлён.

## 4. STT 0.2.6

- `extensions/stt`: hotwords до 128 коротких фраз, 34 встроенные команды RU/EN
  (громкость, окна, скриншот, рабочий стол, диспетчер задач, блокировка,
  будильник/таймер и др.), tinyasr `MAX_PHRASES` 32 → 64; `--selftest` 0.21 с,
  пик 45.3 МБ WS / 41.9 МБ private; 75 тестов; `stt-0.2.6.zip`.

## 5. Swipe-KeyPad 0.3.2 (75 000 RU + 65 000 EN)

- `gen_lexicon.rs`/`build.ps1` → 75 000/65 000 слов, `lexicon.bin` 2 418 095 Б
  (19 523 RU / 19 099 EN биграмм); 65+2 теста; `swipe-keypad-0.3.2.zip`.
- «75k RU + 65k EN» относится к словарю Swipe-KeyPad; STT работает без
  фиксированного словаря (у него hotwords/команды).

## 6. Курсор

- Boost наклона стика: `stick_boost_strength=0.5`, `stick_boost_max=2.0`,
  `stick_boost_exp=1.6` (clamp 0–3 / 1–4 / 0.3–4), множитель
  `1 + strength·scaled^exp`, ограничен `max`; `strength=0` — прежнее поведение;
  unit-тест и QA-дефолты.

## 7. Макросы

- `MAX_MACRO_STEPS = 64`, удержание шага ≤ 2000 мс, пауза ≤ 5000 мс, весь макрос
  ≤ 30 000 мс (Rust + JS); кнопки ↑/↓ (`macro-up`/`macro-down`) для смены порядка
  шагов; «Записать заново» начинает запись с чистого листа; unit/QA-проверки.

## 8. Замеры производительности и RAM/CPU

- `scripts/measure-perf.ps1` (PowerShell 5.1): изолированный `DUALSENSE_MOUSE_DATA`,
  tray-режим, headless Edge, 3 прогона по 8 с; отчёт `docs/PERFORMANCE.md`,
  сырые данные `docs/performance-0.2.10-rc9.6.json`.
- Итог: трей ~26 МБ WS (25.99–26.14) / 6.03–6.74 МБ private (4.7–5.9% одного ядра,
  0.29–0.37% системы, 29 потоков); с веб-UI сервис 29.75–30.17 МБ WS / 7.90–8.36 МБ
  private (4.3–7.4% одного ядра, 0.27–0.46% системы, 30 потоков) + Edge ×15
  816–826 МБ WS / 358–365 МБ private; STT `--selftest` 0.21 с, пик 45.3 МБ WS /
  41.9 МБ private. Подробности — `docs/PERFORMANCE.md`.

## 9. Уборка и VM без переустановки Windows

- Удалены устаревшие артефакты `dist` (rc9.4/rc9.5 MSI и portable zip, `stt-0.2.5.zip`,
  `swipe-keypad-0.3.1.zip`, `dsmvmouse-1.1.0.zip`), старые QA-отчёты (оставлен
  последний), временные файлы; актуальные ассеты и переиспользуемая база VM
  сохранены.
- VM QA (`tests/vm`, Windows 11 24H2): `appbase.qcow2` переиспользована, overlay-
  прогон без переустановки Windows (`DSM_OLD_MSI=RC9.5`) — **168/168 PASS** (167 с; `vm-install-security` 42 — 12 `upgrade_*` rc9.5 → rc9.6, `vm-app-buttons` 66, `vm-updates-pin` 35, `vm-reporter` 10, `vm-rollback` 7, `vm-smooth-shell` 8/8); серийный лог
  `tests/vm/last-run-serial.txt`.

## 10. Версии, доки, чейнджлог, релиз

- `Cargo.toml`/`Cargo.lock` → `0.2.10-beta-rc9.6`; STT 0.2.6, Swipe-KeyPad 0.3.2,
  драйвер 1.2.0 (INF 1.2.0.0); схема настроек v11.
- Обновлены `release/update-changelog.json` (app, stt, swipe-keypad, hid-driver),
  `README.md`, `docs/TRUST.md`, `docs/UPDATES.md`, `docs/HID-DRIVER.md`,
  `docs/LEGACY-GAMEPAD.md`, `driver/README.md`, `docs/EXTENSIONS.md`,
  `docs/ELECTRONIKA.md`, `docs/STT.md`, `docs/VOICE-OPERATOR.md`,
  `docs/SWIPE-KEYPAD.md`, `docs/TODO.md`, `tests/qa/README.md`, `tests/vm/README.md`;
  новые `docs/release-notes-0.2.10-beta-rc9.6.md`, `docs/PERFORMANCE.md`,
  `docs/performance-0.2.10-rc9.6.json`, этот стол.
- Скриншоты: `docs/screenshots/{main,gamepad,electronika,electronika-ocean,electronika-mobile,driver-rumblepad}.png`.
- Артефакты: `DualSenseMouse.exe` 3 636 224 Б (`52b15a82…2642`), MSI
  `DualSenseMouse-0.2.10-beta-rc9.6-x64.msi` 4 034 560 Б (`888abaf2…2fa0`),
  portable zip 3 690 840 Б (`86c70599…5f01`), `stt-0.2.6.zip` 36 752 388 Б
  (`1bedcf80…4d5a`), `swipe-keypad-0.3.2.zip` 1 443 715 Б (`3fa1cfd2…3334`),
  `dsmvmouse-1.2.0.zip` 36 030 Б (`7e5d41cb…9a6c`), `update-manifest.json` 128 210 Б
  (`cb4a54b6…d4965`) + `.sig` (`685cb09f…f9998`), `SHA256SUMS.txt` 649 Б
  (`ee7a8def…673b0`).

## 11. Изменения по файлам (основное)

- `src/model.rs`, `src/engine2.rs`, `src/inject2.rs`, `src/feedback.rs`,
  `src/driver.rs`, `src/hid.rs`, `src/main.rs`, `src/web.rs`, `src/updater.rs`,
  `src/state.rs` — ABI 3, RumblePad 2, FFB, boost курсора, макросы 64, версия
  драйвера 1.2.0.
- `src/ui/{i18n-en.js,i18n.js,electronika.js,app.js,style.css,index.html}` — ENG,
  макросы (↑/↓, «Записать заново»), селектор эмуляции геймпада, FFB-статус.
- `extensions/stt/*`, `extensions/swipe-keypad/*` — 0.2.6 / 0.3.2.
- `driver/vmouse/dsm_pid_descriptor.h` (новый), `dsmvmouse.c`, `dsmvmouse.inf`,
  `driver/dsm_vmouse_ioctl.h`, `driver/vmouse/x64/Release/*`,
  `driver/safe-zone/vm-test/*`.
- `tests/qa/suite-web-ui.ps1`, `tests/qa/suite-stt-smoke.ps1`,
  `tests/qa/README.md`, `tests/vm/README.md`, `scripts/measure-perf.ps1`.
- `docs/*`, `README.md`, `release/update-changelog.json`.

## 12. Проверки

- Unit: ядро **284 passed / 4 ignored**, helper 16/1 ignored, reporter 11,
  Swipe-KeyPad 65+2, STT 75.
- Host QA: **255/255 PASS** (`qa-20261226-060548`, 170 с; unit 4, artifacts 29/29, web-ui 157/157 — EN 0 остатков, roundtrip OK, buttons-smoke 10, reporter-smoke 13, stt-smoke 42/42).
- VM QA приложения (`tests/vm`, Windows 11 24H2, overlay `appbase.qcow2`, `DSM_OLD_MSI=RC9.5`, 167 с): **PASS 168/168** — `vm-install-security` 42 (12 `upgrade_*` rc9.5 → rc9.6, new main exe `52B15A82AAA6`, 6 payload SHA-256, ARP=1), `vm-app-buttons` 66, `vm-updates-pin` 35, `vm-reporter` 10, `vm-rollback` 7, `vm-smooth-shell` 8/8; `tests/vm/last-run-serial.txt` 31 134 Б.
- Драйвер VM: **32/32 PASS**, `FINAL RESULT: PASS` (`driver/safe-zone/vm-test/last-run-serial.txt`).
- Артефакты: `suite-artifacts` PASS, подписи PASS, `sha256sums_verify` PASS.

## 13. Риски/ограничения

- Живой тест на реальных старых играх (NFS Underground 2 и т.п.) и реальная
  вибрация на физическом контроллере — за владельцем: в VM проверен путь
  DirectInput8/FFB (`dsmtest.exe`), но не конкретная игра.
- Живой микрофонный тест STT 0.2.6 — за владельцем (в VM микрофона нет).
- EXE/MSI не подписаны Authenticode (подпись обновлений — RSA-3072 PSS, драйвер —
  тестовый самоподписанный сертификат); коммерческая подпись/Steamworks/живой
  Xbox BT — внешние блокеры 0.3.0.
- Внешний аудиодвижок `dsm-audio` не интегрирован; 0.2.11 не начата.

## 14. Чек-лист

- [x] 0. План и чек-лист: этот файл + запись в `docs/TODO.md`.
- [x] 1. ENG-локализация: полный аудит и перевод (0 остатков в EN-режиме).
- [x] 2.1. Драйвер: независимость от настроек/подключения (handle, режимы, guard/пауза/Handoff).
- [x] 2.2. Старые игры: DirectInput8/joyGetPosEx, оси/hat/кнопки, POV, мёртвые зоны.
- [x] 2.3. Logitech RumblePad 2 + HID PID FFB → физический контроллер; OEMForceFeedback.
- [x] 2.4. VM-проверка драйвера (32/32 PASS) и unit-тесты.
- [x] 3. STT 0.2.6 (hotwords 128, 34 команды, MAX_PHRASES 64, 75 тестов, `stt-0.2.6.zip`).
- [x] 4. Курсор: boost наклона стика, unit/QA.
- [x] 5. Макросы: 64 шага, порядок ↑/↓, «Записать заново», unit/QA.
- [x] 6. Замеры производительности и RAM/CPU (`docs/PERFORMANCE.md`).
- [x] 7. Уборка мусора (dist, отчёты, временные файлы).
- [x] 8. VM Windows 11: `appbase.qcow2` переиспользована, без переустановки (168/168 PASS, 167 с).
- [x] 9. Версии/доки/чейнджлог/скриншоты.
- [x] 10. Сборка/подписи/манифест/host QA/VM QA/коммит/тег/push/GitHub Release/перезапуск приложения.
