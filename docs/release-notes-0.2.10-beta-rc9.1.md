# Just4Sense Mouse 0.2.10-beta-rc9.1 (Бета, RC9.1) — заметки к релизу

Дата: 2026-12-25. Тег: `v0.2.10-beta-rc9.1` (в обиходе `0.2.10-rc9.1`).
База: 0.2.10-beta-rc9. Состав: ядро/UI **0.2.10-beta-rc9.1**, драйвер
HID **1.1.0** (ABI 2), голосовой оператор STT 0.2.3 (без пересборки),
Swipe-KeyPad 0.3.1 (без пересборки). Схема настроек ядра — **v11**
(аддитивные поля `ui_lang`, `legacy_gamepad`, без миграции).

RC9.1 — точечный релиз вокруг драйвера `dsmvmouse`: виртуальный
HID-геймпад для старых игр, ENG-версия интерфейса (бета), подготовка
интеграции аудиодвижка и языковой STT-модели. Релиз 0.3.0 не выпускается,
пока не закрыты внешние блокеры (живое железо, коммерческая подпись
драйвера, Steamworks и др.).

## Главное

- **Драйвер 1.1.0 (ABI 2) — виртуальный HID-геймпад для старых игр:**
  - в одном UMDF 2 + VHF устройстве `ROOT\DSMVMOUSE` теперь две
    top-level collections: мышь (Report ID 1, без изменений) и
    **Game Pad** (Report ID 2: 16 кнопок, POV hat, 6 абсолютных осей
    16 бит X/Y/Z/Rx/Ry/Rz, 0..65535 с центром 32768);
  - Windows показывает стандартный `HID-compliant game controller`:
    legacy-игры с **DirectInput8 / `joyGetPosEx`** (например,
    NFS Underground 2) видят совместимый геймпад, не требуя поддержки
    DualSense;
  - новый IOCTL `IOCTL_DSM_VMOUSE_GAMEPAD` (`0x0022200C`, структура
    16 байт); `PING` возвращает ABI 2; `RESET` отпускает кнопки мыши и
    центрирует геймпад (кнопки 0, hat 8, оси 32768);
  - потокобезопасность/ACL/INF-политики сохранены (тот же WDF wait-lock
    вокруг VHF, `RejectKernelModeClients`, `Security` SDDL);
  - сборка из исходников: `02-build-driver.ps1` (MinGW + WDK NuGet
    UMDF 2.15), `03-sign-package.ps1` (DLL → Inf2Cat → CAT), `verify.ps1`.
  - **Не ViGEm, не хуки, не чтение памяти, без обхода античитов.**
    XInput-only игры HID-геймпад не увидят (см. `docs/LEGACY-GAMEPAD.md`);
    при античите/guard/паузе/Doom геймпад нейтрализуется.
- **Мост в приложении:** `app.legacy_gamepad` (по умолчанию включён;
  переключатель и статус в «Система → Драйвер»). Физический
  DualSense/DualShock/Xbox транслируется в стандартный HID-геймпад, если
  драйвер ABI 2 активен; при старом драйвере 1.0 (ABI 1) настройка
  безопасно игнорируется, мышь продолжает работать. Отчёты отправляются
  только при изменении состояния; в guard/паузе/пассивном режиме/Doom/
  расширениях/tester-move/при сбое драйвера отправляется один нейтральный
  отчёт.
  Раскладка: Cross/A→Button 1, Circle/B→2, Square/X→3, Triangle/Y→4,
  L1/R1→5/6, L2/R2→7/8, Create→9, Options→10, L3/R3→11/12, PS→13,
  Touchpad→14, Mute→15; X=LX, Y=LY, Z=RX, Rx=RY, Ry=L2, Rz=R2.
- **ENG-версия интерфейса (бета):** в шапке переключатель **RU / EN**
  (`app.ui_lang`, по умолчанию `ru`), без перезагрузки; `src/ui/i18n.js`
  + `src/ui/i18n-en.js` переводят текстовые узлы и атрибуты
  (`title`, `aria-label`, `placeholder`, `alt`) по словарю и regex-
  правилам, наблюдают за динамическим DOM и восстанавливают русский при
  возврате. Покрыты каркас/навигация/шапка, загрузка, основные экраны и
  подсказки, карточка драйвера/геймпада, «Электроника СССР»; редкие
  длинные подсказки/серверные сообщения могут оставаться на русском до
  следующих RC (полное покрытие — цель 0.3.0).
- **Исправлен геймпад в простом режиме:** SVG-схема DualSense больше не
  «кривая» — контур корпуса замкнут без выреза снизу, стики симметричны
  (`158/262, 162`, радиус 26) и находятся внутри корпуса, D-pad собран как
  крестовина с центральной втулкой, кнопки/тачпад выровнены по центру.
- **Исправлено замирание курсора/геймпада вне активного окна:** при выборе
  «Профиль выбирается по: Окно под курсором» (`selection_source = cursor`)
  уход курсора на нефокусное окно переводил движок в `Mode::Mismatch`,
  который раньше отключал весь профильный слой (курсор, клики, стики) —
  курсор «замирал», и вернуть управление можно было только сменой настройки
  на «Активное окно». Теперь в `Mismatch` работают движение курсора, клики
  мыши и системные слоты; клавиатурные бинды, макросы, запуск, прокрутка,
  жесты и гироскоп ждут активации окна (клик мышью или Alt+Tab). Ошибка
  подтверждалась на DualSense и DualShock 4; регрессионный unit-тест
  `mismatch_keeps_cursor_and_mouse_clicks_but_blocks_keys_launch_and_scroll`.
- **Исправлен виртуальный геймпад в полноэкранных/Steam-играх:** `Handoff`
  (полноэкранная или Steam-игра) раньше нейтрализовал и мост геймпада;
  теперь handoff отключает только эмуляцию мыши/клавиатуры, а мост
  «физический контроллер → виртуальный HID-геймпад» остаётся активным в
  `Normal`/`Mismatch`/`Handoff` (и по-прежнему нейтрален в паузе,
  пассивном режиме, Doom, guard, захвате расширением, tester-move и при
  сбое драйвера). Тест
  `legacy_gamepad_bridge_lives_in_normal_mismatch_and_handoff_only`.
- **Xbox по Bluetooth:** XInput теперь пробуется раньше Bluetooth-HID-
  фолбэка (`Sony HID → XInput → Xbox Bluetooth HID`), как и было описано
  в архитектуре: Windows 11 видит Xbox Series X|S по Bluetooth как
  XInput-устройство, а прежний порядок сначала открывал HID-коллекцию и
  мог не получить валидных отчётов. HID-фолбэк остаётся для геймпадов,
  не видимых через XInput. Живая проверка именно Xbox BT — за владельцем
  (в VM нет Bluetooth-железа).
- **Подготовка аудио/STT (без интеграции):** `docs/AUDIO-STT-PREP.md` —
  состояние внешнего `dsm-audio` (read-only, v0.2.0-alpha.2, этап 4 не
  начинался), границы чужой папки, проект контракта звуковых событий
  «Электроники», opt-in/отказоустойчивость, связка `app.ui_lang` с
  языком STT (`tinyasr`, `language=auto/ru/en`). Аудиодвижок и внешняя
  папка не изменялись, мёртвые `/api/audio/*` не добавлялись.
- **0.2.11 зарегистрирован:** `docs/ROUNDTABLE-0.2.11.md` — стек защиты
  RAM/DoS (от ~100 тыс. до 1 млрд запросов/с, перехват/подмена кода) и
  разбиение `app.js`; старт только после общей оценки рисков.

## Проверки

- Unit (ядро): **277 passed / 4 ignored**, helper **16/1 ignored**, STT **72**, Swipe-KeyPad **65+2**, reporter **11**; новые тесты:
  `protocol_constants_match_driver_header` (ABI 2, IOCTL 0x0022200C,
  размеры 12/16, наличие Game Pad в C/Rust/INF, 4-байтный Logical Maximum),
  `gamepad_mapping_and_encoding` (оси/триггеры/hat/кнопки/нейтраль),
  `virtual_gamepad_bridge_sends_on_change_and_centers_on_disable`,
  `simple_gamepad_diagram_is_symmetric_and_has_full_shell`, `i18n_assets_are_embedded_and_wired`,
  поля `ui_lang`/`legacy_gamepad`, регрессии
  `mismatch_keeps_cursor_and_mouse_clicks_but_blocks_keys_launch_and_scroll` и
  `legacy_gamepad_bridge_lives_in_normal_mismatch_and_handoff_only`;
  ignored `release_artifacts_signatures_verify` — PASS.
- Host QA: **237/237 PASS** (`qa-20261225-203643`, финальные артефакты; unit 4, artifacts 27,
  web-ui **146/146**, buttons-smoke 10, reporter-smoke 13, stt-smoke 37). Новые проверки:
  `rc91_i18n_and_legacy_gamepad_ui_assets`, `rc91_driver_abi2_gamepad_sources`,
  `rc91_english_ui_switch_translates_live_dom` (CDP: EN-перевод живого DOM, возврат),
  `legacy_gamepad_default_on`, `ui_lang_default_ru`, `mouse_driver_gamepad_status_fields`.
- VM QA (драйвер, Windows 11 24H2 QEMU/WHPX, `dsmtest.exe`): **PASS 17/17** —
  PING ABI=2; INPUT/RESET/негативные IOCTL; GAMEPAD негативные проверки
  flags/hat/буфера; DirectInput8 (`DI8DEVCLASS_GAMECTRL`) видит
  `vidpid=0x00011209 axes=6 buttons=16 povs=1`; состояние
  `X=4660 Y=22135 Z=39611 Rx=4369 Ry=8738 Rz=13107 POV=9000 b1=1 b2=0 b3=1`;
  после RESET оси `32767`, POV в центре, кнопки 0; курсор сдвинулся.
  Лог: `driver/safe-zone/vm-test/last-run-serial.txt`.
- VM QA (приложение, Windows 11 24H2 QEMU/WHPX, свежая установка MSI): **PASS 147/147**
  (`vm-install-security` 30, `vm-app-buttons` 65, `vm-updates-pin` 35,
  `vm-reporter` 10, `vm-rollback` 7; `FINAL RESULT: PASS`); серийный лог —
  `tests/vm/last-run-serial.txt`.
- Артефакты: `DualSenseMouse-0.2.10-beta-rc9.1-x64.msi` (3 792 896 байт),
  `-win64.zip` (3 529 846), `dsmvmouse-1.1.0.zip` (31 618), `stt-0.2.3.zip`,
  `swipe-keypad-0.3.1.zip`, `update-manifest.json` (103 279 байт; +`.sig` 384 байта),
  `SHA256SUMS.txt`; подписи `DualSenseMouse.exe.sig`/`dsm-security.sig` (RSA-3072 PSS,
  `release_artifacts_signatures_verify` и `suite-artifacts` 27/27 — PASS).

## Ограничения

- Виртуальный геймпад проверен на уровне ОС/DirectInput8 в тестовой VM;
  **живой тест на NFS Underground 2 и других старых играх ещё не
  выполнен** — возможна корректировка раскладки после теста.
- XInput-only игры не видят HID-геймпад; для них нужны собственные
  средства игры/Steam Input, без ViGEm/хаков.
- Драйвер подписан тестовым сертификатом (нужен `testsigning`); для
  обычных Windows с Secure Boot необходима коммерческая/attestation-
  подпись Microsoft.
- Современные игры могут увидеть и реальный DualSense, и виртуальный
  геймпад — переключатель `legacy_gamepad` отключает второй.
- ENG-локализация — бета: часть длинных подсказок/сообщений сервера
  остаётся на русском до следующих RC.
- Xbox по Bluetooth: порядок бэкендов исправлен (XInput раньше HID-фолбэка);
  живое подтверждение на Xbox-геймпаде владельца ещё требуется (в тестовой
  VM нет Bluetooth-адаптера/геймпада).

## Хэши и артефакты

- `DualSenseMouse-0.2.10-beta-rc9.1-x64.msi` — 3 792 896 байт,
  SHA-256 `116703965975447277ce5a1eb9e1f269f0ac9e8b189a4d9f3ca0f235dd344cd5`
- `DualSenseMouse-0.2.10-beta-rc9.1-win64.zip` — 3 529 846 байт,
  SHA-256 `6be39b2539e017468db2e32e6ee5ecd3067fd0592856fca6de82066cc6579dc5`
- `dsmvmouse-1.1.0.zip` — 31 618 байт,
  SHA-256 `4e999b0353309afd29a6e47d5c948eb4a3b260caa25edf3b0b5939037e337a14`
- `stt-0.2.3.zip` — 36 729 302 байт (без изменений);
  `swipe-keypad-0.3.1.zip` — 1 266 234 байта (без изменений).
- `update-manifest.json` — 103 279 байт, SHA-256
  `fea4025faa9b9b1e2594d8cd504eaf80e0b0ac8cc7b0db5097ff7bdf1b87a1b8`;
  `update-manifest.json.sig` — 384 байта, SHA-256
  `bfa30bcb15010049af02e749fadb4d312eaed4cd05c396312c0a78ca2f7f1e86`.
- Подписанный драйвер в `driver/vmouse/x64/Release`: `dsmvmouse.dll`
  SHA-256 `FA3909A6BBA906B3B5DFB7AACEF1FA686C1B8EF28953DA11BAC30E540DA9B7B0`,
  `dsmvmouse.cat` SHA-256 `DE2319C0DBA9DD9F7F332796B830FFB40D4F3E2B5E8BD0E1F2D520F9EAD09A62`
  (dev-сертификат `CN=DualSense Mouse Driver Development`, RFC3161).
- `DualSenseMouse.exe` — 3 298 816 байт, SHA-256
  `e2db8dad8ebe5f5fcbe55e1bcbafad0ba38cd4220a12d0825b328974b99de4c3`;
  `dsm-security.exe` SHA-256 `60a6879e9f29f5c881f43f1cd26fb3ecaf2917bfad63ccb62654ea106046f075`
  (оба exe и `.sig` входят в MSI/portable; `SHA256SUMS.txt` — в dist).
