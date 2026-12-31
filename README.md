# Just4Sense Mouse — геймпад, который заменяет мышь, клавиатуру и целую игровую станцию

**Just4Sense Mouse (DualSense Mouse v2)** — лёгкое фоновое приложение для Windows 10/11,
которое превращает Sony **DualSense / DualSense Edge**, **DualShock 4** и
**Xbox Wireless Controller** (Xbox One / Series X|S / Elite) в полноценную
**мышь + клавиатуру + макросы + центр управления ПК** — с профилями под активные
окна, передачей управления играм, анимированными шкурками, собственным
**Audio Engine** и генеративной музыкой.

**Текущая версия:** `0.2.15` (Бета) · Windows 10/11 x64 · Rust + Win32 API · 0-dependency аудио-ядро

> **Состав релиза:** без DOOM (с RC9.8 `doom.exe`/`doom1.wad` не входят в MSI и portable-сборку)
> и **без драйвера** — виртуальный HID-драйвер развивается и выпускается отдельной
> веткой [`extensions/driver`](https://github.com/Just4kL/dualsense-mouse/tree/extensions/driver); основная программа
> работает с ним, если он уже установлен, и полностью работоспособна без него.

---

## ✨ Почему Just4Sense Mouse

- 🎮 **Один геймпад — весь ПК.** Стики, кнопки, триггеры, D-pad, тачпад, гироскоп и
  акселерометр работают как мышь и клавиатура: плавный курсор, ускорение, скролл,
  горячие клавиши, макросы до 64 шагов. Поддержка DualSense, DualSense Edge, DualShock 4
  (USB/Bluetooth, включая USB-адаптер) и Xbox Wireless Controller (провод и Bluetooth).
- 🪟 **Профили под каждое окно.** Автопереключение раскладки по активному приложению,
  отдельные профили для игр и рабочего стола, передача управления игре (handoff),
  античит- и guard-режимы, «умная» пауза.
- 🎨 **Анимированные шкурки как в WinAMP и PlayStation.** Три встроенные
  оригинальные темы: **`vice-pastel`** (GTA 6 mood: пастельный закат, пальмы,
  неоновая сетка, ретро-кабриолет), **`aurora-glass`** (PS Pulse: полярное сияние,
  стеклянные кольца, частицы) и **`liquid-glass`** (Just4Sense OS · Liquid Glass:
  векторная псевдо-3D сцена, неон, стеклянные кольца, вода, 3D-частицы).
  Skin API v2/v3: 20 видов слоёв, 45 триггеров, 19 эффектов, токены, motion-паки,
  shell/audio hooks, декларативная `scene` с WebGL2/Canvas2D-fallback, 3D-параллакс
  от стиков и мыши; импорт ZIP, строгий JSON-манифест, SVG-санитайзер — без
  исполняемого кода и сети.
- 🎵 **Собственный Audio Engine студийного класса (0-dependency).** Ядро `dsm-audio`:
  64 фабричных тембра, 18-падовый драм-кит, 32 оркестровые секции в 9 семействах,
  дирижёр с манёврами темпа, hall-реверб, safe-master лимитер (true-peak 4×), плеер и
  конвертер **WAV / FLAC / MP3 / MIDI** (офлайн, без внешних утилит), студийные
  FX и мастер, Tempo Reader, генеративный эмбиент и музыка ожидания,
  **surround 5.1** (ITU-R BS.775: апмикс, bass management, 6-канальный WAV,
  даунмикс и WASAPI shared) и **MusicDirector** (adaptive-слои, приоритеты
  Electronika > внешний трек > эмбиент оболочки > тишина, beat-synced переходы).
- 🎼 **Генеративная музыка — Song Engine (SUNO-inspired).** Движок сам сочиняет
  оригинальные песни: стилевой вектор, форма Intro/Verse/Chorus/Bridge/Outro, гармония,
  сэмплируемые мотивы с развитием (транспонирование, обращение, орнаментика), 9–13 партий,
  барабаны и FX-слои, бесшовный луп. Четыре стиля уже звучат по умолчанию в играх
  «Электроники»: **`song-racer`** (Synthwave, 122 BPM), **`song-toon`** (Toon-Polka,
  150 BPM), **`song-kitchen`** (Disco-Funk, 112 BPM), **`song-ocean`** (Cinematic
  Ambient, 88 BPM). Плюс Master Orchestra и обучение на референс-записях (8/16/32-бит).
- 🕹️ **«Электроника» — игровая станция внутри ПК.** Четыре оригинальных LCD-картриджа
  («Автослалом», «Ну, погоди!», «Весёлый повар», «Тайны океана») с управлением с
  геймпада, живым микшером до 128 звуковых событий/с, темами и эффектами, экспортом
  темы в WAV/FLAC.
- 🔔 **Звуковая оболочка UI.** Процедурный эмбиент (20 с, бесшовный), оригинальные
  splash / power-on / power-off, UI-клики, hover, переходы, ошибки и пространственные
  акценты, звуковые хуки шкурок v2 (rate-limit, autoplay-политика: ambient только после
  первого жеста, `ambient-stop` при скрытии вкладки); громкость и предпросмотр звуков
  в карточке шкурки.
- 🧩 **Расширения и голосовой оператор.**
  **Swipe-KeyPad** — премиальная виртуальная клавиатура со свайп-вводом RU/EN
  (словарь 75 000 RU + 65 000 EN, предсказания, быстрые ответы, D-pad-перебежки);
  запускается по **лицензионному токену**: обязательная подпись RSA-3072 PSS с
  ограниченной ротацией (`DSM-ROT1`, ≤ 400 суток), привязка к устройству, явный
  грант на id и версии расширения, проверяет **только основная программа** —
  расширение не получает и не подделывает токен;
  **Jarvis / STT** — офлайн-диктовка и голосовые команды RU/EN (tinyasr, без сети,
  запись 30–300 с, аудио только в RAM, подтверждение shell-команд).
- 🎯 **Игровая отдача.** Подсветка и вибрация DualSense/DualShock 4, адаптивные
  триггеры, гироскоп-прицеливание (бета), телеметрия и отдача **Forza Horizon 5/6**
  через Data Out, энергосбережение Bluetooth.
- 🛡️ **Безопасность и приватность по умолчанию.** Всё офлайн, без телеметрии и сети
  (кроме проверки обновлений), подписанные обновления и лицензии RSA-3072 PSS
  (кольца ключей + `DSM-ROT1` с ограничением ротации), проверка Windows Defender,
  PIN-гейт по желанию, атомарный откат обновлений, строгие лимиты и CSP для шкурок
  и расширений.
- ⚡ **Лёгкость.** ~26 МБ RAM в трее, Rust + Win32 API, веб-UI в браузере; ноль
  зависимостей в аудио-ядре.
- 🖥️ **Just4Sense OS.** Доверенный 2D + псевдо-3D векторный рендерер сцены
  шкурок (`skin-renderer.js` / `skins-renderer.js`, WebGL2 → WebGL1 → Canvas2D-lite
  → CSS-fallback), стеклянные темы в духе iOS (Liquid Glass) и PS-подобная оболочка
  как второй вариант UI (`app.ui_variant = classic | playstation`). Дальше —
  полноценные пост-эффекты bloom/DOF/SDF-преломления, path-morph и пружинные
  драйверы: [`docs/JUST4SENSE-OS.md`](docs/JUST4SENSE-OS.md),
  [`docs/PS-SHELL.md`](docs/PS-SHELL.md),
  [`docs/SKINS-V3-SCENE.md`](docs/SKINS-V3-SCENE.md).

---

## 🆕 Что нового в 0.2.15

- **Skin API v2 (0.2.15-beta.1):** манифест `schema_version: 2` — токены
  (`tokens`), motion-паки, `shell` (boot/splash/suspend/resume), звуковые
  `audio.hooks`/`ui_pack`/`spatial_mode`, 8 новых видов слоёв, 10 эффектов,
  24 триггера и псевдо-цели `@tiles/@active-tile/@home-hero/@topbar`;
  строгая миграция v1→v2 в памяти, `POST /api/skins/validate` (dry-run
  JSON/ZIP), усиленная безопасность SVG/GIF/WebP/имён/квот; `/api/live`
  отдаёт `battery.state`, `connected`, цифровые `l2/r2`.
- **PS-оболочка как второй вариант UI (0.2.15-beta.2):** `app.ui_variant`
  (`classic` — лёгкая прежняя оболочка по умолчанию, `playstation` — новая):
  hero, 6 home-плиток, виджеты, Canvas2D-визуализатор, boot/splash/suspend/
  resume-сцены, FPS-губернатор L0–L3, `:focus-visible`, reduced-motion/
  reduced-transparency/forced-colors, RU/EN, адаптив 1440×900 и 390×844.
  Переключатель — «Настройки → Оформление» и «Главная»; classic не изменён.
- **Skin API v3 `scene` и trusted-рендерер (0.2.15-beta.3):**
  `schema_version: 3`, декларативная сцена (камера/параллакс/DOF/fog, 11 типов
  узлов, 17 материалов, таймлайны, реакции сцены, `audio_reactive`),
  `src/ui/skins-renderer.js` (`window.SkinRenderer`: WebGL2 → WebGL1 →
  Canvas2D-lite → CSS-фолбэк, фиксированные шейдеры, контекст-лост,
  reduced-motion статичный кадр); встроенная тема **`liquid-glass`**
  («Just4Sense OS · Liquid Glass»).
- **Материалы и audio-reactive (0.2.15-beta.4):** `glass_liquid`/`glass_tinted`/
  `water`/`hologram`/`gradient_mesh`/`grain`/`crt` в allowlist и рендерере,
  `GET /api/audio/visualizer` (`dsm.audio.visualizer.v1`, синтетическая
  огибающая `low/mid/high/energy`) + `setEnergy`, LOD-губернатор связан с
  рендерером сцены.
- **Документация:** `docs/SKINS-V2.md`, `docs/SKINS-V3-SCENE.md`,
  `docs/PS-SHELL.md`, `docs/SKINS.md`, `docs/PLAN-0.2.15-BETA.md`,
  `docs/CHANGELOG-0.2.15-NOTES.md`.
- **Проверки:** `cargo test --workspace --locked` — 783 passed, 0 failed,
  5 ignored; `suite-artifacts.ps1` и полный `suite-web-ui.ps1` — см. раздел QA
  и `docs/release-notes-0.2.15.md`.

## 🆕 Что нового в 0.2.13-beta.3

- **Tempo Reader (`crates/dsm-audio/src/tempo.rs`):** считывает из загруженного
  аудио (WAV/FLAC/MP3/MIDI) дробный BPM (тесты 60–200 BPM, ±0.5), фазу бита и
  такта, тональность/лад (Krumhansl), энергию, яркость, динамику, плотность
  онсетов и грув (свинг, синкопа, бэкбит). Состояния `Unstable → Tracking →
  Locked`; тишина, шум и 1-секундный клип не дают ложного захвата.
- **Генерация в темпе трека (`crates/dsm-audio/src/music.rs`):** `TempoGrid` с
  точной дробной сеткой beat↔frame (без целочисленного дрейфа), `SyncSpec`/
  `OctaveLock`/`Quantize`/переходы, `SongBrief::from_audio_analysis`,
  4-тактовый план слоёв (drums, bass, harmony, arp, опционально lead, fx) в
  тональности трека и бесшовный рендер с safe-master.
- **API и UI:** `POST /api/music/analyze`, `/api/music/prepare`,
  `GET /api/music/status`, `/api/music/export` (WAV/FLAC); в экране «Аудио» —
  карточка «Tempo Reader · Tempo-locked» с кнопками «Определить темп и ключ»,
  «Создать слой в темпе», «Скачать WAV слоя» и показателями BPM/ключа/фазы/
  грува/лупа.
- План следующих 10 итераций до 0.2.15 release beta —
  [`docs/PLAN-0.2.15-BETA.md`](docs/PLAN-0.2.15-BETA.md).
- Предыдущий выпуск 0.2.13-beta.2: лицензионные токены платных расширений
  (`DSM-ROT1` обязателен, явные гранты `extensions`, проверка только основной
  программой, гейт Swipe-KeyPad) — см.
  [`docs/release-notes-0.2.13-beta.2.md`](docs/release-notes-0.2.13-beta.2.md).

## 🆕 Что нового в 0.2.13-beta.2

- **Лицензионные токены платных расширений — проверяет только основная программа.**
  В `LicenseClaims` добавлен список явных грантов `extensions: [{id, min_version,
  max_version, plan}]`: запуск платного расширения требует совпадения id и
  диапазона версий; голого `entitlements` или токена без `extensions`
  недостаточно. Для платных расширений принимается **только** конверт `DSM-ROT1`
  (делегированный ключ с сертификатом корня, окно `issued..valid_until ± 1 сутки`,
  срок жизни ≤ 400 суток) — прямой `DSM-SIG2`/raw отклоняется; `expires_at`
  обязателен и ограничен 400 сутками. Привязка к устройству (CNG
  `device_thumbprint`), подпись RSA-3072 PSS (`DSM-ENTITLEMENT-TOKEN-V1`, кольцо
  `LICENSE_SIGNING_KEYS`) проверяются до разбора JSON; подделать или подобрать
  токен нельзя. Встроенный список `PAID_EXTENSION_IDS` не даёт обойти гейт
  правкой `premium: false` в `extension.json`.
- **Swipe-KeyPad гейтится токеном.** Включение платного расширения без действующего
  токена отклоняется, супервизор не запускает (и останавливает) нелицензированный
  процесс. Токен ставится в «Настройки → Расширения → Лицензионный токен» (файлы
  `.json` + `.sig`) или через `POST /api/extensions/license`; хранится в
  `<data_dir>\licenses\extensions\<id>.json/.sig` либо берётся из общей лицензии
  с явным грантом `extensions` (тоже `DSM-ROT1`). Процесс расширения токен не
  получает и сам его не проверяет. Статус `unlicensed`, бейдж «Токен принят»,
  блокировка переключателя до установки токена.
- **Выпуск токенов.** `scripts\new-extension-token.ps1` — персональный токен с
  привязкой к устройству, явным грантом на версии и обязательной
  `DSM-ROT1`-подписью (по умолчанию 365 дней, ротация каждые 180 дней, без
  корня/токена ротации скрипт падает); `scripts\sign-license-token.ps1` получил
  `-ForceNewToken` и `-RequireRotation`.
- **Релиз без DOOM и без драйвера:** `doom.exe`/`doom1.wad` удалены из `dist/`;
  драйвер развивается в ветке
  [`extensions/driver`](https://github.com/Just4kL/dualsense-mouse/tree/extensions/driver);
  `update-manifest.json` не содержит `hid-driver`.
- **Генеративный Song Engine** (из 0.2.13-beta.1): 4 стилевых песни по умолчанию
  для картриджей «Электроники» (`song-racer`, `song-toon`, `song-kitchen`,
  `song-ocean`), блок «Песня» в UI, планы
  [`docs/SONG-ENGINE.md`](docs/SONG-ENGINE.md),
  [`docs/TEMPO-READER.md`](docs/TEMPO-READER.md),
  [`docs/STUDIO-FX-51.md`](docs/STUDIO-FX-51.md),
  [`docs/SKINS-V2.md`](docs/SKINS-V2.md),
  [`docs/JUST4SENSE-OS.md`](docs/JUST4SENSE-OS.md),
  [`docs/ROADMAP-PLAYSTATION-OS.md`](docs/ROADMAP-PLAYSTATION-OS.md).
- Подробно — [`docs/release-notes-0.2.13-beta.2.md`](docs/release-notes-0.2.13-beta.2.md)
  и [`docs/EXTENSIONS.md`](docs/EXTENSIONS.md).

---

## 📸 Скриншоты

Актуальные снимки веб-UI (headless Edge, 1440×900 и 390×844):

![Электроника СССР — Автослалом](docs/screenshots/electronika.png)

![Электроника СССР — Тайны океана](docs/screenshots/electronika-ocean.png)

![Главный экран](docs/screenshots/main.png)

![Геймпад — схема и живой статус](docs/screenshots/gamepad.png)

![Электроника на телефоне](docs/screenshots/electronika-mobile.png)

---

## 📦 Установка и обновление

Готовые файлы — в [GitHub Releases](https://github.com/Just4kL/dualsense-mouse/releases)
(тег `v0.2.15`, финальный beta-релиз):

- `DualSenseMouse-0.2.15-x64.msi` — per-user установщик (WiX, без прав администратора);
- `DualSenseMouse-0.2.15-win64.zip` — portable-сборка (**без DOOM и без драйвера**):
  `DualSenseMouse.exe` + `.sig`, `dsm-security.exe` + `.sig`;
- `swipe-keypad-0.3.2.zip`, `stt-0.2.7.zip` — модули расширений (обновления из
  «Настройки → Обновления»); для Swipe-KeyPad нужен лицензионный токен;
- `update-manifest.json` + `update-manifest.json.sig`, `SHA256SUMS.txt`.

```powershell
msiexec /i dist\DualSenseMouse-0.2.15-x64.msi /qn AUTOSTART=0 TRAYSTART=0
```

После запуска настройки открываются в браузере; повторный запуск `DualSenseMouse.exe`
открывает уже работающий экземпляр.

- **Драйвер (опционально)** в этот релиз не входит и отдельным ассетом не публикуется.
  Исходники, подписанный пакет и инструкции — в ветке
  [`extensions/driver`](https://github.com/Just4kL/dualsense-mouse/tree/extensions/driver) (`driver/README.md`). Если драйвер
  уже установлен, приложение продолжает с ним работать; без него ввод идёт через
  `SendInput` и все основные функции доступны.
- **DOOM** не входит в MSI и portable-сборку и не обновляется вместе с программой.

### Безопасность обновлений

- Релиз принимается только с подписанным манифестом (RSA-3072 PSS/SHA-256 + ключи
  ротации `DSM-ROT1`); подпись проверяется до разбора манифеста.
- PIN-подтверждение — по выбору пользователя (`app.update_pin_required=false` по
  умолчанию); отдельное подписанное окно `dsm-security.exe` (Argon2id + DPAPI,
  блокировка попыток).
- Автоустановка выключена по умолчанию; фоновая проверка при запуске и раз в 6 часов;
  кнопка «Обновить всё»; файлы сверяются по размеру и SHA-256 и проверяются Windows
  Defender; zip распаковывается строгим плоским экстрактором.
- **Авто-восстановление (rollback)** расширений и основной программы при ошибке
  запуска/установки. Подробно — [`docs/TRUST.md`](docs/TRUST.md),
  [`docs/UPDATES.md`](docs/UPDATES.md), [`docs/ROLLBACK.md`](docs/ROLLBACK.md).
- **Лицензии расширений:** токен платного расширения принимается только основной
  программой после проверки подписи (кольцо ключей лицензий, обязательный
  `DSM-ROT1` с ограничением ротации), привязки к устройству, явного гранта
  `extensions` (id + диапазон версий) и срока действия; невалидный токен не
  заменяет установленный, процесс расширения токен не получает.

---

## ⚡ Потребление и производительность

Сервис в трее — **~26 МБ Working Set / ~6 МБ private** (0.3–0.4% системы), с открытым
веб-UI в headless Edge — ~30 МБ WS / ~8 МБ private. Методика и замеры —
[`docs/PERFORMANCE.md`](docs/PERFORMANCE.md), [`docs/MEMORY.md`](docs/MEMORY.md).

## 🔧 Сборка и QA

Нужен Rust (GNU-тулчейн, см. `.cargo/config.toml`) и WiX 3.14 для MSI.

```powershell
cargo test
cargo build --release
# скопировать target\<triple>\release\{dualsense-mouse,dsm-security}.exe в dist\
powershell -File scripts\sign-release-binaries.ps1
powershell -File installer\build-msi.ps1
powershell -File scripts\build-update-manifest.ps1   # без драйвера; -IncludeDriver — только в ветке extensions/driver
# portable zip: DualSenseMouse.exe + .sig + dsm-security.exe + .sig (без DOOM/драйвера) -> повторить build-update-manifest.ps1
# токен для Swipe-KeyPad (нужен ключ лицензий вне репозитория):
powershell -ExecutionPolicy Bypass -File scripts\new-extension-token.ps1 -ExtensionId swipe-keypad -MinVersion 0.3.0 -MaxVersion 0.3.99 -OutDir dist\tokens
```

QA:

```powershell
powershell -ExecutionPolicy Bypass -File tests\qa\run-qa.ps1 -SkipUnit
powershell -ExecutionPolicy Bypass -File tests\qa\run-qa.ps1 -Vm
```

Текущая база QA `0.2.15`: `cargo test --workspace --locked` — 783 passed,
0 failed, 5 ignored; `suite-artifacts.ps1` — 27/27; `suite-web-ui.ps1` —
282/282 (база 267 + 5 проверок Step 6 Skin API v2 + 6 Step 7 PS-оболочка +
4 Step 8/9 scene v3/visualizer; включая EN-аудит, 1440×900 и 390×844);
`quietloop quick` — PASS.
Ключи подписи обновлений и лицензий хранятся вне репозитория (`docs/UPDATES.md`).

---

## ⚠️ Ограничения

- Микрофон, динамик и аудиохаптика DualSense не используются (приватность, конфликт с
  играми, расход батареи по Bluetooth).
- Драйвер виртуального HID-геймпада (Logitech RumblePad 2 + Force Feedback, ABI 3)
  развивается в ветке `extensions/driver` и не входит в основной релиз; без него
  эмуляция старых DirectInput-игр недоступна, остальные функции работают.
- Коммерческая Authenticode-подпись MSI/EXE отсутствует (SmartScreen может
  предупреждать; RSA-подписи обновлений — внутренняя подпись проекта). Подробный
  разбор — [`docs/TRUST.md`](docs/TRUST.md).
- Игровая отдача Forza Horizon 5/6 проверена unit-тестами, синтетическими UDP-пакетами
  Data Out и host/VM QA; в реальной игре на машине разработчика не проверялась
  (см. [`docs/GAME-FEEDBACK.md`](docs/GAME-FEEDBACK.md)).
- TPM-путь ключа устройства и Windows Hello/WebAuthn не протестированы; платёжный
  сервер не подключён — токены Swipe-KeyPad выпускаются скриптом
  `scripts\new-extension-token.ps1` с ключом лицензий вне репозитория; гейтинг
  Swipe-KeyPad работает по подписанному токену (см. [`docs/EXTENSIONS.md`](docs/EXTENSIONS.md)).
- Релизные артефакты не содержат DOOM; локальный запуск возможен только при наличии
  файлов у пользователя.
- Рендерер `scene` v3 использует фиксированные встроенные шейдеры и CPU-проекцию:
  bloom/DOF/SDF-преломление и path-morph пока аппроксимированы, `audio_reactive`
  использует синтетическую огибающую (`/api/audio/visualizer`), а не FFT.

---

## 📚 Документация

- [`docs/SONG-ENGINE.md`](docs/SONG-ENGINE.md) — генеративный Song Engine: архитектура,
  4 стиля, API, JSON-план, тесты.
- [`docs/JUST4SENSE-OS.md`](docs/JUST4SENSE-OS.md) — план 2D + псевдо-3D векторного
  рендерера шкурок и стеклянных тем iOS-like (Liquid Glass) + Just4Sense OS.
- [`docs/ROADMAP-PLAYSTATION-OS.md`](docs/ROADMAP-PLAYSTATION-OS.md) — общая дорожная
  карта (Tempo Reader, студийные FX/5.1, эмбиент/ожидание, Skin API v2, PS-подобная
  оболочка, рой агентов).
- [`docs/TEMPO-READER.md`](docs/TEMPO-READER.md) — считывание темпа/тональности из
  любого аудио и генерация в этом темпе; [`docs/STUDIO-FX-51.md`](docs/STUDIO-FX-51.md) —
  FX-цепочки, мастер, 5.1, пространственный эмбиент, музыка ожидания;
  [`docs/SKINS-V2.md`](docs/SKINS-V2.md) — Skin API v2 и PS-оболочка;
  [`docs/SKINS-V3-SCENE.md`](docs/SKINS-V3-SCENE.md) — `scene` v3 и рендерер;
  [`docs/PS-SHELL.md`](docs/PS-SHELL.md) — второй вариант UI.
- [`docs/SKINS.md`](docs/SKINS.md) — формат шкурок, безопасность, звук оболочки;
  [`docs/STEAM-WORKSHOP.md`](docs/STEAM-WORKSHOP.md) — контур Steam Workshop.
- [`docs/ELECTRONIKA.md`](docs/ELECTRONIKA.md) — «Электроника»: картриджи, парсер, звук;
  [`docs/AUDIO.md`](docs/AUDIO.md) — Audio Engine и плеер/конвертер;
  [`docs/ORCHESTRA.md`](docs/ORCHESTRA.md) — Master Orchestra.
- [`docs/VOICE-OPERATOR.md`](docs/VOICE-OPERATOR.md), [`docs/STT.md`](docs/STT.md),
  [`docs/SWIPE-KEYPAD.md`](docs/SWIPE-KEYPAD.md), [`docs/EXTENSIONS.md`](docs/EXTENSIONS.md) —
  расширения, лицензионные токены платных расширений и голосовой оператор;
  [`docs/STEAM-LICENSE.md`](docs/STEAM-LICENSE.md) — лицензирование и Steam.
- [`docs/UPDATES.md`](docs/UPDATES.md), [`docs/TRUST.md`](docs/TRUST.md),
  [`docs/ROLLBACK.md`](docs/ROLLBACK.md) — обновления, безопасность, откат;
  [`docs/UPDATES.md`](docs/UPDATES.md) также содержит историю релизов.
- [`docs/release-notes-0.2.15.md`](docs/release-notes-0.2.15.md) —
  release notes текущей версии; полный список — в [`docs/UPDATES.md`](docs/UPDATES.md)
  и [`docs/CHANGELOG.md`](docs/CHANGELOG.md) (архив подробной истории).

---

© 2026 Just4Sense — продукт бренда Just4KL. All rights reserved.
Лицензия и условия: [`LICENSE`](LICENSE), [`EULA.md`](EULA.md),
[`LICENSE-POLICY.md`](LICENSE-POLICY.md), [`THIRD-PARTY-NOTICES.md`](THIRD-PARTY-NOTICES.md).
