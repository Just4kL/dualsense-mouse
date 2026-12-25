# Стол переговоров RC9.3 — STT 0.2.4 (без обязательного «Jarvis», живой оверлей) и новая иконка

Дата: 2026-12-25. База: `0.2.10-beta-rc9.2` (коммит `282108b`, релиз
`v0.2.10-beta-rc9.2`). Цель: **`0.2.10-beta-rc9.3`** — закрыть запрос
владельца по STT 0.2.4 и интегрировать новую иконку
`dualsense_icon.png` с оптимизацией веса.

## 0. Вход владельца

- STT: «Слишком быстрые записи, много ошибок. А также необходимо выключить
  Woke команду Jarvis, так как она мешает выполнять сами запросы. Обработчик
  медленный, и часто ошибается нет видимого диапазона и диаграммы
  (стенограммы) звука при записи. Пользователь не понимает, была ли успешна
  запись команды или нет. Готов к реальным тестам записи команд на
  микрофон. Жду твоей команды, когда будешь готов.»
- Иконка: «нарисована иконка (PNG) для нашей программы. Размер и вес
  программы не был заранее отработан. найдёшь в папке с программой
  `dualsense-mouse`.»

## 1. STT 0.2.4

- **Кодовое слово необязательно:** `wake_word_required` (default `false`,
  clamp/старые конфиги → `false`); `strip_wake` принимает и снимает
  `Jarvis`/`Джарвис`/`жарвис`/`hey Jarvis` и ASR-суффиксы
  `Джарвист`/`Джарвиз`. В `auto`: известная команда/приложение без слова
  выполняются, остальное — диктовка; с `wake_word_required=true` — прежний
  строгий guard (hint «Скажите: «Jarvis, …»», без вставки в текст).
  `commands`: все фразы в маршрутизатор, неизвестная — ошибка.
- **Хост/UI:** `src/stt_config.rs` (`UI_KEYS`, defaults, clamp, тесты),
  карточка «Голосовой ввод» в `src/ui/app.js` — тумблер «Требовать кодовое
  слово «Jarvis»» и обновлённые подсказки/примеры; `/api/stt/config`
  сохраняет и перезапускает STT.
- **Точность/скорость:** локальный патч `vendor/tinyasr/src/file.rs`
  (`set_single_piece`): для записей ≤20 с декодирование одним фрагментом
  без разрезания по `open_end`; хвостовая тишина 0.2 с; hotwords из
  конфига (кодовое слово, `app_aliases`, фразы `custom_commands`) через
  контекстное смещение; потоков до 4. `--feed-wav` читает hotwords из
  `--data-dir`.
- **Относительная громкость:** `try_volume_delta` + `VolumeUpBy(u8)` /
  `VolumeDownBy(u8)` в парсере/маршрутизаторе/действиях/`describe`:
  «прибавь/увеличь/подними/добавь/повысь звук|громкость на N [процентов]»,
  «убавь/уменьши/опусти/сбавь/снизь/приглуши … на N», EN
  `turn up/down the volume by N`, `turn volume down by N`. Причина:
  ASR пишет «прибавь звук на 20%» → нормализация «на 20», прежний парсер
  не распознавал и в `auto` вставлял фразу в документ.
- **Оверлей:** `overlay.rs` переписан (700 px, H_REC=168/H_NOTICE=132,
  история 150 столбцов, пиковая линия, RMS/пик в дБ, 2-строчный wordwrap,
  длительные уведомления); `audio.rs` — `CaptureOutcome { peak, rms_db }`,
  `MicCapture::{dbfs, peak}`, `rms_to_dbfs`, затухание тишины.
- **Цикл записи (`main.rs`):** смена фокуса больше не отменяет запись
  (проверка активного поля/окна перед вставкой сохранена); тишина
  (`peak < 0.005 && rms_db < -55`) → «Речь не записана — тишина» с
  длительностью/пиком без запуска ASR; Busy с длительностью/пиком и
  `ext.pump()` до декодирования; Done/Error/Prompt с «Услышано: … → …»,
  временем записи/распознавания, удержанием 3.4–6 с; `recording_hint`
  учитывает режим и `wake_word_required`; `--mic-test` печатает
  peak/rms в дБFS и ASR ms.
- **Версия/доки:** `extensions/stt/Cargo.toml`, `Cargo.lock`,
  `extension.json` → 0.2.4; README 0.2.4; QA `suite-stt-smoke.ps1` и
  `tests/vm/stages/20-app-smoke.ps1` обновлены (wake-word-off по
  умолчанию, strict opt-in, RU-фразы, `wake_word_required` в API).

## 2. Иконка

- Исходник `dualsense_icon.png`: 1254×1254, RGBA (alpha=255), 1 751 263
  байт. Мастер перенесён в `assets/dualsense_icon_master.png` (только для
  пересборки, в поставку не входит; файл в корне удалён); оптимизированный
  preview — `assets/dualsense_icon.png` 512×512, 256 цветов, 52 761 байт.
- `installer/assets/dsm.ico`: 9 размеров 16/20/24/32/40/48/64/128/256 px,
  71 903 байта (BMP 32bpp ≤64 px с unsharp mask, PNG 256 цветов для
  128/256 px; truecolor PNG дал бы ~178 КБ). Генератор —
  `scripts/build-icon.py` (Pillow, dev-time).
- `build.rs`: для GNU Windows x86_64 находит `windres`, компилирует
  `app_icon.rc` (ICON id 1 + VERSIONINFO: ProductName/FileDescription
  `Just4Sense Mouse`, CompanyName `Just4KL / Just4Sense`, FileVersion/
  ProductVersion из `Cargo.toml`, Copyright) и линкует объект только в
  `dualsense-mouse`; при отсутствии windres — предупреждение и сборка без
  ресурса.
- `src/shortcut.rs`: удалён генератор фиолетовой иконки (`Canvas`,
  32×32); `build_ico()` возвращает `include_bytes!("../installer/assets/dsm.ico")`
  — трей и ярлыки используют те же байты, `%LOCALAPPDATA%\DualSenseMouse\dsm.ico`
  обновляется при изменении; тест `ico_is_valid_multi_size`.
- `src/web.rs`: `/favicon.ico` → 200 `image/x-icon` с embedded ICO
  (вместо пустого 204); `src/ui/index.html` — `<link rel="icon">`.
- MSI/ARP/ярлыки установщика используют обновлённый `installer/assets/dsm.ico`.
- QA: `suite-artifacts.ps1` — `rc93_app_icon_multisize_and_exe_resources`
  (ICO 9 размеров/диапазон веса, VersionInfo EXE, извлекаемая иконка);
  `suite-web-ui.ps1` — `rc93_favicon_served_and_linked`.

## 3. Проверки

- Unit: STT **73 passed** (`cargo test --release` в `extensions/stt`);
  ядро **277 passed / 4 ignored**, helper 16/1 ignored, reporter 11,
  Swipe-KeyPad 65+2; `release_artifacts_signatures_verify` — PASS.
- Бенчмарк/маршрутизация STT 0.2.4: `--feed-wav` RU SAPI WAV — 0.33–0.46 с
  (0.2.3 ~0.29–0.45 с), фразы с паузами и «Джарвис» распознаны точнее
  (см. `docs/release-notes-0.2.10-beta-rc9.3.md`); dry-run маршрутизация:
  «прибавь звук на 20 процентов» → 20%, «Джарвист, прибавь звук» → 10%,
  обычная фраза → dictation, strict → hint, commands+unknown → error.
- Host QA: **243/243 PASS** (`qa-20261225-224139`, финальные артефакты; unit 4,
  artifacts 29/29 — `rc93_app_icon_multisize_and_exe_resources`, web-ui 147/147
  — `rc93_favicon_served_and_linked`, buttons-smoke 10, reporter-smoke 13,
  stt-smoke 40/40). Промежуточный прогон `qa-20261225-223819` также 243/243;
  до него был флейк `profile_select_control` под параллельной нагрузкой VM
  (вотчер штатно сбрасывает ручной профиль при смене target) — тест сделан
  устойчивым (повторное применение выбора в пределах 5 с в
  `suite-buttons-smoke.ps1`).
- VM QA (`tests/vm`, свежая Windows 11 24H2, `DSM_OLD_MSI=RC9.1`):
  **PASS 160/160** (`QA_SUMMARY suite=windows-vm pass=160 fail=0 critical=0`,
  `FINAL RESULT: PASS`; `vm-install-security` 42 — 12 `upgrade_*` RC9.1 → RC9.3,
  `Version = 0.2.10-beta-rc9.3`, main exe `6CCFBBFB4D2C…`, 6 payload SHA-256,
  ARP одна запись, `InstallDir`/автозапуск/данные целы; `vm-app-buttons` 66 —
  включая `stt_route_no_wake_default_in_vm`,
  `stt_route_wake_guard_when_required_in_vm`, `stt_api_config_roundtrip_in_vm`
  (`wake_word_required`); `vm-updates-pin` 35, `vm-reporter` 10, `vm-rollback`
  7). Первый прогон VM упал на `app_started_http_url`: временная запись
  `HKCU\...\Run` (`AUTOSTART=1`) из upgrade-сценария была обработана
  логин-шеллом с задержкой после очистки stage 10, авто-запущенный экземпляр
  занял single-instance mutex (второй экземпляр открыл Edge и не записал
  `DSM_TEST_URL_FILE`). Исправлено в харнессе: stage 10 убивает авто-запуск в
  конце, stage 20 — повторно перед запуском тестового экземпляра; чистый
  повторный прогон — PASS 160/160. `tests/vm/last-run-serial.txt` обновлён.
- Артефакты: `suite-artifacts` 29/29 PASS, `release_artifacts_signatures_verify`
  PASS, `sha256sums_verify` PASS; `DualSenseMouse.exe` 3 443 200 B
  (`6ccfbbfb…89e775`), MSI 3 977 216 B (`25510121…f3e6c`), portable zip
  3 634 008 B (`d3a491a1…0041`), `stt-0.2.4.zip` 36 748 427 B
  (`ccd6216c…173f`), `update-manifest.json` 111 483 B (`7247e762…89d9c`) +
  `.sig` (`974bbfeb…cb99c`), `SHA256SUMS.txt` 649 B (`ff6f68e9…5247f`).

## 4. Риски и ограничения

- Живой микрофонный тест STT 0.2.4 (реальный голос, уровень/волна, итоги
  записи, отсутствие обязательного «Jarvis») — за владельцем; после
  релиза передать точную сборку и инструкцию.
- `wake_word_required=false` повышает риск ложных срабатываний на известные
  команды в шуме — документировано, есть тумблер строгого режима.
- Точность tinyasr зависит от микрофона/дикции; карточка/оверлей помогают
  диагностировать тишину/уровень.
- 0.2.11 (RAM/DoS, split `app.js`) не начата.
- `docs/ROUNDTABLE-AUDIO-ENGINE.md` (чужая untracked-задача) и
  `C:\Open Code projects\Open Audio engine` не затрагивались.

## 5. Чек-лист

- [x] STT 0.2.4 (код, тесты, сборка, zip, README, host UI/config, QA VM).
- [x] Иконка (assets, ICO, EXE-ресурс, трей/ярлыки, favicon, MSI, QA).
- [x] Доки/чeйнджлог: release notes rc9.3, changelog app+stt, README,
  TRUST, UPDATES, TODO, tests/vm/README.
- [x] Host QA 243/243 (`qa-20261225-224139`) и VM QA 160/160 (`tests/vm/last-run-serial.txt`).
- [ ] Коммит, тег `v0.2.10-beta-rc9.3`, push, GitHub Release (8 ассетов).
- [ ] Сигнал владельцу о готовности к живым микрофонным тестам.
