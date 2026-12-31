# Just4Sense Mouse 0.2.13-beta.1

Генеративный движок песен (Song Engine, SUNO-inspired) и четыре разных
оригинальных саундтрека для картриджей «Электроники».

## Что изменилось

- **Song Engine (`crates/dsm-audio/src/song.rs`).** Детерминированный
  генератор песен: стилевой профиль превращается в числовой стилевой вектор
  (`StyleModel::train`, при желании — с `StyleCard` из референс-записи),
  планируется форма (Intro / Verse / Chorus / Bridge / Break / Outro),
  гармония (диатонические трезвучия, септаккорды, ноны, add9, sus4),
  сэмплируются мотивы (ритм-ячейки + взвешенный марковский шаг по ступеням
  с правилами аккордовых тонов и стилевым контуром) и развиваются
  трансформациями (transpose, invert, retrograde, ornament, thin, octave),
  затем аранжируются под конкретный стиль: лид, удвоение/контрапункт,
  пэд/хор/струнные, бас, арпеджио/харп, барабаны, FX-слои (reverse-cymbal,
  taiko/timpani, колокола/челеста). Рендер — существующий `render_orchestra`
  (32 секции, 64 тембра, драм-кит, hall-реверб, safe-master limiter) с
  бесшовной склейкой хвоста в начало (`render_song_loop`).
- **Четыре стиля вместо однотипных чиптюн-лупов — теперь по умолчанию у
  картриджей:**
  - `song-racer` — «Неоновый рейсер · Synthwave» (122 BPM, A Aeolian,
    22 такта, synth lead ×3 + arp, synth pad, strings, synth bass, drums,
    celesta, cymbal, taiko);
  - `song-toon` — «Погоня в мультике · Toon-Polka» (150 BPM, G Ionian,
    clarinet + piccolo, bassoon oom-pah, piano, pizzicato, bells, trombones,
    drums);
  - `song-kitchen` — «Фанк-кухня · Disco-Funk» (112 BPM, E Dorian, sax,
    trumpets, brass stabs, synth bass, organ, piano, strings, drums);
  - `song-ocean` — «Шёпот океана · Cinematic Ambient» (88 BPM, D Lydian,
    flutes, warm pad, choir, strings, celesta, harp, sub bass, celli, drums,
    timpani, cymbal, bells).
  Картриджи по умолчанию: `avtoslalom → song-racer`, `nu-pogodi → song-toon`,
  `vesely-povar → song-kitchen`, `tainy-okeana → song-ocean`.
- **Совместимость.** Явные `tokyo-drift`, `variant-1..5`, `master-*`,
  `learned-*` работают как раньше; `THEME_IDS` = 25. `SongBrief` поддерживает
  overrides `bpm/root_midi/mode/energy/brightness/density/bars`;
  `compose_song_conditioned` принимает `StyleCard`, `suggest_style_for_card`
  подбирает стиль по статистике референса.
- **Планировщик и UI.** `build_song_audio` в `src/electronika_audio.rs`:
  `theme.kind = "song"`, блок `theme.song` (`schema: dsm.song.v1`, style,
  genre, tags, mode, form, motifs, conditioning), `orchestra.style = "song"`,
  `score.song`, `instruments`/`families` из секций песни, `loop_seconds` по
  форме. В UI «Электроники»: 4 новые темы в селекторе (26 опций + «Авто»),
  блок «Песня» в карточке плана (стиль, жанр, теги, секции, мотивы, условие),
  поля снимка `songStyle/songGenre/songForm/songSections/songMotifs/
  songConditioning`.
- **Производительность.** Пакет `dsm-audio` оптимизируется (`opt-level = 3`)
  и в dev/test-профиле: рендер 22-тактовой песни в тестах занимает ~2–4 с
  вместо ~50 с.
- **Документация.** `docs/SONG-ENGINE.md` (архитектура и API),
  `docs/ROADMAP-PLAYSTATION-OS.md` (план: Tempo Reader, студийные FX, 5.1,
  эмбиент/ожидание, Skin API v2, PlayStation-OS-оболочка, рой агентов),
  `docs/TEMPO-READER.md`, `docs/SKINS-V2.md`, `README.md`, `docs/UPDATES.md`.

## Проверки

- `cargo test --workspace --locked`: **699 passed, 0 failed, 5 ignored**
  (включая 6 новых unit-тестов `song::tests` и 2 теста планировщика песен).
- `quietloop quick`: unit/buttons/reporter/stt — PASS.
- `suite-web-ui.ps1`: **246/246 PASS** (обновлены проверки Electronika под
  генеративные песни: `theme.kind="song"`, 4 стиля, 22 такта, live-луп,
  CDP-ожидание подготовки и переключение `song-racer`/`song-ocean`).
- Живые прогоны: Electronika и звук шкурок; детали — в
  `docs/ROUNDTABLE-0.2.13-SONGS.md`.

---

## База 0.2.12-beta.3

Встроенная шкурка `aurora-glass`, звуковые стили на шкурку (`aurora-flow/
splash/power-on/off`), громкость и предпросмотр звуков оболочки; см.
`docs/release-notes-0.2.12-beta.3.md`.
