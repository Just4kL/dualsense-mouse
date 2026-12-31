# Just4Sense Mouse 0.2.14-beta.4

**Бета-выпуск: adaptive-музыка, `MusicDirector` и `SongSource` — Шаг 5 из 10 к 0.2.15 release beta.**

## Главное: adaptive-музыка и единый диспетчер

- **`crates/dsm-audio/src/director.rs`** (новый dependency-free модуль):
  - **`AdaptiveScore` / `AdaptiveMask` / `AdaptiveLayer` / `AdaptiveState`**:
    слои `base` (бас + гармония + арп), `percussion` (барабаны), `lead` и `fx`;
    состояния `menu` (base), `game` (base + percussion + lead), `idle`
    (base + fx), `loading` (base + percussion), `notification` (все слои).
    `render_bank` рендерит 4 выровненных 4-тактовых лупа на точной дробной
    сетке `TempoGrid` (через `music.rs`, без целочисленного дрейфа BPM);
    `AdaptiveBank::mix` суммирует выбранные слои с усилениями 0.85 / 0.72 /
    0.58 / 0.54 и прогоняет `Limiter::safe_master` (peak и 4× true-peak
    ≤ 0.95). `AdaptiveScore::from_reading` учитывает `OctaveLock`, а
    `synthetic_reading` даёт детерминированный locked-ридинг для рендера и
    планирования переходов без внешнего аудио.
  - **`MusicDirector`**: приоритеты `Electronika (3) > ExternalTrack (2) >
    ShellAmbient (1) > Silence (0)`. Источники заявляют claim; `resolve()`
    возвращает высший активный, `set_claim` пишет `pending` (при
    `auto_transitions = true`) до `commit_pending()` на границе доли/такта
    либо переключает `current` немедленно; считаются `switches` и
    `last_switch`.
  - **`SongSource`**: `Descriptor` (без PCM: Electronika/сцены/радио),
    `Buffer`, `File` (wav/flac/mp3/midi) и `Stream` (+ `PcmFormat` 8–192 кГц,
    1–2 канала и трейт `PcmSource::read` для хост-провайдера); строгая
    валидация всех вариантов.
  - **`render_transition_stem`**: детерминированные beat-exact стемы
    `BuildUp / Riser / Fill / Drop / Crossfade` (длина
    `round(beats·60/tempo·sr)`, оригинальный синтез, `safe_master`,
    peak ≤ 0.95); `schedule_transition` из `music.rs` даёт
    `wait_beats/wait_ms` по квантованию.
- **Хост (`AudioService`):**
  - `prepare_music_adaptive(style, seed, state)`,
    `set_music_adaptive_state(state)`, `music_play(target, state, volume,
    layer_gain)` (цели `auto / layer / adaptive / external`; loop через
    `LivePlayer`, WASAPI открывается только по play), `music_pause`,
    `music_resume`, `music_stop`.
  - `music_sync(lock, octave, align, quantize, max_bpm_error_pct,
    crossfade_ms, auto_transitions, tempo)`: в `Follow` при отклонении темпа
    выше порога или смене октавы слой пересчитывается на новой точной сетке
    (`tempo`, `grid`, `plan`, `buffer`), активное воспроизведение слоя
    перезапускается; `NoLock`/`LockOnce` сохраняют сетку.
  - `music_transition(kind, beats, quantize, target, gain)` планирует переход
    по текущему ридингу/слою/adaptive-счёту и кэширует стем с отчётом.
  - `MusicDirector` в статусе: claims `Electronika / ExternalTrack /
    ShellAmbient` вычисляются из реальных сессий; при активной Electronika
    внешняя музыка останавливается, а `music_play` возвращает ошибку
    приоритета. Загрузка нового источника сбрасывает слой, adaptive-счёт,
    переход и активное воспроизведение.
  - `music_status_json` расширен полями `director`, `playback`, `sync`,
    `adaptive`, `transition`, `sources`; старые поля (`mode`, `reading`,
    `card`, `layer`) сохранены.
- **HTTP API:**
  - `POST /api/music/play`, `/api/music/pause`, `/api/music/resume`,
    `/api/music/stop`, `/api/music/sync`, `/api/music/transition`,
    `/api/music/state`;
  - `POST /api/music/prepare` принимает `adaptive: true, state: "..."` для
    `AdaptiveScore` (старый режим слоя без изменений);
  - `GET /api/music/status` дополнительно возвращает `config` с полями
    `music_mode`, `music_volume`, `music_layer_gain`, `music_follow_tempo`,
    `music_auto_transitions`, `music_source` из `app.music_*`.
- **Конфиг `app.music_*`** (аддитивно, старые конфиги → `off`):
  `music_mode` (`off` default / `electronika` / `adaptive` / `tempo_lock`),
  `music_volume` (0–100, default 80), `music_layer_gain` (0.0–1.0, default
  0.75), `music_follow_tempo` (true), `music_auto_transitions` (true),
  `music_source` (`auto` default / `layer` / `adaptive` / `external`);
  значения clamp-ятся в `AppSettings::clamped()`.
- **UI:**
  - в экране «Аудио» — карточка **MusicDirector · Adaptive**: цель, состояние,
    стиль Adaptive, подготовка Adaptive, play/pause/resume/stop, sync
    (lock/октава/квантование), beat-synced переход, показатели director/
    приоритетов/воспроизведения/sync/AdaptiveScore/перехода;
  - в «Системе» — карточка **Музыка и MusicDirector** с настройками
    `app.music_*` (режим, источник, громкость музыки/слоя, Follow,
    авто-переходы);
  - все новые статические тексты переведены в `i18n-en.js` (EN/RU).
- **Тесты:** 9 unit в `director::tests` (маски/валидация, чтение и октавы,
  adaptive-банк и миксы состояний, приоритеты/`pending`/`commit`, все 4
  варианта `SongSource`, `PcmSource`, 5 видов переходов, планирование по
  квантованию), 1 host-roundtrip (adaptive, состояния, sync/Follow-пересчёт,
  переходы, сброс при загрузке) и 1 тест совместимости `app.music_*`.

## Проверки

- `cargo test --workspace --locked`: **773 passed, 0 failed, 5 ignored**.
- `suite-artifacts.ps1`: 27/27; `suite-web-ui.ps1`: **267/267** (250 базовых +
  4 Tempo Reader + 3 Studio FX/master + 3 Generative/Ambient/Waiting +
  3 Surround 5.1 + 4 MusicDirector/Adaptive/Sync/Transition/Playback);
  `quietloop quick`: PASS.
- Live-прогон: WASAPI-воспроизведение слоя через `/api/music/play` →
  `playing` → `pause` → `paused` → `resume` → `playing` → `stop` → `idle`
  с переключением `MusicDirector` (`silence → external-track → silence`).
- Артефакты без DOOM и без драйвера (драйвер — ветка `extensions/driver`),
  `update-manifest.json`: `app`, `stt`, `swipe-keypad`.

---

## Предыдущий выпуск 0.2.14-beta.3

Surround 5.1 (ITU-R BS.775); см. `docs/release-notes-0.2.14-beta.3.md`.
