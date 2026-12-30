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

## Итерация 3 — Обучение на музыкальных файлах и 8/16/32-битные композиции (`crates/dsm-audio/src/learn.rs`)

### Анализ `analyze_style(id, title, &AudioBuffer) -> StyleCard`

- Вход — декодированный PCM (моно/стерео, 8–192 кГц, до 300 с); запись не
  копируется и не хранится.
- Кадры ~90 мс (Ханн, 75% перекрытие, radix-2 FFT движка):
  - **темп**: автокорреляция спектрального потока (лаги 1/0.5/2/4 доли),
    лучший BPM 50–200, топ-3 кандидата (разнесены ≥4 BPM), уверенность;
  - **тональность/лад**: хрома 55–2000 Гц + корреляция с мажорным/минорным
    профилем (Krumhansl-подобные шаблоны) → тоника, лад, `key_name`,
    нормированная хроматика;
  - **яркость** (логарифм спектрального центроида 100 Гц–6 кГц → 0..1),
    **энергия** (RMS×2.5), **динамический диапазон** `(p95−p10)/p95` по 64
    блокам, **наклон нагнетания** `build_index` (регрессия громкости по
    времени, −1..1), **плотность атак** (пики потока над mean+0.5σ в секунду),
    **кривая интенсивности** из 8 ступеней.
- `StyleCard::to_json()` — ручной стабильный JSON (`dsm.audio.stylecard.v1`).
- `StyleCard::conductor_preset()`: `build_index > 0.12` → `master-arc`;
  `< −0.12` → `slowdown`; широкая динамика (`>0.55`) → `maneuver`; иначе
  `hold`. `orchestra_style()`: энергия >0.55 и яркость >0.45 → `epic`, иначе
  `hybrid`. `learned_bpm()`: оценки <70 BPM удваиваются (60→120, 61→122,
  55→110), а также оценки <90 BPM, если точный двойник есть в кандидатах
  (77→154); 170 (`popstars`) и 161 (`winter`) остаются как есть. Оценки >180
  BPM складываются вдвое, если половинный темп объясняет пульс почти так же
  (199→99 у `interstellar`). Анализ ограничен первыми 300 с записи.

### Композиция и рендер по карте

- `compose_from_style_card(card, bit, bars, seed)` — оригинальная партитура в
  тональности/ладу/темпе карты с её дугой дирижёра (ноты записи не
  используются):
  - `BitCharacter::Eight` — 8 бит: 4 канала NES/APU (лид, пэд, бас, ударные),
    рендер `nes_apu::render_smf_chip` (2 пульса + треугольник + LFSR-шум),
    экспорт WAV `u8`;
  - `BitCharacter::Sixteen` — 16 бит: консольный ансамбль из 7 секций (лид,
    фортепиано, орган, пэд, бас, челеста, ударные), рендер `render_orchestra`,
    экспорт WAV `i16`;
  - `BitCharacter::ThirtyTwo` — 32 бит: полный мастер-оркестр (18 или 15
    секций + дирижёр), рендер `render_orchestra`, экспорт WAV `f32`.
- `render_bit_score(score, bit, sample_rate) -> (AudioBuffer, BitRenderInfo)`
  и `encode_bit_wav(buffer, bit)`; `learned_loop_frames(score, rate)` — точная
  длина цикла по карте темпа.

### Обученные карты (11 референсов владельца, сырые файлы не в репозитории)

Пример `crates/dsm-audio/examples/learn_reference.rs` читает WAV, вызванный
из ffmpeg-декода, и печатает JSON карт; результат — `docs/audio-style-cards.json`
и сгенерированный `src/learned_cards.rs`:

| Карта | Тема | BPM (оценка → композиция) | Тональность | Яркость | Энергия | Динамика | Нагнетание | Атак/с | Стиль/дирижёр | Бит по умолчанию |
| --- | --- | --- | --- | ---: | ---: | ---: | ---: | ---: | --- | ---: |
| `endfield` | `learned-endfield` | 156 → 156 | F минор | 0.78 | 0.35 | 0.79 | +0.18 | 4.17 | hybrid (32) / master-arc | 32 |
| `shirabe` | `learned-shirabe` | 60 → 120 | F мажор | 0.51 | 0.55 | 0.84 | +0.35 | 2.97 | epic (32) / master-arc | 16 |
| `winter` | `learned-winter` | 161 → 161 | F мажор | 0.60 | 0.39 | 0.89 | +0.78 | 2.77 | hybrid (32) / master-arc | 8 |
| `threelaps` | `learned-threelaps` | 55 → 110 | D минор | 0.68 | 0.52 | 0.66 | −0.22 | 3.49 | hybrid (32) / slowdown | 32 |
| `renegade` | `learned-renegade` | 77 → 154 | C мажор | 0.80 | 0.75 | 0.69 | +0.42 | 4.33 | epic (32) / master-arc | 16 |
| `radcat` | `learned-radcat` | 61 → 122 | D минор | 0.79 | 0.31 | 0.80 | +0.35 | 5.13 | hybrid (32) / master-arc | 8 |
| `interstellar` | `learned-interstellar` | 99 → 99 | C мажор | 0.54 | 0.24 | 0.90 | +0.09 | 3.21 | hybrid (32) / maneuver | 32 |
| `theline` | `learned-theline` | 71 → 142 | C мажор | 0.70 | 0.55 | 1.00 | +0.03 | 3.43 | hybrid (32) / maneuver | 16 |
| `popstars` | `learned-popstars` | 170 → 170 | C мажор | 0.79 | 0.72 | 0.66 | −0.04 | 4.41 | epic (32) / maneuver | 16 |
| `knowmyname` | `learned-knowmyname` | 138 → 138 | C мажор | 0.80 | 0.34 | 0.80 | −0.10 | 5.18 | hybrid (32) / maneuver | 32 |
| `firestarter` | `learned-firestarter` | 131 → 131 | F мажор | 0.80 | 0.41 | 0.75 | +0.04 | 4.52 | hybrid (32) / maneuver | 8 |

(В `compose_from_style_card` стиль 32-бит выбирается `orchestra_style()`;
16-бит всегда `hybrid`-подмножество из 7 секций; 8-бит всегда
`arcade`-подмножество из 4 каналов NES.)

### Интеграция в «Электронику»

- `THEME_IDS` = 21: 6 chiptune + 4 мастера + 11 выученных (`learned-endfield`,
  `learned-shirabe`, `learned-winter`, `learned-threelaps`,
  `learned-renegade`, `learned-radcat`, `learned-interstellar`,
  `learned-theline`, `learned-popstars`, `learned-knowmyname`,
  `learned-firestarter`).
- `descriptor.bit` (`8|16|32`, число или строка) переопределяет битность;
  по умолчанию — `learned_default_bit`: endfield 32, shirabe 16, winter 8,
  threelaps 32, renegade 16, radcat 8, interstellar 32, theline 16,
  popstars 16, knowmyname 32, firestarter 8. Владелец добавлял референсы
  партиями (сначала 4, затем 2, затем ещё 5: `Renegade`, `Rad Cat`,
  `Interstellar`, `The Line`, `POP/STARS`, `Know My Name`, `Firestarter`) —
  движок каждый раз анализировал их тем же `learn_reference` без изменения
  кода. Это статистическое «обучение» на признаках (темп, тональность,
  динамика, яркость, атаки), а не нейросетевые веса; сырые записи в
  репозиторий и продукт не копируются.
- План: `theme.kind = "learned"`, `theme.bit {bits, id, label, label_en,
  renderer, format, default, default_bits, override}`, `theme.card` (вся
  статистика карты), `orchestra {style, families, parts, notes, conductor,
  bit, stats}`, `score.tracks` (4 чип-канала или секции), `instruments`
  (пищалка + 4 канала `pulse1/pulse2/triangle/noise` для 8-бит или пищалка +
  секции для 16/32).
- `POST /api/electronika/audio/export {container:"wav", bits:8|16|32}` →
  `u8`/`i16` (TPDF)/`f32`, имена `…-preview-u8.wav`, `…-preview.wav`,
  `…-preview-f32.wav`; FLAC — 8/16/24 как раньше; другие значения — ошибка 400.
- UI карточки «Звук игры»: в селектор «Тема» добавлены 11 выученных тем (22 опции с «Авто»), новый
  селектор **«Битность»** (Авто / 8 бит NES/APU / 16 бит консоль / 32 бит
  оркестр); кнопка WAV сохраняет превью в выбранной битности; в партитуре
  показывается метка битности и характеристики карты (дирижёр, семейства).

### Проверки итерации 3

- `cargo test -p dsm-audio --lib learn`: 4 теста — синтетический клик-трек
  120 BPM / A minor (темп ±2, тоника/лад/хрома, энергия/яркость/атаки, JSON,
  отказ плохих id/короткого буфера), наклон нагнетания (crescendo >0.2 /
  diminuendo <−0.2, пресеты `master-arc`/`slowdown`), форматы битностей,
  композиции 8/16/32 бит из карты (4 канала NES → пик, WAV `u8`; 7 секций →
  WAV `i16`; 18 секций → WAV `f32` с тегом IEEE float; детерминизм).
- `electronika_audio::tests::learned_style_cards_compose_8_16_32_bit_themes`:
  `learned-endfield` (32 бит, card F минор/156, master-arc, 8 семейств),
  `learned-shirabe` (16 бит, 7 секций, 60→120 BPM), `learned-winter` (8 бит,
  NES/APU, 4 канала, 81 BPM, луп ~16–32 с), переопределение `bit=8` для
  endfield и отказ `bit=24`.
- QA `suite-web-ui.ps1`: `electronika_master_orchestra_themes_and_conductor_api`,
  `electronika_learned_cards_8_16_32_bit_composition_and_export` (заголовки
  WAV u8/i16/f32, имена файлов, отказ bit=24), `edge_cdp_0211_master_orchestra_learned_and_bit_selects`
  (UI: 14/7/4 опции, hybrid-маневр, winter 8 бит NES, endfield 32 бит,
  chamber + hold).
