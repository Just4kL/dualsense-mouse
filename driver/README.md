# Драйвер виртуальной мыши и HID-геймпада DSM (UMDF 2 + Virtual HID Framework)

**Статус: версия 1.2.0 (ABI 3) — виртуальная мышь + виртуальный HID-геймпад
для старых игр (Generic / Logitech RumblePad 2 + HID PID 1.0 Force Feedback).**
Исходник собирается в реальный UMDF 2 + VHF драйвер;
подписанный пакет лежит в `vmouse\x64\Release\`** (`dsmvmouse.inf`,
`dsmvmouse.dll`, `dsmvmouse.cat`). Подпись — Authenticode SHA-256 с
RFC3161-таймстемпом, тем же самоподписанным сертификатом разработчика из
`safe-zone\certs\` (Windows показывает `Valid` в контексте текущего
пользователя). Для установки на другой машине/в системе нужно доверять корню
(см. `safe-zone\scripts\04-trust-and-install.ps1`). Без установленного драйвера
DualSense Mouse полностью работает через `SendInput`, как раньше.

> **Зачем геймпад и почему не SendInput:** `docs/LEGACY-GAMEPAD.md`.
> Аудит 1.0.0, остаточные риски и чек-лист коммерческой
> подписи/attestation для Steam-релиза — `docs/HID-DRIVER.md`.

**Что нового в 1.2.0 (RC9.6, ABI 3):** режим эмуляции **Logitech RumblePad 2**
(VID `046D` / PID `C218`, Joystick TLC Usage `0x04`, 12 кнопок, POV hat, 4 оси;
дескриптор в `vmouse/dsm_pid_descriptor.h`, 1375 байт) с каноническим блоком
**HID PID 1.0** (выходы `0x11..0x1E`, feature `0x11` Create New Effect, `0x12`
Block Load, `0x13` Pool, `0x14` PID State) и обратной связью DirectInput →
`DSM_VMOUSE_FEEDBACK`. Новые IOCTL `SET_MODE` (`0x00222010`), `GET_MODE`
(`0x00222014`), `GET_FEEDBACK` (`0x00222018`), `PING` → ABI 3. INF добавляет
`[DsmVmouse_FFB_AddReg]`: `OEMName` и `OEMForceFeedback` для
`VID_046D&PID_C218` (CLSID pid.dll `{EEC6993A-B3FD-11D2-A916-00C04FB98638}`,
`DIFFDEVICEATTRIBUTES` и 12 эффектов DirectInput) — без этой записи
DirectInput8 не выставляет `DIDC_FORCEFEEDBACK`. Переключение режима пересоздаёт
VHF-девайс и при ошибке возвращает предыдущий. Мышь (Report ID 1) и ACL
сохранены.

**Что нового в 1.1.0 (RC9.1):** в тот же VHF-дескриптор добавлена HID
Game Pad TLC (Report ID 2: 16 кнопок, POV hat, 6 абсолютных осей 16 бит);
новый IOCTL `IOCTL_DSM_VMOUSE_GAMEPAD` (`0x0022200C`), `PING` → ABI 2,
`RESET` центрирует и мышь, и геймпад. Мышь (Report ID 1) и ACL/INF-политики
не изменились; жизненный цикл VHF остаётся под тем же `WDFWAITLOCK`.

**Что было исправлено в 1.0.0:** критическая гонка use-after-free хэндла VHF
между `DsmSubmitInput` и `DsmEvtReleaseHardware`, гонка work item запуска VHF с
освобождением ресурсов, несинхронизированный `StartError`, а также ACL
устройства и политика kernel-mode клиентов в INF (подробности ниже).

## Состав

| Файл | Назначение |
| --- | --- |
| `dsm_vmouse_ioctl.h` | Общий протокол user-mode ↔ драйвер: GUID интерфейса, IOCTL-коды (`PING`/`INPUT`/`RESET`/`GAMEPAD`/`SET_MODE`/`GET_MODE`/`GET_FEEDBACK`), `DSM_VMOUSE_INPUT` (12 байт), `DSM_VMOUSE_GAMEPAD_INPUT` (16 байт), `DSM_VMOUSE_FEEDBACK` (8 байт), режимы эмуляции, константы hat/осей; ABI 3. Должен совпадать с `src/driver.rs` (unit-тест `protocol_constants_match_driver_header`). |
| `vmouse/dsmvmouse.c` | UMDF 2 драйвер + VHF: виртуальная HID-мышь (Report ID 1) и геймпад (Report ID 2: Generic 16 кнопок/6 осей или RumblePad 2 12 кнопок/4 оси + HID PID FFB); 7 IOCTL, декодирование PID-отчётов в `DSM_VMOUSE_FEEDBACK`. Жизненный цикл VHF — WDF wait-lock. |
| `vmouse/dsm_pid_descriptor.h` | HID-дескриптор режима RumblePad 2 (1375 байт): мышь + Joystick TLC + блок HID PID 1.0. |
| `vmouse/dsmvmouse.inf` | INF root-устройства `ROOT\DSMVMOUSE` (класс System, UMDF 2.15, `LowerFilters=vhf`, `VhfMode=1`, `Security` ACL, `RejectKernelModeClients`), `DriverVer = 12/25/2026,1.2.0.0`; `[DsmVmouse_FFB_AddReg]` — OEMForceFeedback для `VID_046D&PID_C218`. |
| `vmouse/x64/Release/` | Готовый подписанный пакет 1.2.0: `dsmvmouse.inf`, `dsmvmouse.dll` (собран из `vmouse\dsmvmouse.c`, импортирует `VhfUm.DLL`, экспортирует `FxDriverEntryUm`), `dsmvmouse.cat`. |
| `install.ps1` / `uninstall.ps1` | Установка/удаление из консоли администратора (через `pnputil`/`devcon`). |
| `safe-zone/` | Сертификаты, `signtool`/`Inf2Cat`/`devcon`, скрипты сборки/подписи/проверки, VM-тест, `wdk-compat/` (MinGW-сборка). |

## Что делает драйвер

- Создаёт root-перечисляемое устройство `ROOT\DSMVMOUSE` с интерфейсом
  `{6b1f9c2e-3d4a-4c8b-9f61-2a7d5e0c8a41}`.
- Через `VhfCreate`/`VhfStart` регистрирует VHF-дескриптор по выбранному
  режиму (`SET_MODE`, пересоздаёт девайс):
  - **Generic (ABI 2)**: **Mouse** (Report ID 1: 5 кнопок, относительные X/Y
    ±32767, колесо и AC Pan) + **Game Pad** (Report ID 2: 16 кнопок, POV hat,
    6 абсолютных 16-битных осей X/Y/Z/Rx/Ry/Rz);
  - **RumblePad 2 (ABI 3, по умолчанию в приложении)**: мышь (Report ID 1) +
    **Joystick** (Usage `0x04`, Report ID 2: 12 кнопок, POV hat, 4 оси
    X/Y/Z/Rz) с вложенным блоком **HID PID 1.0** (FFB). `OEMForceFeedback`
    для `VID_046D&PID_C218` из INF позволяет DirectInput8 включить
    `DIDC_FORCEFEEDBACK` и присылать эффекты; драйвер декодирует их в
    `DSM_VMOUSE_FEEDBACK` (`strong`/`weak`/`active`/`sequence`).
- IOCTL (см. `dsm_vmouse_ioctl.h`):
  - `IOCTL_DSM_VMOUSE_PING` (`0x00222000`) — возвращает `u32` версию ABI (`3`);
  - `IOCTL_DSM_VMOUSE_INPUT` (`0x00222004`) — 12-байтовая
    `DSM_VMOUSE_INPUT` → HID mouse report (8 байт);
  - `IOCTL_DSM_VMOUSE_GAMEPAD` (`0x0022200C`) — 16-байтовая
    `DSM_VMOUSE_GAMEPAD_INPUT` → HID Game Pad (16 байт, generic) или
    RumblePad 2 (12 байт) report;
  - `IOCTL_DSM_VMOUSE_RESET` (`0x00222008`) — отпускает кнопки мыши, центрирует
    геймпад (кнопки 0, hat 8, оси 32768) и останавливает FFB;
  - `IOCTL_DSM_VMOUSE_SET_MODE` (`0x00222010`) / `GET_MODE` (`0x00222014`) —
    выбор/чтение режима эмуляции (`0` generic, `1` RumblePad 2);
  - `IOCTL_DSM_VMOUSE_GET_FEEDBACK` (`0x00222018`) — 8-байтовая
    `DSM_VMOUSE_FEEDBACK` (сила моторов, активность, sequence).
- Драйвер пассивен: без открытого интерфейса и IOCTL от `DualSenseMouse.exe` он
  ничего не делает, реальную мышь/геймпад не перехватывает и хуков не ставит.

## Исправления безопасности в этой версии

- **Use-after-free `VhfHandle` (критическая).** Раньше `DsmSubmitInput` вызывал
  `VhfReadReportSubmit` под спинлоком, а `DsmEvtReleaseHardware` вызывал
  `VhfDelete` и обнулял `VhfHandle` без блокировки — IOCTL мог обратиться к уже
  освобождённому хэндлу. Теперь `VhfHandle`, `VhfIoTarget`, `StartError` и
  флаги `Stopping`/`StartInProgress` защищены `WDFWAITLOCK`: `DsmSubmitInput`
  и `DsmEvtReleaseHardware` используют один и тот же lock, `ReleaseHardware`
  сначала отцепляет хэндл под lock и только затем вызывает `VhfDelete(TRUE)`.
- **Гонка work item запуска VHF с release.** `DsmEvtStartWorkItem` удерживает
  тот же lock на всё время `WdfIoTargetCreate/Open` + `VhfCreate/Start` и
  проверяет `Stopping`; `ReleaseHardware` выставляет `Stopping = TRUE` под
  lock, поэтому work item либо завершается до освобождения (и его хэндл будет
  удалён), либо видит `Stopping` и не создаёт VHF вовсе. Утечка/создание VHF
  после teardown невозможны.
- **`StartError`.** Инициализируется `STATUS_DEVICE_NOT_READY` (а не
  `STATUS_PENDING`), читается/пишется только под lock.
- **ACL устройства и клиенты.** В INF добавлен `Security` SDDL
  `D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;S-1-5-4)` (SYSTEM, администраторы,
  интерактивные пользователи; S-1-5-4 — полный SID) с типом **REG_SZ
  (`0x00000000`)** и `UmdfKernelModeClientPolicy = RejectKernelModeClients`
  (раньше был `AllowKernelModeClients`). Важно: `0x00010000` (REG_MULTI_SZ)
  или алиас `IU` в `Security` приводят к `pnputil` error 0xE0000209
  (`SPAPI_E_INVALID_REG_PROPERTY`) — проверено в VM.
- **Подпись.** Пакет `vmouse\x64\Release` подписан тем же сертификатом
  `CN=DualSense Mouse Driver Development` (отпечаток
  `D0BE5DB7E642C3FFE7A45F1651757B032515AC18`), что и пакет в `safe-zone`.
  `signtool verify /pa` и проверка членства в каталоге для INF и DLL проходят;
  `Get-AuthenticodeSignature` показывает `Valid` для DLL и CAT.
- **Для распространения без testsigning.** UMDF-пакет можно подписать обычным
  коммерческим code-signing сертификатом (OV/IV, не обязательно EV) — скрипт
  `safe-zone\scripts\05-sign-main-commercial.ps1`, инструкция в
  `safe-zone\README-COMMERCIAL-CERT.md`. Attestation/WHQL требуют EV-сертификат
  и Partner Center; Windows Server / S mode / Windows Update — только через
  них.
- **Проверено в VM.** Пакет 1.2.0 (ABI 3) установлен и проверен в Windows 11
  24H2 Enterprise Evaluation (QEMU + WHPX, testsigning + самоподписанный
  сертификат): устройство `DualSense Mouse Virtual HID (Mouse + Gamepad)`
  запускается, все **32/32** проверок `dsmtest.exe` — **PASS**:
  PING ABI=3; generic (Get/SetMode негативные, GAMEPAD/INPUT/RESET, DirectInput8
  `vidpid=0x00011209`, 6 осей/16 кнопок/1 POV, состояние, центрирование);
  RumblePad 2 (DirectInput8 `vidpid=0xC218046D`, 4 оси/12 кнопок/1 POV,
  `ffb=1`/`DIDC_FORCEFEEDBACK`, CreateEffect ConstantForce → `strong=204`,
  Stop → `0`, Sine → `weak=179`, состояние/центрирование); возврат в generic;
  движение курсора. См. `safe-zone\vm-test\last-run-serial.txt`.

Проверка:

```powershell
powershell -ExecutionPolicy Bypass -File driver\safe-zone\scripts\verify.ps1
```

## Требования для сборки

### Быстрая сборка без Visual Studio (MinGW + WDK NuGet) — рекомендуется

1. Скачайте NuGet-пакет `Microsoft.Windows.WDK.x64` версии `10.0.26100.6584`
   (`https://www.nuget.org/api/v2/package/Microsoft.Windows.WDK.x64/10.0.26100.6584`),
   распакуйте как zip: нужна папка `c` (внутри `Include\wdf\umdf\2.15`,
   `Lib\wdf\umdf\x64\2.15`, `Lib\10.0.26100.0\um\x64\VhfUm.lib`). Укажите её
   в переменной `DSM_WDK_ROOT` или положите в
   `driver\safe-zone\tools\wdk\c` / `%TEMP%\opencode\wdk_extract\c`.
2. Нужен MinGW-w64 (gcc/ar/windres/objdump) — путь ищется в WinGet-пакете
   `BrechtSanders.WinLibs.POSIX.UCRT_*` или задаётся `DSM_MINGW_BIN`.
3. Сборка/подпись/проверка:

```powershell
powershell -ExecutionPolicy Bypass -File driver\safe-zone\scripts\02-build-driver.ps1
powershell -ExecutionPolicy Bypass -File driver\safe-zone\scripts\03-sign-package.ps1
powershell -ExecutionPolicy Bypass -File driver\safe-zone\scripts\verify.ps1
```

`02-build-driver.ps1` компилирует `driver\vmouse\dsmvmouse.c`, использует
`driver\safe-zone\wdk-compat\` (UMDF-объявления `vhf.h`, SAL-шимы, guard-заглушка,
`.def` с `FxDriverEntryUm`) и патчит несовместимые с GCC заголовки WDF во временной
копии; `03-sign-package.ps1` собирает `driver\vmouse\x64\Release` (DLL → Inf2Cat →
CAT, подпись dev-сертификатом). Для коммерческой подписи — `05-sign-main-commercial.ps1`.
VM-тест: `driver\safe-zone\vm-test\README.md` (`dsmtest.exe` проверяет ABI 2,
GAMEPAD IOCTL, DirectInput8-перечисление/состояние, RESET и мышь).

### Visual Studio + WDK (альтернатива)

- Windows 10/11 x64, Visual Studio 2022 с рабочей нагрузкой «Разработка
  драйверов Windows» (C++), **WDK 10.0.26100** или новее.
- Шаблон проекта: **User Mode Driver, Empty (UMDF 2)** (C), платформа x64.

### Шаги сборки в Visual Studio

1. Создайте пустой UMDF 2 проект C (`dsmvmouse`).
2. Добавьте в проект `vmouse/dsmvmouse.c` и укажите каталог `driver` в
   Additional Include Directories (для `dsm_vmouse_ioctl.h`).
3. Свойства проекта (Configuration Properties → Driver):
   - **Driver Type / UMDF Version**: UMDF 2.15 (или 2.x, доступную в WDK);
   - **UMDF File Object Policy**: `AllowNullAndUnknownFileObjects`;
   - **Kernel Mode Client Policy**: `RejectKernelModeClients`;
   - **Process Sharing**: `ProcessSharingDisabled` (как в INF);
   - Target Platform: Windows 10 or later; Architecture: x64.
4. Убедитесь, что VHF API доступен: подключите `vhf.h` и библиотеку VHF из WDK
   (в WDK для UMDF 2 драйверов VHF линкуется через `vhf.lib`/`VhfUm.lib` —
   конкретное имя зависит от версии WDK; при ошибке линковки см. раздел VHF в
   документации WDK «Virtual HID Framework»).
5. Соберите Release|x64. На выходе должны получиться `dsmvmouse.dll` и
   `dsmvmouse.inf` (каталог `driver\vmouse\x64\Release\` или `driver\out\`).
6. Сгенерируйте каталог и подпишите пакет (WDK: `Inf2Cat`, затем `signtool`):
   - для разработки: включите тестовый режим (`bcdedit /set testsigning on`,
     перезагрузка, Secure Boot должен быть выключен) и подпишите тестовым
     сертификатом (например, из `MakeCert`/`New-SelfSignedCertificate` +
     экспорт в `.pfx`), каталог — `/fd sha256`; либо
   - для распространения: подпись **attestation** через Microsoft Hardware Dev
     Center (EV-сертификат) или WHQL — без неё на обычной Windows 11 x64
     драйвер не загрузится.

> **Как собран пакет в `vmouse\x64\Release` в этом окружении.** WDK/MSVC здесь
> не установлены, поэтому `dsmvmouse.dll` собран MinGW-w64 GCC 16.2 из
> `vmouse\dsmvmouse.c` с заголовками WDF UMDF 2.15 и `vhf.h` из официальных
> NuGet-пакетов Microsoft (`Microsoft.Windows.WDK.x64`,
> `Microsoft.Windows.SDK.CPP`), слинкован с `WdfDriverStubUm.lib` (UMDF-стаб
> WDF 2.15) и `VhfUm.lib`. Экспортируется `FxDriverEntryUm`, импортируются
> `VhfCreate`/`VhfStart`/`VhfDelete`/`VhfReadReportSubmit` (проверено
> `objdump`); это не заглушка. Пакет подписан `signtool` (SHA-256, RFC3161,
> сертификат из `safe-zone\certs`), каталог создан `Inf2Cat` и подписан.
> Для «канонической» сборки в Visual Studio шаги выше остаются актуальными.

## Установка и удаление

Только из консоли **администратора**. По умолчанию `install.ps1` ищет
`dsmvmouse.inf`, `dsmvmouse.dll`, `dsmvmouse.cat` в `driver\vmouse\x64\Release`,
`driver\vmouse\out` или в каталоге, переданном `-PackageDir`.

```powershell
# 1) Установка (нужен подписанный пакет: .cat рядом с .inf/.dll)
powershell -ExecutionPolicy Bypass -File driver\install.ps1 -PackageDir <папка_с_пакетом>
# Если Windows не разрешает тестовую подпись, скрипт подскажет: для разработки
# можно включить тестовый режим вручную (bcdedit /set testsigning on + перезагрузка).

# 2) Проверка: приложение покажет «Мышь работает через драйвер».
devcon status "ROOT\DSMVMOUSE"    # или Диспетчер устройств → System devices → DualSense Mouse Virtual Mouse

# 3) Удаление
powershell -ExecutionPolicy Bypass -File driver\uninstall.ps1
```

Скрипт установки использует `pnputil /add-driver ... /install`; для создания
root-устройства нужен `devcon.exe` из WDK (если его нет в `PATH`, укажите
`-DevCon <путь>`): `devcon install dsmvmouse.inf ROOT\DSMVMOUSE`.
`uninstall.ps1` удаляет устройство и пакет драйвера из хранилища (`pnputil`).

## Важные ограничения и риски

- **Проверено в тестовой VM, не на рабочей машине.** Драйвер установлен и
  проверен в Windows 11 24H2 Enterprise Evaluation под QEMU/WHPX с
  `testsigning` и самоподписанным сертификатом: устройство запускается,
  появляются `HID-compliant mouse` и `HID-compliant game controller`, все 17
  проверок `dsmtest.exe` (включая DirectInput8 и GAMEPAD IOCTL) — PASS
  (`safe-zone\vm-test\last-run-serial.txt`). На рабочей машине с Secure Boot
  без `testsigning` самоподписанный пакет не загрузится: нужен доверенный
  сертификат (attestation/WHQL) или тестовая VM. Перед установкой на реальную
  систему убедитесь, что вам подходит самоподписанная цепочка и
  `safe-zone\scripts\04-trust-and-install.ps1` (добавляет корень в
  `LocalMachine` и включает `testsigning`).
- **Безопасность.** UMDF-драйвер исполняется в пользовательском режиме
  (`WUDFHost.exe`), что снижает риск BSOD по сравнению с KMDF, но установка
  драйвера — это изменение системы с правами администратора. Устанавливайте
  только если понимаете риск.
- **Античиты и онлайн-игры.** Виртуальная HID-мышь видна системе как отдельное
  устройство ввода. Не используйте драйвер в играх с античитами: приложение
  обнаруживает распространённые античиты (Riot Vanguard, Easy Anti-Cheat,
  BattlEye, FACEIT, ESEA, PunkBuster, XIGNCODE3, nProtect GameGuard, HoYoverse,
  Ricochet — см. `assets/anticheat_rules.json`) и **автоматически отключает
  драйвер**, но уже установленный драйвер сам факт его наличия не скрывает.
  Обхода античитов нет.
- **Зависимость от служб Windows.** Для работы нужны `WUDFRd`, `vhf.sys`
  (входят в Windows 10 1809+ / Windows 11) и `UmdfLibraryVersion 2.15.0`.
- **Обновление/удаление.** Перед удалением закройте DualSense Mouse; при
  проблемах с вводом после сна/обновления удалите устройство через
  `uninstall.ps1` и перезагрузитесь — приложение вернётся к `SendInput`
  автоматически (статус в UI: «Драйвер мыши не установлен»).
