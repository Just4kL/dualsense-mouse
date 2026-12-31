# План: 10 итераций подряд → 0.2.15 release beta

Дата: 2026-12-31. Формат: **Шаг 1 → Шаг 2 → … → Шаг 10 = 0.2.15 release beta**.
Каждый шаг — отдельная проверяемая итерация (код + тесты + документация +
релизный артефакт/тег), без пропусков и без возврата назад. База — `0.2.13-beta.3`
(Tempo Reader / tempo-locked слой, `docs/TEMPO-READER.md`).

## Цепочка шагов

**Шаг 1 → 0.2.13-beta.3 (завершение): Tempo Reader + tempo-locked слой.**
`tempo.rs` (BPM/фаза/ключ/грув, `TempoReading`, `analyze_music`), `music.rs`
(`TempoGrid`, `SyncSpec`, 4-тактовый слой, бесшовный рендер),
`SongBrief::from_audio_analysis`, `AudioService` + `/api/music/analyze|prepare|status|export`,
карточка «Tempo Reader · Tempo-locked» в UI «Аудио», QA/фикстуры, релиз
(без DOOM/драйвера). Критерий готовности: unit + artifacts + web-ui PASS,
GitHub pre-release `v0.2.13-beta.3`, ветка `extensions/driver` синхронизирована.

**Шаг 2 → 0.2.14-beta.1: студийные FX-цепочки и мастер.**
`crates/dsm-audio/src/fx.rs` (3-полосный EQ + HP/LP, компрессор с sidechain/
bus-glue, сатурация/bit-crusher, хорус/фейзер/дилей с BPM-sync, алгоритмический
реверб hall/plate/room, M/S width, safe-master/LUFS/true-peak) и
`mastering.rs` (пресеты по 4 стилям песен). Интеграция в `render_song_loop`/
`render_orchestra`/`AudioService`, dry-run отчёт FX в JSON плана, unit
«до/после» (null-test, детерминизм, отсутствие клиппинга, LUFS), QA/экспорт.
Критерий: unit + web-ui PASS, тег `v0.2.14-beta.1`, GitHub pre-release.

**Шаг 3 → 0.2.14-beta.2: пространственный эмбиент и музыка ожидания.**
`ambient.rs` (бесконечный пространственный эмбиент: пэды/LFO, ветер/океан,
3D-колокольчики, позиция источника → pan/attenuation/LP/реверб, хук
`ambient_set_position`) и `waiting.rs` (адаптивная музыка ожидания
loading/idle/suspense, пресеты PlayStation/ocean/arcade, бесшовный вход/выход).
Интеграция в звук оболочки/шкурок и `/api/audio/*`, QA. Критерий: unit +
web-ui PASS, тег `v0.2.14-beta.2`, GitHub pre-release.

**Шаг 4 → 0.2.14-beta.3: surround 5.1 (ITU-R BS.775).**
`surround.rs`: `SurroundMix` FL/FR/FC/LFE/BL/BR, панорама по азимуту/расстоянию,
LFE-кроссовер 80 Гц, апмикс стерео (M/S + decorrelated rears + центр),
даунмикс в стерео без клиппинга, экспорт 6-канального WAV, WASAPI-вывод при
5.1-устройстве с авто-даунмиксом, API `/api/audio/surround` (stereo/5.1,
тест-тон по каналам). QA каналов/уровней/фазы. Критерий: unit + web-ui PASS,
тег `v0.2.14-beta.3`, GitHub pre-release.

**Шаг 5 → 0.2.14-beta.4: Adaptive-музыка и `MusicDirector` / `SongSource`.**
`AdaptiveScore` (слои base/percussion/lead/fx по состояниям меню/игра/простой/
загрузка), `MusicDirector` (приоритеты Electronika > внешний трек > эмбиент
оболочки > тишина), `SongSource` (Descriptor/Buffer/File/Stream), Follow-режим
по `TempoReader`, beat-synced переходы (`schedule_transition`), конфиг
`app.music_*`, `/api/music/play|pause|resume|stop|sync|transition`, UI.
Критерий: unit + web-ui + live-прогон, тег `v0.2.14-beta.4`, GitHub pre-release.

**Шаг 6 → 0.2.15-beta.1: Skin API v2.**
Декларативный `schema_version: 2`: motion-паки, UI-токены, звуковые хуки,
безопасные allowlist-поля без кода/сети/GLSL, миграция v1→v2, `POST /api/skins/validate`,
обновление `docs/SKINS-V2.md`/`docs/SKINS.md`. Unit схемы + CDP + безопасность.
Критерий: unit + web-ui PASS, тег `v0.2.15-beta.1`, GitHub pre-release.

**Шаг 7 → 0.2.15-beta.2: PlayStation-OS-подобная оболочка.**
Home-плитки, переходы, boot/splash, виджеты, визуализатор, интеграция шкурок v2,
адаптив 1440×900 и 390×844, RU/EN, FPS-бюджет, a11y (focus/reduced motion/
forced-colors). CDP-проверки. Критерий: unit + web-ui PASS, тег
`v0.2.15-beta.2`, GitHub pre-release.

**Шаг 8 → 0.2.15-beta.3: Just4Sense OS P0 — векторный рендерер и стекло.**
`scene` schema v3 + валидатор, `skins-renderer.js` (WebGL2: векторные пути/
примитивы, 3D-камера/параллакс, градиенты, neon+bloom, `particles3d`,
`glass_frosted`/`glass_clear`+squircle, обязательно fallback/контекст-лост),
встроенная тема «Liquid Glass» (iOS-like), v1/v2 не сломаны, бенчмарк 60 FPS.
Критерий: unit + CDP/бенч + web-ui PASS, тег `v0.2.15-beta.3`, GitHub
pre-release.

**Шаг 9 → 0.2.15-beta.4: материалы, P1-оболочка и стабилизация.**
Материалы `glass_liquid`/`glass_tinted`/water/hologram/gradient_mesh/grain/CRT,
path-morph, таймлайны/пружины, audio-reactive визуализатор, home-плитки и
boot/splash/suspend на сцене, LOD v2; аудит безопасности/производительности/
памяти, полный QA, документация `docs/SKINS-V3-SCENE.md`, `docs/UPDATES.md`,
release notes `0.2.15-beta.4`. Критерий: полный QA PASS (unit/artifacts/web-ui/
quick), тег `v0.2.15-beta.4`, GitHub pre-release.

**Шаг 10 → 0.2.15 release beta (финальный релиз).**
Финальная версия `0.2.15-beta`: бамп `Cargo.toml`/`Cargo.lock`/changelog/
release notes, сборка и подпись EXE/MSI/portable (2 exe + 2 подписи, без DOOM
и без драйвера), `update-manifest.json` (`app`/`stt`/`swipe-keypad`), SHA256SUMS,
полный QA (cargo workspace, artifacts, web-ui, quickloop quick, живые прогоны),
обновление README/`docs/UPDATES.md`/`docs/CHANGELOG.md`, синхронизация ветки
`extensions/driver`, тег `v0.2.15` и GitHub Release (не pre-release).

## Правила прохода

1. Строго по порядку: **Шаг 1 > Шаг 2 > … > Шаг 10**; следующий шаг не
   начинается, пока предыдущий не закрыт тестами и релизным тегом.
2. Каждый шаг: код → unit-тесты → QA-сценарии → docs → артефакты → коммит/тег →
   GitHub Release/pre-release → синхронизация `extensions/driver`.
3. Релизы без DOOM и без драйвера; драйвер — только ветка `extensions/driver`.
4. Токены/ключи подписи и лицензий — вне репозитория; лицензионный гейт
   Swipe-KeyPad (`DSM-ROT1`, `PAID_EXTENSION_IDS`, явные гранты) не ослаблять.
5. Пользовательские незакоммиченные файлы (`extensions/stt/src/*`,
   `docs/ROUNDTABLE-AUDIO-ENGINE.md`) не трогать и не коммитить.
6. Каждый шаг аддитивен: старые темы, API, шкурки v1/v2 и Electronika не ломать.

## Текущий прогресс

- **Шаг 1 (0.2.13-beta.3) — ЗАВЕРШЁН:** Tempo Reader (`tempo.rs`),
  tempo-locked слой (`music.rs`), `SongBrief::from_audio_analysis`,
  `AudioService`/API/UI, unit-тесты и QA добавлены; 730 unit passed, artifacts
  27/27, web-ui 254/254, quickloop quick PASS; релиз
  `v0.2.13-beta.3` опубликован (GitHub pre-release), ветка
  `extensions/driver` синхронизирована; см. `docs/release-notes-0.2.13-beta.3.md`.
- **Шаг 2 (0.2.14-beta.1) — ЗАВЕРШЁН:** `fx.rs` (EQ, компрессор/sidechain,
  ADAA1-сатурация, хорус, BPM-дилей, 8-линейный FDN-реверб, M/S-width,
  4 стилевых пресета), `mastering.rs` (MasterChain, auto-LUFS, cyclic
  limiter, отчёт pre/post), `render_orchestra_raw` + `render_song_loop_studio`,
  `AudioService`/API `/api/audio/studio/*` и карточка Studio FX · Master в UI;
  QA «до/после»; релиз `v0.2.14-beta.1` опубликован.
- **Шаг 3 (0.2.14-beta.2) — ЗАВЕРШЁН:** `ambient.rs` (5 слоёв, FxBus,
  циклический мастер −20 LUFS, бесшовный луп) и `waiting.rs` (`plan_waiting`,
  4/2 фазы, энтропия не растёт, BPM 60–72, `render_waiting_plan`, fade/loop),
  `AudioService`/API `/api/audio/ambient/*` + `/api/audio/waiting/*`, карточка
  «Generative · Step 3» в UI; QA; релиз `v0.2.14-beta.2` опубликован.
- **Шаг 4 (0.2.14-beta.3) — ЗАВЕРШЁН:** surround 5.1 ITU-R BS.775
  (`surround.rs`: `SurroundBuffer`, апмикс stereo/mono с корреляционным центром
  и декорелированными тылами, bass management LR4 80 Гц, `ObjectPanner`,
  downmix → stereo через safe-master, `Limiter::process_surround`, метрики
  BS.1770 и валидация LFE ≤120 Гц, 6-канальный WAVE_FORMAT_EXTENSIBLE WAV
  F32/I24, `render_song_51`/`render_ambient_spatial_51`/`render_waiting_51`,
  `SurroundPlayer` WASAPI shared 5.1, API `/api/audio/surround/*`, карточка
  «Surround 5.1 · ITU-R BS.775»; QA; релиз `v0.2.14-beta.3` опубликован.
- **Шаг 5 (0.2.14-beta.4) — ЗАВЕРШЁН:** `director.rs` (`AdaptiveScore`/
  `AdaptiveMask`/`AdaptiveState`, 4 слоя base/percussion/lead/fx,
  `AdaptiveBank::mix`, `MusicDirector` с приоритетами Electronika > внешний
  трек > эмбиент оболочки > тишина, `SongSource` Descriptor/Buffer/File/Stream
  + `PcmFormat`/`PcmSource`, `render_transition_stem` и `schedule_transition`);
  хост/API `/api/music/play|pause|resume|stop|sync|transition|state`,
  Follow-пересчёт слоя, loop-воспроизведение через `LivePlayer`, конфиг
  `app.music_*`, карточки «MusicDirector · Adaptive» и «Музыка и MusicDirector»;
  QA + live-прогон; релиз `v0.2.14-beta.4` опубликован.
- **Шаг 6 (0.2.15-beta.1) — СЛЕДУЮЩИЙ:** Skin API v2 (`schema_version: 2`,
  motion-паки, UI-токены, звуковые хуки, allowlist без кода/сети/GLSL,
  миграция v1→v2, `POST /api/skins/validate`, `docs/SKINS-V2.md`).
- **Шаги 7–10:** запланированы, выполняются строго по цепочке после Шага 6.
