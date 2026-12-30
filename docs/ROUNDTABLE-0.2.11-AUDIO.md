# Стол переговоров 0.2.11 — обратная связь владельца, Gamepad/UI и починка Audio Engine

Дата: 2026-12-30. База: `main` HEAD `43d2d40` (рабочая версия
`0.2.10-beta-rc9.8`). Проверяемая сборка:
`target/x86_64-pc-windows-gnu/release/dualsense-mouse.exe` — **5 420 544 Б**,
SHA-256 `d1d364ac63c3315884962b12c790b48233e7c4f11557e107f9cc13dd7678de03`. Для QA EXE размещён в staging-папке вместе с `extensions/`
(действующие `swipe-keypad.exe`/`stt.exe` из `dist/extensions`, не исходники);
`dist/` (подписанные артефакты rc9.7) не изменялся.

## 1. Состав стола и позиции

| Роль | Что проверяла | Позиция |
| --- | --- | --- |
| **Release manager / председатель** | Версия, `dist/`, git-состояние, границы релиза | Host-прогон зелёный, но **релизные ворота — HOLD**: `Cargo.toml` — `0.2.10-beta-rc9.8`, `dist/` — подписанный rc9.7, `main` впереди `origin/main` и не запушен |
| **QA lead (host)** | `suite-web-ui`, `suite-unit`, smoke-сьюты, новые проверки | **PASS**: `224/224` web-ui, unit 5/5, smoke 10/10, 13/13, 45/45; EN-аудит 0 |
| **Audio engineer** | `dsm-audio`, `AudioService`, UI-карточка, WASAPI, FLAC, лимиты | **PASS**: найдена и устранена причина «работает пара кнопок»; FLAC подключён; полный UI-цикл Play/Pause/Seek/Resume/Stop/Volume/Render/Export проверен в headless Edge |
| **UI/UX (шапка, часы, About, геймпад)** | Топпер, «Оформление», Credit, выноски геймпада | **PASS**: бренд `Just4Sense` без подзаголовка; большое окно часов в «Настройки → Оформление»; шеврон select при фокусе один; лого About без лишних надписей; подписи-выноски геймпада вне фото с линиями к кнопкам |
| **Input / game priority** | Конфликт × (Cross) в играх, Handoff, game-профили | **PASS**: в game-профилях × больше не привязан к ЛКМ (включая миграцию старых конфигов); Handoff также для оконных игр из папок лаунчеров и игровых движков |
| **Backend / storage** | Своя картинка фона, 10 ч / секретный код, персистентность | **PASS**: GIF/SVG/JPEG/PNG/JPG до 24 МиБ, валидация по magic-байтам и безопасность SVG, хранение в `<data>/wallpaper/`, токен-защищённая выдача, прогресс 10 ч и секретный код сохраняются в `wallpaper.json` |
| **i18n / accessibility** | RU/EN для новых строк и динамических подсказок | **PASS**: EN-аудит 0 (включая новые подписи, ошибки FLAC, инспектор и динамический title режима) |
| **Security / QA integrity** | Loopback API, токен, лимиты, валидация загрузок | **PASS**: 401/403/413 для обоев и аудио, SVG с `script`/`on*` отклоняется, картинка не отдаётся статикой; dev-хук только при `DSM_TEST_HOOKS=1` |
| **Red team / devil's advocate** | Чего прогон **не** доказывает | Нет VM/MSI/обновления/подписанного `dist`; эвристика игр (папки лаунчеров + классы Unity/Unreal/SDL/GLFW/Godot) не покрывает 100% оконных игр; FLAC ограничен 30 Ми декодированных сэмплов; PS1 SPU/ASR/sound events не входят в Audio API |

## 2. Повестка владельца (2026-12-30)

1. **Audio Engine**: «DSM-Audio не работает совсем, кроме пары кнопок», затем
   «почини Audio Engine, сейчас не он работает. Так не должно быть».
2. **Своя фоновая картинка**: любые GIF, SVG, JPEG, PNG, JPG; настройки
   сохраняются; разблокировка — 10 часов работы программы или секретный код
   `ВЕРХ ВЕРХ ВНИЗ ВНИЗ ВЛЕВО ВПРАВО ВЛЕВО ВПРАВО ТРЕУГОЛЬНИК` в разделе
   «О программе».
3. **Лого About**: слишком много повторяющихся слов; освободить лого от лишних
   надписей.
4. **Светлая тема**: у выпадающего списка «Цветовая гамма часов» размножаются
   стрелки-шевроны.
5. **Часы**: большое окно циферблата перенести из «Простого» режима в
   «Продвинутые настройки» (поменять местами).
6. **Геймпад**: алиасы кнопок не точно на фактических кнопках; боковые
   L1/R1/L2/R2 не вынесены сноской-полоской за пределы (вариант владельца —
   подписи вокруг контроллера с линиями-выносками).
7. **Верхний левый блок (топпер)**: оставить только `Just4Sense`, убрать
   «Just4Sense Mouse», «DualSense Mouse v2 · панель управления» и иконку-подпись
   лишнего текста.
8. **Конфликт с играми**: удержание × (крестика) в игре не доходит до игры;
   сначала перехватывается программой. «Если ничего важного — убрать и отдать
   приоритет играм и другим программам».
9. **Собрать стол переговоров** по этому раунду и починить Audio Engine.

## 3. Audio Engine: диагноз и исправление

### 3.1. Почему работала «пара кнопок»

- В `updateAudioDom` (`src/ui/app.js`) кнопка `[data-audio-pick]` входила в
  общий список с экспортом/рендером и получала `disabled = busy || !loaded`.
  До загрузки файла она была заблокирована навсегда: пользователь не мог
  выбрать WAV/MIDI, оставались доступны только «Обновить статус» и ползунки.
  **Исправлено:** выбор файла и «Обновить статус» активны всегда (кроме
  `audioBusy`); `loaded`/`busy` блокируют только Play/Pause/Resume/Stop,
  перемотку, Render/Export и «Сохранить MIDI» (последняя — только для MIDI).
- Лимиты пилота (16 МиБ / 120 с) отсекали обычные музыкальные файлы.
  **Исправлено:** `MAX_AUDIO_SOURCE_BYTES = 32 МиБ`,
  `MAX_AUDIO_DURATION_SECONDS = 300 с`; для FLAC — предел декодера
  `30 Ми` interleaved-сэмплов (120 МиБ `f32`). Сообщения об ошибках
  локализованы (RU/EN) и не затирают уже загруженный источник.

### 3.2. FLAC и полный тракт

- Подключён штатный zero-dep декодер `dsm_audio::decode_flac_with_options`
  (`verify_md5: true`) в `AudioService::load`: FLAC определяется по `fLaC`,
  проверяются частота/длительность, заполняются `kind="flac"`, `sample_rate`,
  `channels`, `peak`, `lufs`; декодированный PCM идёт по тому же пути, что WAV
  (Play/Pause/Seek/Volume/Render/Export WAV), без открытия устройства до Play.
- UI: `accept=".wav,.flac,.mid,.midi,..."`, кнопка «Выбрать WAV, FLAC или MIDI»,
  подписи и EN-словарь обновлены; ошибки FLAC покрыты EN-паттернами.
- MIDI: экспорт остаётся только для MIDI-источника (WAV/FLAC отклоняются);
  рендер MIDI — 24 голоса, хвост 1.5 с, статистика `peak_active` в статусе.
- Проверен весь UI-цикл (headless Edge, 1440×900):
  загрузка WAV через `DataTransfer` → «Проверить рендер» → «Скачать WAV» →
  Play → Pause (позиция удерживается) → Seek 1.5 с во время паузы → Resume →
  Stop → Volume 0.45 → загрузка FLAC → Render (`48000 Hz`). Живой WASAPI-путь
  на хосте: `mode=wasapi`, `playOk=true`, Stop → `idle/lazy=true`.
- Вне рамок этого исправления остаются: MP3/OGG (их нет в ядре), SoundFont,
  системные sound events/haptics, PS1 SPU и ASR через `/api/audio/*` — это
  отдельные этапы плана `docs/ROUNDTABLE-AUDIO-ENGINE.md`/`docs/AUDIO.md`.

## 4. Остальные изменения раунда

### 4.1. Топпер и About

- `src/ui/index.html`: в `.brand` осталось только `<span class="brand-name">Just4Sense</span>`;
  убраны `<span class="brand-sub">DualSense Mouse v2 · панель управления</span>` и
  слово `Mouse` из названия в топпере (иконка-эмблема осталась).
- `assets/credit-splash.svg`: чистый логотип — эмблема-геймпад и слово
  `Just4Sense`; удалены «CREDIT · ABOUT», «Just4Sense Mouse», подзаголовок
  «DualSense Mouse v2 · …» и строка копирайта (копирайт остался один раз в
  футере страницы). `aboutShellHtml` больше не выводит повторяющиеся eyebrow
  «Credit · О программе» и lead-абзац; alt — «Логотип Just4Sense».

### 4.2. Часы и select

- Большое окно `#sys-clock` (`.dsm-clock--card`, 580 px, те же цифры/день/дата)
  перенесено в «Настройки → Оформление» (`renderSystemScreen`, до блока
  «Цветовая гамма часов»). В «Простом» режиме карточка «Ретро-часы» оставляет
  только настройки (гамма, наклон, цвета) и подсказку о большом окне.
- Шеврон select в светлой теме: `:focus` больше не использует шорткат
  `background` (он сбрасывал `background-repeat`/`background-size` и плитил
  стрелку по всей ширине открытого списка); заменено на `background-color`.
- `onServerConfigAdopted({origin:'save'})` на экране «Настройки» больше не
  пересоздаёт форму (`renderSystemScreen`) после каждого собственного PUT —
  обновляются только динамические блоки (`updateSystemDynamicDom`), поэтому
  фокус/вводимое значение цвета не теряются; внешние изменения конфига
  по-прежнему перерисовывают экран.

### 4.3. Геймпад: выноски и хотспоты

- Фото-скины DualSense/Xbox переведены на канву `900×560` с полями под
  подписи; фото занимает `560 px` по ширине, подписи-пилюли расположены вне
  контроллера (левая/правая колонки, верхний и нижний ряды), к каждой идёт
  линия-выноска `.pad-leader` с точкой на реальной кнопке; подсветка выбранной/
  нажатой зоны меняет цвет линии и точки.
- Хотспоты пересчитаны по фактическим координатам кнопок фото (L2/R2 — верхняя
  дуга плеч, L1/R1 — передняя полоса, D-pad-крест, стики, тачпад, Create/
  Options, PS, Mute, ×/○/△/□); клик, клавиатурный выбор и pressed-подсветка
  сохранены. «Нейтральная» схема осталась векторной без изменений.
- QA: `edge_cdp_0211_pad_photo_callouts_outside_with_leaders` проверяет 19/17
  линий и что центры всех подписей лежат вне прямоугольника фото.

### 4.4. Своя фоновая картинка и разблокировка

- Новый модуль `src/wallpaper.rs` (`WallpaperStore`): `wallpaper.json` хранит
  `used_seconds`, `secret_unlocked` и метаданные картинки; файл —
  `<data>/wallpaper/custom.<ext>`. В `main` главный цикл раз в тик добавляет
  реально прошедшие секунды (не более 5 с за тик — сон ноутбука не считается),
  сбрасывает прогресс на диск каждые 15 с и при выходе; 10 ч = 36000 с.
- Секретный код в «О программе»: `↑ ↑ ↓ ↓ ← → ← → △` (D-pad + Triangle,
  последовательные нажатия при активном экране About, окно 1.5 с между
  нажатиями и 8 с на попытку; неверная кнопка сбрасывает, ведущий `↑` начинает
  новую попытку). После кода вызывается `POST /api/wallpaper/unlock`,
  показывается заметка об успехе и тост.
- Загрузка `POST /api/wallpaper/custom` (raw body + `X-DSM-Wallpaper-Name`):
  только после разблокировки; формат по magic-байтам — PNG, JPEG, GIF, SVG;
  SVG дополнительно проверяется на `<script>`, `on*=` , `javascript:`,
  `<foreignObject>`/`<iframe>`/`<object>`/`<embed>`/`<link>`/`<meta>`/`<!ENTITY>`;
  лимит 24 МиБ; замена удаляет старый `custom.*`. Заголовок ответа для
  `GET /api/wallpaper/custom` — `Content-Type` формата, `Content-Security-Policy:
  default-src 'none'; style-src 'unsafe-inline'; sandbox`; маршрут требует токен.
- Конфиг: аддитивное `app.ui_custom_wallpaper: bool` (по умолчанию `false`),
  `ui_steam_wallpaper` и своя картинка взаимоисключаемы в UI. UI грузит
  картинку через токен-API как blob-URL (GIF анимируется, SVG/PNG/JPEG
  работают в `#fx-wallpaper`), показывает превью/имя, позволяет включить/
  выключить фон и убрать картинку; при выключенном/незагруженном состоянии
  блок показывает прогресс и подсказку про 10 ч/секретный код. Настройки и
  картинка сохраняются после перезапуска (unit-тест + QA).
- QA-хук `POST /api/dev/wallpaper` (`reset` / `used_seconds`) доступен только
  при `DSM_TEST_HOOKS=1`; `POST /api/wallpaper/unlock` — обычный токен-маршрут.

### 4.5. Конфликт × (Cross) с играми

- В `Profile::clamped` для всех профилей вида `ProfileKind::Game` привязка
  `cross` принудительно устанавливается в `Action::Disabled` — в том числе для
  уже существующих конфигов (миграция без смены схемы). В game-профиле × больше
  не превращается в ЛКМ (hold/tap); в обычных/браузерных/desktop-профилях
  поведение × = ЛКМ сохранено, в handoff профильные биндинги и так отключены.
- `TargetInfo.game_hint` + `game_path_hint` / `game_window_class_hint` в
  `watcher.rs`: Handoff включается и для **оконных** игр, если exe лежит в
  папках лаунчеров (`\steamapps\common\`, `\epic games\`, `\gog games\`,
  `\gog galaxy\games\`, `\ea games\`, `\origin games\`, `\ubisoft game
  launcher\games\`, `\battle.net\`, `\riot games\`, `\rockstar games\`,
  `\xboxgames\`, `\minecraft\`, `\games\`) или окно принадлежит классам
  `UnityWndClass`, `UnrealWindow`, `SDL_app`, `GLFW30`, `Godot` (кроме
  известных не-игровых exe). В Handoff профиль не запускается, виртуальный
  геймпад получает сырое состояние, а удержанные программные клавиши/кнопки
  мыши освобождаются при входе в Handoff.
- В виртуальный HID-геймпад (RumblePad 2/Generic) состояние передаётся до
  профильного слоя (engine2), поэтому × остаётся нативной кнопкой для игр;
  теперь это подкреплено и отсутствием game-привязки × в конфиге.

### 4.6. Прочее

- `displayReasonText` локализует динамический title режима (в т.ч. «Курсор над
  …, фокус в …») через `DSM_I18N.t`; инспектор и подсказки □-слоя обновляются
  при смене языка (`pmL`/`enTr`, перерисовка инспектора в `applyUiLang`).
- Добавлены EN-строки/паттерны для FLAC-ошибок, обоев, инспектора и ошибок
  расширений; `i18n-en.js` пополнен без изменения существующих ключей.

## 5. Проверки и метрики

- `cargo build --release --locked`: без предупреждений; EXE **5 420 544 Б**,
  SHA-256 `d1d364ac63c3315884962b12c790b48233e7c4f11557e107f9cc13dd7678de03`.
- `cargo test --workspace --locked`: `dsm-audio` **318** (249 unit + 69
  integration), `dsm-reporter` **11**, `dualsense-mouse` **307 + 4 ignored**
  (включая `game_profiles_never_bind_cross_to_the_mouse`,
  `windowed_games_from_launchers_and_engines_get_game_handoff`,
  `flac_source_decodes_exports_and_stays_lazy` и 5 unit-тестов `wallpaper`),
  `dsm-security` **16 + 1 ignored** — 0 failed.
- `tests/qa/suite-web-ui.ps1`: **224/224 PASS** (0 failed, 0 critical), EN-аудит 0;
  среди новых проверок:
  - `wallpaper_status_locked_defaults`, `wallpaper_upload_rejected_while_locked`,
    `wallpaper_secret_unlock_api`, `wallpaper_upload_formats_gif_svg_jpeg_png_roundtrip`,
    `wallpaper_invalid_or_unsafe_upload_rejected_keeps_current`,
    `wallpaper_custom_requires_token_host_and_body_limit`,
    `wallpaper_delete_removes_picture`, `wallpaper_unlock_by_ten_hours_uptime`;
  - `edge_cdp_0211_about_secret_code_unlocks_wallpaper`,
    `edge_cdp_0211_wallpaper_locked_ui_progress`,
    `edge_cdp_0211_wallpaper_ui_unlock_upload_toggle_remove`;
  - `audio_upload_flac_decodes_and_stays_lazy`, `audio_flac_render_and_wav_export`,
    `edge_cdp_0211_audio_transport_play_pause_seek_resume_stop_volume_export_flac`,
    `edge_cdp_0211_audio_pick_enabled_before_load`;
  - `edge_cdp_0211_clock_big_window_in_settings_and_compact_simple`,
    `edge_cdp_0211_light_select_focus_single_chevron`,
    `edge_cdp_0211_about_clean_logo_no_repeated_copy`,
    `edge_cdp_0211_pad_photo_callouts_outside_with_leaders`.
- `tests/qa/suite-unit.ps1`: 5/5; `suite-buttons-smoke.ps1`: 10/10;
  `suite-reporter-smoke.ps1`: 13/13; `suite-stt-smoke.ps1`: 45/45 (staged EXE).
- Визуально проверены скриншоты: Шаг 1 тёмная/светлая, «Геймпад» с фото
  DualSense/Xbox (тёмная/светлая, выноски вне корпуса), «Настройки → Оформление»
  с большим окном часов и открытым select в светлой теме, About (чистый лого),
  «Своя картинка» (заблокировано/разблокировано/превью), аудиокарточка.
- `cargo fmt --all -- --check` недоступен в окружении (нет `cargo-fmt`), стиль
  сверялся вручную; `git diff --check` чистый.

## 6. Follow-up 2026-12-30 (ночной раунд): MP3, конвертация и звук «Электроники»

Владелец зарегистрировал: «аудиодвижок не смог распознать Mp3 файл, также нет
встроенной (без доступа в сеть) возможности на ходу переконвертации в WAV или
FLAC»; «при открытии раздела Электроника (игра должна стоять на паузе) —
аудиодвижок должен получать данные от игры и сам создавать инструменты,
подходящие для игры, необходимые партитуры и эффекты».

### 6.1. MP3 и офлайн-конвертация

- **Диагноз:** ядро `dsm-audio` поддерживало только WAV/FLAC/MIDI; MP3
  отклонялся сообщением «Поддерживаются только WAV (RIFF/WAVE), FLAC (fLaC) и
  MIDI (MThd)». Экспорт умел только WAV — конвертации в FLAC не было.
- **Решение:** MP3-декодер вынесен в оболочку (`src/mp3.rs`,
  `sori-mp3-dec 0.1.2` + `sori-mp3-core 0.1.1`, MIT/Apache-2.0, чистый Rust,
  `#![forbid(unsafe_code)]`, без сети и внешних утилит; ядро `dsm-audio`
  остаётся zero-dep). Декодер проверен на реальном MP3 (17.3 с, 320 кбит/с):
  корреляция с эталонным декодированием 1.00000, RMS-разница 1.5e-7; фикстуры
  `tests/fixtures/audio/*.mp3` — собственные синтезированные тона (ID3v2,
  44.1 кГц stereo CBR, 22.05 кГц mono MPEG-2, VBR). Декодирование потоковое с
  лимитом 30 Ми сэмплов и 300 с; ID3/junk пропускаются, смена формата/каналов
  отклоняется, NaN/Inf санитизируются, ошибки не затирают текущий источник.
- **FLAC-экспорт:** `AudioService::export_flac`/`export_selected`
  (`encode_flac_with_options` 8/16/24 бит), API `/api/audio/export|render`
  принимает `container: "wav"|"flac"` и `bits`; для FLAC — `audio/flac`,
  `Content-Disposition: …-flac<bits>.flac`. UI: выбор контейнера, разрядности
  FLAC (16/24/8), кнопка «Скачать WAV»/«Скачать FLAC». Конвертация MP3 → WAV и
  MP3 → FLAC (16/24 бит) проверена round-trip’ом (экспорт → повторная загрузка
  → `kind=flac/wav`, длительность/частота совпадают).

### 6.2. Звук «Электроники»

- **Диагноз:** картриджи только испускали `g.sfx(name)` в текстовый журнал;
  звука не было, экран сразу запускал игру (`Game.start()`), движок не получал
  данных картриджа.
- **Решение:** `src/electronika_audio.rs` (планировщик) + сессия в
  `AudioService` + маршруты `/api/electronika/audio/{status,prepare,event,theme,preview,stop,export}`
  + карточка «Звук игры» в UI. По описанию картриджа движок детерминированно
  создаёт: 5 инструментов (пьезо-пищалка ИМ, Square Lead, Synth Bass, Warm Pad,
  аркадные ударные), партитуру темы (2 такта, 4 трека, `render_composer_plan`),
  по эффекту на каждое `sounds` (start/over/reward/positive/negative/alarm/blip
  с высотами из лада игры) и превью (тема + эффекты). Подготовка ленивая
  (`lazy:true`, WASAPI только на первом звуке), экспорт WAV/FLAC офлайн.
- **Пауза при открытии:** `Game.startPaused()` — переменные инициализированы,
  `mode='playing'`, `paused=true`, `start` не звучит; первое продолжение
  (×/Enter/Space/Options/«Продолжить») испускает `start`. Уход с экрана ставит
  игру на паузу и вызывает `stop` (WASAPI освобождается, план сохраняется).
- **Живая проверка:** на хосте (WASAPI shared) `event=start` → `state=playing`,
  `stop` → `idle`; в headless Edge игра открывается на паузе, план готов
  (5 инструментов, 4 трека, эффекты картриджа), после Space `last_event=start`;
  при смене картриджа план пересобирается под его `sounds` (`tainy-okeana`:
  `pearl/chest/hit`); экспорт партитуры WAV/FLAC — валидные RIFF/fLaC.

### 6.3. Проверки и ограничения follow-up

- `cargo test --workspace --locked`: новые тесты `mp3` (3), `electronika_audio`
  (3), `audio_service` (+2: MP3/FLAC-конвертация и сессия «Электроники»).
- `tests/qa/suite-web-ui.ps1`: добавлены `audio_upload_mp3_decodes_and_stays_lazy`,
  `audio_mp3_offline_convert_to_wav_and_flac`,
  `electronika_audio_api_prepare_event_export`, `electronika_audio_api_guard`,
  `edge_cdp_0211_electronika_audio_paused_plan_events`,
  `edge_cdp_0211_audio_mp3_to_flac_ui`; итог — **231/231 PASS** (0 failed,
  0 critical), EN-аудит 0; `suite-unit` 5/5, `buttons-smoke` 10/10,
  `reporter-smoke` 13/13, `stt-smoke` 45/45; подробности — `docs/AUDIO.md` §6.
- **Живой прогон (не dry-run, реальный WASAPI, том 0.05):** для всех 4 картриджей
  (`avtoslalom`, `nu-pogodi`, `vesely-povar`, `tainy-okeana`) `prepare` → 5
  инструментов / 4 трека / эффекты по `sounds`; `event=start` → `state=playing`,
  `recent_peak ≈ 0.022` (звук реально отрендерен в WASAPI); `theme` → `playing`;
  экспорт WAV (1.42–1.59 МБ) и FLAC (459–515 КБ) валиден. Живой UI-прогон в
  Edge/CDP по всем 4 играм: открытие на паузе, план готов, Space → `playing` +
  `last_event=start`, кнопка «Послушать тему» → «Играет тема…», статус
  «… событие: start · играет». Итог: `apiOk=True`, `uiOk=True`.
- Ограничения: MP3 — только Layer III (без OGG/AAC/M4A/Opus); FLAC-экспорт
  8/16/24 бит, 44.1/48 кГц; музыка «Электроники» оригинальная процедурная, не
  эмуляция ROM-мелодий; PS1 SPU/SoundFont/haptics остаются вне этого выпуска.

## 7. Релизные ворота и ограничения

- **Follow-up 0.2.11-beta:** версия в `Cargo.toml` поднята до `0.2.11-beta`,
  release notes — `docs/release-notes-0.2.11-beta.md`; коммит в `main` создан
  локально, **не запушен**. `dist/` по-прежнему не пересобирался: там
  подписанные артефакты rc9.7. Для публикации 0.2.11-beta нужны сборка и
  подпись EXE/MSI/ZIP/расширений/манифеста, `suite-artifacts.ps1` и VM QA.
- `docs/ROUNDTABLE-AUDIO-ENGINE.md` остаётся внешним/неотслеживаемым
  материалом (в коммит не входит).
- Ограничения форматов: FLAC — только нативный (не Ogg-FLAC), моно/стерео,
  предел 30 Ми декодированных сэмплов; MP3 — MPEG Layer III (MPEG-1/2/2.5,
  ID3v2, CBR/VBR), декодируется в оболочке (`sori-mp3-dec`), не в ядре;
  OGG/Vorbis, AAC/M4A, Opus не поддерживаются. Лимит 300 с и 32 МиБ —
  компромисс между памятью (`f32` в RAM) и обычными треками.
- Эвристика оконных игр не гарантирует определение 100% игр вне папок
  лаунчеров и без движковых классов окон; при необходимости пользователь может
  выбрать game-профиль/правило вручную (в нём × уже не перехватывается).
- В headless-проверках аудио на хосте с устройством используется WASAPI; на
  машине без устройства API возвращает понятную ошибку и остаётся `lazy:true`,
  офлайн-рендер/экспорт работают.
