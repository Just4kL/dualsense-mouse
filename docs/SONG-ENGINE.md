# Генеративный движок песен (Song Engine, SUNO-inspired)

Дата: 2026-12-31. Версия: `0.2.13-beta.1`. Модуль: `crates/dsm-audio/src/song.rs`
(0-dependency ядро, только `std`). Интеграция: `src/electronika_audio.rs`
(`build_song_audio`, темы `song-racer`, `song-toon`, `song-kitchen`, `song-ocean`).

Движок превращает краткий «стилевой промпт» (жанр/настроение/темп/лад/энергия/…)
в оригинальную многодорожечную песню: форму, гармонию, мотивы, аккомпанемент,
барабаны, FX-слои и бесшовный луп. Никаких сэмплов, сети и чужих материалов —
только детерминированный синтез через существующий `OrchestraScore` /
`render_orchestra` (32 фабричные секции, 64 тембра, драм-кит, hall-реверб,
safe-master limiter).

## 1. Пайплайн (аналог text-to-music, уменьшенный до офлайн-ядра)

1. **Стилевой промпт / условие** — `SongStyleId` (жанр, BPM, тоника, лад,
   теги, форма, оркестровка, энергия/яркость/плотность) + опционально
   `StyleCard` (статистика, выученная из референс-записи: `bpm`, `chroma`,
   `brightness`, `energy`, `dynamic_range`, `build_index`, `onset_density`,
   `intensity_curve`).
2. **Обучение стилевого вектора** — `StyleModel::train(style, card)`:
   смешивает профиль стиля и карточку в числа `energy/brightness/density/
   drama/build`, веса ступеней `step_weights[9]` (переходы −4..+4),
   `pitch_weights[12]` (chroma), дугу энергии `arc[8]`. Это миниатюрный
   аналог «эмбеддинга условия»; `SongBrief` может переопределить
   `bpm/root_midi/mode/energy/brightness/density/bars`.
3. **План формы** — `plan_sections`: секции `intro/verse/chorus/bridge/break/
   outro` с длиной в тактах, энергией (роль + дуга `arc` + `build`) и
   аккордовой прогрессией на каждый такт. Форма по умолчанию — 22 такта.
4. **Гармония** — для каждого стиля и роли секции свой корпус прогрессий
   (`progressions`) из диатонических трезвучий/септаккордов/нон/надстроек
   (add9, sus4, power): например, `i7–VI7–III7–VII7` у synthwave,
   `i7–IV7` (дорийский доминантсептаккорд) у funk, `maj9/maj7` у ocean.
   Названия аккордов вычисляются из лада и ступеней (Am7, Fmaj7, Dmaj9, E7…).
5. **Мотивы (сэмплирование, а не таблицы)** — `generate_motif`: ритм-ячейка
   из `lead_cells(style, role)` (hook/verse/bridge/calm) + взвешенный
   марковский шаг по ступеням `next_degree`: вес из `step_weights`,
   бонус за попадание в аккордовый тон на сильной доле/длинной ноте,
   штраф за выход из диапазона/центра, `pitch_weights`, инерция направления,
   стилевой контур (Toon любит широкие скачки, Ocean — плавные шаги).
   Первая нота — аккордовый тон около центра (`pick_chord_tone`).
6. **Развитие мотивов** — `apply_transform`: `Identity`, `Transpose(k)`,
   `Octave(k)`, `Invert`, `Retrograde`, `Ornament` (проходящие/вспомогательные
   ноты), `Thin`. Повторные куплеты/припевы получают орнаментику, секвенции,
   октавные удвоения; бридж — обращение/ретроград.
7. **Аранжировка** — у каждого стиля свой набор партий (≤24 частей,
   ≤512 нот/часть, ≤4096 нот): лид, удвоение/контрапункт, пэд/хор/струнные,
   бас (паттерны по стилю), арпеджио/харп, барабаны (2 части: низ/верх,
   свои грувы), FX (reverse-cymbal `cymbal`, `taiko`/`timpani`, `bells`,
   `celesta`).
8. **Рендер** — `render_song_loop(song, rate)`: `render_orchestra` → хвост
   после последнего такта складывается в начало (бесшовный луп) → clamp →
   `Limiter::safe_master`. Детерминированно по seed.

## 2. Четыре стиля (`SongStyleId`)

| id | Название | Жанр | BPM | Тонина / лад | Палитра (секции оркестра) | Форма (22 такта) |
|----|----------|------|-----|--------------|---------------------------|------------------|
| `song-racer` | Неоновый рейсер · Synthwave | synthwave / outrun | 122 | A (57), Aeolian (ля минор) | `synth_lead` ×3 (лид, октавное удвоение, арп), `synth_pad`, `strings_ensemble`, `synth_bass`, `drums` ×2, `celesta`, `cymbal`, `taiko` | Intro 2 · Verse 4 · Chorus 4 · Verse 4 · Bridge 2 · Chorus 4 · Outro 2 |
| `song-toon` | Погоня в мультике · Toon-Polka | cartoon polka / comedy | 150 | G (55), Ionian (соль мажор) | `clarinet`, `piccolo`, `bassoon` (oom-pah), `piano`, `pizzicato`, `bells`, `trombones` (комичные «вау-вау» и стабы), `drums` ×2 | Intro 2 · Verse 4 · Chorus 4 · Verse 4 · Break 2 · Chorus 4 · Outro 2 |
| `song-kitchen` | Фанк-кухня · Disco-Funk | disco-funk | 112 | E (52), Dorian | `sax`, `trumpets` (удвоение/филлы), `brass_section` (стабы), `synth_bass` (фанк-16-е / диско-октавы), `organ`, `piano`, `strings_ensemble`, `drums` ×2 | Intro 2 · Verse 4 · Chorus 4 · Verse 4 · Chorus 4 · Bridge 2 · Outro 2 |
| `song-ocean` | Шёпот океана · Cinematic Ambient | cinematic ambient | 88 | D (50), Lydian | `flutes`, `synth_pad`, `choir_alto`, `strings_ensemble`, `celesta`, `harp`, `synth_bass` (суб), `celli`, `drums` ×2 (полутайм/тихо), `timpani`, `cymbal`, `bells` | Intro 4 · Verse 4 · Chorus 4 · Verse 4 · Bridge 4 · Outro 2 |

Теги стиля (аналог style prompt, отдаются в `theme.song.tags`):
- racer: `synthwave, outrun, neon, driving, analog-pad, square-lead`;
- toon: `cartoon-polka, bouncy, clarinet, tuba-bass, playful, chase`;
- kitchen: `disco-funk, dorian, brass-stabs, slap-bass, four-on-floor`;
- ocean: `cinematic-ambient, lydian, warm-pad, choir, dreamy, slow`.

## 3. Публичный API (`dsm_audio::song`, реэкспорт в корне крейта)

```rust
pub const SONG_SCHEMA: &str = "dsm.song.v1";
pub const SONG_MAX_BARS: u16 = 32;

pub enum SongStyleId { Racer, Toon, Kitchen, Ocean }
impl SongStyleId {
    pub const ALL: [Self; 4];
    pub const fn id(self) -> &'static str;      // "song-racer" | "song-toon" | "song-kitchen" | "song-ocean"
    pub const fn key(self) -> &'static str;     // "racer" | "toon" | "kitchen" | "ocean"
    pub fn parse(value: &str) -> Option<Self>;  // "song-racer" или "racer"
    pub const fn title_ru/title_en/genre_ru/tags(self) ...;
}
pub enum SongMode { Ionian, Dorian, Phrygian, Lydian, Aeolian }
pub enum SectionRole { Intro, Verse, Chorus, Bridge, Break, Outro }

pub struct SongBrief {
    pub style: SongStyleId, pub seed: u64,
    pub bpm: Option<u16>, pub root_midi: Option<u8>, pub mode: Option<SongMode>,
    pub energy: Option<f32>, pub brightness: Option<f32>, pub density: Option<f32>,
    pub bars: Option<u16>, // 4..=32, иначе форма стиля (22)
}
pub struct StyleModel { pub style, energy, brightness, density, drama, build,
    pub pitch_weights: [f32; 12], pub step_weights: [f32; 9], pub arc: [f32; 8], pub learned: bool }
impl StyleModel { pub fn train(style: SongStyleId, card: Option<&StyleCard>) -> Self; ... }

pub struct SongInfo { pub style, title, genre_ru, tags: Vec<&'static str>, bpm, root_midi,
    mode, bars, form: Vec<SongSectionInfo>, motifs: Vec<SongMotifInfo>, model: StyleModel,
    learned: bool, parts: usize, notes: usize, loop_seconds: f64 }
pub struct Song { pub score: OrchestraScore, pub info: SongInfo }

pub fn compose_song(brief: &SongBrief) -> Result<Song>;
pub fn compose_song_conditioned(brief: &SongBrief, card: Option<&StyleCard>) -> Result<Song>;
pub fn render_song_loop(song: &Song, sample_rate: u32) -> Result<(AudioBuffer, OrchestraStats)>;
pub fn suggest_style_for_card(card: &StyleCard) -> SongStyleId;
pub fn style_form(style: SongStyleId) -> &'static [SectionTpl];
pub fn song_note_name(midi: i32) -> String;
```

Ограничения: `bpm ∈ 40..=240`, `root_midi ∈ 36..=72`, `bars ∈ 4..=32`,
`energy/brightness/density ∈ 0..=1` (конечные); иначе `AudioError::InvalidArgument`.

## 4. Интеграция в «Электронику» и JSON плана

`build_game_audio` в `src/electronika_audio.rs`: если `theme` — один из
`SONG_THEME_IDS` (`song-racer`, `song-toon`, `song-kitchen`, `song-ocean`),
вызывается `build_song_audio`:

- `SongBrief::new(style, fnv1a64("{theme_id}|{seed}"))` → `compose_song` →
  `render_song_loop(…, 48000)` → `theme` (бесшовный луп), `preview` (луп+cues),
  `beep_theme`, cues как у остальных тем;
- по умолчанию картриджи маппятся: `avtoslalom → song-racer`,
  `nu-pogodi → song-toon`, `vesely-povar → song-kitchen`,
  `tainy-okeana → song-ocean`; неизвестные id — хэш-фолбэк на `variant-3/5`;
- явные `tokyo-drift`, `variant-1..5`, `master-*`, `learned-*` работают как
  раньше; `THEME_IDS` = 25 (4 song + 6 chiptune + 4 orchestra + 11 learned).

JSON (`plan.theme`): `id`, `title`, `kind: "song"`, `style`, `genre`, `tags`,
`bpm`, `root`, `scale`, `mode`, `bars`, `loop_seconds`, `continuous: true`,
`conductor: null`, `available`, и блок `song`:

```json
{
  "schema": "dsm.song.v1", "style": "racer", "style_label": "…", "style_label_en": "…",
  "genre": "synthwave / outrun", "tags": ["synthwave", "…"],
  "mode": "aeolian", "mode_label": "натуральный минор",
  "form": [{ "role": "intro", "label": "Интро", "label_en": "Intro",
             "start_bar": 0, "bars": 2, "energy": 0.41, "chords": ["Am7", "Am7"] }],
  "motifs": [{ "name": "hook", "role": "hook", "bars": 2, "notes": 14,
               "degrees": [8, 10, …], "transforms": ["identity", "octave+1"] }],
  "conditioning": { "model": "dsm.song.style-vector.v1", "learned": false,
                    "energy": 0.82, "brightness": 0.72, "density": 0.72,
                    "drama": 0.55, "build": 0.25, "summary": "racer · energy 0.82 · …" }
}
```

`plan.score`: `name`, `theme_id`, `kind: "song"`, `bpm`, `bars`, `parts`,
`steps_per_bar`, `loop_seconds`, `tracks[]` (инструмент, `notes`, `part_gain`),
`beep_steps`, `duration_ms`, `conductor: null`, `song`.
`plan.orchestra`: `style: "song"`, `style_label`, `families[]` (семейства
`OrchestraFamily` — `strings`, `choir`, `brass`, `woodwinds`, `keyboards`,
`harp`, `percussion`, `drums`, `synth`), `parts`, `notes`, `conductor: null`,
`stats` (`voices_started`, `voices_stolen`, `max_part_active_voices`,
`output_peak`, `output_rms`). `plan.instruments` — `piezo` + уникальные секции
песни (`id/name/name_en/role/source/program`).

UI (`src/ui/electronika.js`): селектор темы содержит 4 песни («Авто» + 26
опций), карточка плана показывает блок «Песня» (стиль, жанр, теги, секции,
число мотивов, условие), снимок `__test.state().audio` — поля `songStyle`,
`songGenre`, `songForm`, `songSections`, `songMotifs`, `songConditioning`.

## 5. Производительность и проверки

- Композиция — миллисекунды; рендер 22-тактовой песни 48 кГц stereo в
  release — ~1.6–3.6 с (racer ~2.4 с, toon ~1.6 с, kitchen ~2.0 с,
  ocean ~3.6 с; 13 частей, 792–1411 нот). В dev/test-профиле корневого
  `Cargo.toml` включён `opt-level = 3` для пакета `dsm-audio`.
- Unit-тесты (`cargo test -p dsm-audio --lib song::tests`): имена аккордов
  (Aeolian/Dorian/Lydian/Ionian), обучение `StyleModel` по карточке,
  детерминизм и залегание мотивов на аккордовые тоны, детерминизм и
  различие 4 стилей (bpm/лад/части/ноты/seed), бесшовный лимитированный
  рендер и fail-closed валидация, кондиционирование карточкой и overrides.
- Unit-тесты планировщика (`src/electronika_audio.rs`): 4 дефолтные песни
  (форма, мотивы, инструменты, семейства, loop, cues, детерминизм),
  явное переопределение `theme = song-ocean`, совместимость chiptune/оркестра/
  learned-карт, счётчики `THEME_IDS = 25`.

## 6. Ограничения и развитие

- Сейчас 4 стиля и 22-тактовая форма; каждая песня — статичный бесшовный
  луп (без адаптации на лету). Следующий шаг — `TempoReader` (считывание
  BPM/фазы/ключа из внешнего аудио) и tempo-locked слои, см.
  `docs/TEMPO-READER.md` и `docs/ROADMAP-PLAYSTATION-OS.md`.
- Голоса/текст не синтезируются; «вокал» имитируется тембрами хора/сакса/
  флейты. Студийные FX-цепочки (EQ/компрессия/сатурация/5.1) — отдельный
  этап дорожной карты.
- Карточки `StyleCard` уже кондиционируют модель (`compose_song_conditioned`,
  `suggest_style_for_card`); подключение карточек к `learned-*` темам — по
  плану после стабилизации 4 стилей.
