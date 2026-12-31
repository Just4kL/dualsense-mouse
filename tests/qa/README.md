# QA-контур

`run-qa.ps1` собирает результаты слоёв в `reports/qa-<время>/qa-report.{json,md}`.

| Слой | Скрипт | Что проверяет |
| --- | --- | --- |
| `unit` | `suite-unit.ps1` | `cargo test` ядра/helper, STT, `dsm-reporter`, Swipe-KeyPad (release) |
| `artifacts` | `suite-artifacts.ps1` | наличие файлов `dist`, версии/размеры/SHA-256 манифеста, `SHA256SUMS.txt`, подписи релизных exe |
| `web-ui` | `suite-web-ui.ps1` | запуск dist-exe в dry-run, `/api/bootstrap`, статика, конфиг, headless Edge DOM, CDP 390×844 (`cdp-eval.ps1`: overflow, hit-test слоёв, скриншоты), синтетический локальный Steam-фикстур (обои + превью) |
| `buttons-smoke` | `suite-buttons-smoke.ps1` | пауза/возобновление ввода, профиль, античит-предохранитель, watchdog потоков |
| `reporter-smoke` | `suite-reporter-smoke.ps1` | отправка отчёта в mock GitHub endpoint, заголовок/тело/редакция, дедупликация, очередь без токена |
| `stt-smoke` | `suite-stt-smoke.ps1` | STT 0.2.7: `--check-config` (в т.ч. `toggle` и `max_record_secs` 1–300, сырой JSON: неизвестный type/пустой target/битый JSON), smoke-запуск и базовые проверки расширения |
| `windows-vm` | `tests/vm/stage2.ps1` + `stages/` | чистая Windows 11: установка MSI, безопасность, PIN, обновления, reporter |

```powershell
powershell -ExecutionPolicy Bypass -File tests\qa\run-qa.ps1            # host-слои
powershell -ExecutionPolicy Bypass -File tests\qa\run-qa.ps1 -SkipUnit  # быстро, без cargo
powershell -ExecutionPolicy Bypass -File tests\qa\run-qa.ps1 -Vm       # + офлайн VM (~15 мин)
```

Шкала багов: `low` (1), `average` (2), `moderate` (3), `severe` (4),
`critical` (5, **need patch immediately** — блокировка курсора/ввода или
зависание процесса, мешающее пользоваться ПК). Exit code `2`, если есть
хотя бы один fail; критические перечисляются отдельно.

Скрипты используют только PowerShell + `cargo` + Edge (headless) на хосте;
Python нужен только для VM-стенда (`tests/vm/*.py`), путь ищется через
`DSM_PYTHON`, стандартные per-user установки Python или `PATH`.
`cdp-eval.ps1` — общий хелпер headless Edge (точный viewport 390×844/1024×768/1440×900,
вычисление JS-метрик и PNG-скриншоты через DevTools Protocol).
RC7 добавил CDP-проверки высот контролов (38 px), видимости обоев по пикселям
(on/off скриншоты 1440×900), планшета 1024×768, стрелок ARIA-вкладок, а также
API настроек Swipe-KeyPad (`/api/swipe/config`), предупреждение о битом
`stt/config.json` (резервная копия) и статическую проверку отсутствия dev-жаргона.
RC8 добавил проверки Credit / «О программе» (API `/api/about`, SVG-заставка
`/credit-splash.svg`, CDP-рендер и доступность в простом режиме), миграцию
старых пресетов DOOM в «Стандарт» и редактор раскладки (`jump`, `prev_weapon`,
`next_weapon`).
RC9 добавил проверки ассетов и экрана «Электроника» (самотесты парсера
`Electronika.__test.run()`, 4 картриджа, Canvas-рендер, переключение картриджа
и ввод с клавиатуры), а также точную строку копирайта Credit
`© 2026 Just4Sense product of Just4KL brand. All rights reserved.`
RC9.4 добавил `rc94_fx_overlay_visible_across_window` (частицы `.fx-over` поверх
всего окна, `fxOverZ=40`). RC9.5 проверяет «Электронику» 1.1.0: геймпад идёт через
общий live-поток (`Electronika.setPad`/`/api/electronika/active`, без
`navigator.getGamepads`), `display.electronika_capture` и TTL 5 с, легенду/статус
геймпада, `__test.overlayRect()` (70,78,340×124 — пузырь THE END по центру LCD) и
живое управление через `/api/dev/link` (D-pad/левый стик, Options — пауза,
× — продолжить, R1/L1 — смена картриджа).
RC9.6 проверяет драйвер 1.2.0/ABI 3 (RumblePad 2, HID PID, `OEMForceFeedback` в
INF), лексикон Swipe-KeyPad 0.3.2 (75 000 RU + 65 000 EN слов, `lexicon.bin`
2 418 095 Б), новые настройки/эмуляцию/макросы/курсор, полный аудит английского
UI (headless Edge обходит все экраны, вкладки и «Электронику» — кириллицы вне
документов, changelog и логов быть не должно) и STT 0.2.7 (hotwords до 128,
встроенные команды, запись «ВКЛ / ВЫКЛ» и до 300 с, `MAX_PHRASES` 64).
RC9.7 проверяет STT 0.2.7: сегменты «Режим записи» (`Удержание` / `ВКЛ / ВЫКЛ`) и
«Максимальная длина записи» (`30 / 60 / 120 / 300 с`) в карточке Jarvis,
roundtrip `/api/stt/config` (`toggle`, `max_record_secs` 1–300), `--check-config`
(`toggle`, `max_record_secs` 300 ok / 301 отклоняется), предел `MAX_RECORD_SECS=300`
при дефолте 60, а также доступность темы `rc97_theme_a11y_focus_motion`
(`:focus-visible`, `prefers-reduced-motion`, `forced-colors`, клавиатурная
навигация вкладок, локализация).
Цифровые часы RC9.7 (7 сегментов, RETRO CHRONO): `rc97_clock_palette_default_auto`
(`app.clock_palette=auto`), `rc97_clock_palette_config_roundtrip` (`silver`/`red`/`auto`
через `/api/config`), `rc97_clock_ui_css_i18n_static` (чип `#hdr-clock` в шапке,
карточка `#simple-clock-card` на Главной, селектор в «Система → Оформление», CSS
6 гамм/`forced-colors`/`prefers-reduced-motion`, EN-строки),
`edge_rc97_clock_header_and_home_card_rendered` (headless DOM: 6 цифр, `ck-seg is-on`,
`data-clock-palette="green"` для «Авто» в светлой теме, выбран `auto`) и
`edge_cdp_rc97_clock_digits_auto_theme_and_palette_switch` (CDP 1440×900: цифры и
секунды горят, «Авто» = зелёный днём / серебро с золотом ночью, выбор `amber`
сразу применяется к шапке и карточке и возвращается к `auto`).
`run-qa.ps1` по умолчанию хранит только последний отчёт (`-KeepReports 1`; можно задать N), старые папки
`reports/qa-*` удаляются автоматически; текущий прогон не удаляется.
Временные данные приложений создаются в `%TEMP%\dsm-qa-*` и удаляются в `finally`.

0.2.11 Audio Engine (`dsm-audio`): `suite-unit.ps1` дополнительно гоняет
`cargo test --manifest-path crates\dsm-audio\Cargo.toml --locked` (318 тестов).
`suite-web-ui.ps1` проверяет `GET /api/audio/status` (ленивый сервис, лимиты),
401/403/413 на реальном loopback-сервере, загрузку WAV/MIDI, матрицу экспорта
WAV 4 формата × 2 частоты × 1/2 канала, `render`, `export-midi` round-trip,
ошибки транспорта/валидацию, живой WASAPI smoke с тихим WAV (или чистую
деградацию без устройства), а также карточку «Аудио» в headless Edge/CDP
(1440×900: загрузка через file input, Render, ленивость; 390×844: одна колонка
без горизонтального переполнения). `cdp-eval.ps1` автоматически нажимает
«Настроить без геймпада» (`#ob-skip`), если rc9.8 показывает стартовый экран
подключения без живого контроллера (отключается ключом `-NoSkipOnboarding`).
EN-аудит `rc96_english_ui_no_russian_leftovers` обходит и экран «Аудио».

## Умный кэш проверок (quietloop)

Чтобы не гонять одни и те же QA-проверки на неизменённых входах, в корне
репозитория лежит `quietloop.yml`, а в `tests/qa/quietloop-suite.ps1` — адаптер
между JSON-отчётами `suite-*.ps1` (они всегда выходят с кодом 0) и JUnit XML,
который читает quietloop (`adapter: junit`). quietloop
(https://github.com/litsense-labs/quietloop, MIT; Node.js 22+) установлен
глобально (`npm install -g quietloop`), состояние кэша/логов — в
`.claude/state/` (в `.gitignore`). Проверка считается по хэшу входов job'а,
команде, манифестам и `keyCommands` (SHA-256 исполняемого EXE и `stt.exe`);
успешный job на тех же входах пропускается, упавший — запускается снова;
`--force` запускает всё принудительно.

```powershell
$env:Path = "$env:LOCALAPPDATA\Programs\nodejs;$env:Path"   # Node.js 22+ (если ещё не в PATH)
$env:DSM_QA_EXE = 'C:\...\stage\DualSenseMouse.exe'         # stage-сборка; без переменной — dist\DualSenseMouse.exe
quietloop quick          # unit + buttons + reporter + stt (без 15-минутного web-ui)
quietloop full           # всё, включая web-ui (headless Edge/CDP)
quietloop run web-ui --force
quietloop why web-ui     # из чего состоит ключ и будет ли job пропущен
```

В `quick`/`full` шаги идут так: сначала параллельно `unit`, `buttons`,
`reporter`, `stt`, затем `web-ui`. `artifacts` (проверка `dist`, версии и
подписей) — отдельный optional-job, в рабочие workflow не входит: запускать
`quietloop run artifacts` после staging релиза. Скрипты `suite-*.ps1` и
`run-qa.ps1` остаются полностью самодостаточными; quietloop — надстройка для
повторных прогонов QA.

0.2.12-beta.1: шкурки (`src/skins.rs`, `src/ui/skins.js`, `src/ui/skins.css`) —
`suite-web-ui.ps1` проверяет каталог/активацию встроенной `vice-pastel`, выдачу
SVG-ассета с CSP и токеном, отказ чужого пути/без токена, офлайн-рендер звуков
оболочки (`click`, `splash`, `power-on`, `power-off`, `ambient`, `ambient-stop`),
импорт/удаление ZIP (`qa-mini`), отказ битого ZIP, переключатель звука, а также
CDP-слои/реакции/параллакс/teardown и адаптив 390×844; статическая проверка
санитайзера/лимитов/документов Workshop.

0.2.12-beta.2: громкость оболочки (`app.ui_skin_volume`) и предпросмотр
звуков — API `POST /api/skins/settings {volume}` (clamp 0..100), CDP-проверка
ползунка `#skin-volume` и селектора `#skin-preview-kind` (7 звуков), EN-строки.

0.2.12-beta.3: вторая встроенная шкурка `aurora-glass` (8 слоёв, 12 реакций,
`aurora-orb.svg`) и звуковые стили на шкурку: API dry-run `audio.style`,
проверки `aurora-flow`/`aurora-splash`/`aurora-power-on`/`aurora-power-off`,
запрет удаления встроенной; CDP-селектор из 3 пунктов и переключение
`vice-pastel` → `aurora-glass` → `default`.

0.2.13-beta.1: генеративный Song Engine — 4 дефолтные песни (`song-racer`/`song-toon`/
`song-kitchen`/`song-ocean`), `theme.kind="song"`, `theme.song.*`, UI-селектор на 26 опций и
блок «Песня»; QA обновлены: `electronika_audio_api_prepare_event_export`,
`electronika_live_music_and_128_events_per_second`, `electronika_themes_tokyo_drift_and_five_variants`
(`nu-pogodi → song-toon`), CDP-ожидания подготовки песен и переключение `song-racer` →
`song-ocean`; новые unit-тесты `crates/dsm-audio/src/song.rs` (6) и планировщика (2).
