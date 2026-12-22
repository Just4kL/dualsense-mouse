# DualSense Mouse 0.2.0-alpha.5

Дата: 2026-12-22. Версии: приложение **0.2.0-alpha.5**, Swipe-KeyPad **0.1.2**,
драйвер HID **1.0.0** (без изменений), `dsm-reporter` **0.1.0**.

## Главное

- **Самописный модуль отчётов об ошибках** (`crates/dsm-reporter`) для ядра и
  расширений: panic/SEH/зависание сохраняют только последний безопасный слепок;
  пути, имена пользователей, текст ввода, окна, буфер обмена и токены вырезаются
  allow-list'ом и санитайзером. Отправка — в GitHub Issues с датой, версией, модулем
  и описанием; без токена отчёт остаётся в локальной очереди. Повторы подавляются
  24 часа. Подробности — `docs/REPORTER.md`.
- **Watchdog:** ядро следит за heartbeat `main`/`engine`/`hid` (critical) и
  `watcher`/`ext-host` (moderate); у Swipe-KeyPad свой watchdog основного цикла.
- **Swipe-KeyPad 0.1.2** подключает тот же модуль через общую очередь и не зависит
  от ядра; в его слепок не попадают введённые слова и подсказки.
- **QA-контур:** `tests/qa/run-qa.ps1` запускает unit/artifacts/web-UI (headless
  Edge)/buttons+API/reporter и (с `-Vm`) офлайн Windows 11 VM. Итог — JSON +
  Markdown отчёт с пятиуровневой шкалой `low`/`average`/`moderate`/`severe`/
  `critical (need patch immediately)`.
- **README сокращён** до короткой публичной сводки; подробности — в `docs/`.

## Исправлено в ходе QA

- Планировщик отправки отчётов теперь подхватывает новый отчёт сразу после успешной
  отправки (раньше при совпадении счётчика очереди возможна задержка до 12 с).
- QA-клиент отправляет JSON в UTF-8 (Windows PowerShell 5.1 иначе заменял
  кириллицу на `?`); проверки anti-cheat учитывают штатное удержание сброса 10 с.

## Проверка

- Host: `cargo test` — 169 passed (main) + 9 passed (helper); `dsm-reporter` — 11
  passed; Swipe-KeyPad (release) — 28 passed.
- Локальный QA: 62 проверки, 0 fail, 0 critical; live-проверка `dsm-reporter`
  отправила тестовый отчёт в GitHub Issues #1 (закрыт после проверки).
- Полный QA-прогон `tests/qa/run-qa.ps1 -Vm`: **137 passed, 0 failed,
  0 critical** (unit 3, artifacts 21, web-ui 15, buttons-smoke 10,
  reporter-smoke 13, windows-vm 75). Отчёт:
  `tests/qa/reports/qa-20261222-180119/qa-report.{json,md}`.
- Офлайн Windows 11 VM (без TPM): **`FINAL RESULT: PASS`**, 74 проверки;
  тестируемый MSI — `DualSenseMouse-0.2.0-alpha.5-x64.msi`, SHA-256
  `4cab035ea7e3fb3f2b043825a249c89c1e63dcf79d27d2859ade3a06d77149c5`.
  Проверены install/безопасность/лицензии, пауза/возобновление ввода, античит,
  watchdog, PIN-гейт, fail-closed helper и отправка отчёта на mock GitHub
  endpoint с редакцией путей/токенов и дедупликацией; лог —
  `tests/vm/last-run-serial.txt`.
