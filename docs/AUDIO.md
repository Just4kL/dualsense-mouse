# Audio Engine (`dsm-audio`) в Just4Sense Mouse

Статус: этапы 1–2 плана 0.2.11 (workspace + ленивый `AudioService`, `/api/audio/*`,
карточка «Аудио» в «Продвинутом» режиме, WASAPI и офлайн-экспорт). Версия ядра —
`dsm-audio 0.2.0-alpha.11`, версия оболочки — `0.2.10-beta-rc9.8` (рабочая база
0.2.11). Звуковые события «Электроники», системные уведомления и haptic-intent в
этот этап не входят.

## 1. Происхождение и границы

- Исходники ядра перенесены из `C:\Open Code projects\Open Audio engine`
  (`crates/dsm-audio`: `src/` без dev-бинарника `audio_lab` + `tests/` и
  FLAC-фикстуры). Внешняя папка при импорте не изменялась.
- `dsm-audio` — оригинальный код без GPL/CC-заимствований. Ядро DSP/форматов
  не имеет внешних зависимостей; только `wasapi.rs` использует `windows-sys`
  (COM/WASAPI FFI) и является единственным модулем с `unsafe`
  (`#![deny(unsafe_code)]` + локальный `allow` в `wasapi.rs`).
- **Локальная правка SMF (важно при следующей синхронизации с `Open Audio engine`):**
  в импортированной alpha.11 длины chunk и поля заголовка SMF (`MThd`/`MTrk`,
  format/ntrks/division) читались и писались little-endian, что не соответствует
  стандарту MIDI и ломало обмен с внешними плеерами. В `crates/dsm-audio/src/midi/smf.rs`
  они переведены на big-endian; golden-тест заголовка (`00 00 00 06`, `00 00 00 01`,
  `01 E0`) и сквозной тест `stage2_end_to_end` проверяют стандартные байты.
  Внешняя папка `Open Audio engine` при этом не изменялась — патч нужно перенести
  туда отдельным согласованным изменением.
- В `crates/dsm-audio` также лежат модули `command.rs`, `asr.rs`, `voice.rs`
  (по плану 0.2.11 они относятся к будущему Command Engine и не вызываются из
  `/api/audio/*`) и `flac`/`ps1_spu` (не подключены к UI/API оболочки; их
  поставка/feature-gate — отдельное решение, этап 5 плана).
- `src/audio.rs` (заставка скрытого DOOM через `PlaySoundW`) не изменён и не
  использует `dsm-audio`.
- `ffmpeg`, ASR-модели, эмуляторы PS1 и ассеты Sony в поставку/ядро не входят.
- `docs/ROUNDTABLE-AUDIO-ENGINE.md` остаётся внешним/неотслеживаемым
  материалом и в коммит не входит; актуальный план — `docs/ROUNDTABLE-0.2.11.md`
  и `docs/ROUNDTABLE-0.2.10-rc9.8.md` (см. также `docs/ROUNDTABLE-0.2.11-APPJS-SPLIT.md`).

## 2. Что умеет сервис

`src/audio_service.rs` (`AudioService`) — единственная точка входа оболочки:

- **Загрузка:** WAV (RIFF/WAVE, PCM 8/16/32-bit, IEEE float 32, `WAVE_FORMAT_EXTENSIBLE`,
  моно/стерео, частота 8–192 кГц) или MIDI SMF (format 0/1, PPQN; format 2 и
  SMPTE отклоняются). Формат определяется по magic-байтам, а не по расширению
  или пути клиента.
- **Лимиты:** тело загрузки ≤ 16 МиБ, длительность источника ≤ 120 с (WAV —
  по кадрам, MIDI — по tempo map), при загрузке проверяются пустой файл, битый
  WAV/MIDI, диапазон частоты, наличие note/channel событий. Неудачная загрузка
  не затирает уже загруженный источник.
- **Хранение:** один активный источник в памяти; имя очищается от управляющих
  символов и обрезается до 160 символов; время жизни — до замены/выхода.
- **Ленивость:** `load`, `status`, `render` и `export` не создают `Player` и не
  открывают аудиоустройство. `Player::new()` и WASAPI-поток появляются только
  по `POST /api/audio/play`. `stop` (а также замена источника) завершает поток,
  освобождает устройство и удаляет `Player`; после `finished`/`error` статус
  снова показывает `lazy: true`. Автозапуска нет.
- **Воспроизведение:** WASAPI shared mode, event-driven, устройство Windows по
  умолчанию; транспорт `play / pause / resume / stop / seek / volume`
  (громкость 0.0–2.0; UI — 0–1.5). В аудиопотоке нет блокировок, аллокаций и
  файловых операций (см. `crates/dsm-audio/src/wasapi.rs`, `playback.rs`).
- **Офлайн-рендер и экспорт:**
  - WAV: `u8`, `i16`, `i32`, `f32`; 44 100/48 000 Гц; моно/стерео; громкость
    нормализуется safe-master лимитером; целочисленные форматы — детерминированный
    TPDF-дизер (фиксированный seed), `f32` — без диза. WAV декодируется в `f32`,
    при экспорте пересэмплируется/конвертируется в выбранный PCM-формат; lossy-кодеки
    не используются.
  - MIDI: рендер встроенным синтезатором (`InstrumentBank::new()`, 48 кГц,
    хвост 1.5 с, лимит 24 голоса; статистика пика голосов попадает в статус);
    либо сохранение **исходных байт** загруженного MIDI (`POST /api/audio/export-midi`).
    Для WAV-источника сохранение MIDI отклоняется.
- **Статус:** `dsm.audio_service.v1` — `engine_version`, `available`, `lazy`,
  `loaded`, `source` (`kind`, `name`, `duration_seconds`, `sample_rate`,
  `channels`, `peak`, `lufs`, `voices.limit/peak_active`), `playback`
  (`state`, `position_seconds`, `duration_seconds`, `volume`, `recent_peak`,
  `underruns`, `output_sample_rate`, `output_channels`, `last_error`),
  `last_error`, `export` (formats/rates/channels), `limits`.

Политика закрытия UI: карточка опрашивает статус только пока открыт экран
«Аудио»; при уходе экрана/закрытии вкладки polling прекращается, а
`memtrim::maybe_auto_trim` через 4 с после последней HTTP-активности вызывает
`memtrim::trim`, который делает `AudioService::stop()` и освобождает WASAPI.
Ручная кнопка «Выгрузить UI из памяти» делает то же самое.

## 3. HTTP API

Все маршруты — только loopback (`127.0.0.1`/`localhost`), требуют
`X-DSM-Token` (существующая bearer-защита), проверяют `Host` и (если передан)
`Origin` как в остальном `web.rs`. Наружу ничего не открывается.

| Метод | Путь | Тело | Ответ |
|---|---|---|---|
| GET | `/api/audio/status` | — | `{ok, audio: <статус>}` |
| POST | `/api/audio/load` | сырые байты WAV/MIDI; имя в `X-DSM-Audio-Name` (percent-encoded UTF-8) | `{ok, audio}` или `{ok:false, error}` |
| POST | `/api/audio/play` | `{}` | `{ok, audio}` / `{ok:false, error}` |
| POST | `/api/audio/pause` | `{}` | `{ok, audio}` / `{ok:false, error}` |
| POST | `/api/audio/resume` | `{}` | `{ok, audio}` / `{ok:false, error}` |
| POST | `/api/audio/stop` | `{}` | `{ok, audio}` |
| POST | `/api/audio/seek` | `{seconds: число}` | `{ok, audio}` / `{ok:false, error}` |
| POST | `/api/audio/volume` | `{volume: 0..2}` | `{ok, audio}` / `{ok:false, error}` |
| POST | `/api/audio/render` | `{format?, rate?, channels?}` | `{ok, audio, export}` / `{ok:false, error}` |
| POST | `/api/audio/export` | `{format?, rate?, channels?}` | `audio/wav` + `Content-Disposition` или JSON `{ok:false, error}` |
| POST | `/api/audio/export-midi` | — | `audio/midi` + `Content-Disposition` или JSON `{ok:false, error}` |

Значения по умолчанию для экспорта: `format=i16`, `rate=48000`, `channels=2`.
Недопустимые `format/rate/channels` и битый JSON отклоняются с HTTP 400.
`/api/audio/load` допускает тело до 16 МиБ (для остальных API действует общий
`MAX_BODY_BYTES`); превышение — HTTP 413. Имя файла не используется как путь:
экспортные имена строятся из очищенного ASCII-stem (`[A-Za-z0-9._-]`, ≤ 64
символов) и параметров; загрузка пишется только в память. `X-DSM-Audio-Name`
декодируется побайтово, поэтому сырые не-ASCII байты и битые `%`-последовательности
не могут вызвать панику на границе UTF-8 (есть unit-тест).

## 4. UI

- Карточка/раздел **«Аудио»** в левом меню доступна только в режиме
  «Продвинутый» (в Simple меню содержит только «Главная / Электроника / О программе»).
- В карточке: выбор локального WAV/MIDI (системный file picker), имя источника,
  формат/длительность/состояние/частота/каналы/голоса (пик/лимит 24), транспорт
  Play/Pause/Resume/Stop, перемотка, громкость 0–1.5, выбор формата/частоты/каналов
  экспорта, кнопки «Проверить рендер», «Скачать WAV», «Сохранить MIDI» (последняя
  активна только для MIDI), строка статуса/ошибки.
- RU/EN: строки карточки, состояния и ошибки переведены в `src/ui/i18n-en.js`;
  полный EN-аудит (`rc96_english_ui_no_russian_leftovers`) проходит по всем
  экранам, включая «Аудио».
- Кнопки Play/Pause/Resume/Stop и экспорт блокируются на время операции
  (`state.audioBusy`), ошибки сервера (`ok:false`) показываются в строке статуса.
- Скачивание WAV/MIDI идёт через blob-ссылку из ответа API; загрузка на диск
  выбирается браузером (диалог сохранения), приложение не пишет произвольные пути.

## 5. Безопасность и приватность

- Микрофон не открывается; ввод с геймпада, драйвер, оверлей и античит-контур
  не затрагиваются. Аудио идёт в обычное устройство вывода Windows, не в
  динамик DualSense.
- Сетевых запросов нет: загрузка только локальным файлом через loopback API.
- Токен, `Host` и `Origin` проверяются до маршрутизации; загрузка/экспорт не
  принимают путь файла. Размер тела и длительность ограничены; парсеры WAV/MIDI
  в `dsm-audio` покрыты fuzz/property-тестами.
- `percent_decode` для имени файла работает по байтам (исправление до релиза:
  ранее сырой не-ASCII после `%` мог вызвать panic/abort в release).
- `cargo test` проверяет лимиты, форматы, экспорт, MIDI round-trip, ошибки
  транспорта, безопасность имени и параметров; QA-сьют `suite-web-ui.ps1`
  дополнительно проверяет 401/403/413 на реальном сервере, загрузку/экспорт по
  HTTP, UI-карточку в headless Edge/CDP (1440×900 и 390×844) и EN-аудит.

## 6. Проверки и метрики

Проверено 2026-12-29 на хосте (Windows, GNU-тулчейн). Для QA использовался
`target/x86_64-pc-windows-gnu/release/dualsense-mouse.exe` (5 338 112 Б на
момент аудио-прогона; после follow-up онбординга Шага 1, фото-скинов «Геймпада»
и упрощения Шага 1 — 5 351 424 Б, SHA-256 `4c5bc0e6…f3d7`; сборка с Audio
Engine, обновлёнными часами/вкладками и сохранёнными гаммами), размещённый в staging-папке вместе с
`extensions/` и `update-manifest.json` из `dist/`; сам `dist/` (артефакты
rc9.7) не перезаписывался.

- `cargo test --workspace --locked`:
  - `dsm-audio`: **318 passed, 0 failed** (249 unit + 69 integration);
  - `dsm-reporter`: **11 passed**;
  - `dualsense-mouse`: **299 passed, 0 failed, 4 ignored** (включая 5 unit-тестов
    `audio_service` и новые тесты `web.rs`);
  - `dsm-security`: **16 passed, 0 failed, 1 ignored**.
- `cargo build --release --locked --bin dualsense-mouse`: без предупреждений;
  EXE **5 338 112 Б** против 3 668 480 Б у rc9.7 (+1 669 632 Б, ~+45.5%): в
  бинарник вошёл код `dsm-audio` и UI-часы/настройки (LTO вырезает неиспользуемые
  из оболочки пути, но библиотека остаётся в коде).
- `tests/qa/suite-web-ui.ps1`: **205 PASS / 0 FAIL / 0 critical** (188 проверок
  регрессионного прогона после слияния Audio Engine, часов «Фосфор» и
  переименования вкладок — живой транспорт WASAPI, онбординг-гейт, синхронизация
  настроек часов в «Настройках» с чипом шапки — плюс 15 проверок follow-up
  онбординга Шага 1 (тёмная/светлая сцена, чистый Шаг 1 с крупным Just4Sense,
  стартовый сегмент с радужным контуром, ожидание подтверждённой модели,
  keynote-переход с лучами и emergence DualSense/Xbox, стабильность RU/EN и
  сохранение последнего выбора при быстрых A→B→A переключениях) и 2 проверки
  фото-скинов экрана «Геймпад» (фото DualSense/Xbox вместо векторной схемы,
  кликабельные хотспоты и pressed-подсветка); см.
  `docs/ROUNDTABLE-0.2.11-REGRESSION.md`, раздел 6). Включая:
  `audio_status_lazy_defaults`, `audio_api_requires_token_host_origin_and_body_limit`
  (401/403/413/200), `audio_upload_wav_remains_lazy`,
  `audio_invalid_upload_rejected_without_losing_source`,
  `audio_export_wav_matrix_4formats_2rates_2channels`,
  `audio_render_endpoint_returns_metadata_without_stream`,
  `audio_upload_midi_is_lazy_until_render`,
  `audio_midi_render_uses_bounded_voices_and_stays_lazy`,
  `audio_export_midi_download_roundtrip` (45/45 байт),
  `audio_transport_errors_volume_and_export_validation`,
  `audio_live_play_or_clean_no_device_degradation` (`mode=wasapi`, `playOk=true`,
  `stopped=idle/lazy=true`), `audio_live_transport_pause_seek_resume_stop`
  (`played=playing`, пауза удерживает позицию, seek во время паузы → 2.0 с,
  resume → playing, stop → `idle/lazy=true`), `edge_cdp_audio_card_upload_render_lazy`
  (1440×900: file input → upload → Render, `lazy=true`),
  `edge_cdp_audio_mobile_390_single_column_no_overflow` (390×844, одна колонка,
  `scrollW=390`), `rc96_english_ui_no_russian_leftovers` (0 остатков, включая
  экран «Аудио»). Обновлены под rc9.8: авто-нажатие `#ob-skip` в
  `cdp-eval.ps1` при стартовом экране без геймпада, статические проверки
  `rc7_xbox_simple_diagram_and_gyro_hidden_js` и `rc97_clock_ui_css_i18n_static`.
- `tests/qa/suite-unit.ps1`: **5 PASS / 0 FAIL** — host+helper (`16 passed, 1 ignored`,
  `299 passed, 4 ignored`), `dsm-audio` (`318 passed`), `dsm-reporter` (`11 passed`),
  Swipe-KeyPad release (`2 + 65 passed`), STT release (`75 passed`).
- `buttons-smoke` / `reporter-smoke` / `stt-smoke` (staged EXE): **10/10**,
  **13/13**, **45/45** PASS, 0 failed.
- Артефактный слой (`suite-artifacts.ps1`) не запускался: `dist/` содержит
  подписанные артефакты rc9.7 и не пересобирался/не переподписывался; перед
  релизом нужен полный цикл сборки/подписи/манифеста и `run-qa.ps1` уже на
  финальном `dist/DualSenseMouse.exe`.
- VM без аудиоустройства: автоматический тест допускает `mode=no-device` с
  непустой ошибкой WASAPI и `lazy=true`/`loaded=true`; в host-прогоне устройство
  присутствует (`mode=wasapi`). Полный офлайн VM-стенд (`tests/vm`, QEMU/Python)
  в этот прогон не входил.

### RAM/CPU

Замеры сборки 5 337 600 Б (5 338 112 Б отличалась только 512 Б EN-строк;
follow-up онбординга Шага 1 добавил ~20 КБ UI-строк/CSS/JS — ядро и
потребление памяти не менялись). Запуск: `--dry-run --tray --no-shortcuts --no-browser`, отдельный
`DUALSENSE_MOUSE_DATA`, 16 логических ядер. Трей/UI —
медиана 3 прогонов по 4 с (CPU шумный из-за фоновой нагрузки ОС); аудио-фазы —
одиночный прогон, 3 с (над тихим WAV 3 с, громкость 0.05).

| Сценарий | Working Set, МБ | Private, МБ | Потоков | CPU, % 1 ядра |
| --- | ---: | ---: | ---: | ---: |
| rc9.7 (`dist`, трей без UI) | 25.89 | 6.04 | 28 | 7.40 |
| rc9.8 + Audio Engine + часы (трей без UI) | 25.80 | 6.04 | 28 | 8.18 |
| rc9.7 + открытый UI (headless Edge, live-поток) | 30.54 | 9.04 | 30 | 7.41 |
| rc9.8 + Audio Engine + часы + открытый UI | 31.64 | 9.63 | 30 | 8.58 |
| Audio: загружен 3-с тихий WAV, Play не нажат | 26.94 | 7.42 | 28 | 5.20 |
| Audio: Play (WASAPI, тот же тихий WAV) | 29.89 | 9.38 | 30 | 3.08 |
| Audio: Stop + 0.35 с | 28.35 | 7.20 | 30 | 9.34 |
| Audio: Stop + ~3.5 с (сработал авто-trim) | 3.93* | 7.20 | 30 | 3.12 |

\* После Stop без открытого UI `memtrim` через 4 с вызывает `trim` →
`EmptyWorkingSet`, поэтому Working Set искусственно сжимается до 3.93 МБ
(UI-кэш не загружен); Private остаётся. Загрузка WAV без Play **не добавляет
потоков** (28 → 28) и не открывает WASAPI; Play поднимает поток WASAPI
(наблюдалось 28 → 30) и ~3 МБ Working Set; после Stop сервис сразу возвращает
`lazy:true`/`idle` и освобождает устройство. Счётчик потоков процесса после
первого обращения к WASAPI может остаться 30 (системный COM/RPC-поток), без
роста CPU/памяти. В простое память на уровне rc9.7 (25.8 vs 25.9 МБ WS,
6.04 vs 6.04 МБ private); с открытым UI — +1.1 МБ WS и +0.6 МБ private
(31.64 vs 30.54 / 9.63 vs 9.04), потоков столько же.

## 7. Ограничения и следующий шаг

- Нет live-событий (`SoundEvent`), системных уведомлений, haptic-intent и
  вывода в динамик DualSense — это этап 3 плана 0.2.11, отдельное решение.
- Нет UI для тембра/режима синтеза, качества/режимов 8/16/32-бит как «тембра»:
  в карточке доступны только форматы экспорта; рендер MIDI использует
  встроенный банк по умолчанию.
- PS1 SPU / FLAC / ASR / voice / command не подключены к API оболочки.
- Нет постоянного хранения загруженного источника/громкости между запусками.
- Composer (генерация паттернов/LLM) и real-time scheduler не входят в этот
  merge; их улучшения (средние, плотность, сложность планов) — отдельная задача.
- VM без аудиоустройства: `POST /api/audio/play` возвращает понятную ошибку
  WASAPI, статус остаётся `lazy:true`/`loaded:true`, офлайн-рендер и экспорт
  продолжают работать (проверяется QA-тестом `audio_live_play_or_clean_no_device_degradation`).
