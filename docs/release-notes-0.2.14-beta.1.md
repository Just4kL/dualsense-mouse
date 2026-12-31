# Just4Sense Mouse 0.2.14-beta.1

**Бета-выпуск: студийные FX-цепочки и мастер-шина для Song Engine (Шаг 2 из 10
на пути к 0.2.15 release beta) — EQ, компрессор с сайдчейном, ADAA1-сатурация,
хорус, BPM-синхронный дилей, 8-линейный FDN-реверб, M/S-width, glue/LUFS/
safe-master и отчёт «до/после».**

## Главное: FX и мастер

- **`crates/dsm-audio/src/fx.rs`** (0-dependency, детерминированный, `f64`
  внутри, валидация параметров):
  - `EqBand`/`EqSettings`/`EqProcessor`: HP/LP, low/high shelf, bell (RBJ
    biquads, до 8 полос, 20 Гц–20 кГц, ±18 дБ, Q 0.1–18, output gain).
  - `CompressorSettings`/`CompressorProcessor`: stereo-linked soft-knee
    компрессор (threshold/ratio/attack/release/knee/makeup/mix/RMS);
    `SidechainSource::{SelfFull, SelfBand{hp,lp}, External}` — low-band
    сайдчейн (60–140 Гц ловит бочку) и внешний ключ-стем.
  - `SaturationKind::{Tape, Tube, Console, Fold}` + `Oversample::{Off, Adaa1}`:
    ADAA1-сглаживание, auto-compensate, DC-block, dry/wet.
  - `ChorusSettings` (1–4 голоса, Hermite-интерполяция, LFO spread/feedback),
    `DelaySettings` (ping-pong, cross-feed, BPM-sync `sync_beats`, LP/HP в
    петле, feedback ≤ 0.92), `StudioReverbSettings` (Room/Plate/Hall/Cathedral,
    8-линейный FDN с Hadamard 8×8, damping, predelay, low/high cut, width),
    `WidthSettings` (M/S width, bass-mono HPF, pan, mid/side gain).
  - `FxBus::process`/`process_block`/`process_frame` — порядок
    EQ → compressor → saturator → chorus → delay → reverb → width → output;
    `tail_frames` считает только включённые delay/reverb (кап 15 с).
  - `FxPreset` + `style_fx_preset(style)` — 4 стартовых пресета по стилям
    (`racer-studio`, `toon-studio`, `kitchen-studio`, `ocean-studio`).
- **`crates/dsm-audio/src/mastering.rs`**:
  - `MasterSettings` (tone, glue, color, width, limiter, drive_gain,
    target_lufs), `MasterChain::{process, process_with_report,
    process_cyclic_with_report}`, `MasterReport { pre, post, drive_gain,
    lufs_delta }`.
  - Авто-драйв по `integrated_lufs` (≥ 400 мс, кламп −6…+12 дБ) + не более
    одной коррекции при отклонении > 0.7 LU; `process_cyclic` делает pre-roll
    последних кадров лупа в лимитер (огибающая как у бесконечного цикла).
  - `SongStudioPreset` / `song_studio_preset(style)`: glue/color/width/LUFS
    цели (−14 LUFS для Racer/Toon/Kitchen, −17 для Ocean); инварианты
    `post.true_peak_4x ≤ 0.96`, `post.sample_peak ≤ 0.950001`.
- **Оркестр и песни:** `orchestra::render_orchestra_raw(_with_tail)` — сырой
  микс без финального лимитера (старый `render_orchestra` — бит-в-бит
  обёртка); `song::render_song_loop_studio` + `StudioLoopReport`: стилевой
  FX-пресет → raw-рендер с расширенным хвостом → FxBus по всему буферу →
  сворачивание всего хвоста по модулю `loop_frames` → циклический мастер с
  `drive_gain = score.master_gain`.
- **Хост и UI:** `AudioService::{render_studio_song, export_studio_loop,
  studio_status_json}`; API `POST /api/audio/studio/render`,
  `POST /api/audio/studio/export` (WAV/FLAC), `GET /api/audio/studio/status`;
  карточка **Studio FX · Master** в экране «Аудио» (стиль, рендер, экспорт
  WAV, пресет, LUFS до/после, цель, true-peak, пик, драйв, FX-хвост, время
  рендера). Отчёт `dsm.audio.studio.v1` содержит dry-run параметры FX и
  метрики `QualityMetrics` до/после. Старый `render_song_loop` не изменён.
- **Тесты:** 5 fx (валидация, прозрачность flat-шины, детерминизм, хвост
  реверба/дилея, EQ/компрессор/сатуратор, chorus/delay/reverb/width,
  External sidechain), 3 mastering (flat = safe limiter, 4 стилевых пресета
  с LUFS/safe-peak, циклический лимитер), 2 song studio (длина лупа, хвост,
  safe-master, LUFS, старый путь не изменён), 1 host API roundtrip.

## Проверки

- `cargo test --workspace --locked`: **741 passed, 0 failed, 5 ignored**.
- `suite-artifacts.ps1`: 27/27; `suite-web-ui.ps1`: **257/257** (250 базовых +
  4 Tempo Reader + 3 Studio FX/master); `quietloop quick`: PASS.
- Артефакты: без DOOM и без драйвера (драйвер — ветка `extensions/driver`),
  `update-manifest.json`: `app`, `stt`, `swipe-keypad`.

---

## Предыдущий выпуск 0.2.13-beta.3

Tempo Reader и tempo-locked слой; см. `docs/release-notes-0.2.13-beta.3.md`.
