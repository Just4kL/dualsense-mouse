# Стол переговоров RC9.1: драйвер — виртуальный HID-геймпад, ENG-версия, подготовка аудио/STT

Дата: 2026-12-25. База: `0.2.10-beta-rc9` (`1645907`, тег
`v0.2.10-beta-rc9`). Рабочая версия: **`0.2.10-beta-rc9.1`** (в обиходе
RC9.1 / `0.2.10-rc9.1`; тег при выпуске — `v0.2.10-beta-rc9.1`).
Статус: **реализация завершена, QA/релиз — заполняется по итогам прогонов**.

## 0. Вход владельца (2026-12-25)

- **Главный фокус RC9.1 — драйвер `dsmvmouse`:** полностью сосредоточиться
  на драйвере; он должен подхватывать контекст ввода старых игр (NFS
  Underground 1–2 и другие legacy-тайтлы), эмулировать геймпад так, чтобы
  игра считала его совместимым. Нужно общее решение, а не перебор/хаки под
  конкретные игры.
- **Документировать:** зачем драйвер старым играм и почему `SendInput`
  недостаточен для эмуляции геймпада/эффектов DualSense.
- **Подготовить интеграцию** с аудиодвижком (`Open Audio engine` /
  `dsm-audio`) и языковой STT-моделью — только подготовка (pre-prep),
  аудиодвижок будет добавляться позже; чужую папку не трогать.
- **ENG-версия приложения** — не откладывать, внести в работу RC9.1.
- Релиз 0.3.0 — только когда всё готово; RC9.1 остаётся в ветке 0.2.10.
- Отдельно зарегистрирована задача на **0.2.11** (стек защиты RAM/DoS и
  разбиение `app.js`) — см. `docs/ROUNDTABLE-0.2.11.md`; без общей оценки
  рисков не начинать.

## 1. Решения

### 1.1 Драйвер: HID-коллекция Game Pad (ABI 2, драйвер 1.1.0)

- **Не** ViGEmBus, **не** сторонние kernel-драйверы, **не** хуки/чтение
  памяти/обход античитов. Расширяем существующий UMDF 2 + VHF драйвер
  `driver/vmouse/dsmvmouse.c`.
- Один VHF-дескриптор с двумя top-level collections:
  - Mouse (Report ID 1) — без изменений;
  - Game Pad (Report ID 2) — 16 кнопок, POV hat, 6 абсолютных 16-битных осей
    (`X,Y,Z,Rx,Ry,Rz`, 0..65535, центр 32768). Windows показывает это как
    стандартный `HID-compliant game controller`; старые
    DirectInput/`joyGetPosEx` игры видят обычный геймпад. Logical Maximum
    65535 закодирован 4-байтным HID-элементом (`0x27 FF FF 00 00`), иначе
    Windows читает `0xFFFF` как −1 и ломает масштаб осей (найдено в VM).
- `DSM_VMOUSE_ABI_VERSION = 2` (старый ABI 1 остаётся поддерживаемым
  приложением для мыши). Новый IOCTL `IOCTL_DSM_VMOUSE_GAMEPAD`
  (`0x0022200C`, `struct dsm_vmouse_gamepad_input`, 16 байт).
  `IOCTL_DSM_VMOUSE_RESET` отпускает кнопки мыши **и** центрирует геймпад.
- Драйвер 1.1.0 (`DriverVer = 12/25/2026,1.1.0.0`, DeviceName
  «DualSense Mouse Virtual HID (Mouse + Gamepad)»), сборка —
  MinGW + WDK NuGet (UMDF 2.15) в `02-build-driver.ps1`; подпись —
  `03-sign-package.ps1` (dev-сертификат, порядок DLL → Inf2Cat → CAT).
- Подробно: `docs/LEGACY-GAMEPAD.md` (проблема, почему SendInput
  недостаточен, DirectInput vs XInput, архитектура, раскладка, границы,
  риски). Кратко в `docs/HID-DRIVER.md`.

### 1.2 Приложение: мост «физический контроллер → виртуальный геймпад»

- `src/driver.rs`: ABI 2, приём ABI 1..2, `DsmGamepadInput`,
  `send_gamepad`, `supports_gamepad`, константы кнопок/hat/осей, чистая
  функция `gamepad_from_state` (unit-тесты).
- `src/engine2.rs` / `src/inject2.rs`: `WinSink::virtual_gamepad` — отправка
  только при изменении состояния; мост активен в `Normal`/`Mismatch`/`Handoff`
  (handoff отключает только эмуляцию мыши/клавиатуры, поэтому виртуальный
  геймпад работает в полноэкранных/Steam-играх), нейтральный отчёт в
  guard/pause/passive/Doom/расширениях/tester-move, при
  `suspend`/`release_all`/потере драйвера. Ошибка IOCTL переводит мышь на
  SendInput (как раньше) и центрирует геймпад при восстановлении.
- Настройка `app.legacy_gamepad` (по умолчанию включена; аддитивное поле
  схемы v11, без миграции). Переключатель и статус — в карточке
  «Система → Драйвер». Если установлен только драйвер 1.0 (ABI 1),
  настройка безопасно игнорируется с пояснением «нужен драйвер 1.1+».
- `/api/live` и `/api/dev/state` отдают `gamepad_supported`,
  `gamepad_sends`, `gamepad_last`; QA-хук `/api/dev/driver` сбрасывает
  счётчики.
- Раскладка кнопок/осей — в `docs/LEGACY-GAMEPAD.md` (Button 1 = Cross/A и
  т.д.; X=LX, Y=LY, Z=RX, Rx=RY, Ry=L2, Rz=R2).

### 1.2.1 Исправление простого режима (по замечанию владельца, скриншот)

- В простом режиме SVG-схема геймпада выглядела кривой: в контуре корпуса был
  вырез `L138 150 H282 L314 196` (центральная часть снизу отсутствовала),
  правый стик был ниже левого (`cy=178` против `152`) и оба стика выходили за
  корпус; D-pad — 4 разрозненных квадрата.
- Исправлено в `app.js` (`gamepadSvgHtml`): полный симметричный контур
  корпуса с непрерывной центральной частью, стики `158/262 × 162` (r=26,
  зеркально, внутри корпуса), D-pad-крестовина с втулкой, выровненные
  тачпад/кнопки/PS/mute. CSS: `.ds-pad .ds-dpad-hub`. Добавлен unit-тест
  `simple_gamepad_diagram_is_symmetric_and_has_full_shell` и статическая
  QA-проверка; визуально проверено рендером в Edge (скриншот).

### 1.2.2 Исправления по замечаниям владельца после живой проверки

- **Замирание курсора/геймпада вне активного окна.** Владелец подтвердил на
  DualSense и DualShock 4: при `selection_source = cursor` («Окно под
  курсором») уход курсора на другое окно переводит watcher в `Mode::Mismatch`,
  а движок раньше в этом режиме отключал весь профильный слой — курсор
  замирал; обходной путь владельца — выбрать «Активное окно»
  (`selection_source = foreground`). Исправлено: в `Mismatch` профиль
  выбирается по окну под курсором (`main.rs`), движок (`engine2.rs`) держит
  активными движение курсора, клики мыши и системный слой; клавиатурные
  бинды, макросы, запуск, прокрутка, жесты браузера и гироскоп блокируются
  до активации окна; при входе/выходе из Mismatch удерживаемые действия
  сбрасываются. Тексты статуса обновлены (RU/EN). Unit-тест
  `mismatch_keeps_cursor_and_mouse_clicks_but_blocks_keys_launch_and_scroll`.
- **Виртуальный геймпад в полноэкранных/Steam-играх.** `Handoff` (полноэкранное
  окно или Steam-игра) раньше нейтрализовал мост геймпада. Теперь handoff
  отключает только эмуляцию мыши/клавиатуры, а мост остаётся активным в
  `Normal`/`Mismatch`/`Handoff`; unit-тест
  `legacy_gamepad_bridge_lives_in_normal_mismatch_and_handoff_only`.
- **Xbox по Bluetooth.** Приоритет бэкендов приведён к проектному:
  `Sony HID → XInput → Xbox Bluetooth HID`. Раньше `find_and_open` открывал
  Bluetooth-HID-фолбэк Xbox раньше XInput; на Windows 11 Xbox Series X|S по
  BT виден через XInput, поэтому теперь XInput проверяется до HID-фолбэка
  (фолбэк — только для геймпадов, не видимых через XInput).

### 1.3 ENG-версия приложения (в работе в RC9.1, без откладывания)

- **Решение:** язык интерфейса — настройка `app.ui_lang` (`ru` по
  умолчанию, `en` — английский; аддитивное поле схемы v11). В шапке
  добавлен переключатель **RU / EN** (`#hdr-lang-seg`), доступный на всех
  экранах; выбор сохраняется в конфиге. `document.documentElement.lang`
  меняется на `ru`/`en`.
- **Механизм:** `src/ui/i18n.js` + `src/ui/i18n-en.js` (без внешних
  зависимостей, без сети, без eval). Русская разметка/строки остаются
  источником; при `en` движок переводит текстовые узлы и атрибуты
  (`title`, `aria-label`, `placeholder`, `alt`) по словарю + regex-правилам
  и наблюдает за динамическими обновлениями DOM через `MutationObserver`.
  При переключении обратно на `ru` восстанавливаются исходные русские
  строки. Это сохраняет совместимость существующих QA-проверок (по
  умолчанию RU).
- **Объём RC9.1:** полный статический каркас приложения (навигация,
  шапка, загрузка/онбординг, основные экраны/подсказки), карточка
  драйвера/виртуального геймпада, «Электроника СССР» (кнопки, статусы,
  описания картриджей, названия), ключевые динамические статусы и
  сообщения. Словарь расширяемый; редкие длинные подсказки/серверные
  сообщения могут оставаться на русском до следующих RC (помечено как
  ENG beta в release notes). Цель 0.3.0 — 100% покрытие UI.
- **STT/аудио:** ENG-переключатель не меняет автоматически язык STT;
  связка `app.ui_lang` ↔ `stt.config.language` описана в
  `docs/AUDIO-STT-PREP.md` как следующий шаг после отдельной проверки.

### 1.4 Аудио/STT pre-prep

- Создан `docs/AUDIO-STT-PREP.md`: актуальное состояние внешнего
  `dsm-audio` (по read-only `HANDOFF.md`: v0.2.0-alpha.2, этап 4 не
  начинался), границы (чужую папку не менять), контракт звуковых событий
  «Электроники», opt-in, отказоустойчивость, связка с языковой STT-моделью
  `tinyasr` (`language=auto/ru/en`, `Jarvis`/`Джарвис`), ворота перед
  реальной интеграцией.
- Код приложения в RC9.1 **не** подключает аудиодвижок и не добавляет
  мёртвые `/api/audio/*`; `Open Audio engine` не изменялся.

### 1.5 Зарегистрировано на 0.2.11

- `docs/ROUNDTABLE-0.2.11.md`: стек защиты RAM/DoS (запросы ~100 тыс. —
  до 1 млрд/с, перехват/подмена кода в RAM, заражённая игра/майнер) и
  разбиение `app.js` на модули. **Обязательна общая оценка рисков до
  начала работ**; ничего по 0.2.11 в RC9.1 не реализуется.

## 2. Работы RC9.1

1. Драйвер: `dsm_vmouse_ioctl.h` (ABI 2, GAMEPAD IOCTL, структуры,
   константы), `dsmvmouse.c` (дескриптор Game Pad TLC, сборка/отправка
   отчёта, RESET, валидация), `dsmvmouse.inf` (1.1.0.0, имя), `.rc`
   (1.1.0.0).
2. Сборка/подпись: `02-build-driver.ps1` (реальная сборка из исходника
   через MinGW + WDK NuGet 2.15), `wdk-compat/` (UMDF `vhf.h`, SAL-шимы,
   guard-заглушка, .def), `03-sign-package.ps1` (порядок DLL → Inf2Cat →
   CAT, пакет в `vmouse\x64\Release`), `verify.ps1` — проверка.
3. VM-тест: `dsmtest.c/.exe` (ABI 2, GAMEPAD негативные/позитивные,
   DirectInput8 перечисление и чтение состояния, RESET-центрирование),
   `stage2.ps1` (логи HIDClass/GameController), `build_vm_media.py`,
   `run_vm.py --fresh`.
4. Приложение: `model.rs` (`ui_lang`, `legacy_gamepad`), `updater.rs` (BUNDLED 1.1.0, ABI-детект), `driver.rs`,
   `state.rs`, `engine2.rs`, `inject2.rs`, `web.rs`, `app.js`, `index.html`,
   `style.css`, `i18n.js`, `i18n-en.js`; исправлена SVG-схема геймпада в простом режиме
   (полный контур, симметричные стики, D-pad с втулкой).
5. Документы: `LEGACY-GAMEPAD.md`, `HID-DRIVER.md`, `AUDIO-STT-PREP.md`,
   `ROUNDTABLE-0.2.10-rc9.1.md`, `ROUNDTABLE-0.2.11.md`, release notes
   RC9.1, README/TRUST/ROLLBACK/TODO, changelog.
6. QA: unit (включая новые тесты драйвера/маппинга/i18n), host QA, VM QA
   драйвера и приложения, MSI/portable/манифест/подписи, релиз.

## 3. Критерии приёмки

- Драйвер 1.1.0 (ABI 2) собирается из исходников, подписан, `verify.ps1`
  зелёный; в VM PING=2, GAMEPAD IOCTL работают, DirectInput8 видит
  HID-геймпад с 6 осями/16 кнопками/1 POV и корректно читает тестовый
  пакет; RESET центрирует; мышь/курсор не сломаны.
- Приложение: `cargo test` зелёный (включая ABI/маппинг/i18n/конфиг и
  `simple_gamepad_diagram_is_symmetric_and_has_full_shell`); `cargo check --bins`
  без предупреждений; host QA и VM QA зелёные; переключатель RU/EN работает
  (CDP: живой DOM переводится и возвращается), переключатель виртуального
  геймпада сохраняется; простая схема геймпада симметрична и внутри корпуса.
- Документы согласованы; RC9.1 выпущен тегом `v0.2.10-beta-rc9.1`
  (0.3.0 не выпускается, пока не готовы все внешние блокеры).
- 0.2.11 зарегистрирован, но не начат до оценки рисков.

## 4. Итоги RC9.1

- [x] Сборка драйвера + подпись + `verify.ps1`: драйвер 1.1.0 (ABI 2) собран
  `02-build-driver.ps1` (MinGW + WDK 10.0.26100.6584 UMDF 2.15), подписан
  `03-sign-package.ps1` (DLL → Inf2Cat → CAT, dev-сертификат RFC3161),
  `verify.ps1` — PASS; `dsmvmouse.dll` SHA-256 `FA3909A6…9B7B0`,
  `dsmvmouse.cat` `DE2319C0…09A62`.
- [x] VM-тест драйвера (Windows 11 24H2 Enterprise Evaluation, QEMU 11.2 + WHPX,
  `testsigning` + dev-сертификат): **PASS 17/17** (`dsmtest.exe`): PING ABI=2;
  INPUT/RESET/негативные IOCTL; GAMEPAD негативные (flags, hat, короткий буфер);
  DirectInput8 (`DI8DEVCLASS_GAMECTRL`) видит геймпад
  `vidpid=0x00011209 axes=6 buttons=16 povs=1`; чтение состояния
  `X=4660 Y=22135 Z=39611 Rx=4369 Ry=8738 Rz=13107 POV=9000 b1=1 b2=0 b3=1`
  (допуск ±1); после RESET оси `32767`, POV в центре, кнопки 0; движение
  курсора подтверждено. Лог: `driver/safe-zone/vm-test/last-run-serial.txt`
  (полный серийный лог прогона; локальная ignored-папка).
- [x] Unit: ядро **277 passed / 4 ignored**, helper 16/1 ignored, STT 72,
  Swipe-KeyPad 65+2, reporter 11; ignored `release_artifacts_signatures_verify`
  — PASS. Host QA: **237/237 PASS** (`qa-20261225-203643`: unit 4,
  artifacts 27, web-ui 146/146, buttons-smoke 10, reporter-smoke 13,
  stt-smoke 37).
- [x] VM QA приложения (`tests/vm`, свежая установка RC9.1 MSI в Windows 11
  24H2 QEMU/WHPX): **PASS 147/147** (`vm-install-security` 30,
  `vm-app-buttons` 65, `vm-updates-pin` 35, `vm-reporter` 10, `vm-rollback` 7;
  `FINAL RESULT: PASS`); лог — `tests/vm/last-run-serial.txt`.
- [x] MSI/portable/манифест/подписи: `DualSenseMouse-0.2.10-beta-rc9.1-x64.msi`
  (3 792 896 байт, SHA-256 `11670396…4cd5`), `-win64.zip` (3 529 846,
  `6be39b25…9dc5`), `dsmvmouse-1.1.0.zip` (31 618), `update-manifest.json`
  (103 279 байт, `fea4025f…a1b8`) + `.sig`, `SHA256SUMS.txt`; `suite-artifacts`
  27/27 PASS, `release_artifacts_signatures_verify` PASS.
- [x] Релиз `v0.2.10-beta-rc9.1`: коммит `9a5679b`, аннотированный тег
  `v0.2.10-beta-rc9.1`, push в `origin/main`, GitHub Release с 8 ассетами
  (https://github.com/Just4kL/dualsense-mouse/releases/tag/v0.2.10-beta-rc9.1);
  суммы/размеры ассетов совпадают с `dist`.
