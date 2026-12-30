# Audio Engine (`dsm-audio`) в Just4Sense Mouse

Статус: 0.2.11-beta. Workspace + ленивый `AudioService`, `/api/audio/*`,
карточка «Аудио» в «Продвинутом» режиме, WASAPI и офлайн-экспорт; подключены
MP3 (хост-декодер `sori-mp3-dec`, ядро `dsm-audio` остаётся zero-dep),
нативный FLAC-декодер и FLAC-энкодер `dsm-audio` (конвертация WAV/FLAC/MP3/
MIDI → WAV или FLAC 8/16/24 бит офлайн), а также звук игр «Электроники»:
движок по описанию картриджа сам строит инструменты, партитуру темы (4 трека)
и эффекты для каждого игрового события. Лимиты — 32 МиБ / 300 с. Версия ядра —
`dsm-audio 0.2.0-alpha.11`, версия оболочки — `0.2.11-beta`. Системные
уведомления и haptic-intent в этот этап не входят.
Итоги аудита и решения — `docs/ROUNDTABLE-0.2.11-AUDIO.md`,
`docs/ROUNDTABLE-0.2.11-UX.md`.

## 1. Происхождение и границы

- Исходники ядра перенесены из `C:\Open Code projects\Open Audio engine`
  (`crates/dsm-audio`: `src/` без dev-бинарника `audio_lab` + `tests/` и
  FLAC-фикстуры). Внешняя папка при импорте не изменялась.
- `dsm-audio` — оригинальный код без GPL/CC-заимствований. Ядро DSP/форматов
  не имеет внешних зависимостей; только `wasapi.rs` использует `windows-sys`
  (COM/WASAPI FFI) и является единственным модулем с `unsafe`
  (`#![deny(unsafe_code)]` + локальный `allow` в `wasapi.rs`).
- **MP3 вне ядра:** декодирование MP3 (MPEG-1/2/2.5 Layer III, ID3v2, CBR/VBR,
  моно/стерео) вынесено в оболочку — `src/mp3.rs` + крейт `sori-mp3-dec 0.1.2`
  (MIT/Apache-2.0, чистый Rust, без `unsafe`, без сети и внешних утилит;
  транзитивно только `sori-mp3-core`). `crates/dsm-audio` по-прежнему не имеет
  внешних зависимостей, кроме `windows-sys` в `wasapi.rs`. Декодированный PCM
  идёт по тому же пути `AudioBuffer`, что WAV/FLAC.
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
  `/api/audio/*`), `flac` (подключён к `AudioService`/UI/API: декодирование
  нативного FLAC без внешних зависимостей) и `ps1_spu` (не подключён к
  UI/API оболочки; его поставка/feature-gate — отдельное решение, этап 5 плана).
- `src/audio.rs` (заставка скрытого DOOM через `PlaySoundW`) не изменён и не
  использует `dsm-audio`.
- `ffmpeg`, ASR-модели, эмуляторы PS1 и ассеты Sony в поставку/ядро не входят.
- `docs/ROUNDTABLE-AUDIO-ENGINE.md` остаётся внешним/неотслеживаемым
  материалом и в коммит не входит; актуальный план — `docs/ROUNDTABLE-0.2.11.md`
  и `docs/ROUNDTABLE-0.2.10-rc9.8.md` (см. также `docs/ROUNDTABLE-0.2.11-APPJS-SPLIT.md`).

## 2. Что умеет сервис

`src/audio_service.rs` (`AudioService`) — единственная точка входа оболочки:

- **Загрузка:** WAV (RIFF/WAVE, PCM 8/16/32-bit, IEEE float 32, `WAVE_FORMAT_EXTENSIBLE`,
  моно/стерео, частота 8–192 кГц), нативный FLAC (`fLaC`, 4–32 бит, моно/стерео,
  декодер `dsm-audio`, проверка MD5), MP3 (MPEG Layer III, ID3v2, CBR/VBR,
  моно/стерео, gapless-обрезка LAME; детектор — `ID3` или sync `0xFFE…`,
  декодер `sori-mp3-dec` в `src/mp3.rs`) или MIDI SMF (format 0/1, PPQN; format 2
  и SMPTE отклоняются). Формат определяется по magic-байтам, а не по расширению
  или пути клиента. WAV/FLAC/MP3 идут по одному PCM-пути (Play/Pause/Seek/
  Volume/Render/Export, включая конвертацию в WAV/FLAC).
- **Лимиты:** тело загрузки ≤ 32 МиБ, длительность источника ≤ 300 с (WAV/FLAC/
  MP3 — по кадрам, MIDI — по tempo map; PCM-декодеры ограничены 30 Ми
  декодированных сэмплов = 120 МиБ `f32`; для MP3 лимит проверяется и в процессе
  декодирования), при загрузке проверяются пустой файл, битый WAV/FLAC/MP3/MIDI,
  диапазон частоты, наличие кадров/note/channel событий. MP3 со сменой формата
  или числа каналов посреди файла отклоняется, NaN/Inf санитизируются. Неудачная
  загрузка не затирает уже загруженный источник.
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
  - FLAC: `encode_flac_with_options` (`dsm-audio`) — 8/16/24 бит, 44 100/48 000 Гц,
    моно/стерео, тот же safe-master и ресемплинг, что для WAV; контейнер
    выбирается полем `container` (`wav`/`flac`), для FLAC — `bits` (8/16/24,
    по умолчанию 16; без `bits` формат WAV-подсказки отображается в 8/16/24).
    Конвертация MP3/FLAC/WAV/MIDI → WAV/FLAC выполняется локально «на ходу», без
    сети и временных файлов.
  - MIDI: рендер встроенным синтезатором (`InstrumentBank::new()`, 48 кГц,
    хвост 1.5 с, лимит 24 голоса; статистика пика голосов попадает в статус);
    либо сохранение **исходных байт** загруженного MIDI (`POST /api/audio/export-midi`).
    Для WAV/FLAC/MP3-источника сохранение MIDI отклоняется.
- **Звук «Электроники» (`prepare_electronika`/`play_electronika_*`):** отдельная
  от основного источника сессия и отдельный ленивый `Player`. По описанию
  картриджа (`id`, `title`, `tag`, `tick_ms`, `controls`, `sounds[]`, до 16
  звуков) `src/electronika_audio.rs` детерминированно (seed = FNV-1a от данных
  игры) строит:
  - инструменты: пьезо-пищалку ИМ (32768 Гц, `electronika::render_beeps`) и
    фабричные тембры `dsm-audio` — Square Lead (80), Synth Bass (38), Warm Pad
    (89) + аркадные ударные (drum-трек);
  - партитуру темы: `PatternRequest` (2 такта, 8 шагов/такт, корень A3..E4, лад
    из 4 вариантов, BPM 108–168 с поправкой на `tick_ms`) → `ComposerPlan`
    (4 трека: мелодия/бас/пэд/ударные) → `render_composer_plan` 48 кГц стерео;
    плюс моно-версию темы на пищалке;
  - эффекты: по одному `BeeperPattern` + рендеру на каждое событие (`start` —
    восходящий джингл, `over` — нисходящий, `reward`/`positive` — арпеджио/
    блипы, `negative` — низкий диссонансный базз, `alarm` — трель, прочие —
    короткий блип; высоты берутся из лада игры); для картриджа без `sounds`
    создаются `start`/`over`;
  - превью: тема + все эффекты с паузами (safe-master), экспорт в WAV/FLAC.
  Подготовка не открывает WASAPI (`lazy: true`); поток открывается только при
  первом `event`/`theme`/`preview`. События игры приходят из UI через
  `POST /api/electronika/audio/event`; при уходе с экрана UI вызывает `stop`,
  игра ставится на паузу. Ошибка/недоступность движка не ломает игру (UI
  показывает сообщение в карточке «Звук игры»).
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
| POST | `/api/audio/load` | сырые байты WAV/FLAC/MIDI; имя в `X-DSM-Audio-Name` (percent-encoded UTF-8) | `{ok, audio}` или `{ok:false, error}` |
| POST | `/api/audio/play` | `{}` | `{ok, audio}` / `{ok:false, error}` |
| POST | `/api/audio/pause` | `{}` | `{ok, audio}` / `{ok:false, error}` |
| POST | `/api/audio/resume` | `{}` | `{ok, audio}` / `{ok:false, error}` |
| POST | `/api/audio/stop` | `{}` | `{ok, audio}` |
| POST | `/api/audio/seek` | `{seconds: число}` | `{ok, audio}` / `{ok:false, error}` |
| POST | `/api/audio/volume` | `{volume: 0..2}` | `{ok, audio}` / `{ok:false, error}` |
| POST | `/api/audio/render` | `{container?, format?, bits?, rate?, channels?}` | `{ok, audio, export}` / `{ok:false, error}` |
| POST | `/api/audio/export` | `{container?, format?, bits?, rate?, channels?}` | `audio/wav` или `audio/flac` + `Content-Disposition` или JSON `{ok:false, error}` |
| POST | `/api/audio/export-midi` | — | `audio/midi` + `Content-Disposition` или JSON `{ok:false, error}` |
| GET | `/api/electronika/audio/status` | — | `{ok, electronika: <статус/план>}` |
| POST | `/api/electronika/audio/prepare` | `{id, title, tag?, tick_ms, controls[], sounds[]}` | `{ok, electronika}` / `{ok:false, error}` |
| POST | `/api/electronika/audio/event` | `{name}` | `{ok, electronika}` / `{ok:false, error}` |
| POST | `/api/electronika/audio/theme` | `{}` | `{ok, electronika}` / `{ok:false, error}` |
| POST | `/api/electronika/audio/preview` | `{}` | `{ok, electronika}` / `{ok:false, error}` |
| POST | `/api/electronika/audio/volume` | `{volume: 0..2}` | `{ok, electronika}` / `{ok:false, error}` |
| POST | `/api/electronika/audio/stop` | `{}` | `{ok, electronika}` |
| POST | `/api/electronika/audio/export` | `{container?: "wav"\|"flac", bits?: 8\|16\|24}` | `audio/wav`/`audio/flac` + `Content-Disposition` или JSON `{ok:false, error}` |

Значения по умолчанию для экспорта: `container=wav`, `format=i16`, `rate=48000`,
`channels=2`. Для FLAC: `bits` = 8/16/24 (по умолчанию 16; без `bits` —
`format` отображается в 8/16/24), `Content-Type: audio/flac`, имя
`<stem>-<rate>-<ch>ch-flac<bits>.flac`. Недопустимые
`container/format/bits/rate/channels` и битый JSON отклоняются с HTTP 400.
Дескриптор «Электроники» валидируется строго (id `[a-z0-9-]`, title ≤ 80
символов, `tick_ms` 20–200, controls из `left/right/up/down/action`, sounds ≤ 16
имён `[a-z0-9_-]`); ошибки — `{ok:false, error}` без побочных эффектов.
`/api/audio/load` допускает тело до 32 МиБ (для остальных API действует общий
`MAX_BODY_BYTES`); превышение — HTTP 413. Имя файла не используется как путь:
экспортные имена строятся из очищенного ASCII-stem (`[A-Za-z0-9._-]`, ≤ 64
символов) и параметров; загрузка пишется только в память. `X-DSM-Audio-Name`
декодируется побайтово, поэтому сырые не-ASCII байты и битые `%`-последовательности
не могут вызвать панику на границе UTF-8 (есть unit-тест).

## 4. UI

- Карточка/раздел **«Аудио»** в левом меню доступна только в режиме
  «Продвинутый» (в Simple меню содержит только «Главная / Электроника / О программе»).
- В карточке («Проигрыватель и конвертер»): выбор локального WAV/FLAC/MP3/MIDI
  (системный file picker; кнопка «Выбрать WAV, FLAC, MP3 или MIDI» доступна
  сразу, до загрузки файла — регрессия «мёртвой» кнопки из первого пилота
  исправлена), имя источника, формат/длительность/состояние/частота/каналы/голоса
  (пик/лимит 24), транспорт Play/Pause/Resume/Stop, перемотка, громкость 0–1.5,
  выбор контейнера (WAV/FLAC), формата WAV или разрядности FLAC (16/24/8),
  частоты/каналов экспорта, кнопки «Проверить рендер», «Скачать WAV»/«Скачать
  FLAC» (меняется по контейнеру), «Сохранить MIDI» (активна только для MIDI),
  строка статуса/ошибки. Конвертация MP3 → WAV/FLAC выполняется этой же кнопкой
  скачивания без сети.
- Кнопка выбора файла и «Обновить статус» активны без загруженного источника;
  Play/Pause/Resume/Stop, перемотка и экспорт — по состоянию (`loaded`, `busy`,
  состояние воспроизведения). После `finished` Play снова активен и запускает
  трек с начала; перемотка во время паузы обновляет позицию без звука.
- UI-цикл целиком покрыт headless-проверкой
  `edge_cdp_0211_audio_transport_play_pause_seek_resume_stop_volume_export_flac`:
  загрузка WAV → Render → Export WAV → Play → Pause (позиция держится) → Seek →
  Resume → Stop → Volume → загрузка FLAC → Render.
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

Проверено 2026-12-30 (ночной раунд, версия `0.2.11-beta`) на хосте (Windows,
GNU-тулчейн). Для QA использовался
`target/x86_64-pc-windows-gnu/release/dualsense-mouse.exe` — **5 618 688 Б**,
SHA-256 `a36f426bf68026a2e406971d057cbf722509d7315a1974f3974daadc9c61631e`
(сборка с MP3/FLAC-конвертацией, звуком «Электроники», скруглениями/днём-ночью
и чисткой текста; предыдущая контрольная точка — 5 420 544 Б, SHA-256
`d1d364ac…8de03`). EXE размещён в staging-папке вместе с `extensions/`
(действующие exe из `dist/extensions`) и `update-manifest.json` из `dist/`;
сам `dist/` (артефакты rc9.7) не перезаписывался.

- `cargo test --workspace --locked`:
  - `dsm-audio`: **318 passed, 0 failed** (249 unit + 69 integration);
  - `dsm-reporter`: **11 passed**;
  - `dualsense-mouse`: **315 passed, 0 failed, 4 ignored** (включая 8 unit-тестов
    `audio_service` — FLAC/MP3/конвертация/сессия «Электроники», 3 теста `mp3`,
    3 теста `electronika_audio`, тесты `wallpaper`, `watcher`, `model`, `web.rs`);
  - `dsm-security`: **16 passed, 0 failed, 1 ignored**.
- `cargo build --release --locked --bin dualsense-mouse`: без предупреждений;
  EXE **5 618 688 Б** (SHA-256 `a36f426b…631e`) против 3 668 480 Б у rc9.7
  (+1 950 208 Б): в бинарник вошли `dsm-audio` (FLAC-кодек), хост-декодер MP3
  `sori-mp3-dec`, планировщик звука «Электроники», UI-часы/настройки/обои и
  выноски геймпада.
- `tests/qa/suite-web-ui.ps1`: **231 PASS / 0 FAIL / 0 critical** (188 проверок
  регрессионного прогона + 15 проверок follow-up онбординга Шага 1 + 2 проверки
  фото-скинов «Геймпада» + 19 проверок дневного раунда 2026-12-30 + **7 проверок
  ночного раунда 0.2.11-beta**: `audio_upload_mp3_decodes_and_stays_lazy`,
  `audio_mp3_offline_convert_to_wav_and_flac`,
  `electronika_audio_api_prepare_event_export`, `electronika_audio_api_guard`,
  `edge_cdp_0211_header_daypart_scene_and_rounded_corners`,
  `edge_cdp_0211_electronika_audio_paused_plan_events`,
  `edge_cdp_0211_audio_mp3_to_flac_ui`; см. `docs/ROUNDTABLE-0.2.11-AUDIO.md`,
  `docs/ROUNDTABLE-0.2.11-UX.md`). Включая:
  `audio_status_lazy_defaults` (лимиты 32 МиБ / 300 с),
  `audio_api_requires_token_host_origin_and_body_limit` (401/403/413/200),
  `audio_upload_wav_remains_lazy`, `audio_upload_flac_decodes_and_stays_lazy`,
  `audio_flac_render_and_wav_export`,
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
  `edge_cdp_0211_audio_pick_enabled_before_load`,
  `edge_cdp_0211_audio_transport_play_pause_seek_resume_stop_volume_export_flac`
  (WAV: Render/Export/Play/Pause/Seek/Resume/Stop/Volume 0.45; затем FLAC:
  upload/Render), `edge_cdp_audio_mobile_390_single_column_no_overflow`
  (390×844, одна колонка, `scrollW=390`), `rc96_english_ui_no_russian_leftovers`
  (0 остатков, включая экран «Аудио»).
- `tests/qa/suite-unit.ps1`: **5 PASS / 0 FAIL** — host+helper (`16 passed, 1 ignored`,
  `315 passed, 4 ignored`), `dsm-audio` (`318 passed`), `dsm-reporter` (`11 passed`),
  Swipe-KeyPad release (`2 + 65 passed`), STT release (`75 passed`).
- Примечание по staging: в `stage/extensions` должны лежать собранные
  `swipe-keypad.exe`/`stt.exe` (брались из `dist/extensions`); junction на
  исходники `repo/extensions` даёт `valid=false` и валит extension-проверки.
- `buttons-smoke` / `reporter-smoke` / `stt-smoke` (staged EXE): **10/10**,
  **13/13**, **45/45** PASS, 0 failed.
- Живой прогон 0.2.11-beta (не dry-run, реальный WASAPI, громкость «Электроники»
  0.05): все 4 картриджа — `prepare` (5 инструментов, 4 трека, эффекты по
  `sounds`), `event=start` (`state=playing`, `recent_peak≈0.022`), `theme`
  (`playing`), экспорт WAV/FLAC валиден; живой UI-прогон в Edge/CDP по всем 4
  играм — пауза при открытии, план готов, Space → `playing`, `last_event=start`,
  «Послушать тему» → «Играет тема…». Итог: `apiOk=True`, `uiOk=True`.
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
- FLAC подключён к `AudioService`/UI/API (нативный `fLaC`, моно/стерео, предел
  30 Ми декодированных сэмплов); PS1 SPU / ASR / voice / command к API оболочки
  не подключены.
- Нет постоянного хранения загруженного источника/громкости между запусками.
- Composer (генерация паттернов/LLM) и real-time scheduler не входят в этот
  merge; при этом процедурный композитор `dsm-audio` используется для темы
  «Электроники» (4 трека, 2 такта) и её эффектов, без внешних моделей и сети.
- MP3 — только Layer III (MPEG-1/2/2.5); OGG/Vorbis, AAC/M4A, Opus не входят в
  этот выпуск (перечисленные файлы отклоняются с понятной ошибкой). FLAC-экспорт:
  моно/стерео 44 100/48 000 Гц, 8/16/24 бит.
- VM без аудиоустройства: `POST /api/audio/play` (и `event`/`theme`/`preview`
  «Электроники») возвращает понятную ошибку WASAPI, сессия остаётся
  `lazy:true`/`prepared:true`, офлайн-рендер и экспорт продолжают работать
  (проверяется QA-тестом `audio_live_play_or_clean_no_device_degradation`).
