# HID-драйвер DSM: статус, аудит и путь к коммерческой подписи

Дата: 2026-12-26. Версия драйвера: **1.2.0 (ABI 3)** в 0.2.10-beta-rc9.6
(1.1.0 / ABI 2 — в rc9.1); аудит ниже — по базе **1.0.0**
(0.2.10-beta-rc1–rc7) и остаётся в силе.
Основание: цикл 0.2.10-beta-rc1–rc7 (rc1 — аудит, rc2 — откат `pnputil` +
health-check, rc7 — fail-closed откат, валидация INF, пауза handle движка и
проверка результата); rc9.1 — расширение Game Pad без изменения модели угроз;
rc9.6 — RumblePad 2 / HID PID 1.0 FFB и запись OEMForceFeedback в HKLM.

## 0.1. RC9.6 — драйвер 1.2.0 (ABI 3): RumblePad 2, HID PID 1.0 FFB

- **Режимы эмуляции** (`IOCTL_DSM_VMOUSE_SET_MODE` `0x00222010`,
  `GET_MODE` `0x00222014`): `0` generic (ABI 2 Game Pad TLC), `1` Logitech
  RumblePad 2 (по умолчанию в приложении). Переключение пересоздаёт VHF-девайс
  (старый handle удаляется до `VhfCreate`), при ошибке восстанавливается
  предыдущий режим; `LastStartStage` помогает диагностировать этап
  `WdfIoTargetCreate/Open → VhfCreate → VhfStart`.
- **RumblePad 2** (`driver/vmouse/dsm_pid_descriptor.h`, `g_DsmRumblepadDescriptor`,
  1375 байт): VID `046D` / PID `C218`; мышь (Report ID 1) + **Joystick TLC**
  (Usage `0x04`, Report ID 2: 12 кнопок, POV hat, 4 оси X/Y/Z/Rz по 16 бит);
  вложенный канонический блок HID PID 1.0: выходы `0x11..0x1E`, feature
  `0x11` Create New Effect (3 Б), `0x12` Block Load (4 Б), `0x13` PID Pool
  (4 Б), `0x14` PID State (2 Б), все на Usage Page `0x0F` (важно: после
  Create New Effect страница сбрасывается на Generic Desktop, поэтому перед
  каждым feature-отчётом явно выставляется `0x05 0x0F`). Все отчёты выровнены
  по байтам, Report ID уникальны; PID State input не объявляется, чтобы
  DirectInput показывал ровно 4 оси/12 кнопок/1 POV.
- **Почему INF пишет в реестр:** DirectInput8 подключает PID-маппер (pid.dll)
  только при наличии ключа
  `HKLM\SYSTEM\CurrentControlSet\Control\MediaProperties\PrivateProperties\Joystick\OEM\VID_046D&PID_C218\OEMForceFeedback`
  (`CLSID {EEC6993A-B3FD-11D2-A916-00C04FB98638}`, `CreatedBy`,
  `DIFFDEVICEATTRIBUTES` = `0,1000000,1000000`, 12 стандартных эффектов
  DirectInput с `DIEFFECTATTRIBUTES`) и `OEMName`. Без ключа DirectInput8
  возвращает `DIDC_FORCEFEEDBACK = 0` даже при корректном дескрипторе.
  Ключ создаётся секцией `[DsmVmouse_FFB_AddReg]` из `dsmvmouse.inf`.
- **Декодирование FFB** (`DsmHandlePidOutput`, `DsmEvtVhfGetFeature`,
  `DsmEvtVhfSetFeature`): Create New Effect (feature `0x11`) → выделение
  блока (Effect Block Index 1..40), Block Load (`0x12`) → EBI/статус/пул,
  Pool (`0x13`) → 0xFFFF/40/device-managed, State (`0x14`) → EBI/флаги;
  Set Effect (`0x11`), Set Constant (`0x15`), Ramp (`0x16`), Periodic (`0x14`),
  Effect Operation (`0x1A`), Block Free (`0x1B`), Device Control (`0x1C`),
  Device Gain (`0x1D`). `DSM_VMOUSE_FEEDBACK` (`GET_FEEDBACK` `0x00222018`):
  `strong` (Constant/Ramp, 0..10000 → 0..255), `weak` (Periodic), `active`,
  `sequence`. Условия (Spring/Damper/Inertia/Friction) не маппятся в вибрацию.
- **Версия/сборка:** `DriverVer = 12/25/2026,1.2.0.0`, пакет
  `dsmvmouse-1.2.0.zip`, `dsmvmouse.dll` ~73 КБ, `dsmvmouse.cat` 8 478 Б;
  ABI 3, `PING` возвращает 3; хостовые константы/тесты — `src/driver.rs`
  (`DRIVER_ABI_VERSION = 3`, `supports_feedback()`).
- **Проверка:** VM `dsmtest.exe` — **32/32 PASS** (generic ABI 3 + RumblePad 2
  DirectInput8 VID/PID `046D:C218`, 4 оси/12 кнопок/1 POV, `ffb=1`,
  ConstantForce → `strong=204`, Stop → `0`, Sine → `weak=179`, RESET, курсор);
  серийный лог — `driver/safe-zone/vm-test/last-run-serial.txt`. Ограничения:
  живой тест в старых играх и реальная вибрация на физическом геймпаде — за
  владельцем (в VM нет проброса HID/моторов).

## 0. RC9.1 — драйвер 1.1.0 (ABI 2): виртуальный HID-геймпад

- В один VHF-дескриптор добавлена вторая top-level collection **Game Pad**
  (Report ID 2: 16 кнопок, POV hat, 6 абсолютных 16-битных осей X/Y/Z/Rx/Ry/Rz;
  `struct dsm_vmouse_gamepad_input`, 16 байт) при сохранении мыши (Report ID 1).
  Windows перечисляет её как стандартный `HID-compliant game controller`, что
  даёт совместимость со старыми DirectInput8/`joyGetPosEx` играми (NFS
  Underground 2 и др.) без ViGEm/хуков/per-game хакa.
- ABI поднят до **2**; новый IOCTL `IOCTL_DSM_VMOUSE_GAMEPAD` (`0x0022200C`);
  `IOCTL_DSM_VMOUSE_RESET` отпускает кнопки мыши **и** центрирует геймпад.
  Приложение принимает ABI 1..2 (старый драйвер 1.0 продолжает работать для
  мыши; геймпад тогда недоступен и настройка безопасно игнорируется).
- `DsmSubmitGamepad` использует тот же `WDFWAITLOCK`/`Stopping`/`StartError`,
  что и `DsmSubmitInput`; ACL (`SYSTEM/Administrators/Interactive`),
  `RejectKernelModeClients`, `ProcessSharingDisabled`, `PnpLockdown=1` не
  менялись; новых сетевых/права/хуков нет.
- INF: `DriverVer = 12/25/2026,1.1.0.0`, DeviceName «DualSense Mouse Virtual HID
  (Mouse + Gamepad)»; ресурс `.rc` 1.1.0.0. Пакет — `dsmvmouse-1.1.0.zip`.
- Сборка теперь воспроизводимая: `02-build-driver.ps1` (MinGW + WDK NuGet
  UMDF 2.15, `wdk-compat/`), подпись `03-sign-package.ps1` (DLL → Inf2Cat →
  CAT). Проверено в VM (`dsmtest.exe`): PING=2, GAMEPAD IOCTL, DirectInput8
  перечисление/чтение состояния, RESET-центрирование, мышь/курсор.
- Подробности проблемы, раскладка, DirectInput vs XInput, границы и риски —
  **`docs/LEGACY-GAMEPAD.md`**. Живой тест на реальных старых играх ещё
  предстоит; XInput-only игры вне области; коммерческая/attestation-подпись —
  по-прежнему внешний блокер.

## 1. Коротко

- Драйвер — **необязательный** компонент: UMDF 2 + Virtual HID Framework,
  root-устройство `ROOT\DSMVMOUSE`, виртуальная HID-мышь (5 кнопок, X/Y ±32767,
  колесо и AC Pan, Report ID 1). Исходники: `driver/vmouse/dsmvmouse.c`,
  `driver/vmouse/dsmvmouse.inf`, общий протокол `driver/dsm_vmouse_ioctl.h`.
- Без драйвера приложение полностью работает через `SendInput`. Portable-сборка
  и установщик MSI драйвер не ставят; драйвер поставляется отдельным архивом
  `dsmvmouse-1.2.0.zip` (ранее `dsmvmouse-1.1.0.zip` / `1.0.0.zip`) и обновляется модулем `hid-driver` только если уже
  установлен (`pnputil` + UAC).
- Сейчас пакет подписан **самоподписанным тестовым сертификатом**
  `CN=DualSense Mouse Driver Development`. Обычный пользователь без
  `testsigning`/доверия сертификату установить его не сможет. Для Steam-релиза
  нужна коммерческая подпись (см. раздел 4); сертификата и доступа к Partner
  Center в репозитории нет — это внешний блокер владельца продукта.
- В rc1 исходники драйвера **не менялись**, бинарник не пересобирался: в
  окружении разработки нет WDK/Visual Studio и коммерческого сертификата,
  а менять `.c` без пересборки и проверки в VM нельзя. Аудит ниже — по коду
  и INF; предложения для rc2 перечислены в разделе 5.

## 2. Что проверено аудитом rc1 (2026-12-25)

Проверены `driver/vmouse/dsmvmouse.c` (429 строк), `dsmvmouse.inf`,
`dsm_vmouse_ioctl.h`, пользовательская сторона `src/driver.rs` (константы
IOCTL, открытие интерфейса, PING/INPUT/RESET, разбиение движения/колеса) и
скрипты `driver/safe-zone/scripts/`.

**Надёжность и память:**

- Доступ к `VhfHandle`, `VhfIoTarget`, `StartError`, `Stopping`,
  `StartInProgress` сериализован одним `WDFWAITLOCK`. `DsmSubmitInput`
  удерживает lock на время `VhfReadReportSubmit`; `DsmEvtReleaseHardware`
  под тем же lock отцепляет указатели и только затем (вне lock) вызывает
  `VhfDelete(vhfHandle, TRUE)` — новый IOCTL после отцепки видит `NULL` и не
  обращается к удаляемому хэндлу. Гонка use-after-free из 1.0.0 не
  воспроизводится по коду.
- `DsmEvtStartWorkItem` удерживает lock на весь цикл
  `WdfIoTargetCreate/Open → VhfCreate → VhfStart` и проверяет `Stopping` под
  lock. `ReleaseHardware` выставляет `Stopping = TRUE` под тем же lock, поэтому
  work item либо завершается до teardown, либо выходит без создания VHF.
  Ошибки `VhfStart` освобождают хэндл через `VhfDelete(TRUE)`; `StartError`
  выставляется всегда (в т.ч. при успехе — `STATUS_SUCCESS`/ошибка).
- Повторный вход в D0 после D0Exit: `Stopping` сбрасывается в `FALSE`, и если
  `VhfHandle == NULL` и запуск не идёт, work item ставится заново.
- Буферы запросов: `PING` требует `OutputBufferLength >= 4`, `INPUT` —
  `InputBufferLength >= sizeof(DSM_VMOUSE_INPUT)` (12 байт, `#pragma pack(1)`),
  буферы достаются через `WdfRequestRetrieve*Buffer` с тем же минимумом.
  Неизвестные IOCTL → `STATUS_INVALID_DEVICE_REQUEST`; `flags != 0` →
  `STATUS_INVALID_PARAMETER`.
- `DsmBuildReport` обнуляет отчёт, ограничивает `dx/dy` до ±32767, кнопки —
  маской `0x1F`, колесо/hwheel — ±120 (дескриптор допускает ±127); Report ID 1
  и раскладка 8 байт совпадают с дескриптором и `src/driver.rs`.
- Пользовательская сторона не пишет в память драйвера и не передаёт
  указатели: только `DeviceIoControl` с фиксированной структурой; ABI
  проверяется через `PING` (версия 1).

**Безопасность:**

- INF: `UmdfKernelModeClientPolicy = RejectKernelModeClients`,
  `UmdfHostProcessSharing = ProcessSharingDisabled`, `PnpLockdown = 1`.
- ACL устройства/интерфейса задан через `Security` (REG_SZ!):
  `D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;S-1-5-4)` — SYSTEM, Administrators,
  INTERACTIVE. Важно: это даёт полный доступ любому интерактивному
  пользователю, а не только администратору — иначе обычный процесс
  `DualSenseMouse.exe` не смог бы открыть интерфейс. Драйвер **не создаёт
  границу привилегий**: процесс того же пользователя может слать INPUT-IOCTL
  так же, как он может вызывать `SendInput`. Kernel-mode клиенты отклоняются.
- Драйвер не читает ввод, не перехватывает реальную мышь, не устанавливает
  хуки и ничего не делает без IOCTL от приложения; при античите приложение
  автоматически переключается на `SendInput`/паузу и драйвер не использует.
- UMDF-драйвер исполняется в `WUDFHost.exe` (user mode), поэтому ошибка
  драйвера не должна приводить к BSOD; отказ `WUDFHost` обрабатывается
  приложением как `driver_error` с fallback на `SendInput`.

**INF/пакет:**

- `DriverVer = 12/21/2026,1.0.0.0`, `UmdfLibraryVersion = 2.15.0`,
  зависимости `wudfrd.inf` / `vhf` (LowerFilters), `VhfMode=1`.
- Каталог `dsmvmouse.cat` подписан тестовым сертификатом; `signtool verify`
  и членство INF/DLL в каталоге проверялись ранее (см. `driver/README.md`).

**Вывод:** новых критических дефектов уровня use-after-free/гонок teardown в
rc1 не найдено. Остаточные риски и темы для rc2 — ниже.

## 3. Остаточные риски и ограничения (честно)

1. **Нет коммерческой подписи и attestation.** Пакет не устанавливается на
   чистой Windows без `testsigning`/ручного доверия. Скрипт
   `driver/safe-zone/scripts/05-sign-main-commercial.ps1` и
   `README-COMMERCIAL-CERT.md` — заготовки; сертификата нет.
2. **ACL = INTERACTIVE.** Любой процесс в интерактивном сеансе пользователя
   может открыть устройство и отправить INPUT-IOCTL. Это не повышает
   привилегии (тот же процесс может использовать `SendInput`), но означает,
   что драйвер не защищает от вредоносного ПО в сеансе пользователя.
3. **Lock удерживается во время `WdfIoTargetOpen`/`VhfCreate`/`VhfStart`.**
   Это корректно по lifetime, но IOCTL в момент старта ждут завершения
   инициализации; при медленном `WUDFHost` возможна задержка первых
   IOCTL. В rc2 — стресс-тест старта/сна/WUDFHost restart и, при
   необходимости, сужение lock до проверки состояния + отдельного объекта.
4. **Нет EvtDeviceD0Exit.** Освобождение выполняется в
   `EvtDeviceReleaseHardware`; сценарии сна/гибернации/WUDFHost restart
   требуют отдельного стресс-теста (rc2), а не только проверки вручную.
5. **Откат `pnputil` (rc2).** В rc2 добавлен безопасный откат: снимок
   `%WINDIR%\INF\oem*.inf` до установки, `pnputil /add-driver` + ожидание
   `PING` до 15 с, при неудаче — elevated `pnputil /delete-driver oemNN.inf
   /uninstall /force` для нового пакета (повторный UAC). Покрыто
   unit-тестами; **на реальном Driver Store не проверялось** (в VM QA драйвер
   не устанавливается).
6. **Виртуальная мышь видна системе и античитам.** Обхода античитов нет;
   предохранитель отключает драйвер при обнаружении известных античитов,
   но факт установленного драйвера не скрывается.
7. **Steam Input.** Steam Input может забирать DualSense через Steam и
   конфликтовать с приложением/драйвером. В Steam-сборке драйвер не должен
   ставиться автоматически; в играх с Steam Input виртуальная мышь DSM не
   нужна.

## 4. Чек-лист коммерческой подписи и Steam-релиза

Внешние шаги, которые может выполнить только владелец продукта:

1. **Сертификат Code Signing** (OV или EV; для attestation/WHQL обычно нужен
   EV) у публичного CA (Certum / DigiCert / GlobalSign / Sectigo / SSL.com)
   или в HSM/облачном хранилище ключа.
2. **Microsoft Partner Center**: регистрация, подпись `dsmvmouse.cat`
   сертификатом с Code Signing EKU (`05-sign-main-commercial.ps1`), затем
   HLK/attestation-подпись пакета для установки без `testsigning`.
3. **Проверка на чистой Windows 11** (без testsigning, Secure Boot ON):
   `pnputil /add-driver dsmvmouse.inf /install`, `devcon install`, устройство
   запускается, `HID-compliant mouse` появляется, `verify.ps1` и `dsmtest.exe`
   (10 проверок) — PASS.
4. **Стресс/надёжность (rc2):** тысячи INPUT/RESET/PING, параллельные вызовы,
   сон/пробуждение, перезапуск `WUDFHost`, удаление устройства во время ввода,
   fallback на `SendInput`, откат `pnputil`.
5. **Поставка:** драйвер остаётся отдельным опциональным zip-ассетом с явным
   предупреждением и кнопкой удаления; не входит в portable/Steam-сборку и не
   ставится MSI автоматически.
6. **Документация:** обновить `docs/TRUST.md`, `driver/README.md` и
   `docs/STEAM-LICENSE.md` после появления сертификата; убрать формулировки
   «тестовый самоподписанный» только после реальной проверки подписи.

## 5. План rc1–rc4 по драйверу

- **rc1 (сделано):** аудит кода/INF/скриптов, этот документ, фиксация
  остаточных рисков и чек-листа; бинарник 1.0.0 не менялся.
- **rc7 (сделано в user-space, драйвер 1.0.0 не пересобирался):**
  `snapshot_oem_infs` возвращает ошибку (fail-closed) — при сбое чтения
  Driver Store обновление/откат не выполняются; перед elevated-удалением INF
  проверяется (`ROOT\DSMVMOUSE`, `CatalogFile=dsmvmouse.cat`, `DriverVer`);
  движок закрывает handle драйвера на время UAC/pnputil/PING/отката
  (`Shared.driver_update` / `driver_handle_open`); после отката проверяются
  исчезновение `oemNN.inf` и PING; `parse_inf_driver_version` безопасен для
  UTF-8 BOM и не-ASCII строк; `DriverError::Abi` и подсказки Win32 (5/1167);
  `probe_driver_version` не считает сломанный драйвер здоровым; UI-тексты
  без dev-путей и «без драйвера ядра». Реальный откат на подписанном
  коммерческом пакете всё ещё требует стенда/сертификата.
- **rc2 (сделано частично):** откат `pnputil` + PING health-check в
  `src/updater.rs`, unit-тесты; бинарник 1.0.0 не менялся. Стресс-тест
  сна/пробуждения/`WUDFHost` и проверка lock остаются на rc3 (нужен стенд с
  установленным драйвером).
- **rc3:** подготовка финального пакета к коммерческой подписи (без самого
  сертификата), проверка INF/CAT на чистой VM, если сертификат появится.
- **rc4:** финальная проверка, решение о включении/исключении драйвера из
  Steam-сборки (по умолчанию — исключён), обновление документации.
