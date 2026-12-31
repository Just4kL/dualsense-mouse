# Стол переговоров 0.2.13-beta.1 — генеративный Song Engine (SUNO-inspired)

Дата: 2026-12-31. Версия: `0.2.13-beta.1`. База: `0.2.12-beta.3` (`73d1edc`).
Запрос владельца: все 4 игры «Электроники» звучали однотипно (PRE-ALPHA по
звуку) — нужен движок, который сам генерирует музыку и учится на статистике
референсов; аудиодвижок должен читать темп/тональность и генерировать для
будущих связей; впереди PlayStation-OS-оболочка, шкурки v2, студийные FX/5.1.

## 1. Что сделано

| Блок | Результат | Файлы |
|------|-----------|-------|
| Генератор песен | `SongStyleId` (4 стиля), `SongMode` (5 ладов), `SectionRole`, `StyleModel::train` (стилевой вектор + `StyleCard`), `SongBrief`, `compose_song(_conditioned)`, `render_song_loop`, `suggest_style_for_card`, `style_form`, `song_note_name` | `crates/dsm-audio/src/song.rs`, реэкспорт в `lib.rs` |
| 4 стиля по умолчанию | `song-racer` (Synthwave, 122 BPM, A Aeolian, 22 такта, 11 партий, 1240 нот), `song-toon` (Toon-Polka, 150 BPM, G Ionian, 22 такта, 9 партий, 1202 ноты), `song-kitchen` (Disco-Funk, 112 BPM, E Dorian, 22 такта, 9 партий, 1416 нот), `song-ocean` (Cinematic Ambient, 88 BPM, D Lydian, 22 такта, 13 партий, 794 ноты) | `song.rs`, `src/electronika_audio.rs` |
| Пайплайн | стилевой промпт → стилевой вектор → форма (Intro/Verse/Chorus/Bridge/Break/Outro) → прогрессии (трезвучия/септаккорды/ноны/add9/sus4/power) → сэмплируемые мотивы (ритм-ячейки + марков по разностям ступеней + аккордовые тона) → трансформации (transpose/invert/retrograde/ornament/thin/octave) → аранжировка (лид, удвоение, пэд/хор/струнные, бас, арп/харп, барабаны ×2, FX `celesta`/`cymbal`/`taiko`/`timpani`/`bells`) → `render_orchestra` → бесшовный луп + `Limiter::safe_master` | `song.rs` |
| Планировщик | `build_song_audio`: `theme.kind="song"`, `theme.song.{schema,style,style_label,style_label_en,genre,tags,mode,mode_label,form,motifs,conditioning}`, `score.song`, `orchestra.style="song"`, `instruments`/`families` из секций; `SONG_THEME_IDS`, `THEME_IDS` = 25; дефолты 4 картриджей → `song-*`; явные `tokyo-drift`/`variant-1..5`/`master-*`/`learned-*` сохранены | `src/electronika_audio.rs` |
| UI | селектор тем: 26 опций (+«Авто») с 4 песнями; `audioThemeTitle` для `song-*`; блок «Песня» в карточке плана (стиль, жанр, теги, секции, мотивы, условие); поля снимка `songStyle/songGenre/songForm/songSections/songMotifs/songConditioning` | `src/ui/electronika.js` |
| Производительность | `[profile.dev.package.dsm-audio] opt-level = 3` (рендер 22-тактовой песни в тестах ~2–4 с вместо ~50 с); release-рендер 1.6–3.6 с | `Cargo.toml` |
| Документы | `docs/SONG-ENGINE.md`, `docs/ROADMAP-PLAYSTATION-OS.md`, `docs/TEMPO-READER.md`, `docs/SKINS-V2.md`, `docs/STUDIO-FX-51.md`, release notes, README/UPDATES/QA README | `docs/*`, `README.md`, `tests/qa/README.md` |

## 2. Рой агентов (5 брифов, каждый — с 2 субагентами)

| Агент | Задача | Итог |
|-------|--------|------|
| Audio FX & 5.1 architect | инвентаризация DSP, проект `fx/` (EQ, компрессор/sidechain, ADAA-сатурация, chorus, delay, 8-линейный FDN-реверб, width), `MasterChain` + `process_cyclic`, `surround/` 5.1 ITU-R BS.775 (апмикс/даунмикс/LFE/WAV EXTENSIBLE/метрики), `generative/` (`ambient_spatial`, `waiting`), 4 студийных пресета | `docs/STUDIO-FX-51.md`; этапы P0/P1/P2, тесты, риски |
| Tempo reader architect | анализ `analyze_style`/`audio_features`/`song.rs`, проект потокового `TempoReader` (BPM 0.05, фаза/такт, lock FSM, ключ, грув), `SyncSpec`/`SongRequest`, `TempoGrid` (дробный BPM), beat-synced переходы, `SongSource` для будущих связей, API `/api/music/*`, `app.music_*` | `docs/TEMPO-READER.md`; прототип `tempo.rs` (6 unit-тестов) подготовлен и проверен в изолированной лаборатории |
| PlayStation OS UX + Skin API v2 | аудит шкурок/оболочки (мёртвые триггеры, отсутствие shell-событий, безопасность WebP/GIF/SVG, autoplay/ambient), проект Skin API v2 (tokens/motion/shell/audio hooks, +8 слоёв, +24 триггера, +10 эффектов), PS-OS-оболочка (home-плитки, boot/splash/suspend, звук, доступность, FPS-губернатор) | `docs/SKINS-V2.md` |
| helper-qa | матрица P0/P1/P2: генеративные песни, Tempo Reader, FX/5.1, idle, Skin v2, PS-шелл, негативные кейсы; регрессия `master-*` на картриджах (исправлена: `legacy_theme_spec_for_game`) | чек-лист в `docs/ROADMAP-PLAYSTATION-OS.md` / `docs/ROUNDTABLE-*` |
| helper-docs | сверка фактов `song.rs`/`electronika_audio.rs`, замечания к `SONG-ENGINE.md`/`ROADMAP` | уточнены формулы, формы 22 такта, seed-потоки, ограничения Electronika-пути |

## 3. QA и артефакты

- `cargo test --workspace --locked`: **699 passed, 0 failed, 5 ignored**
  (включая 6 unit-тестов `song::tests` и 2 теста планировщика песен; dev-профиль
  `dsm-audio` оптимизирован — прогон ~32 с).
- `quietloop quick`: unit 5/5, buttons 10/10, reporter/stt — **PASS**.
- `suite-web-ui.ps1` на stage-сборке `0.2.13-beta.1`: **246/246 PASS (1093 ?)** (обновлены
  `electronika_audio_api_prepare_event_export`, `electronika_live_music_and_128_events_per_second`,
  `electronika_themes_tokyo_drift_and_five_variants`, CDP-тесты
  `edge_cdp_0211_electronika_audio_paused_plan_events`,
  `edge_cdp_0211_electronika_live_music_batch_pause_resume`,
  `edge_cdp_0211_master_orchestra_learned_and_bit_selects`: ожидание подготовки
  песен, 26 опций селектора, `song-racer`/`song-ocean`, блок «Песня»).
- API-пробы на релизном EXE: все 4 песни — `ok=True`, BPM/лад/такты/луп/партии
  совпадают (racer 43.28 с, toon 35.2 с, kitchen 47.14 с, ocean 60.0 с),
  prepare 1.8–4.3 с; CDP: `opts=26`, `theme=song-racer/song`, `style=racer`,
  блок «Песня» с тегами/секциями, переключение на `song-ocean` (6 секций,
  «Шёпот океана · Cinematic Ambient»).
- Живой прогон (`live_test_song.ps1`, WASAPI): prepare `song-racer`, событие
  `start` → `playing`, live-loop 43.28 с, pause/resume, экспорт WAV 8.86 МБ +
  FLAC 16 бит 6.60 МБ, stop → `idle`; `LIVE_SONG_SUMMARY ok=True`.
- Регрессия `master-*`: `build_master_orchestra_audio` снова берёт ключ/темп
  из legacy-спецификации картриджа (`legacy_theme_spec_for_game`), а не из
  song-темы; unit-тест на key/bpm мастер-тем по картриджам добавлен.
- EXE `0.2.13-beta.1`: **6 342 656 Б**, SHA-256
  `7cee58710367d82eb18f27d7e1061bced0a97d0be7a8194fd7482ec894b97cf8`.
  (????????? ?????? ????? ??????????? ????????? `master-*`; ?????? web-ui
  246/246 ??? ?? ??????????????? ?????????????? ??????, ??????? ? ??????
  `legacy_theme_spec_for_game` ??? ????? `master-*`; ????? ?????: `cargo test`
  699 passed, ??????? API-????? `master-hybrid/hold` ?? 4 ??????????,
  `master-arcade/build` (vesely-povar 144/G4), `master-chamber/maneuver`
  (tainy-okeana 125/C#4), `master-epic` (avtoslalom 128, 18 ??????) ? OK;
  ????????? `song-*` ??? ?????????).
- Очистка: старые QA-отчёты/временные файлы удалены, оставлен только последний
  прогон `tests/qa/reports/qa-latest-0.2.13-beta.1`; `dsm-work` очищен.

## 4. Решения и ограничения

- В Electronika-пути `compose_song` вызывается без `StyleCard` (`learned=false`);
  `compose_song_conditioned`/`suggest_style_for_card` готовы для будущих связей.
- 11 тем `learned-*` по-прежнему идут через `build_learned_audio` (без
  регрессий); перевод карточек на Song Engine — в дорожной карте (P1–P2).
- Дробный BPM/фаза/такт и tempo-locked слои — следующий этап (`0.2.13-beta.2`,
  `docs/TEMPO-READER.md`); прототип `tempo.rs` уже проходит 6 unit-тестов в
  лаборатории (BPM ±0.5 на 84/100/120/128.4/150, half/double-резолвинг, фаза,
  chunk-invariance, ключ C major/A minor, свинг/бэкбит, шум/тишина → Unstable).
- Стерео-FX/мастер/5.1/эмбиент/ожидание — `0.2.14-beta.*` (`docs/STUDIO-FX-51.md`);
  Skin API v2 и PS-OS-оболочка — `0.2.15-beta.*` (`docs/SKINS-V2.md`).
