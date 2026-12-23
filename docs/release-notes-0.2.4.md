# DualSense Mouse 0.2.4 — Бета

Дата: 2026-12-23. Версии: приложение **0.2.4 (Бета)**, Swipe-KeyPad **0.2.0**,
голосовой ввод **STT 0.1.0**, драйвер HID **1.0.0**, `dsm-reporter` **0.1.0**.
GitHub Release помечен как prerelease; название — **`DualSense Mouse 0.2.4 — Бета`**.

## Что сделано

### 1. Авто-восстановление (rollback) неудачных обновлений

**Расширения** (`src/updater.rs`):

- Перед заменой папки расширения предыдущая версия сохраняется в скрытой
  `extensions\.rollback-<id>` (загрузчик расширений скрытые папки игнорирует).
- После замены выполняется проверка здоровья: пакет должен обнаружиться с
  ожидаемой версией и `valid = true`; если расширение было включено — процесс
  должен запуститься без ошибок и проработать стабильное окно (700 мс, таймаут
  8 с; для выключенного — 4 с на обнаружение версии).
- При ошибке проверки/запуска новая версия останавливается и удаляется,
  предыдущая возвращается на место и (если была включена) включается заново;
  в карточке обновления показывается ошибка с причиной и фактом отката. Если
  откат не удался, резервная копия сохраняется, путь к ней — в тексте ошибки.
- При сбое питания/краше между переименованиями следующий запуск
  (`recover_interrupted_extension_swaps`) автоматически возвращает
  `.rollback-<id>` на место и убирает недоустановленную версию.
- Ошибки скачивания, SHA-256, Defender, распаковки и валидации по-прежнему
  происходят до замены и не затрагивают рабочую версию.

**Основная программа** (detached-помощник `--apply-update`):

- До запуска `msiexec` помощник сохраняет резервную копию управляемых MSI
  файлов (`DualSenseMouse.exe`, `.sig`, `dsm-security.exe`, `.sig`, `doom.exe`,
  `doom1.wad`) в `updates\rollback\app-<версия>-<pid>` с `backup.json`
  (размер + SHA-256 каждого файла). Пользовательские расширения и данные не
  копируются и не затрагиваются. Если копию создать не удалось, установка
  отменяется до `msiexec`, старая версия перезапускается.
- После успешного `msiexec` помощник запускает новую версию и ждёт до 15 с
  маркер `updates\startup-health.json` (`schema=1`, `version=target_version`,
  `pid` процесса), который приложение пишет после старта web-сервера и всех
  потоков; затем ещё 2 с проверяет, что процесс не завершился.
- Если `msiexec` вернул ошибку, новая версия не подтвердила запуск, упала в
  стабильном окне или не запустилась — помощник завершает новый процесс,
  восстанавливает прежние файлы с проверкой размера и SHA-256 и перезапускает
  старую версию. Результат (`ok=false, rolled_back=true, from_version,
  to_version, reason, at_ms`) пишется в `updates\last-update-result.json`;
  ход — в `updates\helper.log`; транзакция — в `updates\update-state.json`
  (удаляется по завершении). При успехе копия и транзакция удаляются.
- Перезапущенное приложение пишет результат предыдущего обновления в журнал,
  а карточка «Обновления» показывает предупреждение «Предыдущее обновление
  отменено… Автоматически восстановлена версия …» (`last_result` в
  `/api/updates`).
- Подробное описание сценариев, файлов и ограничений — `docs/ROLLBACK.md`.

### 2. Поддержка DualShock 4

- `src/dualsense.rs`: добавлен `ControllerKind` (DualSense, DualSense Edge,
  DualShock 4) и разбор отчётов DS4 по SDL `SDL_hidapi_ps4.c` / Linux
  `hid-sony`: USB `0x01` (64 байта), Bluetooth enhanced `0x11..0x19`
  (78 байт с CRC-32 и HID-present битом), простой 10-байтовый отчёт, DS4 v2
  BT `0x01` (128 байт). Кнопки/Share/Options/PS/тачпад, стики, триггеры,
  тачпад с масштабом Y 920→1080, батарея DS4, гироскоп/акселерометр.
- PID: `0x05C4` (CUH-ZCT1), `0x09CC` (v2/Slim), `0x0BA0` (USB-адаптер DS4);
  флаг «адаптер без контроллера» отклоняется.
- `src/hid.rs`: перечисление всех поддерживаемых моделей Sony, приоритет USB
  над Bluetooth, буфер чтения 128 байт, разворот 16-битной метки DS4 в
  монотонную шкалу 1/3 мкс (`Ds4Timestamp`), перевод DS4 BT в расширенные
  отчёты нулевым effects-пакетом `0x11` (magic `0xC4`, CRC), отдельный
  Bluetooth-тикль `0x11 0xC0`.
- `src/engine2.rs`: гироскоп-прицеливание использует единицы конкретной модели
  (DS4: 16 LSB/(°/с), DualSense: 2000/32767), поэтому одинаковая угловая
  скорость даёт одинаковое движение курсора.
- `src/feedback.rs`: для DS4 отправляются отчёты `0x05` (USB, 32 байта) и
  `0x11` (BT, 78 байт с CRC) с маской rumble/LED, RGB светодиода и явным
  выключением/восстановлением; адаптивные триггеры и player-LED DualSense для
  DS4 игнорируются. Политика `auto/off/full` и энергосбережение BT общие.
- `src/web.rs` + `src/ui/app.js`: `/api/display` отдаёт `controller_name` и
  `controller_kind`; шапка, баннеры, Простой режим, «Система» и онбординг
  показывают имя подключённого контроллера (DualSense / DualSense Edge /
  DualShock 4) и подсказки про обе модели.
- Подробности и ограничения — `docs/DUALSHOCK4.md`.

### Документация и QA

- Новые документы `docs/ROLLBACK.md`, `docs/DUALSHOCK4.md`; обновлены
  `README.md`, `docs/UPDATES.md`, `tests/vm/README.md`, changelog
  `release/update-changelog.json`.
- Host unit: +11 тестов (5 парсер/метка DS4, масштаб гироскопа DS4, выходные
  пакеты DS4, 4 теста rollback/health/backup).
- `tests/qa/suite-web-ui.ps1`: проверяет `display.controller_name/kind`,
  наличие rollback-баннера и имени контроллера в UI.
- VM: `stages/20-app-smoke.ps1` проверяет поля `display.controller_name/kind`;
  новый `stages/50-rollback.ps1` выполняет end-to-end сценарий отката
  приложения: остановка хоста, копия помощника, плохой MSI `9.9.9` с
  корректными size/SHA-256 в задании, ненулевой код выхода, неизменность
  файлов установки, `last-update-result.json` с `rolled_back=true`, очистка
  `update-state.json` и резервной копии, запись причины в `helper.log`,
  перезапуск прежней версии.

## Проверка

- Host unit: **198 passed, 4 ignored** (+11 новых: 5 парсер/метка DS4,
  масштаб гироскопа DS4, выходные пакеты DS4, 4 теста rollback/health/backup);
  helper `dsm-security` — 9 passed, 1 ignored; `dsm-reporter` — 11 passed;
  Swipe-KeyPad — 39 + 1; STT — 19.
- Host QA (`tests/qa/run-qa.ps1`): **90 passed, 0 failed, 0 critical** (unit 4,
  artifacts 27, web-ui 22, buttons-smoke 10, reporter-smoke 13, stt-smoke 14).
- Ручная проверка rollback помощника на рабочем ПК (временная папка данных,
  плохой MSI `9.9.9`, установленная 0.2.3): код выхода 1620, файлы установки
  не изменились, `last-update-result.json` содержит `rolled_back=true`,
  `update-state.json` и резервная копия удалены, прежняя версия перезапущена
  (PID в `helper.log`).
- Полный QA с офлайн Windows 11 VM (`tests/qa/run-qa.ps1 -Vm`): **188 passed,
  0 failed, 0 critical** (host QA 90 + windows-vm 97 + итоговая проверка VM);
  VM **`FINAL RESULT: PASS`**; в VM пройдены установка MSI 0.2.4, обнаружение
  STT и модуля `stt`, поля `display.controller_name/kind`, окно PIN, репортёр и
  новый `stage 50-rollback`: `rollback_helper_exits_nonzero` (код 1620),
  `rollback_installed_files_unchanged`, `rollback_result_written`
  (`ok=False rolled_back=True from=0.2.4 to=9.9.9`),
  `rollback_transaction_cleared`, `rollback_helper_log_has_reason`,
  `rollback_backup_cleaned`, `rollback_old_app_relaunched`; отчёт
  `tests/qa/reports/qa-20261223-185515/qa-report.md`, VM-лог
  `tests/vm/last-run-serial.txt`.
- MSI: `DualSenseMouse-0.2.4-x64.msi`, SHA-256
  `17500d89cd8421e046e06c7906758058eae74c10d3bfd04b2d07631eb96366d1`.
  MSI 0.2.4 установлен на рабочий ПК поверх 0.2.3 (per-user,
  `AUTOSTART=0 TRAYSTART=0`); установленный exe отдаёт `/api/bootstrap` с
  версией `0.2.4`, физический DualSense по USB определён
  (`controller=DualSense/dualsense`, `connected=True`), расширения
  `stt 0.1.0` и `swipe-keypad 0.2.0` сохранены и валидны, `stt.exe --selftest`
  проходит.

## Название релиза

GitHub Release называется **`DualSense Mouse 0.2.4 — Бета`** (продукт + версия +
метка «Бета»), тег `v0.2.4`, флаг prerelease.

## Ограничения

- Физический DualShock 4 не подключался к тестовому ПК/VM: поддержка
  подтверждена протокольными unit-тестами (по SDL/Linux) и общими тестами
  движка/UI; при первом подключении проверьте направление осей через
  «Проверку направления» (инверсия доступна в один клик).
- После отката файлов приложения запись в «Программы и компоненты» Windows
  Installer может остаться неконсистентной (файлы и запуск восстановлены;
  при необходимости переустановите прежний MSI вручную).
- Автоматический откат драйвера HID не реализован (ошибка `pnputil` оставляет
  прежний пакет); rollback расширения проверяет стабильное окно 700 мс, но не
  падения после его завершения.
- Профильные переопределения гироскопа, STT по кнопке Mute, RU/EN-локализация
  остаются следующими кандидатами.
