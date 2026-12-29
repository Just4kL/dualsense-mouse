# Стол переговоров 0.2.11 — три самостоятельных ядра (Input / Audio / Command), слияние Audio Engine с Just4Sense, защита RAM/DoS и модульность UI

Дата: 2026-12-26. База: `0.2.10-beta-rc9.7` (после закрытия хвостов RC9.6/RC9.7).
Статус: **план и вектор работ; ни одна строка кода 0.2.11 не написана — ждём решений
владельца по разделу 9.**

## 0. Вход владельца

### 0.1. 2026-12-26 (новый вход — этот стол)

1. **Три самостоятельных ядра**, Just4Sense — общая оболочка и координатор:
   - **Input Engine** — всё, что связано с контроллерами и устройствами ввода;
   - **Audio Engine** — звук, синтез, обработка и вывод;
   - **Command Engine (STT)** — голос, автоматизация, действия Windows;
   - Just4Sense — оболочка/координатор этих систем. Цель — чтобы проект рос без
     превращения `main.rs` и `app.js` в огромные монолитные файлы.
2. **Следующий этап — 0.2.11: слияние Audio Engine со структурой Just4Sense.**
3. **Перспектива Audio Engine:** самостоятельно генерировать **MIDI, 8-бит,
   16-бит, 32-бит сэмплы на лету** для игровых событий, системных уведомлений,
   синтезированных эффектов и **тактильной отдачи** (haptic intent → моторы
   контроллера через Input Engine).
4. **«Без плана не двигаться»** — сначала этот стол переговоров и решения
   владельца, затем код.
5. Живой микрофонный тест STT 0.2.6 (RU/EN) прошёл хорошо; замечание об
   ограниченном времени записи закрыто в STT 0.2.7 (режим «ВКЛ / ВЫКЛ»,
   `max_record_secs` до 300 с). Остальное владелец не тестировал.

### 0.2. 2026-12-25 (прежний вход, сохраняется)

1. **Стек защиты от атак на RAM/DoS:** защита от нездорового числа запросов
   (ориентир от ~100 тыс. до 1 млрд/с со стороны другого ПО/системы/заражённой
   игры), исключение перехвата/подмены кода в RAM; сначала — модель угрозы,
   физические пределы, честные границы гарантий и оценка рисков.
2. **Разбиение `src/ui/app.js`** (сейчас ~515 КБ / ~8,8 тыс. строк) на модули —
   только после оценки риска регрессий.

## 1. Короткий вывод стола

- Внешний движок `dsm-audio` (`C:\Open Code projects\Open Audio engine`, read-only
  для этого репозитория) уже прошёл путь от форматов WAV до **v0.2.0-alpha.11**
  (+ незакоммиченный в архив maturity-фикс hybrid ASR в рабочем дереве): PCM/WAV
  8/16/32-bit (u8/i16/i32/f32), нативный FLAC, MIDI SMF, 64-тембровый 24-голосый
  синтезатор с барабанами/фильтрами/ревербом/сэмпл-слоями, офлайн-рендер,
  WASAPI-вывод, quality-метрики, «Электроника»-бипер, SPU-inspired режим,
  clean-room PS1 SPU, voice front-end, ASR-планировщик (CPU/Vulkan/гибрид),
  командный роутер DSM-CMD, `audio_lab` (dev-инструмент). 286–287 тестов, QA
  22/22, zero-dep ядро (+`windows-sys` только для WASAPI), `unsafe` только в
  `src/wasapi.rs`.
- В Just4Sense (rc9.7) аудио пока только `src/audio.rs` (2,6-секундная
  синтезированная заставка DOOM через `PlaySoundW`); интеграции `dsm-audio` нет.
  «Электроника» по-прежнему только испускает события `g.sfx`.
- **Рекомендуемый вектор 0.2.11:** Cargo-workspace из трёх ядер-крейтов и
  оболочки (`crates/dsm-input`, `crates/dsm-audio`, `crates/dsm-command`, корневой
  пакет Just4Sense), при этом **0.2.11 = слияние Audio Engine** (in-process,
  ленивый аудиосервис, `/api/audio/*`, карточка «Аудио» в Advanced, WASAPI,
  офлайн-рендер/экспорт 8/16/32-bit, первые звуковые события «Электроники» и
  opt-in звуковые/тактильные события v1) + зафиксированные контракты и каркас
  трёх ядер. Извлечение Input Engine и Command Engine из оболочки и разбиение
  `app.js` — следующие фазы (0.2.11.x / 0.2.12), без «большого взрыва».
- `command.rs` / `asr.rs` / `voice.rs` из `dsm-audio` по новой границе относятся
  к **Command Engine**, а не к Audio Engine; `tinyasr` (GPL-3.0-or-later) остаётся
  отдельным процессом-расширением и не линкуется в ядро.
- Ключевой принцип: **ядра не знают про UI, конфиг и файловую систему хоста**;
  оболочка владеет конфигом/UI/API/обновлениями и координирует ядра через явные
  контракты. Каждый этап — отдельный проверяемый инкремент с unit/host/VM QA.

## 2. Инвентаризация (факты на 2026-12-26)

### 2.1. Just4Sense `0.2.10-beta-rc9.7` (`dualsense-mouse`)

- `src/`: 40 `.rs`-файлов, ~1,55 МБ. Крупнейшие: `engine2.rs` 211 КБ (5 535 строк),
  `updater.rs` 211 КБ, `web.rs` 94 КБ, `secure_pin.rs` 81 КБ, `model.rs` 75 КБ,
  `inject2.rs` 67 КБ, `extensions.rs` 67 КБ, `feedback.rs` 58 КБ, `v2config.rs`
  47 КБ, `driver.rs` 47 КБ, `battery.rs` 47 КБ, `dualsense.rs` 39 КБ, `watcher.rs`
  35 КБ, `doom.rs` 35 КБ, `hid.rs` 35 КБ, `overlay.rs` 30 КБ, `game_feedback.rs`
  29 КБ, `main.rs` 27 КБ (664 строки), `tester.rs` 27 КБ, `state.rs` 25 КБ,
  `xbox.rs` 25 КБ, `license.rs` 22 КБ, `steam_art.rs` 22 КБ, `anticheat.rs`
  21 КБ, `win.rs`, `presets.rs`, `tray.rs`, `reporter.rs`, `stt_config.rs`,
  `device_key.rs`, `shortcut.rs`, `version.rs`, `swipe_config.rs`, `energy.rs`,
  `audio.rs` 8,7 КБ, `edition.rs`, `locator.rs`, `log.rs`, `memtrim.rs`, `about.rs`.
- `src/ui/`: `app.js` 515 КБ (8 795 строк, один IIFE), `style.css` 221 КБ,
  `i18n-en.js` 212 КБ, `index.html` 91 КБ, `electronika.js` 50 КБ,
  `electronika-games.js` 37 КБ, `i18n.js` 6,6 КБ, `electronika.css`, `theme-early.js`.
- Расширения: `extensions/stt` 0.2.7 (tinyasr GPL-3.0-or-later, Silero VAD, tinypar,
  WASAPI-захват микрофона, парсер/роутер/действия/будильники, оверлей, UIA,
  SendInput-инъекция; 75 тестов), `extensions/swipe-keypad` 0.3.2 (65+2 теста).
- Драйвер: `driver/vmouse` 1.2.0 (ABI 3, RumblePad 2 + HID PID FFB, INF 1.2.0.0).
- Проверки: ядро 284+ unit, host QA 255/255 (rc9.6), VM QA 168/168 на overlay
  `appbase.qcow2`, драйвер VM 32/32.
- Конфиг: `ConfigV2` schema v11 (`src/model.rs`, `v2config.rs`), loopback HTTP
  `127.0.0.1` + bearer-токен, CSP `default-src 'self'`.

### 2.2. `dsm-audio` (`Open Audio engine`, read-only)

- Версия в `Cargo.toml`/`HANDOFF.md`: **0.2.0-alpha.11**; в рабочем дереве после
  alpha.11 — maturity-фикс hybrid ASR (287/287 тестов, QA 22/22); архив
  `dist/dsm-audio-0.2.0-alpha.11.zip` (960 731 Б) не перезаписывался.
- `src/` (~40 модулей): `sample`, `buffer`, `wav`, `flac/`, `resample`, `mixer`,
  `limiter`, `quality`, `midi/` (`smf`, `tempo`), `synth/` (`oscillator`,
  `envelope`, `filter`, `preset`, `drum_kit`, `sample_bank`, `reverb`), `render`,
  `playback`, `wasapi` (единственный `unsafe`), `electronika`, `nes_apu`, `spu/`,
  `ps1_spu/` (clean-room), `ps1_boot`, `recode`, `voice`, `command`, `asr`,
  `interpolate`, `fft`, `bin/audio_lab.rs` (dev-лаборатория), `lib.rs`.
- Тесты: 286–287 (220 unit + 66–67 интеграционных), QA 22/22, живые WASAPI 13/13.
- Ограничения/открытые хвосты по README/HANDOFF: «alpha.4 remainder» (streaming
  ≤32 МБ RAM, fallback/hot-swap устройств, финальный API-фасад/настройки/
  метаданные), Vulkan-бинарь whisper.cpp не измерен, WASAPI capture и
  исполнитель команд в хосте не начинались; гейты `G-EVENT-1..4`, `G-MIC-1..4`,
  `G-AUDIO-1..2`, `G-SPU-1`, `G-OUTPUT-1` (`docs/ROUNDTABLE-v0.2.0-alpha.12-MATURITY.md`).
- Лицензии: ядро `dsm-audio` — оригинальный zero-dep Rust (проприетарная
  совместимость с Just4Sense), `tinyasr` GPL-3.0-or-later — отдельный процесс,
  whisper.cpp (MIT) — внешний процесс, GPL/CC-код эмуляторов не копируется.

## 3. Целевая архитектура: три ядра + оболочка

```text
Just4Sense (оболочка и координатор, корневой пакет src/)
  tray, web-UI (loopback+token), ConfigV2/v11→v12, профили/рекомендации/политики,
  расширения/обновления/подписи/PIN, лицензии/редакции, reporter, логи, оверлей,
  «Электроника»-экран, DOOM, координация ядер и событийная шина.
        │                    │                      │
        ▼                    ▼                      ▼
 crates/dsm-input      crates/dsm-audio       crates/dsm-command
 Input Engine          Audio Engine           Command Engine (STT)
 ─────────────────     ─────────────────      ─────────────────────────
 физические устройства: PCM 8/16/32 (u8/i16/   voice front-end, ASR-планировщик
 DualSense/DS4/Xbox,   i32/f32), WAV/FLAC,     (CPU/Vulkan/гибрид, контракт
 HID-чтение, hot-plug, MIDI SMF, 64 тембра,    AsrEngine), DSM-CMD роутер,
 батарея, гироскоп;    24 голоса, барабаны,    парсер/действия/автоматизация
 виртуальные выходы:   фильтры/реверб/сэмплы,  Windows (громкость, окна,
 SendInput-адаптер,    офлайн-рендер, WASAPI,  приложения, поиск, таймеры/
 клиент VHF-драйвера   quality-метрики,        будильники, UIA, инъекция
 (ABI 3, RumblePad 2,  «Электроника»-бипер,    текста), оверлей; STT-процесс
 FFB), LED/триггеры/   SPU-inspired/PS1 SPU    (GPL tinyasr) — отдельный
 вибрация/FFB-испол-   (опционально),          адаптер, не линкуется в ядро
 нение haptic-intent   генерация сэмплов на
                       лету (звук/хаптика)
```

### 3.1. Границы ответственности

| Домен | Сейчас | Целевое ядро | Комментарий |
|---|---|---|---|
| HID-бэкенды DualSense/DS4 (`dualsense.rs`, `hid.rs`), Xbox (`xbox.rs`), hot-plug (`watcher.rs`), батарея (`battery.rs`), локатор (`locator.rs`) | `src/` | **Input Engine** | Нормализованные кадры ввода, возможности, качество данных; без профилей/UI |
| Драйвер (`driver.rs`), FFB/вибрация/свет/триггеры (`feedback.rs`), Forza-телеметрия (`game_feedback.rs`), низкоуровневые выходы (`inject2.rs`: SendInput, виртуальный геймпад) | `src/` | **Input Engine** | Исполняет haptic-intent от Audio Engine и эффекты оболочки; драйвер ABI 3 |
| Политики ввода (`engine2.rs`: профили, бинды, курсор, макросы, DOOM-маршрутизация; `presets.rs`; типы привязок в `model.rs`) | `src/` | **Just4Sense (координатор)** на 0.2.11; возможно `dsm-input::policy` позже | Высокий риск регрессий; выносим железо/ОС-адаптеры, политику не трогаем |
| `audio.rs` (заставка DOOM, `PlaySoundW`) | `src/` | остаётся в оболочке до отдельного решения | Не ломать скрытый запуск DOOM |
| `dsm-audio`: sample/buffer/wav/flac/resample/mixer/limiter/quality/midi/synth/render/playback/wasapi/electronika/nes_apu/spu/ps1_spu/recode/ps1_boot | `Open Audio engine` | **Audio Engine** (`crates/dsm-audio`) | В поставку — ядро; `audio_lab` и ps1_boot/FLAC/PS1 SPU — по решению (раздел 9) |
| `dsm-audio`: `command.rs`, `asr.rs`, `voice.rs` | `Open Audio engine` | **Command Engine** (`crates/dsm-command`) | По новой границе это голос/команды, не аудио; перенести с тестами |
| STT-расширение (`extensions/stt`: захват микрофона WASAPI, tinyasr, парсер/роутер/действия/будильники, оверлей, UIA, инъекция) | процесс-расширение | **Command Engine** + тонкий STT-адаптер | tinyasr GPL остаётся в отдельном процессе; библиотека `dsm-command` переиспользуется |
| `web.rs`, `state.rs`, `model.rs`, `v2config.rs`, `updater.rs`, `extensions.rs`, `license.rs`, `edition.rs`, `tray.rs`, `overlay.rs`, `shortcut.rs`, `secure_pin.rs`, `device_key.rs`, `doom.rs`, `steam_art.rs`, `energy.rs`, `reporter.rs`, `anticheat.rs`, `memtrim.rs`, `log.rs`, `about.rs`, `ui/*` | `src/` | **Just4Sense (оболочка)** | Конфиг, UI, API, обновления, безопасность, координация |
| `extensions/swipe-keypad` | расширение | остаётся расширением | Не входит в три ядра |

### 3.2. Контракты между ядрами (предложение к фиксации до кода)

- **Input Engine API (черновик):**
  - вход: `InputFrame { seq, monotonic_ms, kind, transport, buttons, hat, axes[6],
    touchpad, gyro/accel, battery { level, state }, valid }` от `InputSource`
    (HID DualSense/DS4/Xbox) + `capabilities()`;
  - выход: `OutputBackend` — `SendInputBackend`, `VirtualGamepadBackend`
    (драйвер ABI 3: `send_gamepad`, `set_mode(rumblepad2|generic)`,
    `poll_feedback`), `HapticExecutor::apply(HapticIntent)`, LED/триггеры;
  - ошибки/деградация: нет устройства/драйвера/античит/пауза — явный статус,
    без паник и блокировок вызывающего потока; hot-plug и переподключения.
- **Audio Engine API (черновик):**
  - `AudioService` (ленивый: без Play/экспорта нет аудиопотока и лишних потоков):
    `status()`, `load/play/pause/stop/seek/volume`, `render(Request) ->
    AudioBuffer/WAV`, `export_wav(format: u8|i16|i32|f32, rate 44100|48000,
    mono|stereo)`, `export_midi()`;
  - **события/эффекты на лету:** `SoundEvent { source, kind, intensity, seed,
    params }` → `EffectSpec` (MIDI-ноты/тембр/длительность, режим тембра:
    8-bit APU / 16-bit retro PCM / 32-bit float / PS1-SPU-inspired) →
    детерминированный короткий сэмпл (кэш или рендер на лету) → микшер/WASAPI;
  - **тактильная отдача:** `HapticIntent { channel, intensity/огибающая,
    длительность, expiry, sequence }` — Audio Engine формирует намерение
    (в т.ч. из аудио-событий/телеметрии), исполняет его **Input Engine**;
    Audio Engine не обращается к HID/контроллеру напрямую (граница из
    `alpha.12` G-EVENT);
  - ограничения: очередь событий ограничена, rate limit, детерминизм рендера,
    `Limiter::safe_master`, никаких сетевых загрузок и записи в произвольные
    пути; пути экспорта валидирует оболочка.
- **Command Engine API (черновик):**
  - `voice::VoiceFrontEnd` (денойз/VAD/сегменты — из `dsm-audio::voice`),
    `asr::route_request/run_pipeline` + `trait AsrEngine` (реализация хоста —
    внешние процессы tinyasr/whisper.cpp), `command::Router` (DSM-CMD v1),
    `ActionPlan`/`ActionExecutor` (Windows-действия), `AlarmScheduler`;
  - захват микрофона и GPL-tinyasr остаются в процессе STT-расширения;
    оболочка/Command Engine получают только текст/намерения и статусы;
  - микрофон открывается только на запись, PCM только в RAM и затирается
    (`zeroize`), никаких сетевых вызовов.
- **Оболочка:** единый event loop/шина, владение `ConfigV2` (новые поля
  добавляются как необязательные, схема v11→v12 при необходимости), HTTP API
  за существующей защитой (loopback, bearer, Host/Origin, CSP), право
  разрешать/запрещать звук, микрофон, устройства; UI только вызывает API
  оболочки.

### 3.3. Структура репозитория (предложение)

```text
Cargo.toml                  # [workspace] members = [".", "crates/dsm-input", "crates/dsm-audio", "crates/dsm-command"]
src/                        # Just4Sense (оболочка), как сейчас + вызовы ядер
crates/dsm-input/           # Input Engine (новый; извлечение из src/)
crates/dsm-audio/           # Audio Engine (импорт из Open Audio engine alpha.11 + maturity-фикс)
crates/dsm-command/         # Command Engine (новый; voice/asr/command + парсер/действия STT)
extensions/stt/             # STT-адаптер (tinyasr GPL, WASAPI capture, оверлей) — отдельный процесс
extensions/swipe-keypad/    # без изменений
driver/                     # без изменений (1.2.0)
src/ui/                     # UI; app.js → модули (раздел 6)
```

- Ядро `dsm-audio` сохраняет zero-dep (кроме `windows-sys` в `wasapi`), `unsafe`
  только в `wasapi.rs`; `dsm-input` — `windows-sys`/`hidapi` (как сейчас в
  корне), `unsafe` локализован; `dsm-command` — без `unsafe`, без сети и
  процессов (процессы запускает только исполнитель действий в STT-адаптере по
  явному согласию пользователя).
- Версионирование: ядра — собственная семантика (`dsm-audio 0.2.x`,
  `dsm-input 0.1.0`, `dsm-command 0.1.0`), поставляются внутри релизов
  Just4Sense; отдельные zip-архивы `dsm-audio` могут выходить как раньше.

## 4. Предлагаемый вектор 0.2.11 (этапы и ворота)

### Этап 0. План и решения владельца (этот документ)

Готово, если: владелец подтвердил/поправил раздел 9 (минимум вопросы 1–5);
код 0.2.11 не начинается до этого.

### Этап 1. Workspace и импорт `dsm-audio` в `crates/dsm-audio`

- Создать Cargo-workspace; перенести `Open Audio engine` (alpha.11 + maturity-
  фикс hybrid ASR из рабочего дерева — по согласованию с владельцем/сессией
  движка, не изменяя `Open Audio engine` без разрешения) в `crates/dsm-audio`.
- `audio_lab` — пример/feature `lab` (в поставку не входит); `examples/*`
  остаются dev-инструментами.
- Ворота: `cargo test` всего workspace зелёный; число тестов `dsm-audio` не
  меньше 287; `cargo build --release` без предупреждений; размер EXE/время
  сборки зафиксированы; лицензионный аудит (zero-dep, только `windows-sys`,
  GPL-код не линкуется); `docs/AUDIO.md` с происхождением и границами.

### Этап 2. Audio Engine в оболочке: ленивый сервис, WASAPI, API, UI-карточка

- `AudioService` в оболочке (ленивый: без операций звука — ноль лишних потоков
  и памяти; остановка при закрытии вкладки/выгрузке UI и выходе приложения;
  политика «без автозапуска»).
- API (loopback + bearer + Host/Origin): `GET /api/audio/status`,
  `POST /api/audio/load` (WAV/MIDI), `POST /api/audio/play|pause|stop|seek|volume`,
  `POST /api/audio/render` (8/16/32-int/float, 44,1/48 кГц, моно/стерео),
  `POST /api/audio/export` / выдача файла; лимиты размера/длительности, только
  безопасные каталоги/выдача в браузер, атомарная запись.
- UI: карточка/вкладка **«Аудио»** только в «Продвинутом» режиме: выбор
  локального WAV/MIDI, транспорт, громкость, позиция, индикатор голосов (≤24),
  тембр/режим, формат экспорта, «Рендер в WAV»/«Сохранить MIDI»; RU/EN сразу.
- Ворота: `GET /api/audio/status` не создаёт поток без Play; ручной live WASAPI
  smoke на хосте (play/pause/seek/stop/конец файла), в VM без аудиоустройства —
  чистая деградация (офлайн-рендер работает); замеры RAM/CPU (idle с новым
  крейтом и с открытым UI не хуже rc9.7 + согласованный бюджет); QA-сьюты
  зелёные; Simple-режим и остальные функции не изменились.

### Этап 3. Звуковые события и тактильная отдача v1 (на лету: MIDI/8/16/32-bit)

- Контракт `SoundEvent`/`EffectSpec`/`HapticIntent` (раздел 3.2) + белый список
  событий и лимиты частоты/очереди; звук — **opt-in** (по умолчанию выключен).
- Первые источники: события `g.sfx` «Электроники» (`POST /api/audio/events` →
  R2-бипер или синтез 8/16-bit, без WebAudio), системные уведомления
  (обновление доступно, будильник/таймер, SOS-поиск геймпада), звуковые/тактильные
  эффекты для проверенных игровых событий (Forza Data Out loopback уже есть в
  `game_feedback.rs` → нормализованное событие → MIDI/8/16/32-bit эффект и/или
  haptic-intent → моторы через Input Engine); события без проверяемого источника
  (NFS Underground 2 и т.п.) — только через ворота `G-EVENT-1..4`.
- Ворота: golden-тесты детерминированного рендера эффектов (8/16/32-bit/MIDI),
  rate-limit/очередь/отказ при перегрузке, отсутствие звука при выключенном
  opt-in, нет блокировки UI/ввода, замеры CPU/RAM (генерация на лету не должна
  добавлять фоновой нагрузки в простое).

### Этап 4. Извлечение Input Engine (`crates/dsm-input`)

- Перенести в крейт: HID-бэкенды (`dualsense.rs`, `hid.rs`, `xbox.rs`),
  `watcher.rs`, `battery.rs`, `locator.rs`, `driver.rs`, `feedback.rs`,
  `game_feedback.rs`, низкоуровневые выходы `inject2.rs` (SendInput/виртуальный
  геймпад), контракты `InputFrame`/`OutputBackend`/`HapticExecutor`.
- Политики (`engine2.rs`, `presets.rs`, `model.rs`-бинды) остаются в оболочке
  на 0.2.11; оболочка вызывает Input Engine через публичный API.
- Ворота: поведение не меняется (unit/host/VM 168+, драйвер VM 32/32, RumblePad 2
  FFB, курсор/макросы/DOOM, Xbox/DS4, античит-предохранитель, гироскоп, батарея,
  энергосбережение); замеры задержки ввода и RAM/CPU не хуже бюджета.

### Этап 5. Каркас Command Engine (`crates/dsm-command`)

- Перенести `voice.rs`, `asr.rs`, `command.rs` из `dsm-audio` в `dsm-command`;
  вынести из `extensions/stt` парсер/роутер/действия/будильники в библиотеку
  `dsm-command` (STT-процесс остаётся адаптером: WASAPI-захват + GPL tinyasr +
  оверлей; линковка GPL в ядро запрещена).
- Кандидаты Command Engine после 0.2.11: планировщик будильников с пробуждением
  из сна/выключенного ПК (Task Scheduler, `WakeToRun`), расширение автоматизации
  Windows, голосовые макросы; захват микрофона для игровых «хоррор»-эффектов —
  только после гейтов `G-MIC-1..4` и явного согласия владельца (политика
  «микрофон только во время записи STT» по умолчанию сохраняется).
- Ворота: 75+ тестов STT и тесты `dsm-command` зелёные; `stt.exe --selftest`,
  `--route-command`, `--check-config` без изменений поведения; live-микрофонный
  тест 0.2.7 (владелец) — режим «ВКЛ / ВЫКЛ» и длинная диктовка.

### Этап 6. Разбиение `src/ui/app.js` (~515 КБ)

- Цель: комфортные файлы без сборщика/Node. Варианты: (A) набор обычных
  `<script defer src="/js/…">` с общим namespace `window.DSM` (без ES-модулей —
  минимум риска для CSP и старых браузеров), (B) нативные ES-модули. Рекомендация —
  (A): файлы `src/ui/js/{core,api,router,header,home,gamepad,profiles,recommendations,
  overlay,system,doom,electronika-bridge,logs,about}.js`, `web.rs` отдаёт их по
  белому списку, `index.html` подключает по порядку; общие хелперы (`$`, `esc`,
  `api`, `state`) — в `core.js`. Поэтапно: сначала вынести независимые экраны
  (logs/about/electronika), затем system-вкладки, затем home/gamepad/profiles;
  после каждого шага — статический/DOM/CDP-QA и i18n-аудит (0 остатков).
- Ворота: все QA-проверки зелёные, `app.js` разбит на модули ≤~100 КБ каждый,
  поведение и порядок инициализации сохранены, кэш/офлайн не ухудшились.

### Этап 7. Защита RAM/DoS (вход 2026-12-25)

- Сначала документ модели угрозы (`docs/SECURITY-RAM-DOS.md`): что реально
  достижимо на уровне пользовательского процесса (loopback rate limit, лимиты
  соединений/заголовков/тел, очереди, таймауты, один UI-поток, fail-closed при
  перегрузке, токен, CSP, подписанные обновления, проверка целостности модулей,
  mitigation-флаги процесса), а что — нет (защита от администратора/kernel-
  malware, «1 млрд запросов/с» на пользовательском ПК физически не гарантируется);
  честные формулировки без ложного чувства защиты; без kernel-хуков и обходов
  античитов.
- Кандидаты P0/P1 в 0.2.11.x: token-bucket rate limit на loopback-сервер,
  ограничение одновременных соединений (уже есть `MAX_HTTP_CONNECTIONS`),
  очередь и таймауты, budget на размер ответов/стримов, нагрузочный тест
  (флуд с локального процесса не блокирует ввод/UI), проверка отсутствия
  деградации.
- Ворота: нагрузочные тесты, unit/QA, честный раздел в `docs/TRUST.md`.

### Порядок и релизы

- **0.2.11:** этапы 0–3 (workspace, `crates/dsm-audio`, Audio Engine в оболочке,
  UI «Аудио», WASAPI, экспорт, звуковые события v1 «Электроники»/системные,
  opt-in) + зафиксированные контракты и скелеты `crates/dsm-input`/
  `crates/dsm-command`; при наличии времени — первые шаги этапов 6–7.
- **0.2.11.x / 0.2.12:** этапы 4–7 (извлечение Input Engine, Command Engine,
  разбиение `app.js`, RAM/DoS-стек) отдельными проверяемыми релизами; каждый —
  без «большого взрыва» и с полным QA/VM-циклом.

## 5. Что НЕ делаем в 0.2.11

- Не начинаем код до решений владельца по разделу 9.
- Не переписываем `main.rs`/`app.js`/`engine2.rs` одним коммитом; не ломаем
  существующие функции и совместимость конфигов v11.
- Не линкуем GPL/CC-код (tinyasr, эмуляторы PS1) в проприетарное ядро; не
  скачиваем сэмплы/банки из сети; не используем чужие мелодии/записи.
- Не встраиваем ViGEm/kernel-хуки/чтение памяти/обход античитов; не открываем
  микрофон вне записи STT; не обещаем «защиту RAM от любых атак» и «1 млрд
  запросов/с».
- Не включаем звук по умолчанию и не запускаем аудиопоток без команды.

## 6. Риски и смягчение

| Риск | Последствие | Смягчение |
|---|---|---|
| «Большой взрыв» при переносе 40 модулей | Регрессии ввода/драйвера/обновлений | Инкрементальные этапы, `dsm-audio` первым (новый код, нет зависимостей от UI), Input/Command — позже с полным QA/VM |
| Дублирование логики команд (STT vs dsm-audio command) | Расхождение парсеров/роутеров | Один `dsm-command` крейт; `dsm-audio` теряет command/asr/voice после переноса |
| Лицензии (GPL tinyasr, PS1 SPU, FLAC) | Юридические/репутационные | tinyasr — только отдельный процесс; PS1 SPU/FLAC — по решению владельца (feature-gate); фикстуры свои |
| Рост RAM/размера EXE от аудио-крейта | Ухудшение главного достоинства (лёгкость в трее) | Ленивый сервис, feature-gate для тяжёлых режимов, бюджет и замеры на каждом этапе |
| WASAPI на чужом железе | Нет звука/зависание | Только ленивый поток, таймауты/ошибки без паники, офлайн-рендер независим, VM-деградация |
| Звук/хаптика мешают пользователю/игре | Жалобы, конфликт с античитом | Opt-in по умолчанию выкл., rate limit, белый список, stop при закрытии UI/выходе, античит-предохранитель |
| Разбиение `app.js` ломает CDP/i18n/порядок | Регрессии UI | Порядок скриптов, namespace, проверка после каждого шага, EN-аудит 0 остатков |
| RAM/DoS-требования нереалистичны | Ложные обещания | Документ модели угрозы, честные границы, P0/P1 по достижимому |
| Смешение с внешней папкой `Open Audio engine` | Конфликт с другой сессией/владельцем | Только чтение внешней папки; импорт в репозиторий — по согласованию; `docs/ROUNDTABLE-AUDIO-ENGINE.md` не коммитится и не изменяется |

## 7. Критерии приёмки 0.2.11 (черновик)

- Workspace собирается, unit-тесты всех крейтов зелёные, `dsm-audio` тесты
  портированы без потерь; EXE/размер/RAM/CPU в согласованном бюджете.
- `/api/audio/*` и карточка «Аудио» (Advanced) работают из UI; экспорт
  WAV 8/16/32-int/float и MIDI; live WASAPI smoke; VM без аудиоустройства — без
  падений; Simple-режим не изменён.
- Звуковые события «Электроники»/системные (opt-in) звучат через Audio Engine
  (без WebAudio), rate limit/whitelist/отключение проверены; haptic-intent
  контракт и хотя бы один проверенный путь (Forza loopback) — по готовности.
- Host QA (все сьюты) + VM QA (overlay `appbase.qcow2`, 168+) зелёные; новые
  проверки RC9.7/0.2.11 в `suite-web-ui`/`suite-stt-smoke`/`suite-artifacts`.
- Документация: `docs/AUDIO.md`, обновлённые README/TRUST/UPDATES/TODO/
  ROUNDTABLE, `docs/ROUNDTABLE-AUDIO-ENGINE.md` не в коммите (остаётся
  внешним/неотслеживаемым).

## 8. Открытые вопросы владельцу (решения до кода 0.2.11)

| № | Вопрос | Рекомендация по умолчанию |
|---|---|---|
| 1 | Структура репозитория: Cargo-workspace `crates/dsm-input`, `crates/dsm-audio`, `crates/dsm-command` + корневой пакет Just4Sense? | Да; имена крейтов `dsm-input`, `dsm-audio`, `dsm-command`; версии ядер независимые, поставка — в релизах Just4Sense |
| 2 | Где живёт Command Engine: STT остаётся отдельным процессом-расширением (GPL tinyasr), а `dsm-command` — библиотека для роутера/действий/автоматизации? | Да; отдельный процесс сохраняет лицензионную изоляцию и текущий UX |
| 3 | Перенос `command.rs`/`asr.rs`/`voice.rs` из `dsm-audio` в `dsm-command`? | Да (Audio Engine = только аудио; голос/команды — Command Engine) |
| 4 | Объём 0.2.11: этапы 1–3 (Audio Engine in-process + UI «Аудио» + WASAPI/экспорт + звуковые события v1 opt-in) + контракты ядер; Input/Command/app.js — следующими релизами? | Да; так 0.2.11 выходит управляемым и проверяемым |
| 5 | Политики ввода (профили/бинды/курсор/макросы/DOOM) на 0.2.11 остаются в оболочке; в `dsm-input` — только устройства/выходы/драйвер/FFB? | Да; снижает риск регрессий, границу можно расширять позже |
| 6 | Что из `dsm-audio` входит в поставку 0.2.11: ядро PCM/WAV/MIDI/синтез/WASAPI/«Электроника»/генерация эффектов; FLAC/PS1 SPU/`audio_lab` — feature-gate/вне поставки? | Ядро — в поставку; FLAC и PS1 SPU — feature-gate/отдельным решением; `audio_lab` — dev-инструмент |
| 7 | Разбиение `app.js`: в 0.2.11 (после аудио-UI, инкрементально, обычные скрипты + namespace) или отложить на 0.2.11.x? | Начать в 0.2.11 после этапа 2–3; вариант (A) без сборщика |
| 8 | RAM/DoS-стек: принимаются честные границы (защита от флуда loopback/перегрузок/подмены обновлений, но не от администратора/kernel-malware и не «1 млрд req/s»)? Приоритет P0: rate limit, лимиты очередей/соединений, нагрузочные тесты? | Да; сначала документ модели угрозы, затем P0/P1 в 0.2.11.x |
| 9 | Поведение звука: opt-in, по умолчанию выкл.; вывод в устройство Windows по умолчанию; остановка при закрытии вкладки/выгрузке UI и выходе; только Advanced-карточка? | Да (как в рекомендациях `ROUNDTABLE-AUDIO-ENGINE.md`) |
| 10 | Нужны ли отдельные релизные zip-архивы `dsm-audio` после встраивания или достаточно поставки в составе Just4Sense? | Поставка в составе Just4Sense; архив `dsm-audio` — по желанию |

## 9. Следующий шаг

1. Владелец отвечает по разделу 8 (достаточно «принимаю рекомендации» или правки
   по номерам).
2. После ответа — этап 1: workspace и `crates/dsm-audio` (без изменений
   `Open Audio engine`; импорт согласованной версии alpha.11 + maturity-фикс).
3. Каждый этап — отдельный коммит/QA/VM-прогон; 0.2.11 не смешивается с
   закрытием хвостов 0.2.10 (RC9.7 уже выпущен).

## 10. Связь с другими столами

- `docs/ROUNDTABLE-0.2.10-rc9.6.md`, `docs/ROUNDTABLE-0.2.10-rc9.7.md` — база
  rc9.6/rc9.7 (ENG, драйвер 1.2.0/ABI 3, STT 0.2.7, Swipe 0.3.2, замеры, VM).
- `docs/ROUNDTABLE-AUDIO-ENGINE.md` — внешний стол аудиодвижка (не коммитится,
  не изменяется); `C:\Open Code projects\Open Audio engine` — только чтение.
- `docs/ROUNDTABLE-v0.2.0-alpha.12-MATURITY.md` (в `Open Audio engine`) — гейты
  G-EVENT/G-MIC/G-AUDIO/G-SPU/G-OUTPUT, учтены в этапах 2–3.
- `docs/TODO.md` раздел E — обновлён под этот стол; код 0.2.11 не начат.

## 11. Ход слияния Audio Engine (2026-12-29)

- WIP-пилот этапов 1–2 сохранён в отдельной ветке `extensions/audio-engine`
  (коммит `0c69d4e`) и отправлен на GitHub — ничего не потеряно.
- Из песочницы `Just4Senses Kimi K3.2 Flash` перенесены изменения RC9.8 в
  канонический репозиторий (коммит `8f27a36`): `pad_mode`, `hw_info`, UI/CSS/JS,
  обои, «Неоновый фосфор», часы, документация; `_sandbox`, `_tools`, `MEMORY-*`
  и сборочный мусор не копировались. `cargo test` после переноса — 292 passed.
- WIP-пилот `crates/dsm-audio` + `AudioService` + `/api/audio/*` + карточка
  «Аудио» перенесён на базу RC9.8 (cherry-pick `842f3a1`, конфликт `style.css`
  разрешён вручную).
- Стол `docs/ROUNDTABLE-0.2.11-APPJS-SPLIT.md`: дробить `app.js` до завершения
  merge/QA не стали; вынос чистых таблиц — отдельной задачей после стабилизации.
- Доведение merge: `AudioService::stop()` освобождает `Player`/WASAPI,
  `lazy` отражает отсутствие открытого потока; `percent_decode` имени файла
  работает по байтам (устранён потенциальный release-abort); SMF chunk-поля
  переведены на big-endian (совместимость с внешними MIDI-плеерами); добавлены
  RU/EN-строки и ошибки, QA-тесты API/экспорта/UI/EN-аудита, `docs/AUDIO.md`.
- 2026-12-29 (после merge Audio Engine): часы переведены на единый фосфорный
  стиль для всех гамм (`silver/green/neon/amber/ice/red` + сохранённые
  многоцветные `violet` «Ультрафиолет» — одобренная авторская комбинация
  pink-hours/violet-minutes/cyan-seconds, `sunset` «Закат» для тёмной темы,
  `aurora` «Аврора» для светлой темы), убран автоматический второй цвет секунд
  у одноцветных гамм, увеличены промежутки между
  цифрами, блок «день + дата» центрируется без пустой «дыры» (карточка ≤ 580 px).
  Добавлены `app.clock_lean` (Прямой | Наклонный, по умолчанию наклонный) и
  `app.clock_colors` (9 маркеров: 6 цифр, двоеточия, день, дата) с кнопками
  «Применить ко всему» и «Сбросить цвета» на Главной и в «Настройки → Оформление».
  Левая вкладка «Система» переименована в «Настройки», внутренняя «Задачи» —
  в «Системные»; подсказки интерфейса обновлены. Документ — `docs/CLOCK.md`.
- Открытыми остаются этап 3 (live-события/haptics, opt-in), улучшение composer
  (средние/плотность/сложность), real-time scheduler, вынос `command/asr/voice`
  в `dsm-command`, feature-gate FLAC/PS1 SPU и отдельный рефакторинг `app.js`.
  Артефакты `dist/` (rc9.7) не пересобирались и не переподписывались; для
  локального QA использовался staged EXE из `target/release`.
