# VM-тесты безопасности, обновлений и reporter (Windows 11, QEMU + WHPX)

В этой папке — сценарий интеграционного тестирования релизной сборки
DualSense Mouse в изолированной Windows 11 VM (без сети, `-nic none`).

## Состав

- `stage1.ps1` — первичная настройка гостя (запускается autounattend).
- `stage2.ps1` — оркестратор: общие функции (`Assert`, `Invoke-Api`, окно PIN),
  запуск stage-файлов, структурированные строки `QA_RESULT|...`, итоговый
  `C:\Test\qa-report.json`, `FINAL RESULT`.
- `stages/10-install-security.ps1` — установка MSI текущей версии (из `version.txt`, которую
  `build_app_media.py` берёт из `Cargo.toml`), отклонение
  сырого пути MSI помощником, `selftest`, device key, лицензии. С RC9.2: если при сборке
  медиа задан `DSM_OLD_MSI` (например, MSI RC9.1), сначала выполняется сценарий обновления —
  установка старого MSI в `C:\DsmApp` (`AUTOSTART=1 TRAYSTART=0`), создание маркеров
  пользовательских данных в `%LOCALAPPDATA%\DualSenseMouse`, установка текущего MSI `/qn`
  без свойств и проверки `upgrade_*` (старая версия в журнале MSI, `Version`/`PreviousVersion`
  в реестре, сохранение `InstallDir` и автозапуска, замена всех 6 payload-файлов по SHA-256
  из `payload-sha256.json`, одна запись ARP, сохранность пользовательских данных).
  Временная запись `HKCU\...\Run` (`AUTOSTART=1`) может быть обработана логин-шеллом
  с задержкой, поэтому stage 10 останавливает авто-запущенный экземпляр после шага 1
  и в конце, а stage 20 — ещё раз перед запуском тестового экземпляра (иначе второй
  экземпляр не получит single-instance mutex и просто откроет браузер первого).
- `stages/20-app-smoke.ps1` — запуск приложения, `/api/bootstrap` (версия
  совпадает с `version.txt`/Cargo.toml, метка «Бета», версии Swipe-KeyPad/STT читаются
  из `C:\Test\extensions\*\extension.json` (0.3.1 / 0.2.4) — API 2, STT в
  расширениях и в модулях обновлений, capability `input.observe` без
  `input.capture`, `gamepad_feedback`, энергосбережение `energy_saver=true` по
  умолчанию, игровая отдача Forza `game_haptics.enabled=false` по умолчанию,
  `auto_update=false`, `update_pin_required=false`, `hide_pin_from_capture=false`
  по умолчанию, `updates.queued=0`, `battery_health` (supported=true, residual_status=not_measured, рекомендация `insufficient`, циклы 0), `license` (gating_enabled=false, source=none), гироскоп выключен и безопасная активация `l3` по умолчанию, roundtrip
  настроек гироскопа, `energy_saver`/`game_haptics` и профильного
  переопределения `profiles[].gyro`, `reports`,
  `display.controller_name/controller_kind`, `live.motion`/`live.aim` с
  `vx_dps`/`vy_dps`, `live.energy` с порогами 60/300/1800 с и
  `live.game_haptics`, приём синтетического 324-байтного UDP-пакета Forza
  Horizon Data Out и активная отдача в live, голосовой оператор (STT 0.2.4):
  `--version`/`--selftest`, CLI `--route-command` dry-run (громкость без
  кодового слова по умолчанию, строгий guard при `wake_word_required=true`,
  алиас `танки → tanki.exe`, shell off, подтверждение dry-run, обязательность
  подтверждения shell даже при `confirm:false`, «12 am» = 00:00, минуты > 59
  отклоняются), `/api/stt/config` defaults/roundtrip (`wake_word_required`) и
  перезапуск
  STT при сохранении настроек), запуск Swipe-KeyPad
  с gyro-данными через `/api/dev/pad`, `stt.exe --mic-test` в
  VM без микрофона, запуск/остановка STT в хосте, mock GitHub endpoint, кнопки
  паузы/возобновления ввода, античит-предохранитель, watchdog потоков.
- `stages/30-updates-pin.ps1` — синтетические обновления; начиная с 0.2.10-beta-rc5: по умолчанию
  PIN выключен (установка идёт без окна helper), включение/выключение
  `update_pin_required` через API; окно PIN в стиле Telegram (4 окошка в ряду
  101–104 и подтверждение 111–114, автоподтверждение при заполнении,
  `WS_EX_APPWINDOW` без `WS_EX_TOOLWINDOW`, окно не исключено из захвата,
  DPI awareness = per-monitor, размер в пределах рабочей области, `pin.enrolled`);
  fail-closed при подмене/удалении helper; «Обновить всё» ставит app последним
  и не открывает окно PIN при выключенном подтверждении.
- `stages/40-reporter-smoke.ps1` — отправка тестового отчёта в локальный mock
  GitHub Issues, проверка заголовка/тела, редакции путей и токенов, дедупликации.
- `stages/50-rollback.ps1` — сценарий авто-восстановления: detached-помощник с
  заведомо плохим MSI, резервная копия управляемых файлов, ошибка msiexec,
  восстановление с проверкой SHA-256, перезапуск прежнего приложения,
  `last-update-result.json` (`rolled_back = true`), очистка `update-state.json`
  и резервной копии, запись причины в `helper.log`.
- `build_app_media.py`, `run_app_vm.py` — сборка ISO и запуск QEMU. Пути не зашиты:
  репозиторий берётся из `DSM_REPO_ROOT` или расположения скрипта, VM-каталог — из
  `DSM_VM_DIR` или `%LOCALAPPDATA%\Temp\opencode\vm`, ключ лицензии — из
  `DSM_LICENSE_KEY` или `%LOCALAPPDATA%\DualSenseMouse\release-signing`, версия — из
  `Cargo.toml` (или `DSM_VERSION`).
- `last-run-serial.txt` — последний структурированный serial-лог.

## Запуск

```powershell
# из корня репозитория (полный QA: host-срезы + VM)
powershell -ExecutionPolicy Bypass -File tests\qa\run-qa.ps1 -Vm
```

Либо вручную:

```powershell
# RC9.3: проверка обновления RC9.1 -> RC9.3 (необязательно, путь к старому MSI)
$env:DSM_OLD_MSI = 'dist\DualSenseMouse-0.2.10-beta-rc9.1-x64.msi'
python tests\vm\build_app_media.py
python tests\vm\run_app_vm.py
```

Нужны локальные артефакты вне репозитория: QEMU + WHPX, ISO Windows 11
Enterprise Evaluation 24H2, Python 3.12 с `pycdlib`/`Pillow` в
`%LOCALAPPDATA%\Temp\opencode\vm\pylibs`, подписанный MSI в `dist\` и ключ
подписи лицензий `%LOCALAPPDATA%\DualSenseMouse\release-signing\license-signing-key.xml`.
VM полностью офлайн; тестовый ключ лицензий покидает хост только внутри
тестового ISO и не коммитится.
