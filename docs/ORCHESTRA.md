# Master Orchestra — личный оркестр аудиодвижка

Дата: 2026-12-30. Версия движка: `dsm-audio 0.2.0-alpha.11` (ветка
`0.2.11-beta.1`, итерации 1–3 без публикации в GitHub).

Цель владельца: Audio Engine должен звучать как **Master-оркестр** — личный
оркестр пользователя: хоровые, клавишные, духовые, барабанные, струнные,
ударные и все остальные секции; уметь держать темп, сбавлять его, нагнетать,
держать в напряжении и лавировать между быстрым и медленным темпом; учиться
на новых музыкальных файлах владельца — не только MIDI, но и 8/16/32-битных
композициях.

Документ описывает три итерации:

1. **Оркестр** — каталог из 32 секций 9 семейств, многопартитурный
   `OrchestraScore`, рендер по секциям (свой тембр, панорама, громкость,
   реверберация) с общим мастер-миксом, детерминированный композитор
   (`compose_orchestra`, стили `epic` / `chamber` / `hybrid` / `arcade`) и
   экспорт в SMF.
2. **Дирижёр** — карта темпа (фермата/удержание, ускорение, замедление,
   нагнетание, напряжение, манёвр между быстрым и медленным темпом),
   динамика (crescendo/diminuendo через CC11), интеграция в рендер/SMF и в
   темы «Электроники».
3. **Обучение на файлах** — извлечение стилевой карты из PCM-записи
   (темп, тональность, хроматика, динамический профиль, яркость, плотность
   атак), генерация оригинальных композиций по карте в 8/16/32-битных
   характерах (8-бит NES/APU, 16-бит, 32-бит студия/PS1), без копирования
   сырых записей в продукт.

## Итерация 1 — Оркестр (`crates/dsm-audio/src/orchestra.rs`)

### Каталог секций (`ORCHESTRA_SECTIONS`, 32 секции, 9 семейств)

| Семейство | Секции (id → тембр/программа) |
| --- | --- |
| Струнные (`strings`) | `violins1`, `violins2` (Violin 40), `violas` (Viola 42), `celli` (Cello 44), `basses` (Upright Bass 36), `pizzicato` (Pizzicato 46), `strings_ensemble` (String Ensemble 48) |
| Арфа (`harp`) | `harp` (пиццикато-тембр 46 с длинным залом) |
| Хор (`choir`) | `choir_soprano`, `choir_alto` (Choir Aahs 50), `choir_tenor`, `choir_bass` (Slow Choir 52) |
| Медные (`brass`) | `horns` (French Horn 60), `trumpets` (Trumpet 56), `trombones` (Trombone 58), `brass_section` (Brass Section 62) |
| Духовые (`woodwinds`) | `flutes` (Flute 74), `piccolo` (Piccolo 72), `clarinet` (Clarinet 68), `sax` (Alto Sax 66), `bassoon` (Bassoon 70) |
| Клавишные (`keyboards`) | `piano` (Soft Grand 4), `organ` (Chapel Organ 20), `celesta` (Glockenspiel 10), `bells` (Tubular Bell 14) |
| Оркестровая перкуссия (`percussion`) | `timpani` (Melodic Tom 118, низкий регистр), `taiko` (Taiko 116), `cymbal` (Reverse Cymbal 126) |
| Ударные (`drums`) | `drums` — канал 10, штатный 18-пэдовый DrumKit (kick 35/36, snare 38/40, clap 39, toms 41–50, hats 42/44/46, crash 49, ride 51, tambourine 54) |
| Синтезатор (`synth`) | `synth_pad` (Warm Pad 89), `synth_bass` (Synth Bass 38), `synth_lead` (Square Lead 80) |

Каждая секция — `OrchestraSectionSpec { id, name_ru, name_en, family, program,
drum, pan, gain, reverb_send }`: панорама `-1..1`, гейн микса, посыл в
реверберацию. Все тембры — оригинальные factory-пресеты движка (не GM-копии,
не сэмплы Sony).

### Партитура `OrchestraScore`

- `title`, `bpm` (40–240), `bars` (1–32, 4/4, сетка 16-х шагов),
  `parts` (1–24): `{ section, notes: [{start_step, length_steps, midi,
  velocity}], gain 0.05–2.0 }`, `master_gain` 0–4.
- Строгая валидация: неизвестная секция, выход за сетку/диапазон velocity,
  перекрытие одинаковых нот в одной партии, ключи ударных вне 27–87, лимиты
  512 нот/партия и 4096 нот всего.

### Рендер `render_orchestra(score, sample_rate) -> (AudioBuffer, OrchestraStats)`

- Каждая партия рендерится отдельно своим `InstrumentBank` (кастомный пресет
  с `reverb_send` секции, 24 голоса на секцию — общая полифония не ограничена
  24 голосами одного MIDI-рендера), затем микшируется `mix_tracks` по
  панораме и гейну секции, с общим залом (`ReverbOptions`: mix 0.85, decay
  0.84, damping 0.30) и `Limiter::safe_master()` на мастере.
- Детерминирован; `OrchestraStats`: число партий, стартов голосов,
  вытеснений, пик голосов в партии, кадры, пик и RMS выхода.

### Композитор `compose_orchestra(style, root_midi, scale, bpm, bars, seed)`

Четырёхфазная дуга (напряжение → нагнетание → кульминация → спад,
`orchestra_intensity_at`) и детерминированная мелодия (SplitMix64) по
лад-степеням с разрешением в тоны аккорда; гармония — 4-тактовая прогрессия
стиля. Стили:

- **`epic`** (18 секций): скрипки I/II, альты, виолончели, контрабасы,
  4-голосый хор, валторны/трубы/тромбоны, флейты, фортепиано, арфа, литавры,
  тарелки, ударные;
- **`chamber`** (10): струнные, виолончель-бас, фортепиано, кларнет, флейты,
  арфа, пиццикато;
- **`hybrid`** (15): струнный ансамбль, скрипки, хор, валторны, фортепиано,
  орган, синт-пэд/бас/лид, челеста, литавры, тайко, тарелки, ударные;
- **`arcade`** (12): синт-лид/пэд/бас + скрипки, хор, валторны, челеста,
  фортепиано, арфа, литавры, тарелки, ударные.

### SMF-экспорт

`orchestra_to_smf(score)` — format 1: дирижёрская дорожка (Tempo +
завершающий CC121) и по дорожке на партию; мелодические программы получают
каналы 0–8/10–15 (до 15 уникальных программ), ударные — канал 9.

### Проверки итерации 1

- `cargo test -p dsm-audio --lib orchestra`: 6 тестов — каталог семейств и
  валидность секций, отказ некорректных партитур, детерминизм композитора и
  покрытие всех семейств в `epic`, рендер (стерео, панорама, лимитер,
  детерминизм, 8 кГц), рендер `epic` на 48 кГц, SMF (канал 9, tempo map).

## Итерация 2 — Дирижёр: темп, нагнетание, напряжение, манёвр (`crates/dsm-audio/src/conductor.rs`)

### Модель

- `TempoMoveKind`: `hold` (держать темп), `accelerando` (ускорение),
  `ritardando` (замедление), `tension` (нагнетание: разгон + crescendo),
  `suspense` (напряжение: медленно и тихо), `rubato` (лавирование: темп
  качается от `from_bpm` к `to_bpm` и обратно внутри хода), `release` (спад).
- `TempoMove { kind, beats, from_bpm, to_bpm, start_dynamic, end_dynamic,
  curve }`: кривые `linear` / `ease-in` / `ease-out` / `ease-in-out`;
  динамика `0..1` → CC11 expression.
- `ConductorPlan`: 1–24 ходов, 1–256 долей на ход, сумма долей = `bars × 4`;
  `tempo_at_beat`, `dynamic_at_beat`, `tempo_grid` (полу-дольная сетка),
  `tempo_events(ppqn)` (2 события на долю — плавные accelerando/ritardando),
  `expression_events(ppqn)` (CC11 на каждую долю), `duration_seconds()`
  (совпадает с `TempoMap` рендера), `tempo_range()`.
- Пресеты `ConductorPreset`:
  - `hold` — ровный темп, динамика 0.78;
  - `build` — старт 0.86× тихо, затем `tension` 0.86→1.25× с crescendo 0.55→1.0
    (EaseIn);
  - `slowdown` — 1.0× → `ritardando` 0.66× с diminuendo 0.8→0.4 (EaseOut);
  - `suspense` — 0.86→0.68× тихо (0.5→0.3), затем удержание 0.68–0.70× с
    лёгким подъёмом 0.3→0.44;
  - `maneuver` — 1.05× → ritardando до 0.72× → rubato-волна 0.74↔1.10× →
    accelerando 0.90→1.18× (быстро → медленно → волна → быстро);
  - `master-arc` — 4 равные фазы: 0.75× (напряжение) → `tension` 0.86→1.10× →
    1.10× (кульминация) → `ritardando` 1.10→0.75× (спад) — замыкается в
    начало лупа.

### Интеграция в оркестр и «Электронику»

- `OrchestraScore.conductor: Option<ConductorPlan>` (если `None` — ровный
  `bpm`); валидация требует, чтобы план покрывал ровно `bars × 4` долей.
- `render_orchestra` строит темповую карту из плана (темпа-события дирижёра в
  каждом part-SMF) и добавляет CC11-события в каждую партию — динамика
  «дышит» вместе с темпом; `orchestra_to_smf` пишет ту же карту и CC11.
- `orchestra_duration_seconds` / `orchestra_plan_frames` — точная длина
  музыкального цикла по карте темпа (для бесшовных лупов).
- `compose_orchestra` использует пресет стиля: `epic` → `master-arc`,
  `hybrid` → `maneuver`, `arcade` → `build`, `chamber` → `hold`;
  `compose_orchestra_conducted(..., preset)` — явный выбор.
- «Электроника»: новые темы `master-epic`, `master-hybrid`, `master-chamber`,
  `master-arcade` (`THEME_IDS` = 10): 8-тактовый луп из `render_orchestra`
  (хвост-реверб заворачивается в начало лупа), ключ/лад/темп берутся из
  базовой темы игры; `descriptor.conductor` (`hold|build|slowdown|suspense|
  maneuver|master-arc`) переопределяет манёвр. В плане: `theme.kind =
  "orchestra"`, `orchestra { style, families, parts, notes, conductor, stats }`,
  `score.tracks` по секциям, `instruments` = пищалка + секции (с `name_en`).
- UI карточки «Звук игры»: селекторы «Тема» (авто/дрифт/варианты/4 мастера) и
  «Темп» (по стилю/держать/нагнетать/сбавлять/напряжение/лавировать/
  мастер-дуга); смена пересобирает план; в статусе и партитуре показываются
  диапазон BPM, ходы дирижёра и семейства оркестра; EN-локализация всех
  подписей и названий секций (`name_en`).

### Проверки итерации 2

- `cargo test -p dsm-audio --lib conductor`: 7 тестов (парсинг/метки,
  валидация, hold/build, все пресеты × 1/2/8/16 тактов — длительность плана
  совпадает с `TempoMap` ±0.02 с, диапазоны темпов/динамики, rubato-волна,
  master-arc, распределение долей).
- `orchestra::tests::conductor_changes_tempo_duration_and_dynamics_in_render_and_smf`:
  build длиннее hold, `orchestra_plan_frames` 32000 для hold при 8 кГц, SMF
  содержит карту темпа (0.86× → 1.25×) и меняющиеся CC11.
- `electronika_audio::tests::master_orchestra_themes_render_orchestral_loops_with_conductor`:
  `master-epic` (18 партий, 8 семейств, 4 хода master-arc, min<0.8×base,
  max>1.05×base, луп-хвост; детерминизм рендера проверяется в dsm-audio),
  `master-hybrid`+`hold` (ровный темп,
  длина = 8 тактов), `master-chamber`+`maneuver` (rubato/ritardando/
  accelerando, 0.85×..1.05×), отказ неизвестного манёвра/темы.
