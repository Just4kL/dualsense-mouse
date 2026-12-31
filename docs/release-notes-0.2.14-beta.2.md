# Just4Sense Mouse 0.2.14-beta.2

**Бета-выпуск: пространственный эмбиент (`ambient.rs`) и адаптивная музыка
ожидания (`waiting.rs`) — Шаг 3 из 10 к 0.2.15 release beta.**

## Главное: генеративные звуковые полотна

- **`crates/dsm-audio/src/ambient.rs`** (`dsm.audio.ambient.v1`):
  - `AmbientSpatialConfig` (`seed`, `sample_rate`, `duration_seconds` 8–300,
    `root_midi`, `mode` Lydian/Dorian/Aeolian/Pentatonic, `density`, `motion`,
    `brightness`, `width`, `reverb_mix`, `target` Stereo/5.1-зарезервирован,
    `lufs_target`) + `render_ambient_spatial -> (AudioBuffer, AmbientSpatialReport)`.
  - 5 слоёв: пэд-кровать (5–7 голосов по ступеням лада, 3 расстроенных
    партиала ±7 центов, периодические LFO), саб-дрон на октаву ниже корня,
    периодические шумовые «ветер/океан»-свеллы (18 партиалов 350–1800 Гц),
    редкие негармонические колокольчики (партиалы 1 / 2.76 / 5.40 / 8.93,
    затухание 1.5–4 с, орбиты с периодом лупа), FxBus-пресет
    `ambient-spatial` (Hall 3.2–6 с, chorus 0.2 Гц/4 голоса, delay 540/760 мс,
    M/S width, EQ) и циклический мастер с целью −20 LUFS.
  - Все непрерывные генераторы квантованы по частоте на целое число циклов
    за длительность лупа; хвост колокольчиков/FX сворачивается по модулю
    `loop_frames`; инварианты `true_peak_4x ≤ 0.96`, `sample_peak ≤ 0.950001`.
  - Тесты: валидация конфига/ладов, бесшовность (граничный скачок), детерминизм,
    LUFS/пики, смена seed/лада, опции density/LUFS.
- **`crates/dsm-audio/src/waiting.rs`** (`dsm.audio.waiting.v1`):
  - `plan_waiting(expected_seconds, urgency, max_seconds)` →
    `WaitingPlan { phases, bpm, total_seconds, loopable }`; фазы
    Arrival → Pulse → Drift → Patience для ожидания ≥ 8 с, Arrival → Patience
    для 1–8 с; открытое ожидание (`None`) — 4 фазы [6, 36, 90, max_seconds]
    (или пропорционально при `max_seconds < 90`), `loopable = true`.
  - Энтропия фаз строго не растёт (Some: 0.45/0.43/0.34/0.18; None:
    0.50/0.46/0.32/0.16), `urgency` поднимает BPM в диапазоне 60–72 и
    плотность Pulse/Drift (≤ +0.8 событий/с), ширина/яркость/пульс заданы
    по фазам.
  - `render_waiting` / `render_waiting_plan`: мягкий пэд, разреженные
    mallet-ячейки 3–5 нот (≥30% пауз, повтор ≤1 раза, без барабанов и
    узнаваемого лида), свеллы ≤0.2/с в Patience; Fx-пресет
    `waiting-ambient` (Hall 3.2 с, chorus 0.20, delay 0.25 доли, width 1.10)
    + мастер glue 1.5:1, safe-master, цель −21 LUFS; конечное ожидание
    получает fade-in (`fade_ms`) и fade-out 1.5–2.5 с; бесконечное —
    циклический мастер и сворачивание хвоста.
  - Тесты: планы, непрерывность фаз, неубывание энтропии, urgency/BPM,
    короткие окна (2 фазы), рендер конечного ожидания (фейды, пики, LUFS,
    детерминизм), открытый луп (30 с, 4 фазы, safe-master), запрет 5.1 до
    Шага 4.
- **Хост, API, UI:** `AudioService::{render_ambient_bed, render_waiting_bed,
  export_ambient_bed, export_waiting_bed, ambient_status_json,
  waiting_status_json}`; API `POST /api/audio/ambient/render|export`,
  `GET /api/audio/ambient/status`, `POST /api/audio/waiting/render|export`,
  `GET /api/audio/waiting/status`; карточка **Generative · Step 3** в «Аудио»
  (лад/длина лупа эмбиента, ожидание 6/12/30 с или открытый луп 30 с,
  срочность, рендер и экспорт WAV, показатели LUFS/true-peak/фаз/событий).
  Открытые API-ошибки не выводятся в UI без локализации (EN/RU чисто).

## Проверки

- `cargo test --workspace --locked`: **749 passed, 0 failed, 5 ignored**.
- `suite-artifacts.ps1`: 27/27; `suite-web-ui.ps1`: **260/260** (250 базовых +
  4 Tempo Reader + 3 Studio FX/master + 3 Generative/Ambient/Waiting);
  `quietloop quick`: PASS.
- Артефакты без DOOM и без драйвера (драйвер — ветка `extensions/driver`),
  `update-manifest.json`: `app`, `stt`, `swipe-keypad`.

---

## Предыдущий выпуск 0.2.14-beta.1

Studio FX + мастер-шина; см. `docs/release-notes-0.2.14-beta.1.md`.
