# Виртуальный HID-геймпад DSM для старых игр (RC9.1 → RC9.6, драйвер 1.2.0 / ABI 3)

Дата: 2026-12-26. Статус: базовый Game Pad реализован в RC9.1 (драйвер 1.1.0 /
ABI 2); в **RC9.6 (драйвер 1.2.0 / ABI 3)** добавлена эмуляция **Logitech
RumblePad 2** (VID 046D / PID C218, Joystick TLC, 12 кнопок, hat, 4 оси) с
каноническим блоком HID PID 1.0 и обратной связью DirectInput → вибрация
физического контроллера. Проверено в VM на уровне ОС/DirectInput8 (32/32 PASS);
живой тест в NFS Underground 2 и других старых играх — следующий шаг (нужен
стенд с игрой). Документ объясняет, зачем нужен драйвер, почему одного
`SendInput` недостаточно, как устроена эмуляция (Generic и RumblePad 2), FFB и
какие у неё границы.

## 1. Проблема старых игр

DualSense/DualShock 4 — современные HID-устройства с Sony-специфичным
форматом отчётов, расширенными осями/тачпадом/гироскопом и адаптивными
триггерами. Старые PC-игры (например, **NFS Underground 2**, 2004 г.)
рассчитывают на классический DirectInput/`joyGetPosEx`-геймпад: несколько
абсолютных осей, кнопки и POV-крестовина. Они:

- не знают Sony-протокол и часто неверно определяют/настраивают DualSense
  (или вообще не видят его как игровой контроллер);
- не поддерживают XInput (он появился в 2005+ и требует Xbox-совместимого
  устройства через `xinput1_4.dll`);
- не умеют использовать продвинутые функции DualSense (адаптивные
  триггеры, тачпад, гироскоп, для ряда игр — и вибрацию), если игра не
  написана под них.

`SendInput` (виртуальная мышь/клавиатура, которую DSM использует по
умолчанию) **не может** дать игре геймпад: он не создаёт HID-устройство и
не отвечает на `DirectInput8::EnumDevices(DI8DEVCLASS_GAMECTRL)`,
`joyGetPosEx` или `XInputGetState`.

## 2. Почему `SendInput` недостаточен

| Что нужно старой игре | `SendInput` | Виртуальный HID-геймпад (VHF) |
| --- | --- | --- |
| HID game controller в системе | нет: только события клавиатуры/мыши | да: отдельная TLC Game Pad (Report ID 2) |
| Абсолютные аналоговые оси | нет (только относительные dx/dy мыши) | да: 6 осей 16 бит |
| POV-крестовина/кнопки геймпада | нет | да: hat 0..7 + 16 кнопок |
| DirectInput8 / `joyGetPosEx` | устройство не перечисляется | устройство перечисляется как HID game controller |
| Игровой контекст ввода | игра видит мышь/клавиатуру, а не контроллер | игра видит контроллер, как физический |
| Обратная связь (FFB/вибрация) | канала нет | RumblePad 2 (ABI 3): HID PID 1.0 → DirectInput FFB → моторы физического контроллера |
| Независимость от фокуса/раскладки | ограничена SendInput-политикой | HID-стек доставляет ввод как от устройства |

Важно: `SendInput` остаётся основным резервным путём для мыши/клавиатуры.
Драйвер **не обязателен** для работы приложения; при его отсутствии/сбое
всё продолжает работать через `SendInput`.

### DirectInput/`joyGetPosEx` и XInput

- **DirectInput8 / `joyGetPosEx` (winmm)** перечисляют HID-устройства
  класса Game Controller. Им достаточно стандартной HID Game Pad TLC:
  оси `X/Y/Z/Rx/Ry/Rz`, `Hat Switch`, кнопки. Именно такую коллекцию
  добавляет наш драйвер. Это общее решение, а не хук под конкретную игру.
- **XInput** — отдельный API/интерфейс (`IG_`/Xbox-совместимый драйвер);
  обычное HID-устройство он не увидит. XInput-игры (играм нужен
  Xbox-контроллер) требуют другого механизма; в рамках политики проекта мы
  **не** ставим ViGEmBus и сторонние kernel-драйверы и не обходим
  античиты. Для части таких игр пользователь может использовать Steam
  Input (если игра запускается через Steam) или маппинг средств самой игры.
  Это явная граница решения, а не обещание «все игры».

## 3. Архитектура решения

### Драйвер (`dsmvmouse`, 1.2.0, ABI 3)

- UMDF 2.15 + Virtual HID Framework (VHF), root-устройство
  `ROOT\DSMVMOUSE`, интерфейс
  `{6b1f9c2e-3d4a-4c8b-9f61-2a7d5e0c8a41}` (без изменений).
- **Режим эмуляции** (`IOCTL_DSM_VMOUSE_SET_MODE` `0x00222010` /
  `GET_MODE` `0x00222014`, переключатель `app.legacy_gamepad_emulation`,
  по умолчанию `rumblepad2`): переключение пересоздаёт VHF-устройство;
  при ошибке восстанавливается предыдущий режим. Если драйвер открыт
  (`mouse_driver || legacy_gamepad`), режим и FFB работают независимо от
  `mouse_driver`/`legacy_gamepad` (мышь-бэкенд по-прежнему решает `mouse_driver`).
- **Generic (ABI 2, `generic`)** — один VHF-дескриптор с **двумя top-level
  collections** (у каждой свой Report ID):
  1. **Mouse (Report ID 1)** — без изменений с 1.0.0: 5 кнопок, X/Y
     16-бит относительные, колесо + AC Pan (8 байт).
  2. **Game Pad (Report ID 2)**: 16 кнопок, POV hat (0..7, null
     state 8 = центр), 6 абсолютных осей 16 бит (0..65535, центр 32768):
     `X, Y, Z, Rx, Ry, Rz` (16 байт). Для диапазона 0..65535 используется
     4-байтное кодирование Logical Maximum (`0x27, 0xFF, 0xFF, 0x00, 0x00`):
     2-байтная запись `0xFFFF` читается Windows HID-парсером как знаковое −1,
     из-за чего DirectInput «квантует» оси в 0/65535 (выявлено в VM).
- **Logitech RumblePad 2 (ABI 3, `rumblepad2`, по умолчанию):** VID `046D` /
  PID `C218`, две TLC: мышь (Report ID 1) и **Joystick** (Usage `0x04`,
  Report ID 2; Usage `0x05` Game Pad не подходит — PID-маппер DirectInput не
  выставляет FFB): 12 кнопок, POV hat, 4 абсолютные 16-битные оси `X, Y, Z, Rz`.
  Внутри Joystick TLC — канонический блок **HID PID 1.0**: выходные отчёты
  `0x11` Set Effect, `0x12` Set Envelope, `0x13` Set Condition, `0x14` Set
  Periodic, `0x15` Set Constant Force, `0x16` Set Ramp Force, `0x17`/`0x18`
  Custom Force, `0x1A` Effect Operation, `0x1B` Block Free, `0x1C` Device
  Control, `0x1D` Device Gain, `0x1E` Custom Force; feature-отчёты `0x11`
  Create New Effect, `0x12` Block Load, `0x13` PID Pool, `0x14` PID State (все
  на Usage Page `0x0F`). INF регистрирует `OEMName` и `OEMForceFeedback` под
  `HKLM\SYSTEM\CurrentControlSet\Control\MediaProperties\PrivateProperties\Joystick\OEM\VID_046D&PID_C218`
  (`CLSID {EEC6993A-B3FD-11D2-A916-00C04FB98638}` = pid.dll,
  `DIFFDEVICEATTRIBUTES`, 12 стандартных эффектов `DIEFFECTATTRIBUTES`) — без
  этой записи DirectInput8 не выставляет `DIDC_FORCEFEEDBACK`.
- **Обратная связь:** драйвер декодирует PID-отчёты в `DSM_VMOUSE_FEEDBACK`
  (`GET_FEEDBACK` `0x00222018`: `strong`, `weak`, `active`, `sequence`;
  Constant/Ramp Force → сильный мотор, Periodic → слабый, Device Gain,
  Effect Operation start/solo/stop, Block Free, Device Control, Create New
  Effect); хост опрашивает 60 Гц и передаёт значения в `feedback.rs` — моторы
  физического контроллера (DualSense/DualShock 4/Xbox) работают в
  Normal/Mismatch/Handoff, Eco/Deep будятся; условия (Spring/Damper/Inertia/
  Friction) намеренно не превращаются в постоянную вибрацию.
- Windows HID-класс сам делит TLC на два дочерних устройства:
  `HID-compliant mouse` и `HID-compliant game controller` (стандартный
  generic-геймпад, без Sony-специфики).
- Новый IOCTL `IOCTL_DSM_VMOUSE_GAMEPAD` (`0x0022200C`, struct
  `DSM_VMOUSE_GAMEPAD_INPUT`, 16 байт). `PING` возвращает ABI **2**.
- `IOCTL_DSM_VMOUSE_RESET` теперь отпускает кнопки мыши **и** центрирует
  геймпад (кнопки 0, hat 8, все оси 32768) — залипшие кнопки/оси исключены.
- Потокобезопасность: оба submit-пути (`DsmSubmitInput`,
  `DsmSubmitGamepad`) используют тот же `WDFWAITLOCK`, что и
  `ReleaseHardware`/`VhfDelete`; новых гонок жизненного цикла нет.
- ACL/политики INF не изменились: `Security` SDDL (SYSTEM,
  Administrators, Interactive), `RejectKernelModeClients`,
  `UmdfHostProcessSharing=ProcessSharingDisabled`, `PnpLockdown=1`.
- Сборка: `driver/safe-zone/scripts/02-build-driver.ps1` (MinGW + WDK
  NuGet 10.0.26100.6584, UMDF 2.15). Подпись:
  `03-sign-package.ps1` (dev-сертификат, testsigning) или
  `05-sign-main-commercial.ps1` (коммерческий OV/EV); для обычных Windows
  с Secure Boot нужна attestation/WHQL-подпись Microsoft — внешний блокер.

### Приложение (`src/driver.rs`, `src/inject2.rs`, `src/engine2.rs`)

- `DRIVER_ABI_VERSION = 3`, `DRIVER_ABI_MIN_VERSION = 1`: старый драйвер
  1.0 (ABI 1) продолжает работать для мыши; геймпад при этом недоступен и
  настройка безопасно игнорируется. `supports_gamepad()` проверяет ABI >= 2,
  `supports_feedback()` — ABI >= 3 (режимы эмуляции + `GET_FEEDBACK`).
- `DsmGamepadInput` (16 байт) и `DriverMouse::send_gamepad`,
  `set_gamepad_emulation(mode)` / `poll_gamepad_feedback()`;
  маппинг `gamepad_from_state(&ControllerState)` и `DsmBuildRumblepadReport`
  (12 кнопок/4 оси) — чистые функции с unit-тестами.
- Настройка `app.legacy_gamepad` (по умолчанию **включена**). В карточке
  «Система → Драйвер» есть переключатель, статус виртуального геймпада и
  пояснение. Если современная игра видит два контроллера (реальный
  DualSense + виртуальный), переключатель можно выключить.
- Мост геймпада работает, когда драйвер открыт (`mouse_driver || legacy_gamepad`;
  при выключенной мыши драйвере handle всё равно открывается для геймпада/FFB,
  а мышь-бэкенд остаётся на `mouse_driver`), ABI >= 2, режим
  `Normal`/`Mismatch`/`Handoff`, без захвата расширением,
  без tester-move, без guard/anti-cheat/pause/Doom. **Handoff** (полноэкранная
  или Steam-игра) отключает только эмуляцию мыши/клавиатуры — виртуальный
  геймпад продолжает получать состояние физического контроллера, иначе
  основная цель (старые игры) не работала бы в полноэкранном режиме.
  В `Paused`/`Passive`/`Doom`/guard`/захвате расширением/tester-move
  отправляется один нейтральный отчёт (центр), чтобы в игре ничего не
  залипло. При `suspend`, `release_all`, смене/потере драйвера геймпад
  также центрируется.
- **Mismatch (курсор над нефокусным окном):** мост геймпада остаётся
  активным; в этом же режиме движок больше не блокирует движение курсора и
  клики мыши (см. `docs/release-notes-0.2.10-beta-rc9.1.md`), поэтому
  курсор не «замирает» при уходе на другое окно.
- Отчёты отправляются только при изменении состояния (сравнение с
  последним отправленным), а не 500 раз в секунду.
- Счётчики/диагностика: `driver_gamepad_sends`, последний отправленный
  пакет в `/api/live` (`mouse_driver.gamepad_supported`,
  `gamepad_sends`, `gamepad_last`) и `/api/dev/state` (QA).

### Раскладка виртуального геймпада

| HID | Физический DualSense/DualShock/Xbox |
| --- | --- |
| Button 1 | Cross / A (`×`) |
| Button 2 | Circle / B (`○`) |
| Button 3 | Square / X (`□`) |
| Button 4 | Triangle / Y (`△`) |
| Button 5 | L1 / LB |
| Button 6 | R1 / RB |
| Button 7 | L2 / LT (digital или аналог ≥ 128) |
| Button 8 | R2 / RT (digital или аналог ≥ 128) |
| Button 9 | Create / Share / View |
| Button 10 | Options / Start / Menu |
| Button 11 | L3 |
| Button 12 | R3 |
| Button 13 | PS / Guide |
| Button 14 | Touchpad click |
| Button 15 | Mute |
| Button 16 | резерв (0) |
| Hat 0..7, 8=центр | D-pad (диагонали поддержаны; противоположные направления гасятся) |
| X | левый стик X (0..65535, центр 32768) |
| Y | левый стик Y |
| Z | правый стик X |
| Rx | правый стик Y |
| Ry | L2 (0..65535, покой 0) |
| Rz | R2 (0..65535, покой 0) |

DirectInput8 `DIJOYSTATE`: `lX/lY/lZ/lRx/lRy/lRz` — те же оси;
`rgdwPOV[0]` — 0/4500/9000/…/31500°, центр `0xFFFFFFFF`;
`rgbButtons[0..15]`. В старых играх раскладку кнопок/осей можно
переназначить в меню управления игрой.

## 4. Почему не хуки/ViGEm/подмена конкретных игр

- **Единый стандарт вместо per-game хакa:** любая DirectInput/`joyGetPosEx`
  игра видит обычный HID-геймпад; не нужно определять процесс игры,
  патчить память, перехватывать API или подменять DLL.
- **Политика безопасности:** без ViGEmBus и сторонних kernel-драйверов,
  без чтения памяти чужих процессов, без обхода античитов. Драйвер — наш
  UMDF/VHF в пользовательском режиме, с теми же ACL, что и виртуальная
  мышь; при обнаружении античита не используется.
- **Обратная связь:** в RC9.6 (драйвер 1.2.0 / ABI 3) старые игры получают
  Force Feedback через стандартный HID PID 1.0 в режиме RumblePad 2; вибрация
  эффектов передаётся на моторы физического контроллера. Адаптивные триггеры
  для старых игр и XInput-эмуляция по-прежнему вне области (см. раздел 2).

## 5. Проверка

- Unit: `protocol_constants_match_driver_header` (ABI 3, IOCTL, размеры
  структур, синхронность C-заголовка, Rust и дескриптора/INF),
  `gamepad_mapping_and_encoding` (оси, триггеры, hat, кнопки, нейтраль,
  RumblePad 2), `legacy_gamepad_keeps_driver_open_when_mouse_driver_is_off`,
  FFB-тесты (`external_ffb_rumble_drives_motors_in_normal_and_handoff_and_stops`
  и др.); ядро 284 passed / 4 ignored.
- VM (`driver/safe-zone/vm-test/dsmtest.c`, **32/32 PASS**, `last-run-serial.txt`):
  PING=3; generic ABI 3 (Get/SetMode негативные, GAMEPAD IOCTL, DirectInput8
  VID/PID 1209:0001, 6 осей/16 кнопок/1 POV, состояние, RESET) + режим
  RumblePad 2: DirectInput8 VID/PID `046D:C218`, 4 оси/12 кнопок/1 POV,
  `DIDC_FORCEFEEDBACK` (`ffb=1`), чтение состояния/центрирование, FFB
  `CreateEffect` ConstantForce → `strong=204`, `Stop` → `0`, Sine → `weak=179`,
  возврат в generic; плюс движение курсора.
- Живой тест на NFS Underground 2 и других старых играх — **ещё не
  выполнен** (нужен игровой стенд). До него статус: «проверено ядро
  HID/DirectInput в VM; игровая совместимость ожидает живого теста».
- Если установлен только драйвер 1.0 (ABI 1): `dsmtest`/UI покажут
  отсутствие поддержки геймпада; нужно обновить пакет до 1.2.0 (ABI 3,
  `dsmvmouse-1.2.0.zip`), для FFB/RumblePad 2 обязателен 1.2.0.

## 6. Установка/обновление

```powershell
# сборка (нужен извлечённый WDK NuGet, см. driver/README.md)
powershell -ExecutionPolicy Bypass -File driver\safe-zone\scripts\02-build-driver.ps1
# каталог + подпись пакета driver\vmouse\x64\Release
powershell -ExecutionPolicy Bypass -File driver\safe-zone\scripts\03-sign-package.ps1
powershell -ExecutionPolicy Bypass -File driver\safe-zone\scripts\verify.ps1
# установка/обновление (от администратора; dev-сертификат требует testsigning)
powershell -ExecutionPolicy Bypass -File driver\safe-zone\scripts\04-trust-and-install.ps1
```

После обновления драйвера перезапустите `DualSenseMouse.exe` (или
переподключите устройство через диспетчер устройств), чтобы приложение
открыло новый ABI 3. В карточке «Система → Драйвер» появятся строка
«Виртуальный геймпад», переключатель и выбор эмуляции
«Logitech RumblePad 2 (FFB, для старых игр)» / «Generic (16 кнопок, 6 осей)».
При первой установке INF создаёт ключ OEMForceFeedback для `VID_046D&PID_C218`
(раздел реестра DirectInput); удаление драйвера ключ не удаляет.

## 7. Ограничения и риски

- **XInput-only игры** не увидят HID-геймпад (см. раздел 2).
- **Дублирование контроллера:** современные игры могут перечислить и
  реальный DualSense, и виртуальный геймпад (в том числе в handoff, где
  виртуальный геймпад теперь остаётся активным для старых игр);
  переключатель `app.legacy_gamepad` выключает виртуальный. XInput-игры
  виртуальный HID-геймпад не видят и используют физический контроллер.
- **Steam Input:** при включённой desktop-раскладке/двойном маппинге
  возможен двойной ввод; отключайте лишние слои в Steam.
- **Античит:** драйвер автоматически отключается при обнаружении
  античита; это не средство обхода и не гарантирует работу в онлайн-играх
  с защитой.
- **Подпись:** тестовый сертификат требует `testsigning`; для обычных
  Windows нужна коммерческая/attestation-подпись (внешний блокер).
- **Живой тест:** реальные старые игры могут требовать конкретный
  VID/PID, 4-осевой режим, нестандартный порядок осей или иметь баги
  DirectInput; режим RumblePad 2 (`046D:C218`) выбран именно для совместимости
  со старыми играми, но живой прогон NFS U2 и др. ещё предстоит; после него
  возможна корректировка раскладки/дескриптора без изменения архитектуры.
  Реальная вибрация на физическом геймпаде в VM не проверялась (нет проброса
  HID/моторов) — проверяется владельцем на ПК.
