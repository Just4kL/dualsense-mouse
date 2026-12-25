# HID-драйвер DSM: статус, аудит и путь к коммерческой подписи

Дата: 2026-12-25. Версия драйвера: **1.1.0 (ABI 2)** в 0.2.10-beta-rc9.1;
аудит ниже — по базе **1.0.0** (0.2.10-beta-rc1–rc7) и остаётся в силе.
Основание: цикл 0.2.10-beta-rc1–rc7 (rc1 — аудит, rc2 — откат `pnputil` +
health-check, rc7 — fail-closed откат, валидация INF, пауза handle движка и
проверка результата); rc9.1 — расширение Game Pad без изменения модели угроз.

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
  `dsmvmouse-1.1.0.zip` (ранее `dsmvmouse-1.0.0.zip`) и обновляется модулем `hid-driver` только если уже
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
