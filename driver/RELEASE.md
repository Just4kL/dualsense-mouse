# Ветка релиза драйвера `extensions/driver`

Отдельная линия релизов виртуального HID-драйвера **DSM Virtual HID (vmouse)**.
Начиная с `0.2.13-beta.1` драйвер **не входит** в основной релиз приложения:
`DualSenseMouse-<version>-x64.msi` и portable `-win64.zip` его не содержат,
`update-manifest.json` не включает модуль `hid-driver`, а `dsmvmouse-*.zip`
не публикуется в основном GitHub Release.

## Что здесь есть

- `driver/dsm_vmouse_ioctl.h` — общий протокол (IOCTL, структуры, ABI).
- `driver/vmouse/dsmvmouse.c`, `dsmvmouse.inf`, `dsm_pid_descriptor.h` — UMDF 2 + VHF
  драйвер: мышь + виртуальный HID-геймпад (ABI 2) + режим **Logitech RumblePad 2**
  с HID PID 1.0 Force Feedback (ABI 3).
- `driver/vmouse/x64/Release/` — подписанный пакет `dsmvmouse.{inf,dll,cat}` (1.2.0).
- `driver/install.ps1`, `driver/uninstall.ps1` — установка/удаление.
- `driver/README.md` — сборка, подпись, проверки; `docs/HID-DRIVER.md`,
  `docs/LEGACY-GAMEPAD.md` — аудит, раскладка, риски.

## Установка (опционально)

Драйвер не обязателен: без него приложение работает через `SendInput`. Для старых
DirectInput-игр (эмуляция RumblePad 2 + FFB) установите пакет из
`driver/vmouse/x64/Release` через `driver/install.ps1` (нужны права администратора;
пакет подписан тестовым самоподписанным сертификатом разработчика — см.
`docs/TRUST.md`).

## Сборка релиза драйвера (из этой ветки)

```powershell
# 1) собрать приложение (нужен свежий exe) и подписать бинарники
cargo build --release
# 2) собрать MSI/portable и манифест С драйвером
powershell -File scripts\build-update-manifest.ps1 -IncludeDriver -RawSignature
```

`-IncludeDriver` добавляет `dsmvmouse-<версия>.zip` и модуль `hid-driver` в
`update-manifest.json` (по умолчанию в main он выключен). `-RawSignature` даёт
384-байтовую RSA-PSS подпись, совместимую со старыми и новыми клиентами.

## Статус

- Версия пакета: 1.2.0 (ABI 3), `DriverVer 12/25/2026,1.2.0.0`.
- Проверки: `dsmtest.exe` в Windows 11 VM — 32/32 (DirectInput8: VID/PID `046D:C218`,
  4 оси, 12 кнопок, 1 POV, `DIDC_FORCEFEEDBACK`, Constant → strong 204, Sine → weak 179).
- Коммерческая Authenticode-подпись отсутствует; драйвер подписан тестовым
  самоподписанным сертификатом.
