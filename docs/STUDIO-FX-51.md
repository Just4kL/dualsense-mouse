# Студийные FX-цепочки, мастер, 5.1, эмбиент и ожидание (проект)

Дата: 2026-12-31. Статус: **P0 (FX/мастер 0.2.14-beta.1; эмбиент/ожидание 0.2.14-beta.2)
реализован**; 5.1 — Шаг 4 (`0.2.14-beta.3`); база — `0.2.13-beta.1`. Источник: отчёт архитектора роя (Audio FX & 5.1 architect,
2 субагента). Все модули — в `crates/dsm-audio/src/`, только `std` +
существующий `windows-sys` (WASAPI), `#![deny(unsafe_code)]`, без лицензионных
сэмплов/IR/плагинов и без торговых марок в API/UI (пресеты — по стилям
`Racer`/`Toon`/`Kitchen`/`Ocean`).

## 1. Инвентаризация и точки расширения

| Есть | Где | Как использовать |
|------|-----|------------------|
| `AudioBuffer` (1–2 канала), `mix_tracks`, `Limiter::safe_master` (0.95/5/50/4x true-peak), `quality` (true-peak, LUFS, клики), `wav`/`flac`, `synth` (64 тембра, 18-падовый драм-кит), `orchestra::render_orchestra` (32 секции, hall-реверб, лимитер на `:490`), `song.rs` (`render_song_loop` — лимитер на `:2887`) | `crates/dsm-audio/src/{buffer.rs,limiter.rs,quality.rs,mixer.rs,wav.rs,render.rs,orchestra.rs,song.rs}` | Стерео-FX/мастер — на `AudioBuffer`; **5.1 — отдельный `SurroundBuffer` и writer** (не трогать `MAX_CHANNELS=2`, `WavSpec`, `wav::read_wav`, `safe_master`, вывод `render_orchestra`/`render_song_loop`/`render_smf_to_wav*`) |
| `synth/reverb.rs` (`StereoReverb` для send/return), `synth/{oscillator,envelope,filter,preset,drum_kit}.rs` | — | Генераторы `ambient_spatial`/`waiting` пишут ноты в `OrchestraScore`/`InstrumentBank`; синт-реверб оставить для `render.rs`/`orchestra.rs` |
| `learn::StyleCard`, `audio_features` | `learn.rs`, `audio_features.rs` | Объективные метрики/адаптация пресетов по карточке (P2) |

**Ключевая точка расширения:** вынести `orchestra::render_orchestra_raw(score, sr,
tail_seconds)` (без финального лимитера и `master_gain`), а `render_orchestra`
сделать обёрткой с **бит-в-бит** прежним выводом. Рядом с `render_song_loop`
добавить `render_song_loop_studio` (старую не менять).

## 2. `fx/` — студийная FX-шина

Файлы: `fx/mod.rs` (`FxPreset`, `FxBus`, `StereoEffect`), `fx/{eq,compressor,
saturator,chorus,delay,reverb,width,master,presets}.rs`.

```rust
pub trait StereoEffect {
    fn prepare(&mut self, sample_rate: u32) -> Result<()>;
    fn reset(&mut self);
    fn process_frame(&mut self, l: f64, r: f64) -> (f64, f64); // без аллокаций
    fn tail_frames(&self, sample_rate: u32) -> usize { 0 }
}

// Все параметры: validate() -> Result<()>, Default; f64-состояние, TDF-II/биквады.
pub enum EqBand { HighPass{freq_hz,q}, LowPass{freq_hz,q}, LowShelf{freq_hz,gain_db},
                  Bell{freq_hz,gain_db,q}, HighShelf{freq_hz,gain_db} }
pub struct EqSettings { pub enabled: bool, pub bands: Vec<EqBand>, pub output_db: f32 } // 20..20k, ±18 дБ, Q 0.1..18, ≤8 полос

pub enum SidechainSource { SelfFull, SelfBand{hp_hz,lp_hz}, External }
pub struct CompressorSettings { pub enabled, threshold_db, ratio, attack_ms, release_ms,
    knee_db, makeup_db, mix, rms_ms, pub sidechain: SidechainSource } // stereo-linked, soft-knee

pub enum SaturationKind { Tape, Tube, Console, Fold }
pub enum Oversample { Off, Adaa1, Adaa2 } // P0: ADAA1; P2: ADAA2/4x
pub struct SaturatorSettings { pub enabled, kind, drive_db, mix, output_db,
    auto_compensate, dc_block, oversample }

pub struct ChorusSettings { pub enabled, rate_hz, depth_ms, centre_ms, feedback, mix, voices: u8, spread } // 1..=4 голоса, буфер + Эрмит
pub struct DelaySettings { pub enabled, time_l_ms, time_r_ms, sync_beats: Option<f32>, bpm,
    feedback /* ≤0.92 */, cross_feed, tone_hz, low_cut_hz, mix } // ping-pong, LP/HP в ОС

pub enum ReverbKind { Room, Plate, Hall, Cathedral }
pub struct StudioReverbSettings { pub enabled, kind, rt60_s, damping, predelay_ms, size,
    diffusion, low_cut_hz, high_cut_hz, modulation, width, mix } // оригинальный 8-линейный FDN: Hadamard 8×8, демпфер в петле, allpass-диффузоры, модуляция; g_i = 10^(-3·delay/RT60)

pub struct WidthSettings { pub enabled, width, bass_mono: bool, bass_mono_hz, pan, mid_gain_db, side_gain_db } // M/S, bass mono LR4 на side

pub struct FxPreset { pub name: &'static str, eq, compressor, saturator, chorus, delay, reverb, width, output_gain_db }
pub struct FxBus { /* eq, comp, sat, chorus, delay, reverb, width */ }
impl FxBus {
    pub fn new(sample_rate: u32, preset: &FxPreset) -> Result<Self>;
    pub fn reset(&mut self);
    pub fn process_frame(&mut self, l: f32, r: f32, key: Option<(f32, f32)>) -> (f32, f32);
    pub fn process_block(&mut self, l: &mut [f32], r: &mut [f32], key: Option<(&[f32], &[f32])>) -> Result<()>;
    pub fn process(&mut self, input: &AudioBuffer, key: Option<&AudioBuffer>) -> Result<AudioBuffer>;
    pub fn tail_frames(&self, sample_rate: u32) -> usize; // max(delay, reverb), кап MAX_FX_TAIL_SECONDS = 15 c
}
```

Порядок: `input → EQ (HPF → LS → bells → HS) → compressor (sidechain) →
saturator → chorus → delay → reverb → width → output_gain`. Каждый блок имеет
`mix` (dry/wet). Сайдчейн: `SelfBand{60,140}` в P0 ловит бочку по низу;
`External` с ключом-стемом `drums` — в P1 (в offline без ключа —
`InvalidArgument`, в `process_frame` — fallback `SelfFull`). `width`/`pan` —
строго до лимитера; денормалы гасятся (`abs < 1e-20 → 0`).

## 3. Мастер-цепочка (`fx/master.rs`)

```rust
pub struct MasterSettings { pub tone: EqSettings /*flat*/, pub glue: CompressorSettings,
    pub color: SaturatorSettings, pub width: WidthSettings, pub limiter: Limiter /*safe_master*/,
    pub drive_gain: f32 /*= score.master_gain*/, pub target_lufs: Option<f32> }
pub struct MasterReport { pub pre: QualityMetrics, pub post: QualityMetrics,
    pub drive_gain: f32, pub lufs_delta: Option<f64> }
impl MasterChain {
    pub fn new(sample_rate: u32, settings: &MasterSettings) -> Result<Self>;
    pub fn process(&self, buffer: &AudioBuffer) -> Result<AudioBuffer>;
    pub fn process_with_report(&self, buffer: &AudioBuffer) -> Result<(AudioBuffer, MasterReport)>;
    pub fn process_cyclic_with_report(&self, loop_buffer: &AudioBuffer) -> Result<(AudioBuffer, MasterReport)>;
}
```

Порядок: `tone → glue → color → width → drive_gain / авто-драйв по LUFS →
Limiter::safe_master → quality::measure`. Авто-драйв: `integrated_lufs` до
лимитера (не тишина, ≥400 мс), `gain_db = target − lufs` кламп `[-6, +12]` дБ;
после лимитера — не более одной коррекции при `|post − target| > 0.7 LU`.
`process_cyclic`: лимитер прогоняется по `[последние lookahead-кадры лупа] +
loop`, берётся срез `[pre..pre+frames]` — огибающая совпадает с бесконечным
периодическим сигналом. Инварианты: `post.true_peak_4x ≤ 0.96`,
`post.sample_peak ≤ 0.950001`.

**Интеграция с песнями:**

```rust
// fx/presets.rs
pub struct SongStudioPreset { pub fx: FxPreset, pub master: MasterSettings }
pub fn song_studio_preset(style: SongStyleId) -> Result<SongStudioPreset>;
// song.rs
pub struct StudioLoopReport { pub orchestra: OrchestraStats, pub master: MasterReport,
    pub loop_frames: usize, pub fx_tail_frames: usize }
pub fn render_song_loop_studio(song: &Song, sample_rate: u32) -> Result<(AudioBuffer, StudioLoopReport)>;
```

Пайплайн: пресет → `tail_seconds = ORCHESTRA_TAIL_SECONDS + fx.tail_frames()/sr`
(кап 15 с) → `render_orchestra_raw` → `FxBus::process` по всему буферу,
включая хвост → свернуть **весь** хвост по модулю `loop_frames`
(`out[frame % loop_frames] += processed[loop_frames + frame]`) → `MasterChain::
process_cyclic_with_report` с `drive_gain = song.score.master_gain`.

## 4. `surround/` — 5.1 ITU-R BS.775

```rust
pub const SURROUND_51_CHANNELS: usize = 6;
pub const WAVE_CHANNEL_MASK_51: u32 = 0x003F; // FL|FR|FC|LFE|BL|BR
pub const LFE_MAX_BANDWIDTH_HZ: f32 = 120.0;
pub enum Channel51 { Fl=0, Fr=1, Fc=2, Lfe=3, Bl=4, Br=5 }

pub struct SurroundBuffer { /* sr 8k..=192k, len % 6 == 0, finite, peak(), true_peak_4x(), frame(i) */ }
pub struct SurroundUpmixSettings { pub centre_gain_db /*-3*/, surround_gain_db /*-3*/,
    centre_from_correlation: bool /*20 мс*/, correlation_window_ms, surround_mode: SurroundDecorr,
    surround_lowpass_hz /*7000*/, surround_highpass_hz /*150*/, ambient_bleed_db /*-18*/,
    lfe_from_low_band: bool, lfe_crossover_hz /*80*/, lfe_gain_db /*-6*/ }
pub fn upmix_stereo_to_51(stereo: &AudioBuffer, s: &SurroundUpmixSettings) -> Result<SurroundBuffer>;
pub fn upmix_mono_to_51(mono: &AudioBuffer, s: &SurroundUpmixSettings, mode: MonoUpmix) -> Result<SurroundBuffer>;
```

Апмикс (оригинальная матрица): `M=0.5(L+R)`, `S=0.5(L−R)`, `c=clamp((r−0.25)/
0.75,0,1)`, `FC=g_c·c·M`, `FL=L−0.5·g_c·c·M`, `FR=R−0.5·g_c·c·M`,
`S_f=Delay12ms(HPF150(LPF7k(S)))`, `BL=g_s·S_f+bleed`, `BR=−g_s·S_f+bleed`
(`bleed` — декоррелированный mid, чтобы моно не давало мёртвые тылы),
`LFE=g_lfe·LP80(FL+FR+FC)`; все фильтры — f64 биквады/1-полюсные, без
random-шума; при нейтральных параметрах — bypass.

- **Bass management** (`bass.rs`): `BassManagement { crossover_hz: 80, route:
  Fronts|FrontsAndCentre|AllMain, lfe_gain_db, lfe_lowpass_hz ≤ 120,
  remove_from_mains: bool, lfe_mode: Add|Replace|Keep }`;
  `apply_bass_management(&mut SurroundBuffer, &BassManagement)`.
- **Объектный паннер** (`pan.rs`): `SpatialObject { audio, azimuth_deg,
  elevation_deg, distance, gain_db, spread }`; `ObjectPanner::gains` — constant-
  power между соседними колонками `[-110,-30,0,30,110]°`, elevation/distance →
  gain + LP (`air_lp_hz`), LFE только через `lfe_send`; `render_objects_51`.
- **Даунмикс** (`mod.rs`): `DownmixSettings { centre_db: -3.01, surround_db:
  -3.01, lfe: Mute (Add{gain_db} опционально), surround_delay_ms: 0 }`;
  `L = FL + g_c·FC + g_s·BL`, `R = FR + g_c·FC + g_s·BR`; после даунмикса
  вызывающий применяет `Limiter::safe_master`.
- **Лимитер/метрики 5.1**: `Limiter::process_channels(sr, channels, samples,
  gain)` + `process_surround(&SurroundBuffer, gain)` (linked по 6 каналам,
  true-peak через `interpolate::true_peak`); `surround/loudness.rs`:
  `SurroundMetrics { frames, sample_peak, true_peak_4x, integrated_lufs (веса
  BS.1770: FL/FR/FC=1.0, LFE=0.0, BL/BR=1.41), channel_peaks, dc_offset,
  click_count, lr_correlation, lfe_hf_ratio_db }`, `validate_surround_51`
  (`max_true_peak ≤ 0.95`, LFE band-limited −20 дБ выше 180 Гц).
- **WAV 5.1** (`surround/wav51.rs`): `WAVE_FORMAT_EXTENSIBLE`, 6 каналов,
  `dwChannelMask = 0x003F`, `SubFormat` F32 (P0) / I24 TPDF (P1), `fact`,
  80-байтный заголовок, порядок FL FR FC LFE BL BR; `encode_wav_51`,
  `write_wav_51_file`, `read_wav_51_file` (P1). `wav::read_wav` 5.1 не читает.
- **Песня в 5.1** (`song.rs`): `render_song_51(song, sr)` — P0: raw-путь без
  стерео-лимитера → `upmix_stereo_to_51` (настройки по стилю) →
  `process_surround(1.0)` → `measure_51`/`validate_surround_51`; P1: стемы
  (`render_orchestra_stems`) + `SectionPlacement` (пэды/хор — в тылы и фронт,
  барабаны/бас — центр + LFE, лид — фронт) + `render_objects_51` +
  `apply_bass_management`.

## 5. `generative/` — пространственный эмбиент и музыка ожидания

### `ambient_spatial`

```rust
pub enum SpatialTarget { Stereo, Surround51 }
pub enum AmbientMode { Lydian, Dorian, Aeolian, Pentatonic }
pub struct AmbientSpatialConfig { pub seed: u64, pub sample_rate: u32 /*48000*/,
    pub duration_seconds: f32 /*60, 8..=300 — длина лупа*/, pub root_midi: u8 /*50*/,
    pub mode: AmbientMode /*Lydian*/, pub density: f32 /*0.35*/, pub motion: f32 /*0.40*/,
    pub brightness: f32 /*0.45*/, pub width: f32 /*0.85*/, pub reverb_mix: f32 /*0.45*/,
    pub target: SpatialTarget, pub lufs_target: Option<f32> /*-20.0*/ }
pub struct AmbientSpatialReport { frames, events, layers, true_peak_4x, integrated_lufs }
pub fn render_ambient_spatial(cfg) -> Result<(AudioBuffer, AmbientSpatialReport)>;      // P0
pub fn render_ambient_spatial_51(cfg) -> Result<(SurroundBuffer, AmbientSpatialReport)>; // P1
```

Слои: (1) пэд-кровать 5–7 голосов по ступеням лада, 3–5 расстроенных
партиалов ±4–9 центов, attack 4–12 с, LFO 0.02–0.09 Гц; (2) редкие
негармонические «колокольчики/мотыльки» (партиалы 1/2.76/5.40/8.93, спад
1.5–4 с, hazard `density·0.35` соб/с, мин. интервал 1.2 с); (3) шумовые
свеллы 400–1800 Гц с огибающими 12–25 с и свипом азимута; (4) саб-дрон на
октаву ниже корня −18 дБ; (5) орбиты с периодами `duration/k` (k целое) →
бесшовный луп. P0 stereo: пресет `AmbientSpatial` (Hall 4.5 с, chorus
0.2 Гц/4 голоса, delay ~1.5 доли, width 1.15) → `MasterChain` с `safe_master`;
хвост сворачивается по модулю `loop_frames`. P1 5.1: `ObjectPanner`, LFE
только из саб-дрона (LP 80 Гц, ≤ −12 дБ), пэды в FL/FR/FC/BL/BR.

### `waiting`

```rust
pub enum WaitingPhaseKind { Arrival, Pulse, Drift, Patience }
pub struct WaitingPhase { pub kind, pub start_s, pub end_s, pub entropy /*0..1, не растёт*/,
    pub event_density, pub brightness, pub pulse, pub width }
pub struct WaitingPlan { pub phases: Vec<WaitingPhase>, pub bpm: f32, pub total_seconds: f32, pub loopable: bool }
pub struct WaitingConfig { pub seed: u64, pub sample_rate: u32, pub expected_seconds: Option<f32>,
    pub max_seconds: f32 /*300, 30..=300*/, pub urgency: f32 /*0.30*/, pub target: SpatialTarget,
    pub lufs_target: Option<f32> /*-23..-20*/, pub fade_ms: u32 /*350*/ }
pub fn plan_waiting(expected_seconds: Option<f32>, urgency: f32, max_seconds: f32) -> Result<WaitingPlan>;
pub fn render_waiting(cfg) -> Result<(AudioBuffer, WaitingReport)>;                 // P0
pub fn render_waiting_plan(cfg, plan) -> Result<(AudioBuffer, WaitingReport)>;      // P0
pub fn render_waiting_51(cfg) -> Result<(SurroundBuffer, WaitingReport)>;           // P1
```

Фазы: при `Some(E)` — `Arrival 0..min(5,0.15E)`, `Pulse ..0.50E`, `Drift
..0.82E`, `Patience ..E` (при `E < 8 с` — `Arrival → Patience`); при `None`
(открытое ожидание) — `6/36/90/max_seconds`, `loopable = true`, энтропия
асимптотически падает, хвост по модулю, мастер `process_cyclic`. Энтропия:
`[0.45, 0.50, 0.34, 0.18]` (None: `[0.50, 0.46, 0.32, 0.16]`), линейный спад
внутри фазы; `urgency` добавляет ≤ +0.08 к `Pulse`/`Drift` и BPM 60–72.
Материал: `Arrival` — пэд + устойчивый тон без ритма; `Pulse` — мягкие
маллеты/пиццикато (атака ≥25 мс, ≤ −18 дБFS, 1–2 ноты на долю, клетки 3–5
нот, повтор ≤1 раза, ≥30% пауз, без барабанов/узнаваемого лида); `Drift` —
пэд/текстура, смена гармонии; `Patience` — пэд/свеллы ≤0.2 соб/с, LP ≤5 кГц.
Полифония ≤3 в `Pulse`, ≤5 в пэдах; полоса ≤6 кГц в `Pulse`. Границы фаз —
equal-power кроссфейд `clamp(0.04·E, 1.5, 4.0)` с; пресет `WaitingAmbient`
(Hall 3.2 с, delay 0.25 доли, chorus 0.20, width 1.10) → `MasterChain` (glue
1.5:1, `safe_master`, `lufs_target`); fade-in 350 мс, для конечного E —
fade-out 1.5–3 с. P2: `render_waiting_from(cfg, plan, start_s)` — перестройка
плана без щелчков.

## 6. Стартовые пресеты по стилям (`fx/presets.rs`)

Значения — старт для A/B-тюнинга (не эмуляция/копия брендовых продуктов).

| Параметр | Racer (122 BPM) | Toon (150 BPM) | Kitchen (112 BPM) | Ocean (88 BPM) |
|---|---|---|---|---|
| EQ | HP 28; LS 90 +1.5; Bell 450 −1.5 Q1.0; Bell 3200 +1.5 Q0.9; HS 9500 +2.0 | HP 40; LS 110 +2.0; Bell 500 −2.0 Q1.2; Bell 2800 +2.0 Q1.0; HS 8000 +1.5 | HP 30; LS 85 +2.0; Bell 280 −2.0 Q1.1; Bell 1800 +1.0 Q1.0; Bell 4200 +1.5 Q0.8; HS 10000 +1.0 | HP 25; LS 70 +1.0; Bell 350 +0.5 Q0.8; Bell 2500 −1.0 Q0.9; HS 9000 +1.5 |
| Компрессор (порог/ratio/A/R/knee/mix) | −18 / 3:1 / 8 / 140 / 6 / 1.0 | −16 / 3.5:1 / 5 / 90 / 4 / 0.9 | −16 / 2.5:1 / 12 / 110 / 6 / 1.0 | −20 / 1.8:1 / 30 / 300 / 10 / 0.5 |
| Сатурация | Tape 5 дБ, mix .35, ADAA1 | Tube 4 дБ, .30 | Console 4 дБ, .30 | Tube 1.5 дБ, .20 |
| Хорус | 0.35 Гц / 2.8 / 14 / 3 / .10 / .28 | выкл | 0.55 / 1.8 / 10 / 2 / .05 / .15 | 0.18 / 4.0 / 18 / 4 / .12 / .35 |
| Дилэй | 0.75 доли (369 мс) / .38 / .7 / 4200 / .20 | 0.25 доли (100 мс) / .15 / .5 / 5000 / .10 | 0.50 доли (268 мс) / .22 / .6 / 3800 / .14 | 1.50 доли (1023 мс) / .36 / .8 / 3500 / .20 |
| Реверб | Hall 2.2 с, damp .35, pre 22, size .9, mix .20 | Room 0.8 с, .50, pre 6, size .6, mix .09 | Room 1.1 с, .45, pre 10, size .7, mix .14 | Cathedral 4.2 с, .30, pre 35, size 1.2, diff .8, mod .25, mix .42* |
| Width / bass mono | 1.15 / 120 Гц | выкл | 1.10 / 140 Гц | 1.25 / 110 Гц |
| Сайдчейн | 2.5 дБ, SelfBand 60–140 Гц, 4:1, A12 R180, thr −18 | выкл | 2.5 дБ, 4:1, A8 R130, thr −18 | выкл |
| Master glue/color/width | −14 / 2:1 / A20 R180 knee8 mix .6; Tape 2 дБ; 1.10 | −15 / 2.5:1 / A10 R120 mix .5; —; 1.0 | −14 / 2:1 / A15 R150 mix .6; Console 2 дБ; 1.10 | −20 / 1.6:1 / A35 R350 mix .5; Tape 1 дБ; 1.20 |
| Цель LUFS | −14 | −14 | −14 | −17 |

\* Встроенный hall-реверб оркестра может сделать Ocean «переувлажнённым» —
на P0 проверить A/B и снизить до .25–.30 или использовать сухие стемы (P1).

## 7. Этапы, тесты, риски

**P0 (фундамент + вертикальный срез):** `fx/` (EQ, компрессор с
sidechain, ADAA1-сатуратор, chorus, delay, 8-линейный FDN-реверб, width,
`FxPreset`/`FxBus`, `tail_frames`); `MasterChain` + `process_cyclic_with_report`;
4 пресета; `render_orchestra_raw` + `render_song_loop_studio`;
`surround/` (`SurroundBuffer`, апмиксы, bass management, downmix, F32 WAV 5.1,
метрики/валидация); `Limiter::process_channels/process_surround`;
`render_song_51`; `render_ambient_spatial`, `plan_waiting/render_waiting`.

**P1:** 5.1-версии эмбиента/ожидания, `render_objects_51`,
`render_orchestra_stems` + `SidechainSource::External` + `SectionPlacement` →
`render_song_51` по стемам, `render_orchestra_mastered`, `read_wav_51_file` +
I24, `render_waiting_from`, пресеты с финальным тюнингом, интеграция в хост
(offline-экспорт 5.1, studio-лупы, `ambient_spatial`/`waiting` для оболочки;
live-плееры не трогать — только 48 кГц stereo).

**P2:** ADAA2/4x-сатурация, свёрточный plate/hall на синтезированных IR
(через `fft.rs`), `style_fx_from_card`, динамическая автоматизация 5.1,
тюнинг по QA, `docs/STUDIO-FX.md`/`SURROUND-51.md`.

**Тесты P0:** bypass (`!enabled`/`mix=0`); EQ ±0.1 дБ на `f0`, HPF −3 дБ;
кривая компрессора (порог/ratio/knee), attack/release, stereo-link; сатурация —
гармоники/алиасинг; chorus — диапазон задержки, L≠R; delay — первое эхо =
`round(ms·sr/1000)`, ping-pong, затухание, sync от BPM; reverb — RT60 (T30
±20%), хвост затухает, L≠R; width — `0` → моно, `1` → identity, bass mono;
сайдчейн — ducking ±0.5 дБ; невалидные параметры → `InvalidArgument`.
Мастер: `true_peak_4x ≤ 0.96`, `sample_peak ≤ 0.950001`, LUFS в допуске,
`process_cyclic` без пика на стыке. Песни: `render_song_loop_studio` — длина =
`loop_frames`, LUFS ±1.5 LU, `detect_clicks` на стыке = 0, бит-равенство
двух прогонов; `render_orchestra` бит-в-бит как раньше. 5.1: маска/порядок
каналов (тон только в FC → канал 2), даунмикс FC-only → L=R=0.707·FC,
BL-only → L=0.707·BL/R=0, LFE не в стерео; веса LUFS; bass management 40 Гц →
LFE, 200 Гц остаётся; LFE-полоса; 6-канальный true-peak; заголовок WAV 5.1
(0xFFFE, 40, cbSize 22, mask 0x003F, GUID, fact, выравнивание), roundtrip.
Генераторы: детерминизм, длительность, `detect_clicks=0`, луп ambient без
ступеньки, `plan_waiting` (фазы покрывают `[0,E]`, энтропия не растёт, E=10 /
None / max_seconds без паник и NaN), LUFS/пик в пределах.

**Тесты P1/P2:** 5.1-эмбиент/ожидание (каналы конечны, LFE полосно ограничен,
downmix→stereo без клика); стем-сайдчейн; roundtrip F32/I24 ±1 LSB; 10-мин
waiting без роста энтропии/громкости; THD/алиасинг сатурации; 30-мин лупы;
слепое A/B.

**Производительность (release, целевой ПК):** 60 с stereo 48 кГц `FxBus +
MasterChain` ≤ 1.5 с (≥40× RT), `process_block` 480 кадров P95 ≤ 0.3 мс,
0 аллокаций; 60 с 5.1 (upmix + linked limiter + WAV) ≤ 2 с; 60 с
ambient/waiting ≤ 2 с; состояние FX ≤ ~2 МиБ, 5.1-буфер 60 с ≈ 66 МиБ,
300 с ≈ 330 МиБ; `examples/bench_studio.rs` (RTF-лог, мягкие пороги).

**Риски:** двойной лимитер/хвост → raw-путь, FX до свёртки, свёртка по
модулю, один мастер-лимитер, `process_cyclic`; стерео-допущения ядра → не
трогать `AudioBuffer`/`WavSpec`/`mixer`/`wav`/`quality::LoudnessMeter`, 5.1 —
отдельные типы и offline-экспорт; LFE/бас → LP ≤120 Гц, `LfeDownmix::Mute`,
`remove_from_mains`, тест `lfe_hf_ratio_db`; width/chorus ломают моно →
`bass_mono`, лимит width ≤1.5, тест `width=0`; алиасинг → ADAA1/ADAA2/4x;
детерминизм → f64-накопление, фиксированные порядки, RNG от seed, без
времени/потоков/`HashMap`; память/CPU → `try_reserve`, кап хвоста 15 с,
бенчмарки; «студийность» → LUFS/true-peak/RT60/спектр-тесты + слепое A/B +
QA-прослушивание (не заявлять эмуляцию брендов).
