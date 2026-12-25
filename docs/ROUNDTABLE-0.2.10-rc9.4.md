# Стол переговоров RC9.4 — исправления после живого теста STT 0.2.4 и проверка с оболочкой Smooth

Дата: 2026-12-25. База: `0.2.10-beta-rc9.3` (`7e18e99`). Цель:
**`0.2.10-beta-rc9.4`** — устранить проблемы, найденные владельцем при
первом живом тесте STT 0.2.4, и проверить работу с оболочкой Smooth.

## 0. Вход владельца

- «вышла ошибка. при попытке начать голосовой ввод команд, начали
  происходить сбои, и постоянные переключения чего-то, дёргалось вибро, и
  окна то сворачивались, то разворачивались.»
- «эффекты падения частиц (погоды) теперь почти не видны, потому что
  глубоко вниз ушли по слою. Также они теперь не показываются с самой
  верхней части программы и слева тоже (исправить).»
- «При нажатии кнопки MUTE программа слишком быстро скидывает запись,
  некорректно работает с ней. Нет понятного минимального окна ожидания
  команды. Записи голоса должны храниться только в RAM и сбрасываться после
  перезагрузки, а после выполнения команды вообще стираться и нигде не
  храниться.»
- Видео `20261225-2009-30.7677535.mp4` (57 с) и скриншот; позднее: «на VM
  можно установить https://github.com/fursonek/smooth и проверить работу с
  этой оболочкой.»

## 1. Диагностика

- Видео (ffmpeg-раскадровка 1 fps + верхние полосы 130 px): после
  подключения DualSense в 10–57 с видны повторные записи **0.2–0.7 с** и
  сообщения «Речь не распознана» / «Слишком коротко»; оверлей в момент
  записи показывает «отпустите клавишу, чтобы остановить» (режим удержания).
  Пользователь нажимает Mute коротко → запись мгновенно останавливается.
- В 5.5–7 с видео поверх браузера открывается панель Smooth (домашняя
  панель: медиа, To do, уведомления, календарь), а инспектор зоны в самом
  приложении показывает профиль **«Игры / Steam»** и фокус **`smooth.exe`**
  (обычный профиль — «Яндекс Браузер»).
- Лог приложения (`%LOCALAPPDATA%\DualSenseMouse\logs\app.log`): после
  запуска rc9.3 в 23:07:28 — два кратких отключения/подключения контроллера
  (23:09:11–23:09:39, USB HID 1167; до начала записей, вероятно физическое
  переподключение/сброс), затем штатные записи STT без падений расширения.
- `smooth.exe` (v0.4.1, `C:\Users\FedorK\Downloads\smooth.exe`, запущен
  22:16) — оболочка Windows 11 (панель/Start/домашняя панель/Alt+Tab),
  полноэкранные topmost-окна. `watcher.rs` по эвристике
  «полноэкранное не-браузерное окно» принимал `smooth.exe` за игру →
  профиль «Игры / Steam» (Handoff) при каждом открытии панели Smooth и
  возврат обратно. В `feedback.rs` каждый переход сцены (`prev != want`,
  `prev = Rich`) отправлял импульс вибрации 96/48 на 90 мс → «дёргалось
  вибро» и «постоянные переключения». Свои анимации/переключения окон
  делает сама Smooth; наш вклад — уход в Handoff/обратно — устранён.
- CSS: в rc5 стояло `.fx-over { z-index: 0; }`, а `.app { position: relative;
  z-index: 1; }` — канвас частиц оказался под всем приложением; видны были
  только пустые места фона. Возврат `.fx-over { z-index: 40; }` (как в
  базовом правиле rc3) кладёт снег/дождь/листья/пыльцу поверх всего окна
  (pointer-events: none; ниже модалок/тостов/оверлея обновлений).
- STT: запись нулевых/ошибочных веток уже не писала звук на диск, но PCM
  затирался ручным циклом `for s in &mut pcm { *s = 0.0; }` (компилятор
  вправе оптимизировать такое затирание), промежуточные буферы ресемплера
  и `scratch` не затирались; после `--feed-wav`/`--mic-test` PCM не
  затирался. Файлов аудио в `%LOCALAPPDATA%\DualSenseMouse` не обнаружено.

## 2. Реализация

### STT 0.2.5

- `config.rs`: `min_record_ms` (500..=5000, default 1500), clamp,
  валидация в `--check-config`, тесты.
- `main.rs`: `State::Recording` получил `latched`, `voice_seen`,
  `max_level`, `quiet_since`; чистые часы `tap_latch_stop(elapsed_ms,
  min_ms, voice_seen, quiet_ms)` + константы `TAP_SILENCE_STOP_MS=700`,
  `TAP_IDLE_WAIT_MS=6000`, `TAP_LATCH_MAX_MS=12000`, `VOICE_LEVEL_MIN=0.04`.
  Короткое отпускание до `min_record_ms` → `latched=true`; стоп по паузе
  после речи / по 6 с тишины / по 12 с / по повторному нажатию; удержание
  дольше окна и отпускание — немедленный стоп; `toggle` без изменений.
  `recording_hint(cfg, lang, editable, latched, min_left_ms)` — понятные
  подсказки; оверлей показывает «мин. окно · ещё N с» / «жду команду…».
- `zeroize`: зависимость STT; `pcm.zeroize()` после ASR и во всех ветках
  (тишина, ошибка микрофона, слишком коротко, выход); `audio.rs` затирает
  `mix_mono`, `samples`, `scratch` и хвост сверх лимита. Аудио — только RAM,
  после команды уничтожено; на диск ничего не пишется.
- `--check-config` выводит `min_record_ms`; `Cargo.toml`, `Cargo.lock`,
  `extension.json` → 0.2.5; README/STT.md/VOICE-OPERATOR.md обновлены.

### Хост/UI

- `src/watcher.rs`: `is_shell_exe` (`smooth.exe`), `keep_real_target` —
  последняя реальная цель для fg/cursor, если текущая — оболочка; в
  `non_game_exe` добавлен `smooth.exe`; unit-тест
  `smooth_shell_is_transparent_for_profile_and_never_a_game`.
- `src/feedback.rs`: `RUMBLE_COOLDOWN = 1800 мс`, поле `last_pulse`,
  ограничение импульсов при смене сцены; unit-тест
  `rapid_scene_changes_are_rate_limited_for_rumble_but_update_lightbar`.
- `src/ui/style.css`: `.fx-over { z-index: 40; }`; QA
  `rc94_fx_overlay_visible_across_window`.
- `src/ui/app.js`: подсказка тумблера Mute в карточке STT обновлена под
  новое поведение (короткое нажатие — окно ожидания и авто-стоп по паузе).
- `tests/vm`: в `build_app_media.py` добавлена опциональная упаковка
  `smooth.exe` в ISO (`DSM_SMOOTH_EXE` / `tests/vm/tools/smooth.exe`),
  новый этап `stages/25-smooth-shell.ps1` (если `smooth.exe` есть в
  `C:\Test`): запускает оболочку Smooth, выводит её окно в foreground,
  проверяет через `/api/live`, что профиль не переключился на
  `games`/`handoff` и foreground-цель осталась реальным приложением, затем
  завершает Smooth и проверяет восстановление.

## 3. Проверки

- Unit: STT **74 passed** (`tap_latch_waits_min_window_and_stops_on_pause_or_idle`,
  `min_record_ms` clamp/validate); ядро **279 passed / 4 ignored** (+2:
  `smooth_shell_is_transparent_for_profile_and_never_a_game`,
  `rapid_scene_changes_are_rate_limited_for_rumble_but_update_lightbar`),
  helper 16/1 ignored, reporter 11, Swipe-KeyPad 65+2.
- Host QA: **245/245 PASS** (`qa-20261225-233737`, финальные артефакты; unit 4,
  artifacts 29/29, web-ui 148/148 — включая `rc94_fx_overlay_visible_across_window`
  и обновлённую проверку `edge_cdp_layers_and_wallpaper_hit_test` с `fxOverZ=40`,
  buttons-smoke 10, reporter-smoke 13, stt-smoke 41/41 — включая
  `stt_feed_wav_leaves_no_audio_files` и `min_record_ms=1500` в
  `stt_check_config_ok_with_shell_enabled`). Промежуточный прогон
  `qa-20261225-233408` упал только на устаревшем ожидании `fxOverZ=0` в
  `edge_cdp_layers_and_wallpaper_hit_test` (проверка обновлена на 40 — новая
  цель RC9.4).
- VM QA (`tests/vm`, Windows 11 24H2, быстрый overlay `appbase.qcow2`,
  `DSM_OLD_MSI=RC9.3`): **PASS 168/168** (`vm-install-security` 42 — 12
  `upgrade_*` RC9.3 → RC9.4, main exe `F0D8E15B7022…`, 6 payload SHA-256,
  ARP/InstallDir/автозапуск/данные целы; `vm-app-buttons` 66; `vm-updates-pin`
  35; `vm-reporter` 10; `vm-rollback` 7; `vm-smooth-shell` 8/8 — Smooth 0.4.1
  с `vcruntime140.dll` и `SMOOTH_TEST=1`: 2 процесса, окно выведено в
  foreground (`rawFg=smooth.exe`), 2.5 с `/api/live` = `notepad/normal/notepad.exe`,
  `bad=0`; `--quit`/`--restore`, процессов не осталось). Быстрый прогон —
  **165 с** (2.75 мин) вместо ~13–15 мин. `tests/vm/last-run-serial.txt`
  обновлён. По пути исправлено: Win11 Notepad ищется по окну среди процессов
  `notepad` (лаунчер через app alias имеет другой PID); Smooth импортирует
  `VCRUNTIME140.dll` (в чистом офлайн-образе только UCRT) — DLL кладётся в
  `tools/` и пакуется в ISO рядом с `smooth.exe`; для детерминированного
  автотеста используется `SMOOTH_TEST=1` (hands_off: без глобальных хуков
  ввода, ошибки в stderr вместо MessageBox) и `SMOOTH_HOME=C:\Test\smooth-home`.
- VM-инфраструктура: `build_app_base.py` (один раз, 698 с) → `appbase.qcow2`;
  `run_app_vm.py` — fast overlay по умолчанию (165 с), overlay удаляется,
  `--full` — старая чистая установка; устаревшие QA-прогоны, старые логи,
  ISO/overlay и старые артефакты `dist/` удалены (оставлен MSI RC9.3 для
  upgrade-теста).
- Артефакты: `suite-artifacts` 29/29 PASS, подписи PASS, `sha256sums_verify`
  PASS; `DualSenseMouse.exe` 3 444 224 B (`f0d8e15b…bec5`), MSI 3 977 216 B
  (`ca8b9f41…6b4d`), portable zip 3 634 352 B (`c663d149…48065`),
  `stt-0.2.5.zip` 36 751 372 B (`379dc09b…c2b44`), `update-manifest.json`
  116 602 B (`15dbca0d…3c10`) + `.sig` (`8e99356c…18b9d`), `SHA256SUMS.txt`
  649 B (`93362346…b560`).

## 4. Риски/ограничения

- Tap-latch использует адаптивный порог по сглаженному уровню; при очень
  тихом микрофоне или постоянном фоне запись завершится по 12 с или второму
  нажатию; `min_record_ms` настраивается в `stt/config.json` (500..5000).
- Smooth — сторонняя оболочка (GPL-3.0); в репозиторий не коммитится,
  используется только в офлайн-VM-тесте.
- Живой микрофонный тест — за владельцем.
- 0.2.11 не начата; `docs/ROUNDTABLE-AUDIO-ENGINE.md` и `Open Audio engine`
  не затрагивались.

## 5. Чек-лист

- [x] STT 0.2.5 (min window/tap-latch, zeroize, тесты, README).
- [x] Smooth-прозрачность watcher, cooldown вибрации, тесты.
- [x] Частицы `.fx-over` z-index 40 + QA.
- [x] Доки/чeйнджлог rc9.4 (app + stt 0.2.5).
- [x] Сборка/подписи/манифест, host QA 245/245, VM QA 168/168 с Smooth
  (быстрый overlay, 165 с).
- [ ] Коммит, тег `v0.2.10-beta-rc9.4`, push, GitHub Release.
- [ ] Сигнал владельцу.
