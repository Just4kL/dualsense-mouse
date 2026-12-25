# Стол переговоров RC9.5 — «Электроника» с геймпада, пузырь «THE END» и детальные картриджи

Дата: 2026-12-26. База: `0.2.10-beta-rc9.4` (`e9bb9a0`). Цель:
**`0.2.10-beta-rc9.5`** — научить «Электронику» управлению с геймпада через
существующий механизм ввода приложения (без отдельного JS-опроса
контроллера), исправить смещение пузыря окончания игры «THE END», сделать
картриджи детальнее и качественнее, синхронизировать документацию и добавить
свежие скриншоты. Аудиодвижок (`dsm-audio`) остаётся внешней задачей.

## 0. Вход владельца

- «электроника не понимает команды геймпада… нужно чтобы управление шло
  через существующий механизм ввода приложения, а не через отдельный опрос
  контроллера в JS; продумать понятное управление с геймпада»;
- «в "Электронике" пузырь "the End" смещён относительно LCD»;
- «игры менее детальные и качественные, чем оригиналы/исходники»;
- «звука пока нет — аудиодвижок в работе» (интеграция не входит в RC9.5);
- ранее в этом цикле: быстрый запуск VM (без переустановки Windows на
  каждый прогон), удалить устаревшие тестовые прогоны, синхронизировать
  README/`Cargo.toml` с RC-тегом, добавить скриншоты.

## 1. Анализ и решения

### 1.1. Управление с геймпада через существующий live-поток

- В приложении уже есть единственный источник состояния геймпада для UI —
  NDJSON-поток `/api/stream` (`state.live`: `pressed[]`, `lx/ly/rx/ry`,
  `l2/r2`, …; полный кадр ~10 Гц + компактные кадры при изменении ввода).
  Отдельный опрос `navigator.getGamepads()` в браузере не нужен и не
  используется (в `electronika.js`/`app.js` его нет).
- `src/ui/app.js`: `pushElectronikaPad()` вызывает
  `window.Electronika.setPad(state.live || null, connected)` из
  `applyLiveData()` (оба пути: компактный и полный кадр), при входе на экран
  и при сбросе live в нейтраль по ошибке потока.
- Захват ввода: пока экран «Электроника» активен, окно в фокусе
  (`document.hasFocus()`), вкладка видима и сессия не истекла,
  `syncElectronikaCapture()` шлёт `POST /api/electronika/active {active:true}`
  и продлевает его каждые 2 с; при уходе с экрана, `blur`, `visibilitychange`
  или `pagehide` — `{active:false}` (на `pagehide` — `keepalive`).
- Хост: `Shared.electronika_capture_until: AtomicU64` (дедлайн
  `GetTickCount64`, 0 = неактивно), TTL 5 с; `electronika_capture_active()`
  (pure-функция, unit-тест `electronika_capture_window_is_bounded`);
  `POST /api/electronika/active` возвращает `{ok, active, ttl_ms:5000}`;
  `display.electronika_capture` в `/api/live` и `/api/bootstrap`.
  В `engine_worker` (`src/main.rs`):
  `capture_input = extension_capture || electronika_capture` — встроенные
  привязки профиля и системные слоты на это время выключены (D-pad/×/Options
  не вызывают Alt+Tab/Ctrl+L/клики браузера), live-поток продолжает отдавать
  сырое состояние. TTL 5 с — fail-safe: закрытая вкладка/сбой браузера
  снимают захват сам.
- `src/ui/electronika.js` (`padStateFromLive`, `applyPadInput`, `setPad`):
  - D-pad `dpad_left/right/up/down` или левый стик (`lx/ly` ±34 от 128) —
    движение;
  - × (`cross`) — по фронту: `over` → «Заново», пауза → продолжить, иначе
    `press('action', true)` для картриджей с `action`; отпускание —
    `press('action', false)`;
  - Options (`options`) — пауза/продолжить, на `over` — заново;
  - L1/R1 (`l1`/`r1`) — предыдущий/следующий картридж;
  - фронты кнопок хранятся в `ui.padPrev`; после смены картриджа
    `selectCartridge` сбрасывает `padPrev`, поэтому `applyPadInput` всегда
    восстанавливает актуальные рёбра после `cycleCartridge` — иначе
    удержание L1/R1 пропускало бы два картриджа (найдено и исправлено
    динамическим QA-тестом);
  - на экране: легенда `.el-pad-legend` (4 чипа) и статус `#el-pad-status`
    («Геймпад подключён · управление идёт через общий live-поток приложения…»
    / «не подключён · работают клавиатура ←/→, Enter/Space и кнопки»).
- Клавиатура (←/→, A/D, W/S, Enter/Space), экранные кнопки, рекорды
  (`dsm-electronika-best-v1`) и выбранный картридж сохранены.

### 1.2. Смещение пузыря «THE END»/«ПАУЗА»

- В `drawDevice` LCD рисуется в локальных координатах после
  `ctx.translate(LCD_X, LCD_Y)` (`LCD_X=140`, `LCD_Y=62`), а `drawOverlay`
  вызывался внутри этого контекста и снова прибавлял `LCD_X`/`LCD_Y` к
  координатам — пузырь уезжал на +140/+62 px вправо-вниз и обрезался краем
  LCD (он и выглядел смещённым/не на месте).
- Теперь `overlayRect()` — локальные координаты LCD: `{x:70, y:78, w:340,
  h:124}` (центр 240,140 = центр LCD 480×280), `drawOverlay` использует
  только их; заголовок «THE END · ИГРА ОКОНЧЕНА», счёт и подсказка
  «× / ENTER / SPACE — ЗАНОВО · L1/R1 — ДРУГАЯ ИГРА»; для паузы — «ПАУЗА»
  и подсказки.
- `runSelfTests()` проверяет, что пузырь внутри LCD (отступ ≥12 px) и
  горизонтально отцентрирован; `__test.overlayRect()` отдаёт геометрию для QA
  (проверка `rc9_electronika_engine_parse_render_selftest`: overlay =
  `{"x":70,"y":78,"w":340,"h":124}`).

### 1.3. Картриджи и рендер (`electronika-games.js`, движок 1.1.0)

- `avtoslalom`: автомобили/грузовики с кабиной, стёклами, фарами и колёсами,
  конусы/дорожные работы, обочины, разметка, следы заноса, дым/искры,
  наклон кузова.
- `nu-pogodi`: курица на насесте, яйца (в т.ч. золотое), волк с корзиной
  (лапы, хвост, морда), треснувшие/разбитые яйца, цыплята, трава и забор.
- `vesely-povar`: повар в колпаке и фартуке, плита с огнём и паром,
  сковорода, детальная еда (блины, яйца, котлеты, пирожки, фрукты),
  уголь/дым, полки.
- `tainy-okeana`: водолаз в шлеме с пузырями, осьминог, риф и водоросли,
  стаи рыб, ракушки с жемчугом, сундуки, сокровища, медузы.
- Рендерер: сетка LCD-сегментов 4 px поверх ламп, улучшенный корпус с
  градиентами, шильдик и декоративные кнопки; механика/`vars`/хуки и
  совместимость с ботом самотеста сохранены (4 картриджа, бот 520 тиков,
  счёт > 0).
- Звук: только события `g.sfx` (журнал в UI), без WebAudio/файлов; внешний
  `dsm-audio` не подключался.

### 1.4. Инфраструктура, доки, скриншоты

- Быстрый VM QA внедрён в RC9.4 (`build_app_base.py` → `appbase.qcow2`,
  `run_app_vm.py` — overlay по умолчанию, `--full`); RC9.5 переиспользует
  базу, тестовый прогон занимает ~3 минуты.
- Версия ядра поднята до `0.2.10-beta-rc9.5` (`Cargo.toml`, `Cargo.lock`,
  VERSIONINFO); STT 0.2.5, Swipe-KeyPad 0.3.1, драйвер 1.1.0 без изменений.
- `release/update-changelog.json` — запись app 0.2.10-beta-rc9.5; новые
  `docs/release-notes-0.2.10-beta-rc9.5.md`, этот стол; обновлены `README.md`
  (версия, возможности, артефакты, скриншоты, документация), `docs/TRUST.md`,
  `docs/UPDATES.md`, `docs/TODO.md`, `docs/ELECTRONIKA.md`, `docs/STT.md`/
  `docs/VOICE-OPERATOR.md` (ссылки на актуальную версию apply).
- Скриншоты: `docs/screenshots/{main,electronika,electronika-ocean,electronika-mobile}.png`
  (headless Edge/CDP по реальному UI 0.2.10-beta-rc9.5; 1440×900 и 390×844).

## 2. Изменения по файлам

- `src/state.rs` — `electronika_capture_until`, `electronika_capture_active()`
  + unit-тест.
- `src/main.rs` — `GetTickCount64`, `capture_input = extension_capture ||
  electronika_capture` в `engine_worker`.
- `src/web.rs` — `GET /api/live`/`/api/bootstrap`: `display.electronika_capture`;
  `POST /api/electronika/active` (TTL 5 с, ответ `{ok, active, ttl_ms}`);
  флаг вставляется в `display_json` после `json!` (лимит рекурсии макроса).
- `src/ui/app.js` — `pushElectronikaPad`, `postElectronikaCapture`,
  `syncElectronikaCapture`, `electronikaShouldCapture`; вызовы из
  `renderElectronikaScreen`, `go()`, `applyLiveData()` (compact/full),
  `markLiveError`, focus/blur/visibilitychange/pagehide.
- `src/ui/electronika.js` — движок 1.1.0: `padStateFromLive`,
  `applyPadInput`, `setPad`, `overlayRect`, легенда/статус, сетка LCD,
  самотесты, экспорт `__test.overlayRect`/`padStateFromLive`.
- `src/ui/electronika-games.js` — переписанная графика/анимации 4 картриджей.
- `src/ui/electronika.css` — легенда/чипы/статус.
- `docs/ELECTRONIKA.md` — раздел RC9.5, API/управление.
- `tests/qa/suite-web-ui.ps1` — `ENGINE_VERSION 1.1.0`, проверки
  `rc95_electronika_gamepad_via_live_stream_static`,
  `rc95_electronika_capture_api_ttl_flag`,
  `rc95_electronika_gamepad_live_stream_controls` (D-pad и стик ведут машину,
  Options — пауза, × — продолжить, R1/L1 — картриджи через `/api/dev/link` в
  live-поток), overlay/легенда в `rc9_electronika_engine_parse_render_selftest`.
- `Cargo.toml`, `Cargo.lock`, `release/update-changelog.json`, `docs/*`.

## 3. Проверки

- Unit: ядро **280 passed / 4 ignored** (+`electronika_capture_window_is_bounded`),
  helper 16/1 ignored, reporter 11, Swipe-KeyPad 65+2, STT 74.
- Host QA: **248/248** PASS (`qa-20261226-003957`).
- VM QA (`tests/vm`, Windows 11 24H2, быстрый overlay `appbase.qcow2`,
  `DSM_OLD_MSI=RC9.4`): **PASS 168/168** (`QA_SUMMARY suite=windows-vm pass=168 fail=0 critical=0, FINAL RESULT: PASS; vm-install-security 42 — 12 upgrade_* RC9.4 → RC9.5 (prev=0.2.10-beta-rc9.4, new main exe F677D62B64F6, 6 payload SHA-256, одна запись ARP), vm-app-buttons 66, vm-updates-pin 35, vm-reporter 10, vm-rollback 7, vm-smooth-shell 8/8; 163 с, overlay удалён; tests/vm/last-run-serial.txt`).
- Артефакты: `suite-artifacts` PASS, подписи PASS, `sha256sums_verify` PASS:
  `DualSenseMouse.exe` 3 472 896 B (`f677d62b…58e4b`), MSI 3 985 408 B
  (`b4ad743e…b0f6d5`), portable zip 3 657 134 B (`ca58bae2…3805d1`),
  `stt-0.2.5.zip` 36 751 372 B (`379dc09b…5c2b44`, без изменений),
  `update-manifest.json` 120 462 B (`47f62fe7…e58b2a`) + `.sig`
  (`e89cc311…f913a`), `SHA256SUMS.txt` 649 B (`6b900511…d7112d`).

## 4. Риски/ограничения

- Внешний аудиодвижок `dsm-audio` не интегрирован — звук «Электроники»
  только события.
- Захват ввода требует фокуса окна; без фокуса встроенные привязки профиля
  продолжают работать, а в игре остаются клавиатура/экранные кнопки.
- 0.2.11 не начата; `docs/ROUNDTABLE-AUDIO-ENGINE.md` и `Open Audio engine`
  не затрагивались.
- Живой микрофонный тест STT 0.2.5 — за владельцем (в VM микрофона нет).

## 5. Чек-лист

- [x] «Электроника» 1.1.0: live-поток → `setPad`, захват ввода TTL 5 с,
  легенда/статус, unit-тест, QA.
- [x] Пузырь «THE END»/«ПАУЗА» по центру LCD (`overlayRect` 70,78,340×124).
- [x] Картриджи: детальная графика/анимации, сетка LCD, бот/самотесты.
- [x] Доки/чейнджлог rc9.5, скриншоты.
- [x] Сборка/подписи/манифест, host QA, VM QA (быстрый overlay).
- [ ] Коммит, тег `v0.2.10-beta-rc9.5`, push, GitHub Release.
- [ ] Сигнал владельцу.
