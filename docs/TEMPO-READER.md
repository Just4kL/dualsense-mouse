# Tempo Reader и генерация в темпе внешнего аудио (проект)

Дата: 2026-12-31. Статус: **P0/P1 реализован** (`tempo.rs`/`music.rs` —
`0.2.13-beta.3`; `director.rs`/`SongSource`/Follow/переходы — `0.2.14-beta.4`);
база — `0.2.13-beta.1`, движок песен `docs/SONG-ENGINE.md`. Источник: отчёт
архитектора роя (Tempo reader & generator architect, 2 субагента).

## 1. Цель

Движок должен **считывать музыкальный темп и тональность** из любого аудио
(WAV/FLAC/MP3-декод в хосте, Steam-музыка, loopback/микрофон, поток PCM) и
**сам генерировать** музыку в этом темпе и тональности — не только для 4 игр
«Электроники», но и для будущих связей (игры, оболочка, внешние источники).

## 2. Что уже есть и чего не хватает

| Узел | Факт | Слабость |
|------|------|----------|
| `learn::analyze_style` (`learn.rs:373-687`) | `StyleCard`: целочисленный BPM 50..200, `tempo_confidence`, 3 кандидата, tonic/mode, chroma, brightness, energy, dynamic_range, build_index, onset_density, intensity_curve | только офлайн по всему буферу; нет фазы/такта/грува; шаг BPM целый; при 44.1 vs 48 кГц разная сетка FFT; хрома без центрирования по среднему; при тишине «C мажор»; `energy = RMS·2.5`, не LUFS |
| `audio_features.rs` | RMS/полосы/centroid/flatness/onset по кадрам Hann 1024, hop 10 мс | нет агрегации темпа/ключа; `frame_size` не масштабируется под sr; лимит 6000 кадров (60 с) |
| `song.rs` (`0.2.13-beta.1`) | `SongBrief { style, seed, bpm: Option<u16>, root_midi, mode, energy, brightness, density, bars }`, `StyleModel::train(style, card)`, `compose_song_conditioned`, `render_song_loop` | `compose_song_conditioned` берёт BPM/root/mode из brief/профиля, а не из карточки; целый BPM; нет beat-grid/фаз; `suggest_style_for_card` не подключён в хосте |
| `orchestra.rs` | `OrchestraScore.bpm: u16`, `render_orchestra`, 32 секции, планировщик кадров | целый BPM → дрейф на дробном темпе (~30 мс на 4 такта при 128.4) |
| `LivePlayer` (`live.rs`) | один луп + cue, 128 событий/с, 32 голоса, WASAPI | нет смены слоёв по границе такта, нет ре-рендера на лету |

## 3. Проект API

### 3.1 `tempo.rs` — потоковый `TempoReader`

```rust
pub const TEMPO_READING_SCHEMA: &str = "dsm.audio.tempo.v1";
pub enum TempoLock { Unstable, Tracking, Locked }

pub struct TempoCandidate { pub bpm: f32, pub confidence: f32 }
pub struct KeyReading {
    pub tonic: u8, pub mode: StyleMode, pub mode_hint: Option<SongMode>,
    pub confidence: f32, pub margin: f32,
}
pub struct Groove { pub swing: f32, pub syncopation: f32, pub backbeat: f32,
    pub pulse_clarity: f32, pub density: f32, pub meter: u8 /* P0: 4 */ }

pub struct TempoReading {
    pub sample_rate: u32, pub stamp_frames: u64, pub window_ms: f32, pub latency_ms: f32,
    pub bpm: f32, pub bpm_raw: f32,             // 40..=240, дробный
    pub candidates: [TempoCandidate; 3], pub confidence: f32, pub lock: TempoLock,
    pub beat_period_ms: f32, pub beat_phase: f32, pub bar_phase: f32, // 0..1
    pub beat_index: u64, pub bar_index: u64, pub phase_confidence: f32, pub bar_confidence: f32,
    pub next_beat_ms: f32, pub next_bar_ms: f32,
    pub key: KeyReading, pub chroma: [f32; 12],
    pub energy: f32, pub brightness: f32, pub dynamic_range: f32, pub build_index: f32,
    pub onset_density: f32, pub groove: Groove,
}
impl TempoReading {
    pub fn to_style_card(&self, id: &str, title: &str) -> Result<StyleCard>;
    pub fn to_json(&self) -> String;
    pub fn phase_at(&self, delta_ms: f32) -> (f32, f32);
}

pub struct TempoReaderConfig { /* sample_rate, frame_size=1024, hop≈10ms,
    tempo_window_ms=6000, key_window_ms=12000, tempo_update_ms=250,
    key_update_ms=1000, min_bpm=40, max_bpm=240, bpm_prior=120, latency_ms */ }
impl TempoReader {
    pub fn new(cfg: TempoReaderConfig) -> Result<Self>; // вся память выделяется заранее
    pub fn push(&mut self, interleaved: &[f32], channels: u16) -> Option<TempoReading>;
    pub fn latest(&self) -> Option<TempoReading>;
    pub fn reset(&mut self);
}
pub fn analyze_music(buffer: &AudioBuffer, cfg: TempoReaderConfig) -> Result<MusicAnalysis>;
```

Алгоритм: спектральный флюкс по кадрам Hann 1024 / hop ~10 мс (степень 2,
существующий `fft_radix2`); кольцо флюкса 6 с; непрерывная автокорреляция с
гармониками 1/2/4 доли и приором ~120 BPM, уточнение до 0.05 BPM, top-3
кандидата (half/double); PLL фазы бита без прыжков (подтяжка скоростью ≤2%
периода/тик); даунбит — гистограмма акцентов low-band + хроматическая новизна
(4/4 в P0); хрома EMA τ≈3 с с правильным центрированием и confidence/margin;
FSM `Unstable → Tracking → Locked` (порог 0.35 / 0.55 и стабильность ±1.5 BPM
≥1 с), гистерезис half/double (кандидат стабилен ≥2 с и выше по confidence
на ≥0.15); при тишине/шуме — `Unstable`, ключ не навязывается.

Окна: темп 4–8 с (обновление 250 мс), ключ/тембр 12 с (обновление 1 с),
грув — 8 долей → 16-шаговая гистограмма (swing/backbeat/syncopation).
Первый `Tracking` ~2 с, `Locked` 2.5–4 с, свежесть чтения ≤250 мс.

### 3.2 `music.rs` / `sync.rs` — `SongRequest` и синхронизация

```rust
pub enum TempoLockMode { LockOnce, Follow, NoLock }
pub enum OctaveLock { Auto, Half, Double, Exact }
pub enum PhaseAlign { Downbeat, Beat, None }
pub enum Quantize { Off, Beat, Bar, TwoBars }
pub enum LayerRole { Drums, Bass, Harmony, Arp, Lead, Fx }
pub enum Arrangement { FullSong, Layers(LayerMask), Transition(TransitionSpec) }

pub struct SyncSpec { pub lock: TempoLockMode, pub tempo: f32, // точный дробный BPM
    pub tonic: u8, pub mode: SongMode, pub beats_per_bar: u8,
    pub anchor_source_time_s: f64, pub align: PhaseAlign, pub quantize: Quantize,
    pub octave: OctaveLock, pub max_bpm_error_pct: f32, pub crossfade_ms: u16 /* 20..=500 */ }
pub struct TransitionSpec { pub kind: TransitionKind /* BuildUp|Riser|Fill|Drop|Crossfade */,
    pub beats: u8, pub quantize: Quantize, pub target: Option<LayerRole>, pub gain: f32 }
pub struct SongRequest { pub style: Option<SongStyleId>, pub seed: u64, pub brief: SongBrief,
    pub sync: SyncSpec, pub arrangement: Arrangement, pub card: Option<StyleCard>,
    pub transition: Option<TransitionSpec>, pub bars: u16 }
impl SongBrief {
    pub fn from_audio_analysis(reading: &TempoReading, card: Option<&StyleCard>,
        style: Option<SongStyleId>, seed: u64) -> Self;
}
```

Маппинг `from_audio_analysis`: `bpm` — из чтения с учётом `OctaveLock` (Auto:
`<70` удвоить, `<90` и двойник в кандидатах — удвоить; clamp 40..240, целое в
`SongBrief.bpm`, точное дробное — в `SyncSpec.tempo`); `root_midi = 60 +
tonic`; `mode`: Major→Ionian, Minor→Aeolian; `energy/brightness/density` — из
чтения; карточка передаётся в `compose_song_conditioned` (обязательно
заполнять bpm/root/mode).

### 3.3 Tempo-locked рендер

- **Новый beat-indexed путь**: `TempoGrid { tempo_bpm: f64, sample_rate,
  anchor_frame }` и `SyncedLayerPlan { layers: Vec<LayerPlan>, beats,
  beats_per_bar }`; ноты в долях (`beat: f64, dur_beats: f64`), кадр =
  `round(anchor_frame + b·60/tempo·sr)`. `OrchestraScore.bpm: u16` не трогаем;
  гармония/мотивы/тембры переиспользуются из `song.rs`/`orchestra.rs`.
- **Слои аккомпанемента**: для внешнего трека генерируются только слои
  (`Drums`, `Bass`, `Harmony`, `Arp`, опционально `Lead/Fx`) в тональности
  трека; луп 4 такта (16 долей), бесшовность как в `render_song_loop`.
- **Плеер**: предрендеренные неизменяемые банки (двойной буфер), своп на
  границе такта по атомарному индексу, кроссфейд в callback без аллокаций/локов.
- **Follow**: при `|ΔBPM| > max_bpm_error_pct` и `Locked` — фоновый ре-рендер
  нового банка, своп на ближайшей границе такта/лупа; если не успели —
  оставить старый банк/уйти в solo без рассинхрона.
- **Beat-synced переходы**: `TransitionSpec` → предрендеренный stem ровно на
  `beats` долей (build-up/riser — шумовой/гармонический подъём + нарастание;
  fill — снейр/том-ролл; drop/impact — на целевом downbeat; crossfade);
  по умолчанию FX-гейн −6 дБ; при смене BPM переход пересчитывается.

### 3.4 Будущие связи и HTTP API

`SongSource` (Descriptor — без PCM: Electronika/сцены; Buffer — декодировано;
File — путь даёт хост; Stream — PCM-чанки) + `PcmSource` (read в хост-провайдере);
`PcmFormat`. Декодирование (WAV/FLAC/MP3/MIDI) — в хосте, лимиты 32 МиБ/300 с;
для потоков PCM внешних треков не сохраняется.

| Метод/путь | Назначение |
|---|---|
| `POST /api/music/analyze` | сырые WAV/FLAC/MP3 или `{source_id}` → `{reading, card}` (без WASAPI) |
| `POST /api/music/source/load` | загрузка байтов → источник + анализ |
| `POST /api/music/prepare` | `SongRequest`-подобный JSON → подготовка слоёв/плана в фоне |
| `POST /api/music/play|pause|resume|stop|volume` | управление (как у Electronika) |
| `POST /api/music/sync` | `{lock, quantize, octave, max_bpm_error_pct}` |
| `POST /api/music/transition` | `{kind, beats, quantize}` → `{ok, scheduled_beat, scheduled_seconds}` |
| `POST /api/music/stream` | PCM-чанки (P1/P2) |
| `GET /api/music/status` | `{mode, source, reading, sync, layers, transition, live, last_error}` |

Тело > `MAX_BODY_BYTES`: добавить `/api/music/source/load` и `/api/music/analyze`
в whitelist (как `/api/audio/load`, `/api/wallpaper/custom`, `/api/skins/import`),
иначе 413. Ошибки приложения — `200 {ok:false,error}`; chunked не поддерживается.

Конфиг (`AppSettings`, `#[serde(default)]`, аддитивно):
`music_mode: off|electronika|adaptive|tempo_lock` (default `off`),
`music_volume`, `music_layer_gain`, `music_follow_tempo`,
`music_auto_transitions`, `music_source`.

## 4. Этапы, тесты, риски

- **P0**: `tempo.rs` + `analyze_music`/`to_style_card`; `SyncSpec`/`SongRequest`
  + `from_audio_analysis`; `TempoGrid` + 4-тактовые слои (drums+bass/harmony);
  beat-sync микшер с offline-рендером; `src/music_service.rs` (worker анализа);
  `POST /api/music/analyze|prepare|play|stop`, `GET /api/music/status`.
  Готово: загруженный трек → BPM/фаза/ключ → слой стартует с downbeat в
  тональности, без щелчков на границе; Electronika/11 карт не изменились.
- **P1**: `SongSource`/`PcmSource` + провайдеры; полный `/api/music/*`;
  `app.music_*` + UI; beat-synced переходы; `Follow`; Electronika через
  `SongSource::Descriptor`; `Arc<AudioBuffer>` вместо clone; экспорт.
- **P2**: 3/4 и 6/8, downbeat, смена ключа/темпа внутри трека, лады, свинг;
  WASAPI-loopback захват в `wasapi.rs` (единственное место с `unsafe`);
  Steam/локальная библиотека; `MusicScene` для оболочки; контекстный Adaptive;
  кэш по fingerprint; калибровка confidence на реальных треках.
- **Тесты (unit)**: синтетика 60/90/120/128.4/174/200 BPM на 44.1/48/96 кГц,
  моно/стерео: `|bpm − true| ≤ 0.5`, `Locked` ≤ 4 с, ошибка фазы ≤ 5–10 мс,
  дрейф ≤ 1 мс/60 с; half/double и пропуск долей; смена 120→124 без скачка
  фазы; шум/тишина → `Unstable`, 1-секундный клип не даёт ложный `Locked`;
  ключи C/Am/Dm/F#/Bb, относительные пары, шум → низкий confidence; свинг
  0.50 vs ~0.67; одинаковый результат при подаче чанками 1/17/480/4096;
  `frame_of_beat`/длина лупа при 128.4 BPM; бесшовность/пик/детерминизм;
  регрессия `StyleCard`/`analyze_style`/`song.rs`/11 карт.
- **QA/интеграция**: Electronika (4 игры, старые темы), WAV/FLAC/MP3 10 с–5 мин,
  тишина/вступление без ударных/затухание, pause/resume/stop/повторный prepare,
  своп на границе такта без щелчка, переходы в downbeat, Follow при смене BPM,
  потеря WASAPI, лимиты 32 МиБ/300 с, chunked/невалидный JSON/path traversal,
  старый `config.json` → `off`, CPU/RSS/underrun, ручная проверка с внешним плеером.

**Риски**: октавные ошибки BPM → кандидаты + FSM + ручной `OctaveLock`;
неточная фаза/даунбит → PLL, `bar_confidence`, при сомнении solo/тишина;
дробный BPM → `TempoGrid` f64 (не `OrchestraScore.bpm`); рассинхрон при смене
темпа → `Follow` с дедлайном/fallback; реалтайм → пул банков и атомарный индекс
без аллокаций в callback; память → 4-тактовые слои, `Arc<AudioBuffer>`
(≤64 МиБ/сессия); приватность → статистика без сохранения PCM, не обходить DRM.
