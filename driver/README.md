# Драйвер виртуальной мыши DSM (UMDF 2 + Virtual HID Framework)

**Статус: только исходники.** Драйвер **не компилировался и не проверялся** в
окружении, где он написан: там нет WDK, MSVC, прав администратора и сертификата
подписи. Бинарники драйвера (`dsmvmouse.dll`, `.cat`, `.sys`) в репозиторий и
релизы **не входят**. Без установленного драйвера DualSense Mouse полностью
работает через `SendInput`, как раньше.

## Состав

| Файл | Назначение |
| --- | --- |
| `dsm_vmouse_ioctl.h` | Общий протокол user-mode ↔ драйвер (GUID интерфейса, IOCTL-коды, `DSM_VMOUSE_INPUT`). Должен совпадать с `src/driver.rs` (проверяется unit-тестом `protocol_constants_match_driver_header`). |
| `vmouse/dsmvmouse.c` | UMDF 2 драйвер + VHF: создаёт виртуальную HID-мышь (5 кнопок, относительные X/Y 16 бит, колесо и горизонтальное колесо 8 бит, Report ID 1) и принимает три IOCTL. |
| `vmouse/dsmvmouse.inf` | INF root-устройства `ROOT\DSMVMOUSE` (класс System, UMDF 2.15, `LowerFilters=vhf`, `VhfMode=1`). |
| `install.ps1` / `uninstall.ps1` | Установка/удаление из консоли администратора (через `pnputil`/`devcon`). |

## Что делает драйвер

- Создаёт root-перечисляемое устройство `ROOT\DSMVMOUSE` с интерфейсом
  `{6b1f9c2e-3d4a-4c8b-9f61-2a7d5e0c8a41}`.
- Через `VhfCreate`/`VhfStart` регистрирует виртуальную HID-мышь; Windows
  загружает для неё стандартные `mouhid`/`mouclass`, поэтому ввод виден всем
  приложениям, включая игры с Raw Input.
- IOCTL (см. `dsm_vmouse_ioctl.h`):
  - `IOCTL_DSM_VMOUSE_PING` (`0x00222000`) — возвращает `u32` версию ABI (`1`);
  - `IOCTL_DSM_VMOUSE_INPUT` (`0x00222004`) — принимает 12-байтовую
    `DSM_VMOUSE_INPUT` и отправляет HID input report (8 байт: Report ID,
    кнопки, X, Y, колесо, hwheel);
  - `IOCTL_DSM_VMOUSE_RESET` (`0x00222008`) — отправляет отчёт с отпущенными
    кнопками.
- Драйвер пассивен: без открытого интерфейса и IOCTL от `DualSenseMouse.exe` он
  ничего не делает, реальную мышь не перехватывает и хуков не ставит.

## Требования для сборки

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
   - **Kernel Mode Client Policy**: `AllowKernelModeClients`;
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

- **Непроверенный код.** Драйвер написан по документированному шаблону
  UMDF 2 + VHF и не собирался в этом окружении; возможны ошибки компиляции
  (например, имя библиотеки VHF в вашей версии WDK) — их нужно исправить при
  первой сборке в Visual Studio.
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
