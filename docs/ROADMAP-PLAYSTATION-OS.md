# Дорожная карта: Playstation-OS-оболочка + аудиодвижок студийного качества

Дата: 2026-12-31. Статус: в работе. База: `0.2.13-beta.1` (генеративный движок песен
`Song Engine`, 4 стиля песен для картриджей «Электроники»).

Документ фиксирует большую программу работ после запуска генеративного движка песен.
Запрос владельца: аудиодвижок должен **считывать музыкальный темп и сам генерировать**
музыку не только для 4 игр «Электроники», но и для будущих связей; UX/UI — в духе
PlayStation OS с эффектами и анимациями, где **шкурки пользователей** преображают
внешний вид, эффекты и анимации; звук — **студийного качества**: пространственный эмбиент,
музыка ожидания, **5.1 звук** без лицензионных зависимостей, стиль обработки в духе
студийных цепочек (Waves/Wise Audio). Работа ведётся роем агентов (каждый — с двумя
субагентами).

## 0. Принципы

- **0-dependency ядро** `crates/dsm-audio` (только `std` + `windows-sys` для WASAPI) и
  ванильный фронтенд (JS/CSS/SVG/Canvas); никаких лицензионных сэмплов, плагинов,
  SoundFont и закрытых SDK. Все звуки синтезируются кодом.
- **Детерминизм**: каждый генератор принимает seed; одинаковый вход → одинаковый звук.
- **Безопасность**: шкурки — только декларативные данные + инертные ассеты; никакого
  исполняемого кода; строгие лимиты; fail-closed.
- **Обратная совместимость**: явные темы (`tokyo-drift`, `variant-1..5`, `master-*`,
  `learned-*`), API и формат планов не ломаются; новые поля только добавляются.
- **Производительность**: подготовка песни ≤ 3–4 с (релиз), UI 60 FPS, авто-деградация
  при слабом железе, пауза в фоне/трее.
- **Измеримость**: каждый этап закрывается unit-тестами, QA-сьютом и живым прогоном.

## 1. Направление A — Аудиодвижок 2.0

### A1. Генеративный движок песен (сделано в `0.2.13-beta.1`)

- `crates/dsm-audio/src/song.rs`: `SongStyleId` (racer/toon/kitchen/ocean), `SongMode`
  (Ionian/Dorian/Phrygian/Lydian/Aeolian), `SectionRole`, `StyleModel::train` (стилевой
  вектор из профиля и/или `StyleCard`), `SongBrief`, `compose_song(_conditioned)`,
  `render_song_loop`, `suggest_style_for_card`.
- 4 стиля с разными жанром/темпом/ладом/формой/оркестровкой/барабанными грувами/FX;
  мотивы сэмплируются (ритм-ячейки + взвешенный Марков по ступеням + правила аккордовых
  тонов), развиваются трансформациями (identity/transpose/invert/retrograde/ornament/thin/octave).
- Интеграция в планировщик «Электроники»: `theme.kind="song"`, `theme.song.*`, по
  умолчанию `song-racer` / `song-toon` / `song-kitchen` / `song-ocean`; явные старые темы
  доступны через `descriptor.theme`.

### A2. Tempo Reader — считывание темпа/тональности из любого аудио (P0)

Цель: движок берёт произвольный аудиобуфер (WAV/FLAC/MP3-декод в хосте, Steam-музыка,
запись с микрофона/loopback, MIDI) и определяет: BPM, фазу бита/такта, тональность/лад,
энергию, яркость, плотность онсетов, характер грува; затем генерирует свой слой точно в
этом темпе/тональности.

- `crates/dsm-audio/src/tempo.rs`: `TempoReader`, `TempoConfig` (окно 6–12 с, hop 0.25–0.5 с,
  частота 50–200 Гц, диапазон BPM 60–200), `TempoReading { bpm, confidence, beat_phase,
  bar_phase, key_pc, mode, energy, brightness, onset_density }`.
- Алгоритм: поток онсет-огибающей (spectral flux из `audio_features`) → автокорреляция с
  темповым приором 120 BPM и проверкой двойного/половинного темпа → фазовый трекинг бита
  (PLL/кросс-корреляция пульса) → уточнение BPM по длине окна; ключ/лад — из `chroma`
  (`learn::analyze_style`), сглаживание по окнам.
- `SongBrief::from_tempo_reading(&TempoReading, style, seed)`: bpm/root/mode/energy/density
  берутся из чтения; `compose_song_conditioned` с карточкой.
- Потоковый режим: `TempoTracker::push(samples)` для живого подстроения (loopback/микрофон);
  переходы по битам: `beat_synced_transition(bar_phase, kind)` (build-up/ризер/дроп/смена секции).
- Обобщение «для будущих связей»: `SongSource` (дескриптор игры, `AudioBuffer`, файл, поток),
  единый API `/api/song/prepare` + существующий `/api/electronika/audio/prepare`; конфиг
  `app.music_engine`, `app.music_follow_external: bool`.
- QA: синтетические тестовые сигналы с известными BPM (60/90/120/128/150/180), пила/шум,
  смена темпа, путаница half/double; unit-тесты точности ±0.5 BPM; живой прогон.

### A3. Студийные FX-цепочки и мастер (P1)

Цель: «студийное качество эффектов» средствами собственного DSP (в духе Waves/Wise Audio).

- `crates/dsm-audio/src/fx.rs`:
  - 3-полосный параметрический EQ (low shelf / peak / high shelf, Q, gain dB), фильтры HP/LP;
  - компрессор (threshold, ratio, attack, release, knee, makeup) + sidechain-вход (ducking
    от кика/баса/внешнего сигнала) + bus-glue компрессор;
  - сатурация/теплый драйв (tanh/soft-clip, drive, mix), bit-crusher для 8/16-бит характера;
  - хорус/ансамбль, фейзер/фленджер, стерео-делей (ping-pong, sync to BPM), алгоритмический
    реверб (hall/plate/room, pre-delay, damping, width);
  - стерео-расширение (M/S width, Haas-lite), моно-совместимость;
  - мастер-шина: safe limiter (уже есть `Limiter::safe_master`), true-peak, LUFS-таргет.
- `crates/dsm-audio/src/mastering.rs`: пресеты обработки по стилям песен
  (`racer`: bright sidechain pad, ping-pong delay; `toon`: tape-ish saturation, room;
  `kitchen`: glue comp, slap delay, width; `ocean`: long hall, chorus, low-pass warmth) +
  mastering-профили (target LUFS, peak ceiling).
- Интеграция в `render_song_loop`/`render_orchestra`/`AudioService`; dry-run отчёт
  параметров FX в JSON плана; QA: null-test, детерминизм, отсутствие клиппинга, проверка
  спектров/громкости (LUFS), «до/после» метрики.

### A4. Пространственный эмбиент, музыка ожидания, 5.1 (P1–P2)

- `crates/dsm-audio/src/ambient.rs`: генератор бесконечного пространственного эмбиента
  (слои: пэды с медленным LFO, шумовые «ветер/океан», колокольчики/частицы в 3D-панораме,
  реверб-хвосты; позиция источника (x,y,z) → pan + distance attenuation + LP-фильтр +
  реверб-посыл) для оболочки/шкурок; хук `ambient_set_position`.
- `crates/dsm-audio/src/waiting.rs`: адаптивная музыка ожидания (loading/idle/suspense):
  минималистичные остинато/пульс, плавные слои по времени ожидания (0–5–20 с), бесшовный
  вход/выход, не раздражает при долгом ожидании; пресеты (PlayStation-like «waiting»,
  ocean, arcade).
- `crates/dsm-audio/src/surround.rs`: 6-канальный рендер по ITU-R BS.775 (FL FR FC LFE BL BR):
  `SurroundMix` (панорама по азимуту/расстоянию, LFE-кроссовер 80 Гц), апмикс стерео
  (M/S + decorrelated rears, center phantom/диалог), downmix в стерео (совместимость),
  экспорт 6-канального WAV (FLAC — опционально), WASAPI-вывод (если устройство 5.1, иначе
  авто-даунмикс), API `/api/audio/surround` (режим stereo/5.1, тест-тон по каналам).
- QA: проверка каналов/уровней/фазы, downmix без клиппинга, LFE-фильтр, детерминизм.

### A5. Adaptive-музыка для будущих связей (P2)

- `AdaptiveScore`: слои (base/percussion/lead/fx) включаются/выключаются по состоянию
  (меню, игра, простой, загрузка, уведомление), темп синхронизируется с `TempoReader`,
  переходы по тактам; единый контроллер `MusicDirector` в `AudioService` (приоритеты:
  Electronika > внешний трек > эмбиент оболочки > тишина).
- Интеграции: Steam-музыка/игры (loopback-анализ), будущие приложения/расширения, хуки
  шкурок (события UI).

## 2. Направление B — Skin API v2 и Playstation-OS-оболочка

### B1. Skin API v2 (декларативно, P0–P1)

- `src/skins.rs` + `src/ui/skins.js`: `schema_version: 2` (v1 остаётся совместимым):
  - **UI-токены**: радиусы, тени, стекло/blur, плотность, шрифтовые пары, акценты, фокус-кольцо.
  - **Motion-паки**: именованные переходы экранов (slide/fade/zoom/blur), появление карточек
    (stagger), hover/press-микроанимации, параллакс курсора/окна, boot/suspend/resume сцены.
  - **Новые слои/эффекты**: aurora-ribbons (кривые), glass-panels, neon-tubes, particles-3D,
    reflections, CRT/scanline, noise-grain; 3D-перспектива сцены от стиков/мыши.
  - **Звуковые хуки**: `audio: { boot, ui, ambient, spatial, waiting, self_test }` со ссылками
    на стили Audio Engine (`vice-*`, `aurora-*`, `song-*` пресеты, новые FX-пресеты).
  - **Импорт/безопасность**: те же лимиты ZIP/SVG/растров, строгий allowlist полей,
    CSP, токен; неизвестные поля → ошибка схемы; `min_app_version`.
- API: `/api/skins` (v2-поля), `/api/skins/motion`, `/api/skins/soundscape` (пробник),
  `/api/skins/validate` (dry-run импорт); инструмент `scripts/build-skin-package.ps1`
  обновляется под v2.
- QA: unit-тесты схемы v2, CDP-проверки переключения, reduced-motion, производительности.

### B2. Playstation-OS-подобная оболочка (P1–P2)

- `src/ui/index.html`, `app.js`, `shell.css`: home-режим с плитками/карточками (Gamepad +
  многоточие «Gamepad …, Музыка, …»), плавные полноэкранные переходы, boot-анимация +
  splash-звук шкурки, suspend/resume (сворачивание в трей), плавающие подсказки кнопок,
  часы/погода/батарея как виджеты, визуализатор музыки (спектр из Audio Engine).
- Динамический фон: шкурка задаёт сцену/слои/частицы/анимации; карточки — стекло с
  токенами шкурки; reduced-motion → статичный вариант; авто-деградация FPS (меньше частиц,
  без blur).
- Интеграция с Audio: ambient/эмбиент при простое, splash/power-on/off, waiting-музыка,
  UI-звуки; 5.1-режим для пространственного эмбиента.
- Доступность: контраст AA, фокус, клавиатура/геймпад, EN/RU строки.

### B3. Совместимость шкурок и оболочки

- Шкурка v1 продолжает работать без изменений; v2 получает motion/UI-токены/звук.
- Проверка: `vice-pastel`, `aurora-glass`, тестовые v2-шкурки в QA-фикстурах.

## 3. Направление C — Рой агентов и процесс

Каждая задача роя формулируется как бриф для субагента; субагент при наличии инструмента
`subagent` вызывает **2 субагента** на две половины задачи (анализ/проект или код/тесты) и
сводит результат. Максимум 5 субагентов 1-го уровня одновременно.

| Роль | Задача | Выход |
|------|--------|-------|
| Audio FX architect | инвентаризация DSP, проект FX/мастер/5.1/эмбиент/waiting | `docs/ROADMAP-*`, модули `fx.rs`, `mastering.rs`, `ambient.rs`, `waiting.rs`, `surround.rs` |
| Tempo reader architect | алгоритм BPM/фазы/ключа, `TempoReader`, tempo-locked генерация | `tempo.rs`, `SongBrief::from_tempo_reading`, API |
| PS-OS UX + Skin v2 | аудит UI/шкурок, проект оболочки и Skin API v2 | `docs/SKINS-V2.md`, `src/ui/shell.*`, `skins.rs` v2 |
| QA swarm | матрица P0/P1/P2, негативные кейсы, перфоманс | `tests/qa/README.md`, сценарии CDP |
| Docs swarm | `docs/SONG-ENGINE.md`, roadmap, release notes | документация |

## 3a. Направление D — Just4Sense OS: 2D + псевдо-3D векторный рендерер шкурок

Подробный план: **`docs/JUST4SENSE-OS.md`**. Кратко:
- Текущих CSS-слоёв/motion недостаточно для PlayStation-подобных UX-тем:
  нужен **собственный векторный 2D + псевдо-3D движок вывода** внутри
  доверенного рантайма шкурок (`src/ui/skins-renderer.js`, WebGL2 → WebGL1 →
  Canvas2D-lite → статичный постер/CSS-фолбэк) с декларативной `scene`
  (schema v3): граф узлов (векторные примитивы/`path`/`image`/градиенты/
  `particles3d`/группы), 3D-трансформы + камера (FOV, параллакс от ввода,
  дрейф, DOF/туман), таймлайны/пружинные драйверы/реакции, встроенные
  материалы без пользовательского GLSL (neon+bloom, glass, water,
  hologram, gradient_mesh, grain/CRT), audio-reactive визуализатор.
- **Стеклянные темы в духе iOS (Liquid Glass):** `glass_frosted/glass_liquid/
  glass_clear/glass_tinted`, squircle-геометрия, преломление фона (SDF/height
  в шейдере), блики/rim-light, стеклянные токены оболочки (light/dark glass),
  встроенная тема «Just4Sense OS · Liquid Glass»; читаемость AA,
  reduced-transparency, FPS-губернатор.
- **Just4Sense OS:** оболочка уровня PlayStation OS — home/XMB-плитки,
  quick-меню, виджеты, boot/splash/suspend/resume, системные звуки, связка с
  Song Engine/Tempo Reader (визуализатор в такт, idle-музыка), авторский
  SDK/валидатор/превью/Workshop.

## 4. Этапы и релизы

| Этап | Версия | Содержимое | Тесты/готовность |
|------|--------|------------|------------------|
| 0 | `0.2.12-beta.1..3` | Шкурки (vice-pastel, aurora-glass), звук оболочки (эмбиент, splash, power, UI/spatial, громкость), Steam Workshop доки, ZIP/SVG безопасность | 246/246 web-ui, 692 unit |
| 1 | `0.2.13-beta.1` | Генеративный Song Engine, 4 стилевых песни по умолчанию, карточка «Песня» в UI, выбор 4 песен, документация | unit+quick+web-ui+live |
| 2 | `0.2.13-beta.2` | Tempo Reader (`tempo.rs`), `SongBrief` из аудио-анализа, API `/api/song/*`, tempo-locked генерация, UI-индикатор BPM/ключа | unit точности ±0.5 BPM, web-ui, live |
| 3 | `0.2.14-beta.1` | FX-цепочки (`fx.rs`), `mastering.rs` пресеты по стилям, LUFS/true-peak, тесты «до/после» | unit DSP, web-ui, экспорт |
| 4 | `0.2.14-beta.2` | `ambient.rs` (пространственный эмбиент) + `waiting.rs`, 5.1 `surround.rs` (рендер/апмикс/даунмикс/WAV 6ch), API звука | unit, WASAPI-прогон, web-ui |
| 5 | `0.2.15-beta.1` | Skin API v2 (`schema_version: 2`), motion-паки, UI-токены, звуковые хуки, `docs/SKINS-V2.md` | unit схемы, CDP, безопасность |
| 6 | `0.2.15-beta.2` | Playstation-OS-оболочка (home-плитки, переходы, boot/splash, виджеты, визуализатор), интеграция шкурок v2 | CDP 1440×900 и 390×844, FPS-бюджет, EN/RU |
| 7 | `0.2.16-beta.1` | Adaptive-музыка (`MusicDirector`), `SongSource` для будущих связей (игры/Steam/loopback), полировка, релиз-доки | полный QA, live, артефакты |
| 8 | `0.2.16-beta.2` | **Just4Sense OS P0**: схема `scene` v3 + валидатор, `skins-renderer.js` (WebGL2: векторные пути/примитивы, 3D-камера/параллакс, градиенты, neon+bloom, `particles3d`, `glass_frosted`/`glass_clear`+squircle), фолбэк/контекст-лост, CDP/бенчмарки | сцена рендерится, 60 FPS, откаты работают, v1/v2 не сломаны |
| 9 | `0.2.16-beta.3` | **Just4Sense OS P1**: материалы (`glass_liquid`/`glass_tinted`, water, hologram, gradient_mesh, grain/CRT, DOF/туман), path-morph, таймлайны/пружины, audio-reactive визуализатор, 3D-частицы, встроенная тема «Liquid Glass» (iOS-like), home-плитки + boot/splash/suspend на сцене, LOD v2 | 60 FPS + деградация, CDP стекла/реакций/parallax, 1440×900 и 390×844 |
| 10 | `0.2.17-beta.1` | **Just4Sense OS P2**: полная оболочка (home/XMB, quick-меню, виджеты, визуализатор, suspend/resume, звук), стеклянные поверхности оболочки (light/dark glass), `POST /api/skins/validate`, live-превью/редактор, docs `SKINS-V3-SCENE.md`, сборщик ZIP v3, Workshop при AppID | полный QA, доступность, безопасность, релиз |

- **Рендер и стекло**: WebGL-фолбэки и контекст-лост обязательны; blur/refraction
  только через downsample-FBO и LOD-губернатор (≤8 стеклянных панелей, blur ≤24 px);
  контраст текста на стекле ≥ 4.5:1; reduced-transparency → непрозрачные панели;
  никакого пользовательского GLSL/JS — только allowlist материалов и числовые
  параметры.

## 5. Риски и ограничения

- **5.1 без лицензий**: использовать только собственные формулы (ITU-R BS.775 — открытый
  стандарт раскладки каналов), WAV 6ch PCM; WASAPI shared mode может принять 6 каналов
  только на 5.1-устройстве — иначе авто-даунмикс в стерео.
- **Точность BPM**: на коротких окнах и живой музыке возможны half/double ошибки —
  сглаживание, приор, ручная коррекция в UI; тесты на синтетике и реальных треках.
- **Производительность**: 22-тактовая песня рендерится ~2–3.6 с (релиз); кэшировать
  подготовленные песни, ограничить длину, рендерить в фоне с индикатором.
- **Безопасность шкурок v2**: расширение декларативных полей не должно открывать путь к
  исполняемому коду/сети; любые новые поля — строгая схема + allowlist.
- **Совместимость**: старые темы/планы/API не ломать; новые поля аддитивны.
