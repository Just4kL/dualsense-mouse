# Just4Sense Mouse 0.2.10-beta-rc9.6 (Бета, RC9.6) — заметки к релизу

Дата: 2026-12-26. Тег: `v0.2.10-beta-rc9.6` (в обиходе `0.2.10-rc9.6`).
База: 0.2.10-beta-rc9.5. Состав: ядро/UI **0.2.10-beta-rc9.6**, голосовой
оператор **STT 0.2.6**, Swipe-KeyPad **0.3.2**, драйвер HID **1.2.0**
(ABI 3, INF 1.2.0.0). Схема настроек ядра — **v11** (новые поля добавляются
как необязательные и имеют значения по умолчанию, миграция не требуется).

RC9.6 закрывает хвосты ENG-локализации, добавляет драйверу эмуляцию старого
геймпада **Logitech RumblePad 2** с настоящей обратной связью DirectInput
(Force Feedback → вибрация физического контроллера), расширяет словари
STT/Swipe-KeyPad до 75 000 русских + 65 000 английских слов, улучшает
управление курсором и редактор макросов, измеряет производительность/RAM/CPU
и проверяет обновление в уже используемой Windows 11 VM без переустановки
Windows.

## Главное

- **ENG-локализация доведена до конца.** Аудит английского режима выявил 539
  непереведённых строк (статика и динамика, подсказки, ошибки, карточки
  «Системы», редактор макросов, «Электроника», лицензии); после исправлений
  осталось **0** русских строк в UI (документы, changelog-тексты и коды
  исключены). `src/ui/i18n.js` применяет до 3 проходов шаблонов (частично
  переведённые составные строки дорабатываются более точными правилами),
  `src/ui/i18n-en.js` ~209 КБ, подписи Canvas «Электроники» переводятся через
  `uiEn`/`uiT`. QA-проверка `rc96_english_ui_no_russian_leftovers` обходит все
  экраны/вкладки/«Электронику» в headless Edge и требует отсутствия кириллицы.
- **Драйвер 1.2.0 (ABI 3) — эмуляция Logitech RumblePad 2 и Force Feedback:**
  - новый режим эмуляции (по умолчанию `rumblepad2`, переключатель в
    «Система → Драйвер»: `Logitech RumblePad 2 (FFB, для старых игр)` /
    `Generic (16 кнопок, 6 осей)`); переключение — `IOCTL_DSM_VMOUSE_SET_MODE`
    (`0x00222010`), чтение — `GET_MODE` (`0x00222014`), обратная связь —
    `GET_FEEDBACK` (`0x00222018`, 8 байт `DSM_VMOUSE_FEEDBACK`);
  - RumblePad 2: VID `046D` / PID `C218`, top-level коллекция **Joystick**
    (Usage `0x04` — обязательна для PID-маппера DirectInput; на Game Pad
    `0x05` DirectInput не выставляет FFB), 12 кнопок, POV hat, 4 абсолютные
    16-битные оси X/Y/Z/Rz; мышь (Report ID 1) остаётся в том же VHF-устройстве
    и продолжает работать в этом режиме;
  - внутри Joystick TLC — канонический блок HID PID 1.0: выходные отчёты
    `0x11` Set Effect, `0x12` Set Envelope, `0x13` Set Condition, `0x14` Set
    Periodic, `0x15` Set Constant Force, `0x16` Set Ramp Force, `0x17`/`0x18`
    Custom Force, `0x1A` Effect Operation, `0x1B` Block Free, `0x1C` Device
    Control, `0x1D` Device Gain, `0x1E` Custom Force; feature-отчёты `0x11`
    Create New Effect, `0x12` Block Load, `0x13` PID Pool, `0x14` PID State
    (все на Usage Page `0x0F`);
  - `dsmvmouse.inf` регистрирует OEM-запись DirectInput
    `HKLM\SYSTEM\CurrentControlSet\Control\MediaProperties\PrivateProperties\Joystick\OEM\VID_046D&PID_C218`
    (`OEMName`, `OEMForceFeedback` с `CLSID {EEC6993A-B3FD-11D2-A916-00C04FB98638}`
    (pid.dll), `CreatedBy`, `Attributes` `DIFFDEVICEATTRIBUTES` и 12 эффектов
    DirectInput с `DIEFFECTATTRIBUTES`) — без неё DirectInput8 не выставляет
    `DIDC_FORCEFEEDBACK`;
  - драйвер декодирует PID-отчёты (Constant/Ramp Force → сильный мотор,
    Periodic → слабый, Device Gain, Effect Operation start/solo/stop, Block
    Free, Device Control, Create New Effect) в `DSM_VMOUSE_FEEDBACK`; хост
    опрашивает его на ~60 Гц и передаёт вибрацию на физический контроллер
    (DualSense/DualShock 4/Xbox) в Normal, Mismatch и Handoff, а также будит
    энергосбережение Eco/Deep;
  - драйвер работает независимо от `legacy_gamepad` (handle открывается и
    при выключенном виртуальном геймпаде, если выбран режим эмуляции), не
    зависит от наличия физического геймпада/профилей/паузы; при ошибке
    переключения режима восстанавливается предыдущий VHF-девайс;
  - VM-тест `dsmtest.exe` (Windows 11 24H2, установка INF + DirectInput8):
    **32/32 PASS** — generic ABI 3, RumblePad 2 (`VID 046D/PID C218`, 4 оси,
    12 кнопок, 1 POV, `ffb=1`), DirectInput-состояние/центрирование, FFB
    CreateEffect, ConstantForce → `strong=204`, Stop → `0`, Sine → `weak=179`,
    RESET, движение курсора; серийный лог — `driver/safe-zone/vm-test/last-run-serial.txt`.
- **STT 0.2.6:** hotwords до **128** коротких фраз (вместо 64) и встроенные
  команды RU/EN (громкость, окна, скриншот, рабочий стол, диспетчер задач,
  блокировка, будильник/таймер и др.); в tinyasr `MAX_PHRASES` 32 → 64 (до
  128 кандидатов в графе контекста) — короткие команды устойчивее к шуму ASR.
  75 unit-тестов; `stt-0.2.6.zip` 36 752 388 байт.
- **Swipe-KeyPad 0.3.2:** словарь расширен до **75 000 русских + 65 000
  английских слов** (`lexicon.bin` 2 418 095 байт; биграммы 19 523 RU /
  19 099 EN); обновлены `gen_lexicon.rs`, `build.ps1`, `SOURCES.md`; 65+2
  теста. (STT работает без фиксированного словаря — 75k/65k относится к
  Swipe-KeyPad.)
- **Управление курсором:** boost наклона стика — `stick_boost_strength=0.5`,
  `stick_boost_max=2.0`, `stick_boost_exp=1.6` (clamp 0–3 / 1–4 / 0.3–4):
  множитель скорости `1 + strength·scaled^exp`, ограниченный `max` — точность
  на малых отклонениях и ускорение до ×2 на полном наклоне; `strength=0`
  отключает boost (старое поведение). Покрыто unit-тестом.
- **Макросы:** `MAX_MACRO_STEPS` 64, удержание до 2000 мс, пауза до 5000 мс,
  общая длительность до 30 с (Rust + JS); в редакторе кнопки ↑/↓ для смены
  порядка шагов; «Записать заново» очищает существующие шаги и пишет макрос
  с нуля.
- **Производительность/RAM/CPU (docs/PERFORMANCE.md):** `scripts/measure-perf.ps1`
  (PowerShell 5.1, изолированный `DUALSENSE_MOUSE_DATA`, tray-режим, headless
  Edge, 3 прогона по 8 с) — простой: WS 25.99–26.14 МБ / private 6.03–6.74 МБ /
  4.7–5.9% одного ядра (0.29–0.37% системы, 29 потоков); с открытым веб-UI:
  сервис 29.75–30.17 МБ WS / 7.90–8.36 МБ private / 4.3–7.4% одного ядра
  (0.27–0.46% системы), Edge 15 процессов 816–826 МБ WS / 358–365 МБ private;
  STT `--selftest` 0.21 с, пик 45.3 МБ WS / 41.9 МБ private.
- **VM без переустановки Windows:** быстрый overlay-прогон на переиспользуемой
  `appbase.qcow2` (обновление rc9.5 → rc9.6) — **168/168 PASS** (~3 мин);
  драйверный VM-тест — **32/32 PASS**.
- **Совместимость:** установщик RC9.2–RC9.5 (Major Upgrade, `UpgradeDlg`),
  схема v11 (новые поля необязательны), иконка и `VERSIONINFO` без изменений;
  0.2.11 не начата; внешний аудиодвижок (`dsm-audio`) не подключался.

## Проверки

- Unit: ядро **284 passed / 4 ignored**, helper 16/1 ignored, reporter 11,
  Swipe-KeyPad 65+2, STT 75.
- Host QA: **255/255 PASS** (`qa-20261226-060548`, 170 с): unit 4, artifacts
  29/29, web-ui 157/157, buttons-smoke 10, reporter-smoke 13, stt-smoke 42/42,
  включая новые проверки RC9.6
  (`rc96_driver_abi3_rumblepad2_ffb_sources`, `rc96_swipe_lexicon_75k_ru_65k_en`,
  `rc96_english_ui_no_russian_leftovers`, `rc96_*` config/roundtrip,
  `stt_0_2_6_hotwords_cap_128_and_tinyasr_phrases_64`).
- VM QA (`tests/vm`, Windows 11 24H2, overlay `appbase.qcow2`,
  `DSM_OLD_MSI=RC9.5`, 167 с): обновление rc9.5 → rc9.6 и все этапы,
  **168/168 PASS** (`vm-install-security` 42 — 12 `upgrade_*` rc9.5 → rc9.6,
  `vm-app-buttons` 66, `vm-updates-pin` 35, `vm-reporter` 10, `vm-rollback` 7,
  `vm-smooth-shell` 8/8; `tests/vm/last-run-serial.txt`).
- Драйвер VM (`driver/safe-zone/vm-test`): 32/32 PASS, `FINAL RESULT: PASS`.
- Артефакты: `suite-artifacts` PASS, `release_artifacts_signatures_verify`
  PASS, `sha256sums_verify` PASS.

## Артефакты (финальные)

- `DualSenseMouse.exe` — 3 636 224 байт, SHA-256
  `52b15a82aaa61edcf02f02cca5eac85c25bdbd6bfdc382e8d7cd9c2b74632642` (+ `.sig`).
- `DualSenseMouse-0.2.10-beta-rc9.6-x64.msi` — 4 034 560 байт, SHA-256
  `888abaf29d9e94cd64a47aae5b164907b0af1872a28f67a5ddc3e37e61822fa0`.
- `DualSenseMouse-0.2.10-beta-rc9.6-win64.zip` — 3 690 840 байт, SHA-256
  `86c70599ac31676473d3d8e9080f7f43a853603f26a05557dbf2c0cfbe565f01`.
- `stt-0.2.6.zip` — 36 752 388 байт, SHA-256
  `1bedcf80687fdad62d1fd478a02f68556653df7d5944424fa7fef906749e4d5a`.
- `swipe-keypad-0.3.2.zip` — 1 443 715 байт, SHA-256
  `3fa1cfd275d626f2ef1818a1e5ad1a947bc83c8400b80bf4c00c8a808ec33334`.
- `dsmvmouse-1.2.0.zip` — 36 030 байт, SHA-256
  `7e5d41cb3a198eb0577032a8fbc9095f8d5ff8305938ddc83ad4f0ea52429a6c`.
- `update-manifest.json` — 128 210 байт, SHA-256
  `cb4a54b652383ef634fee3db65784f4df09b4b2512526ac4ba13efc0b07d4965`;
  `update-manifest.json.sig` — 384 байта, SHA-256
  `685cb09fee382106c28e4777e53bdf349bfe8ef85db7855d755f5d925fcf9998`.
- `SHA256SUMS.txt` — 649 байт, SHA-256
  `ee7a8def5937577f8f3b143ba881193aa73c3e57fd5eafaeb788434e868673b0`.

## Ограничения

- Живой тест на реальных старых играх (NFS Underground 2 и т.п.) остаётся за
  владельцем: в VM проверен путь DirectInput8/FFB, но не конкретная игра.
- Живой микрофонный тест STT 0.2.6 — за владельцем (в VM микрофона нет).
- Аудиодвижок `dsm-audio` не интегрирован: «Электроника» по-прежнему только
  испускает звуковые события.
- EXE/MSI не подписаны Authenticode; драйвер подписан тестовым
  самоподписанным сертификатом; Steamworks/живой Xbox BT — внешние блокеры
  0.3.0.
