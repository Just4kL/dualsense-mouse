# Стол переговоров 0.2.11 — регрессия после Audio Engine, часов «Фосфор» и «Настроек»

Дата: 2026-12-29. База: `main` HEAD `b1f9cdd` (5 коммитов после `f58b6f3` +
добавленные в этой регрессии QA-тесты и документы). Проверяемая сборка:
`target/x86_64-pc-windows-gnu/release/dualsense-mouse.exe` — **5 338 112 Б**,
SHA-256 `b23c7a41e50bfb3eeae434f00d04fef26eaa47f2db4e1dc50735878ad683919e`.
Для QA EXE размещён в staging-папке с `extensions/` и `update-manifest.json` из
`dist/`; сам `dist/` (подписанные артефакты rc9.7) не изменялся.

## 1. Состав стола и позиции

| Роль | Что проверяла | Позиция |
| --- | --- | --- |
| **Release manager / председатель** | Версия, `dist/`, git-состояние, границы релиза | Host-регрессия зелёная, но **релизные ворота — HOLD**: в `Cargo.toml` всё ещё `0.2.10-beta-rc9.8`, подписанный `dist/` — rc9.7, `main` впереди `origin/main` на 5 коммитов |
| **QA lead (host)** | `suite-unit`, `suite-web-ui`, `buttons/reporter/stt-smoke`, новые проверки | **PASS**: 188/188 web-ui, 5/5 unit, smoke 10/10, 13/13, 45/45; EN-аудит 0 остатков |
| **Audio engineer** | `dsm-audio`, WASAPI, ленивый сервис, экспорт, SMF | **PASS** на хосте: живой транспорт play/pause/seek/resume/stop/конец; API-лимиты и экспорт; SMF big-endian исправлен локально |
| **UI/UX (часы «Фосфор»)** | Единый стиль, отступы, сохранённые гаммы, маркеры, наклон | **PASS**: одобренная `violet`-комбинация встроена, добавлены `sunset` (тёмная) и `aurora` (светлая), чип и карточка синхронизированы; карточка стала выше — принятый UX-компромисс |
| **Backend / config & migrations** | Аддитивные поля `clock_lean`, `clock_colors`, `ClockPalette` | **PASS**: старые конфиги получают `auto/lean=true/empty`; `#rrggbb` валидируется на сервере и клиенте; схема остаётся v11 |
| **i18n / accessibility** | RU/EN, динамические подписи, `forced-colors`, `prefers-reduced-motion` | **PASS**: EN-аудит 0; добавлены переводы живых режимов и длинного `title`; наклон/свечение отключаются в `forced-colors` |
| **Security / QA integrity** | Loopback API, токен, лимиты, имена, тестовая инфраструктура | **PASS** для host-контура: 401/403/413, `percent_decode` безопасен, цвета санитизируются; авто-skip онбординга в `cdp-eval.ps1` больше не маскирует гейт — есть отдельный тест |
| **Red team / devil's advocate** | Чего регрессия **не** доказывает | Host-прогон не заменяет VM, установку MSI, обновление и подписанный `dist`; `cargo fmt`/clippy не запускались; релизные артефакты не проверены |

## 2. Матрица регрессии

| Слой | Команда / сьют | Результат | Детали |
| --- | --- | --- | --- |
| Rust workspace | `cargo test --workspace --locked` | **PASS**, 0 failed | `dsm-audio` 318 (249 unit + 69 integration), `dsm-reporter` 11, `dualsense-mouse` 299 + 4 ignored, `dsm-security` 16 + 1 ignored |
| Release build | `cargo build --release --locked --bin dualsense-mouse` | **PASS**, без предупреждений | EXE 5 338 112 Б, SHA-256 `b23c7a41…919e` |
| QA unit | `suite-unit.ps1` | **PASS 5/5** | host+helper, `dsm-audio`, `dsm-reporter`, Swipe-KeyPad release, STT release |
| QA web-ui | `suite-web-ui.ps1` (staged EXE = финальный target) | **PASS 188/188**, 0 failed, 0 critical | EN-аудит 0; CDP 1440×900 и 390×844; аудио, часы, онбординг, «Электроника», обновления, батарея |
| QA buttons-smoke | `suite-buttons-smoke.ps1` | **PASS 10/10** | пауза/возобновление, профиль, античит-предохранитель, watchdog |
| QA reporter-smoke | `suite-reporter-smoke.ps1` | **PASS 13/13** | payload, редакция путей/токенов, дедупликация, очередь без токена |
| QA stt-smoke | `suite-stt-smoke.ps1` | **PASS 45/45** | discovery, config roundtrip/restart, selftest, хост-запуск |
| QA artifacts | `suite-artifacts.ps1` | **НЕ ЗАПУСКАЛСЯ** | `dist/` — подписанные rc9.7-артефакты; проверять их на соответствие rc9.8/0.2.11 нельзя до пересборки и подписи |
| Windows VM | `tests/vm` + `run-qa.ps1 -Vm` | **НЕ ЗАПУСКАЛСЯ** | VM-bundle/overlay относятся к rc9.7; для текущего дерева нужен новый подписанный dist и сборка VM-медиа; наличие QEMU/overlay в `%TEMP%\opencode\vm` само по себе не проверяет новый код |
| Форматирование | `cargo fmt --all -- --check` | **НЕДОСТУПНО** | `cargo-fmt.exe` не установлен; `git diff --check` чистый, стиль сверялся вручную |
| Ресурсы | perf-замеры (см. `docs/AUDIO.md`) | **PASS в пределах пилота** | простой 25.8 МБ WS / 6.04 МБ private (как rc9.7); с UI +1.1 МБ WS / +0.6 МБ private; WASAPI-поток только на Play |

### Новые проверки, добавленные столом

- `audio_live_transport_pause_seek_resume_stop` — тихий WAV 3 с: play → пауза
  (позиция удерживается) → seek во время паузы (2.0 с применяется на следующем
  аудиоколбэке, ≤260 мс) → resume → stop (`idle`, `lazy=true`); без устройства
  допускается чистая деградация с ошибкой и `lazy=true`.
- `edge_cdp_rc98_onboarding_gate_and_skip` (`-NoSkipOnboarding`) — при отсутствии
  геймпада показывается онбординг-гейт поверх скрытого `#app` (кнопка
  «Пропустить», сцена 559×429), нажатие возвращает `screen-gamepad` и 9 видимых
  пунктов меню. Закрывает риск, что авто-skip в `cdp-eval.ps1` скрывает регрессию
  онбординга в остальных CDP-тестах.
- `edge_cdp_rc98_clock_settings_controls_and_chip_sync` — «Настройки →
  Оформление»: панель `sys` (9 цветовых маркеров, `Straight | Lean`, «Применить
  ко всему», «Сбросить цвета») синхронизирует наклон, `d0`, все пять CSS-переменных
  и возврат к `auto/lean` с чипом `#hdr-clock`; после теста состояние восстановлено.

## 3. Ревизии ролей: находки и решения

1. **Release manager — блокер (открыт).** Текущее дерево — не готовый релиз:
   версия в `Cargo.toml`/README-шапке остаётся `0.2.10-beta-rc9.8`, хотя в него
   уже влиты функции 0.2.11; `dist/` содержит только подписанные артефакты rc9.7.
   **Решение:** считать это host-регрессией кандидата 0.2.11; до публикации
   поднять версию/написать release notes 0.2.11, пересобрать и подписать
   `DualSenseMouse.exe`, `dsm-security.exe`, MSI, portable zip, пакеты расширений,
   `update-manifest.json`/`SHA256SUMS.txt`, затем прогнать `suite-artifacts` и VM.
2. **Git/remote — процедурный блокер (открыт).** WIP-ветка `extensions/audio-engine`
   отправлена (`0c69d4e`), но `main` впереди `origin/main` на 5 коммитов
   (`8f27a36`, `842f3a1`, `19588bd`, `a3f1915`, `b1f9cdd`), плюс текущий коммит
   документов/QA. **Решение:** запушить `main` после приёмки владельцем; без
   явной команды удалённую `main` не трогаем.
3. **QA / i18n — исправлено до финального прогона.** EN-аудит в одном из прогонов
   поймал живые подписи режима «Курсор вне фокуса» и длинный `title` при
   mismatch. Добавлены словарь и regex-паттерн; повторный EN-аудит — 0 остатков.
   **Решение:** держим живой EN-аудит в `suite-web-ui` как обязательный слой.
4. **UI / event wiring — исправлено до финального прогона.** `data-clock-lean`
   одновременно стоял на корневых `.dsm-clock` и на кнопках; документный
   click-обработчик ловил корневой `<html>` и «съедал» клики «Применить ко всему»
   и «Сбросить цвета». Селектор сужен до `button[data-clock-lean]`; QA проверяет
   обе кнопки и оба действия на Главной и в «Настройках».
5. **Audio / SMF — локальный фикс, нужна синхронизация.** В импортированной
   `dsm-audio alpha.11` длины chunk и поля заголовка SMF были little-endian;
   исправлено на big-endian в `crates/dsm-audio/src/midi/smf.rs` с golden-тестом.
   **Решение:** перенести фикс в `C:\Open Code projects\Open Audio engine`
   отдельным согласованным изменением; пока внешняя папка не тронута.
6. **Audio / транспорт — подтверждено.** `seek` во время паузы применяется не
   мгновенно в ответе HTTP, а на ближайшем аудиоколбэке (в live-smoke — ≤260 мс);
   UI опрашивает статус раз в 650 мс, поэтому видимая задержка незаметна.
   **Решение:** задокументировано в QA-тесте и `docs/AUDIO.md`; API-контракт
   считает позицию обновлённой после следующего статуса.
7. **UI/UX часов — принятый компромисс.** Карточка «Ретро-часы» на Главной
   стала выше из-за 9 маркеров и строки «Применить ко всему»: блок батареи
   уходит ниже первого экрана на 1440×900. Горизонтального переполнения нет
   (390×844 — `scrollW=390`), визуальная проверка пройдена. **Решение:** при
   желании позже свернуть панель цветов в `<details>`; сейчас не блокирует.
8. **Производительность — наблюдение.** По сравнению с rc9.7: в трее
   25.8 vs 25.9 МБ WS, 6.04 vs 6.04 МБ private; с открытым UI 31.64 vs 30.54 МБ
   WS (+1.1 МБ) и 9.63 vs 9.04 МБ private (+0.6 МБ), потоков 30 vs 30. WASAPI
   добавляет поток только на Play; после Stop сервис возвращает `lazy=true`,
   `memtrim` через 4 с сжимает Working Set. **Решение:** считать приемлемым для
   этапа 1–2; перепроверить на VM/окончательной сборке.
9. **Red team — границы доказанного.** Host-прогон не проверяет установщик MSI,
   подпись, реальный сценарий обновления с rc9.7, VM без аудиоустройства и
   поведение с физическим геймпадом (все QA-запуски — `--dry-run`, ввод не
   перехватывается). `docs/ROUNDTABLE-AUDIO-ENGINE.md` остаётся внешним
   неотслеживаемым файлом. **Решение:** не выдавать host-результат за релизную
   приёмку; перечисленные ворота — отдельным этапом.
10. **Архитектура / долги (без изменений).** Дробление `app.js` отложено
    (`docs/ROUNDTABLE-0.2.11-APPJS-SPLIT.md`); live-события/haptics (этап 3),
    улучшение composer (средние/плотность/сложность), real-time scheduler и
    вынос `command/asr/voice` в `dsm-command` в этот merge не входят.

## 4. Решение стола

- **Регрессия текущего дерева на хосте: PASS.** Все доступные host-слои
  (`cargo test --workspace`, release build, `suite-unit`, `suite-web-ui` 188/188,
  `buttons-smoke`, `reporter-smoke`, `stt-smoke`) зелёные; новых дефектов
  приложения в финальном прогоне не выявлено.
- **Релизные ворота: HOLD.** Текущее дерево — проверенный кандидат, а не релиз.
  До публикации нужны: версия/ release notes 0.2.11 → сборка и подпись `dist/`
  → `suite-artifacts` → VM QA → решение о push `main`.
- **Следующие инженерные шаги:** синхронизировать SMF-фикс с `Open Audio engine`;
  этап 3 Audio Engine (opt-in события/хаптика); composer midrange/richness;
  real-time scheduler; отдельный рефакторинг `app.js` после стабилизации.

## 5. Ссылки

- `docs/AUDIO.md` — Audio Engine, API, лимиты, замеры, SMF-фикс, 188 QA-проверок.
- `docs/CLOCK.md` — часы «Фосфор», сохранённые гаммы, маркеры, наклон, QA.
- `docs/ROUNDTABLE-0.2.11-APPJS-SPLIT.md` — решение не дробить `app.js` сейчас.
- `tests/qa/suite-web-ui.ps1`, `tests/qa/README.md` — актуальный QA-контур.
- Локальные JSON-отчёты прогонов: `%TEMP%\opencode\audio-qa-webui9.json`,
  `audio-qa-unit.json`, `audio-qa-buttons-smoke.json`, `audio-qa-reporter-smoke.json`,
  `audio-qa-stt-smoke.json`.
