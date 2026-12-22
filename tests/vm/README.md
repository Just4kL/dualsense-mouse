# VM-тесты безопасности и обновлений (Windows 11, QEMU + WHPX)

В этой папке — сценарий интеграционного тестирования релизной сборки
DualSense Mouse в изолированной Windows 11 VM (без сети, `-nic none`).

## Что проверяется (`stage2.ps1`)

1. Тихая установка подписанного MSI `DualSenseMouse-0.2.0-alpha.4-x64.msi`
   в `C:\DsmApp`; наличие `DualSenseMouse.exe`, `DualSenseMouse.exe.sig`,
   `dsm-security.exe`, `dsm-security.sig`, `doom.exe`, `doom1.wad`.
   Помощник `--apply-update` с сырым путём к MSI должен завершиться с кодом 2
   (принимается только файл задания `update-job.json`).
2. `dsm-security.exe selftest`: Argon2id + DPAPI хранилище PIN, неверный PIN,
   обнаружение подмены шифротекста, ключ устройства CNG и подпись challenge.
3. `dsm-security.exe device-info`, `sign-challenge`: ключ устройства
   (в VM без TPM проверяется fallback на `Microsoft Software Key Storage
   Provider`), 256-байтовая подпись challenge, `possession_verified=true`.
4. Лицензии (`verify-license`): валидный подписанный токен, привязка к
   устройству, срок действия, подмена токена/подписи, чужое устройство.
   Для выдачи тестовых токенов в изолированную VM кладётся локальный ключ
   подписи лицензий (в репозиторий он не попадает).
5. Запуск установленного приложения с `DSM_TEST_HOOKS=1`:
   `/api/bootstrap` (версия alpha.4, Swipe-KeyPad 0.1.1 найден и выключен,
   `pin_required`, `app.gamepad_feedback = auto` и round-trip `off/auto` через
   `PUT /api/config`), наличие поля `live.motion` в `/api/live`, нативное окно
   PIN (создание PIN из 4 цифр, повторный ввод, неверный PIN не закрывает окно,
   верный — продолжает), маркер `pin.enrolled`, отсутствие открытого PIN и
   маркеров KDF в `pin.dat`, fail-closed при подмене подписи helper и его
   удалении.
6. Результат пишется в COM1 и в `C:\Test\result.txt`; последний прогон —
   `last-run-serial.txt` (**FINAL RESULT: PASS**).

## Запуск

Требуются локальные артефакты вне репозитория (см. `driver/safe-zone/vm-test/README.md`):
QEMU + WHPX, ISO Windows 11 Enterprise Evaluation 24H2, Python 3.12 с
`pycdlib`/`Pillow` в `%LOCALAPPDATA%\Temp\opencode\vm\pylibs`, а также
подписанный MSI в `dist\` и ключ подписи лицензий
`%LOCALAPPDATA%\DualSenseMouse\release-signing\license-signing-key.xml`.

```powershell
# 1. Собрать ISO с autounattend и тестовым пакетом
python tests\vm\build_app_media.py
# 2. Создать чистой диск, установить Windows 11 и прогнать сценарий
python tests\vm\run_app_vm.py
```

Скрипты используют временную папку
`%LOCALAPPDATA%\Temp\opencode\vm` (`apptest.qcow2`, `iso\apptest*.iso`,
`work\apptest_serial.log`). VM полностью офлайн; тестовый ключ лицензий
покидает хост только внутри тестового ISO и не коммитится.
