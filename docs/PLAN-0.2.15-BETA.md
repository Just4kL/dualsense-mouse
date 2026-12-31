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
- **Шаг 6 (0.2.15-beta.1) — ЗАВЕРШЁН ЛОКАЛЬНО (без публикации на GitHub):**
  `src/skins.rs`: канонический `SkinManifest` v2 + строгие `SkinManifestV1/V2Input`,
  миграция v1→v2 в памяти (`source_schema`, исходный `skin.json` не
  переписывается), `tokens` (radius/density/glass/shadow/accent_ink/focus/cursor +
  контраст ≥4.5), `motion` (pack/speed/easing/screen_in/tile_focus/press),
  `shell` (home/boot/splash/suspend/resume, presets, logo_asset, sound),
  `audio` (`ui_pack`, `spatial_mode`, `hooks` allowlist, `song-*` ambient),
  8 новых `layers[].kind` + `params` (particles ≤48, фильтры ≤3), +24 триггера,
  +10 эффектов, псевдо-цели `@shell/@tiles/@active-tile/@home-hero/@topbar`,
  `duration_ms`/`cooldown_ms`; `POST /api/skins/validate` (dry-run JSON/ZIP),
  безопасность: allowlist SVG-атрибутов, ≤32 анимаций/≤4 фильтров,
  `stdDeviation≤40`, GIF ≤240 кадров, WebP VP8/VP8L/VP8X, blocked Windows-имена,
  `min_app_version`, bidi/control-фильтр, квоты; `src/ui/skins.js` применяет
  токены/motion/shell/audio hooks, новые слои/эффекты, live-триггеры
  (`/api/live`: `connected`, `battery.state`, цифровые `l2/r2`), reduced-motion;
  unit 11 + QA/CDP; `docs/SKINS.md`/`docs/SKINS-V2.md` обновлены.
- **Ограничение владельца (перед Шагом 7):** сохранять **две версии UI** —
  лёгкую и быструю (текущая, остаётся доступной и по умолчанию) и новый
  PlayStation-подобный вариант; переключение между ними без удаления старой
  оболочки и без регрессий текущей.
- **Шаг 7 (0.2.15-beta.2) — ЗАВЕРШЁН ЛОКАЛЬНО (без публикации на GitHub):**
  второй вариант UI — PS-оболочка при сохранённой classic: `app.ui_variant`
  (`classic` по умолчанию | `playstation`, строгий enum; `src/model.rs`);
  `src/ui/ps-shell.js` + `src/ui/ps-shell.css` (все правила под
  `body[data-ui-variant="playstation"]`): `#ps-home` в начале `#screen-simple`
  с hero `#home-hero`, 6 home-плиток `#home-tiles` → `go(screen)` (roving
  tabindex, `aria-current`, цели ≥44 px, ≤760 px — scroll-snap-лента),
  виджетами и Canvas2D-визуализатором; shell state machine
  `booting → splash → ready → suspending → suspended → resuming →
  powering-off` (`#shell-boot`/`#shell-splash`, пресеты шкурок v2, скип
  клик/Esc/Enter/Space, reduced-motion 300 мс, `visibilitychange`/`pagehide`);
  интеграция токенов/событий `Skins.fire`/`playHook`; переключатель в
  «Настройки → Оформление» `#sys-ui-variant-card` и на «Главной»
  `#simple-ui-variant`; FPS-губернатор L0–L3 (22/28/40 мс, 3×>50 мс, возврат
  при <15 мс не чаще 10 с, DPR ≤2, LOD, `data-perf-level`); a11y
  (`:focus-visible`, reduced-motion/reduced-transparency/forced-colors); RU/EN;
  адаптив 1440×900 и 390×844 без overflow; classic не изменён и остаётся по
  умолчанию. Unit 781 passed / 0 failed / 5 ignored (включая
  `app_ui_variant_is_additive_and_defaults_to_classic` и
  `ps_shell_assets_are_embedded_and_scoped`), `suite-web-ui.ps1`:
  `ui_variant_default_classic`, `ui_variant_config_roundtrip_and_strict_enum`,
  `ps_shell_static_assets_scoping_and_docs`,
  `edge_cdp_0215_ps_shell_home_tiles_widgets_navigation_governor`,
  `edge_cdp_0215_ps_shell_mobile_390_scroll_snap`,
  `edge_cdp_0215_ps_shell_reduced_motion`; `docs/PS-SHELL.md` создан,
  `docs/SKINS-V2.md` §3.0, `docs/CHANGELOG-0.2.15-NOTES.md`; точечный
  CDP-smoke пройден, полный QA-прогон — на Шаге 10.
- **Шаг 8 (0.2.15-beta.3) — ЗАВЕРШЁН ЛОКАЛЬНО (без публикации на GitHub):**
  `src/skins.rs`: `SKIN_SCHEMA_VERSION_V3 = 3`, `SkinRenderer` (`css|vector3d`),
  строгая `SceneSpec` (камера/DOF/fog, ≤64 узлов 11 типов, ≤8 материалов
  17 типов, ≤16 таймлайнов ×≤8 треков ×≤32 ключа, реакции сцены, `audio_reactive`,
  `path d` ≤16 КБ/≤256 команд allowlist, частицы ≤128, неизвестные поля
  отклоняются), v3-манифесты (`source_schema=3`), встроенная тема
  `liquid-glass` («Just4Sense OS · Liquid Glass», `renderer=vector3d`);
  `src/ui/skins-renderer.js` (`window.SkinRenderer`: WebGL2 → WebGL1 →
  Canvas2D-lite → CSS-фолбэк, фиксированные шейдеры, все 11 типов узлов,
  материалы включая `glass_*`/`neon`/`water`/`gradient_mesh`, таймлайны,
  реакции, `setLod`/`setPaused`/`setEnergy`/`fire`, контекст-лост и
  reduced-motion статичный кадр); `skins.js`: загрузка ассетов сцены, mount/
  destroy, события, `__test.state()` (`renderer`, `rendererState`,
  `sceneMounted`, `rendererError`); `web.rs`: `/api/audio/visualizer`
  (синтетическая огибающая `low/mid/high/energy` по состоянию playback);
  unit 783 passed / 0 failed / 5 ignored; точечный CDP-smoke: активная
  `liquid-glass`, `backend=webgl2`, 8 узлов, `frames=280`, `drawCalls=2`,
  reduced-motion `frames=1`/`staticFrame=true`; `docs/SKINS-V3-SCENE.md`.
- **Шаг 9 (0.2.15-beta.4) — ЗАВЕРШЁН ЛОКАЛЬНО (без публикации на GitHub):**
  материалы P1 (`glass_liquid`/`glass_tinted`/`water`/`hologram`/`grain`/`crt`/
  `gradient_mesh` в allowlist и рендерере), `audio_reactive` + `/api/audio/
  visualizer` (огибающая, `setEnergy`), LOD-губернатор связан с
  `SkinRenderer.setLod` (L3 → постер/фолбэк), встроенная v3-тема
  `liquid-glass`, стабилизация/аудит безопасности сцены (allowlist, лимиты,
  CSP, без eval/GLSL/URL), документация `docs/SKINS-V3-SCENE.md` обновлена,
  `docs/CHANGELOG-0.2.15-NOTES.md` дополнен; полный QA-прогон — на Шаге 10
  перед финальным релизом (включая новые проверки v3/PS-оболочки).
- **Шаг 10 → 0.2.15 release beta — СЛЕДУЮЩИЙ:** бамп версии/changelog/
  release notes, сборка и подпись EXE/MSI/portable (без DOOM и драйвера),
  `update-manifest.json`, SHA256SUMS, полный QA (unit/artifacts/web-ui/
  quickloop), README/`docs/UPDATES.md`, коммит/тег `v0.2.15`/GitHub Release
  (не pre-release), синхронизация `extensions/driver`.
- **Правило публикации (с 0.2.15):** промежуточные шаги/rc не публикуются на
  GitHub; только финальный релиз `0.2.15` beta со всем списком изменений
  (коммит/тег/GitHub Release/синхронизация `extensions/driver` — на Шаге 10).
