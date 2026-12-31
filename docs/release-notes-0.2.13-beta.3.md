# Just4Sense Mouse 0.2.13-beta.3

**Бета-выпуск: Tempo Reader (чтение темпа, фазы, тональности и грува из
аудио) и генерация слоя в точном темпе трека — следующий этап дорожной карты
после Song Engine и лицензионных токенов.**

## Главное: Tempo Reader и tempo-locked слой

- **Новый модуль `crates/dsm-audio/src/tempo.rs`** (`dsm.audio.tempo.v1`,
  0-dependency, детерминированный, с ограниченной памятью в потоковом режиме):
  - `TempoReader` (`TempoReaderConfig`, `TempoReading`, `TempoCandidate`,
    `KeyReading`, `Groove`, `TempoLock`) — потоковый и офлайн-анализ:
    Hann-окно, спектральный флюкс (лог-сжатие), сглаживание, нормированная
    автокорреляция, поиск основного периода с проверкой half/double,
    уточнение BPM по сетке 0.02 BPM (дробный темп), фазовая гистограмма
    бита/такта (PLL-подобная привязка `beat_phase`, `bar_phase`,
    `next_beat_ms`, `next_bar_ms`), FSM `Unstable → Tracking → Locked` с
    порогами 0.35/0.55 и стабильностью ±1.5 BPM ≥ 1 с; тишина/шум/1-секундный
    клип не дают ложный `Locked`.
  - Ключ/лад: длинное хромa-окно (~170 мс, 4 Гц снимки) с локальными
    спектральными пиками и параболической частотой, Krumhansl major/minor,
    `confidence`/`margin`, `mode_hint` (`Ionian`/`Aeolian`).
  - Энергия, яркость, динамический диапазон, `build_index`, плотность онсетов,
    грув (`swing` 0.50 vs ~0.67, `syncopation`, `backbeat`, `pulse_clarity`,
    `density`, meter 4/4), `to_style_card`, `to_json`, `phase_at(delta_ms)`.
  - `analyze_music(&AudioBuffer, TempoReaderConfig) -> MusicAnalysis`
    (чтение + `StyleCard`).
  - Тесты: синтетические клики 60/90/120/128.4/150/174/200 BPM на 44.1/48/96
    кГц (моно/стерео) — ошибка ≤ 0.5 BPM, `Locked`; тишина/белый шум/1 с;
    фаза (смещение 125 мс, ошибка ≤ 25 мс); тональности C/Am/Dm/F#/Bb;
    независимость от размера чанков (1/17/480/4096 кадров); свинг 0.50 vs
    0.667; JSON/карточка/`phase_at`.
- **Новый модуль `crates/dsm-audio/src/music.rs`**:
  - `TempoGrid` — точная дробная сетка `beat ↔ frame` (никакого целочисленного
    BPM-дрейфа), `frame_of_beat`, `loop_frames`, `beat_at_frame`.
  - `SyncSpec` (`TempoLockMode`, `OctaveLock`, `PhaseAlign`, `Quantize`),
    `resolve_octave_bpm`, `TransitionSpec`/`TransitionKind`, `schedule_transition`,
    `beat_synced_transition`, `Arrangement`, `SongRequest`.
  - `SongBrief::from_audio_analysis` — переносит в брифинг стиль (явный,
    по карточке или эвристике), октавно-разрешённый BPM, тонику/лад,
    энергию/яркость/плотность; `compose_song_conditioned` использует их.
  - `LayerMask`/`LayerRole`/`LayerNote`/`LayerPlan`/`SyncedLayerPlan`:
    4-тактовый (16 долей) план слоёв (drums, bass, harmony, arp, опционально
    lead, fx) в тональности трека, детерминированный по seed, с прогрессиями
    по стилям.
  - `compose_tempo_layers` + `render_synced_layers` / `render_reading_loop` —
    оригинальный синтез барабанов/баса/пэда/арпа/лида/ризера, бесшовный луп
    (хвост складывается в начало), `Limiter::safe_master`, пик ≤ 1.0.
- **Интеграция в приложение (0.2.13-beta.3, P0 offline/API/UI):**
  - `AudioService`: `analyze_loaded_tempo`, `prepare_music_layer`,
    `export_music_loop` (WAV/FLAC), `music_status_json`
    (`dsm.music.status.v1`); загрузка нового источника сбрасывает анализ/слой.
  - HTTP API: `POST /api/music/analyze` (пустое/JSON тело — анализ текущего
    источника; сырые WAV/FLAC/MP3/MIDI — загрузка+анализ, лимит 32 МиБ),
    `POST /api/music/prepare` (`style`, `seed`, `layers`, `beats`),
    `GET /api/music/status`, `POST /api/music/export` (WAV/FLAC).
  - UI «Аудио»: карточка **Tempo Reader · Tempo-locked** — кнопки
    «Определить темп и ключ», «Создать слой в темпе», «Скачать WAV слоя»,
    выбор стиля/слоёв, показатели BPM (дробный и сырой), тональности,
    уверенности, захвата, фазы до доли/такта, грува, слоя и длины лупа.
  - QA: 4 новые проверки в `suite-web-ui.ps1` (анализ синтетического
    клика 120 BPM → `locked`; prepare 16 долей/4 слоя/пик ≤ 1.0; экспорт
    WAV/FLAC; статус/ошибки/статика UI и маршрутов).
- **Ограничения этого этапа:** потоковый анализ loopback/микрофона и живой
  beat-synced микшер с внешним треком (P1/P2), 3/4 и 6/8, смена ключа/темпа
  внутри трека, ручная коррекция half/double в UI — следующие этапы
  (`docs/TEMPO-READER.md`). Текущий слой можно прослушать как отдельный
  загруженный WAV после экспорта; наложение на внешний плеер в реальном
  времени пока не подключено. «Электроника», Song Engine и лицензионные
  токены не изменялись.

## Проверки

- `cargo test --workspace --locked`: **730 passed, 0 failed, 5 ignored**.
- `suite-artifacts.ps1`: 27/27; `suite-web-ui.ps1`: 254/254 (250 базовых +
  4 проверки Tempo Reader/tempo-locked); `quietloop quick`: PASS.
- Подписи и артефакты: без DOOM и без драйвера (драйвер — ветка
  `extensions/driver`), portable zip = 2 exe + 2 подписи, состав
  `update-manifest.json`: `app`, `stt`, `swipe-keypad`.

---

## Предыдущий выпуск 0.2.13-beta.2

Лицензионные токены платных расширений (только `DSM-ROT1`, проверка основной
программой, явные гранты `extensions`), гейт Swipe-KeyPad; см.
`docs/release-notes-0.2.13-beta.2.md`.
