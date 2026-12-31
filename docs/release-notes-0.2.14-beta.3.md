# Just4Sense Mouse 0.2.14-beta.3

**Бета-выпуск: объёмный звук 5.1 (ITU-R BS.775) — Шаг 4 из 10 к 0.2.15 release beta.**

## Главное: surround 5.1

- **`crates/dsm-audio/src/surround.rs`** (`dsm.audio.surround.v1`):
  - `SurroundBuffer` — 6-канальный `f32` буфер `FL, FR, FC, LFE, BL, BR`
    (sample rate 8–192 кГц, конечные значения, peak / 4× true-peak / RMS по
    каналам).
  - **Апмикс stereo → 5.1** (`upmix_stereo_to_51`, `SurroundUpmixSettings`):
    `M = 0.5(L+R)`, `S = 0.5(L−R)`, центр по скользящей корреляции L/R
    (окно 20 мс, `c = clamp((r − 0.25)/0.75, 0, 1)`, моно/идентичные каналы →
    `c = 1`), центр −3 дБ, тылы −3 дБ; side-канал `HPF 150 Гц → LPF 7 кГц →
    delay 12 мс`, декореляция тылов `Off / Delay (9 мс) / Allpass`; связный
    mid-bleed в тылы −18 дБ (настраиваемо); LFE = `−6 дБ · LP4 80 Гц(FL+FR+FC)`.
  - **Апмикс mono → 5.1** (`upmix_mono_to_51`): режимы `Center`
    (дублирование в стерео → корреляционный апмикс), `FrontPair` (FL=FR=
    `mono·0.707`, FC=0) и `Wide` (половина mono во фронты, центр, фильтрованные
    декорелированные тылы).
  - **Bass management** (`BassManagement`, `apply_bass_management`): LR4-кроссовер
    80 Гц (40–200), маршруты `Fronts / FrontsAndCentre / AllMain`,
    `remove_from_mains` (отдельный LR4 HP, без резонансного бампа `x − LP4`),
    LFE дополнительный LP ≤120 Гц, режимы `Add / Replace / Keep`, gain −24…+12 дБ.
  - **Объектный паннер** (`SpatialObject`, `ObjectPanner`, `render_objects_51`):
    constant-power панорамирование на 5 основных колонок `[-110, -30, 0, 30,
    110]°`, elevation-фактор, distance rolloff и air LP, LFE только через
    `lfe_send` (LP 80 Гц).
  - **Даунмикс 5.1 → stereo** (`downmix_51_to_stereo`, `DownmixSettings`):
    `L = FL + g_c·FC + g_s·BL`, `R = FR + g_c·FC + g_s·BR` (−3.01 дБ по
    умолчанию), задержка тылов 0–50 мс, `LfeDownmix::Mute` (по умолчанию) или
    `Add { gain_db }`; после даунмикса всегда `Limiter::safe_master`.
  - **Лимитер** (`Limiter::process_channels`, `Limiter::process_surround`):
    единая связанная огибающая по 6 каналам, look-ahead 5 мс, release 50 мс,
    4× true-peak, финальный trim.
  - **Метрики и валидация** (`measure_51`, `validate_surround_51`):
    BS.1770-громкость с весами FL/FR/FC=1.0, BL/BR=1.41, LFE=0; пик сэмпла,
    4× true-peak, пики каналов, DC, клики, L/R-корреляция, `lfe_hf_ratio_db`
    (энергия LFE выше 180 Гц / полная энергия LFE); валидация требует
    `sample_peak ≤ 0.95`, `true_peak_4x ≤ 0.95`, а при значимой ВЧ-энергии LFE
    (RMS ≥ −46 dBFS) — не выше −20 дБ.
  - **6-канальный WAV** (`encode_wav_51`, `write_wav_51_file`, `read_wav_51`,
    `read_wav_51_file`): `WAVE_FORMAT_EXTENSIBLE`, `dwChannelMask = 0x003F`,
    40-байтный `fmt ` (`cbSize=22`, valid bits), `fact`, 80-байтный заголовок,
    форматы `F32` (по умолчанию) и `I24` (TPDF-дизер, детерминированный seed);
    `wav::read_wav` 5.1 не читает (как и раньше), собственный ридер проверяет
    маску/сабформат/границы.
  - **Song Engine 5.1** (`render_song_51`): сырой стерео-луп песни → апмикс →
    связанный `safe_master` → метрики/валидация.
  - **Эмбиент и ожидание 5.1** (`ambient::render_ambient_spatial_51`,
    `waiting::render_waiting_51`): стерео-луп → апмикс с широким mid-bleed
    (−24 дБ) и консервативным LFE (−10…−12 дБ) → 6-канальный лимитер →
    валидация; у ожидания сохраняются fade-in/out и цикличность открытого плана.
  - **WASAPI 5.1 shared**: `SurroundPlayer` / `SurroundCore` +
    `WasapiOutput::start_51` с `WAVEFORMATEXTENSIBLE` (48 кГц, 6 каналов, F32,
    mask `0x003F`), 5 мс declick, 20 мс volume ramp, lazy-открытие устройства;
    на стерео-эндпоинте ошибка инициализации возвращается как статус, плеер не
    падает.
- **Хост, API, UI:**
  - `AudioService::{render_surround_51, export_surround_51,
    export_surround_downmix, surround_status_json, surround_play_51,
    surround_pause_51, surround_resume_51, surround_stop_51}`; источники
    `song / ambient / waiting / loaded` (загруженный WAV/FLAC/MIDI до 60 с,
    ресемплинг в 48 кГц).
  - API: `POST /api/audio/surround/render`, `POST /api/audio/surround/export`
    (5.1 WAV F32/I24), `POST /api/audio/surround/downmix` (WAV/FLAC),
    `GET /api/audio/surround/status`, `POST /api/audio/surround/play|pause|resume|stop`.
  - Карточка **Surround 5.1 · ITU-R BS.775** в «Аудио»: источник, стиль песни,
    лад эмбиента, длина 8/16/30 с, bass management; показатели потока,
    true-peak, LUFS, LFE > 180 Гц, даунмикса, WASAPI 5.1; экспорт 5.1 WAV
    (F32 и 24 бит), стерео-даунмикса; play/pause/stop 5.1. EN/RU тексты.
- **Тесты:** 9 surround + 1 ambient 5.1 + 1 waiting 5.1 + 1 `SurroundCore`
  (6-канальный fill/declick/pause) + 1 host-API roundtrip.

## Проверки

- `cargo test --workspace --locked`: **762 passed, 0 failed, 5 ignored**.
- `suite-artifacts.ps1`: 27/27; `suite-web-ui.ps1`: **263/263** (250 базовых +
  4 Tempo Reader + 3 Studio FX/master + 3 Generative/Ambient/Waiting +
  3 Surround 5.1); `quietloop quick`: PASS.
- Артефакты без DOOM и без драйвера (драйвер — ветка `extensions/driver`),
  `update-manifest.json`: `app`, `stt`, `swipe-keypad`.

---

## Предыдущий выпуск 0.2.14-beta.2

Пространственный эмбиент и адаптивная музыка ожидания; см.
`docs/release-notes-0.2.14-beta.2.md`.
