# Just4Sense Mouse — геймпад, который заменяет мышь, клавиатуру и целую игровую станцию

**Just4Sense Mouse (DualSense Mouse v2)** — лёгкое фоновое приложение для Windows 10/11,
которое превращает Sony **DualSense / DualSense Edge**, **DualShock 4** и
**Xbox Wireless Controller** (Xbox One / Series X|S / Elite) в полноценную
**мышь + клавиатуру + макросы + центр управления ПК** — с профилями под активные
окна, передачей управления играм, анимированными шкурками, собственным
**Audio Engine** и генеративной музыкой.

**Текущая версия:** `0.2.13-beta.1` (Бета) · Windows 10/11 x64 · Rust + Win32 API · 0-dependency аудио-ядро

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
- 🎨 **Анимированные шкурки как в WinAMP и PlayStation.** Две встроенные оригинальные
  темы: **`vice-pastel`** (GTA 6 mood: пастельный закат, пальмы, неоновая сетка,
  ретро-кабриолет) и **`aurora-glass`** (PS Pulse: полярное сияние, стеклянные кольца,
  частицы). 12 типов слоёв, 21 триггер, 9 эффектов реакций, 3D-параллакс от стиков и
  мыши, частицы, сканлайны, виньетка; импорт собственных шкурок ZIP, строгий JSON-манифест
  и SVG-санитайзер — никакого исполняемого кода и сети.
- 🎵 **Собственный Audio Engine студийного класса (0-dependency).** Ядро `dsm-audio`:
  64 фабричных тембра, 18-падовый драм-кит, 32 оркестровые секции в 9 семействах,
  дирижёр с манёврами темпа, hall-реверб, safe-master лимитер (true-peak 4×), плеер и
  конвертер **WAV / FLAC / MP3 / MIDI** (офлайн, без внешних утилит).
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
  акценты; громкость и предпросмотр звуков в карточке шкурки.
- 🧩 **Расширения и голосовой оператор.**
  **Swipe-KeyPad** — виртуальная клавиатура со свайп-вводом RU/EN (словарь 75 000 RU +
  65 000 EN, предсказания, быстрые ответы, D-pad-перебежки);
  **Jarvis / STT** — офлайн-диктовка и голосовые команды RU/EN (tinyasr, без сети,
  запись 30–300 с, аудио только в RAM, подтверждение shell-команд).
- 🎯 **Игровая отдача.** Подсветка и вибрация DualSense/DualShock 4, адаптивные
  триггеры, гироскоп-прицеливание (бета), телеметрия и отдача **Forza Horizon 5/6**
  через Data Out, энергосбережение Bluetooth.
- 🛡️ **Безопасность и приватность по умолчанию.** Всё офлайн, без телеметрии и сети
  (кроме проверки обновлений), подписанные обновления RSA-3072 PSS (с ключами ротации),
  проверка Windows Defender, PIN-гейт по желанию, атомарный откат обновлений, строгие
  лимиты и CSP для шкурок и расширений.
- ⚡ **Лёгкость.** ~26 МБ RAM в трее, Rust + Win32 API, веб-UI в браузере; ноль
  зависимостей в аудио-ядре.
- 🖥️ **Впереди — Just4Sense OS.** Собственный 2D + псевдо-3D векторный рендерер сцены
  шкурок (WebGL2, материалы neon/glass/water, path-morph, 3D-частицы, audio-reactive),
  **стеклянные темы в духе iOS (Liquid Glass)** и оболочка уровня PlayStation OS —
  план в [`docs/JUST4SENSE-OS.md`](docs/JUST4SENSE-OS.md) и
  [`docs/ROADMAP-PLAYSTATION-OS.md`](docs/ROADMAP-PLAYSTATION-OS.md).

---

## 🆕 Что нового в 0.2.13-beta.1

- **Генеративный Song Engine** (`crates/dsm-audio/src/song.rs`): стилевой профиль →
  стилевой вектор (`StyleModel::train`, кондиционирование `StyleCard`), план формы
  (22 такта), гармония (трезвучия, септаккорды, ноны, add9, sus4), сэмплируемые мотивы
  (ритм-ячейки + марков по ступеням + аккордовые тона) и трансформации (transpose,
  invert, retrograde, ornament, thin, octave), оркестровка, барабаны, FX-слои,
  бесшовный луп.
- **Четыре разных песни по умолчанию** для 4 картриджей «Электроники» (`song-racer`,
  `song-toon`, `song-kitchen`, `song-ocean`); старые явные темы (`tokyo-drift`,
  `variant-1..5`, `master-*`, `learned-*`) сохранены.
- UI «Электроники»: 4 новые темы в селекторе, блок «Песня» в карточке плана (стиль,
  жанр, теги, секции, мотивы, условие), ожидание подготовки песен в CDP-тестах.
- Планы следующих этапов: [`docs/SONG-ENGINE.md`](docs/SONG-ENGINE.md),
  [`docs/TEMPO-READER.md`](docs/TEMPO-READER.md),
  [`docs/STUDIO-FX-51.md`](docs/STUDIO-FX-51.md),
  [`docs/SKINS-V2.md`](docs/SKINS-V2.md),
  [`docs/JUST4SENSE-OS.md`](docs/JUST4SENSE-OS.md),
  [`docs/ROADMAP-PLAYSTATION-OS.md`](docs/ROADMAP-PLAYSTATION-OS.md).
- Предыдущие шаги линейки 0.2.12: встроенная шкурка `aurora-glass`, собственные звуковые
  стили на шкурку (`aurora-flow/splash/power-on/off`), громкость оболочки и предпросмотр
  7 звуков; см. [`docs/release-notes-0.2.13-beta.1.md`](docs/release-notes-0.2.13-beta.1.md).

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
(тег `v0.2.13-beta.1`, Pre-release):

- `DualSenseMouse-0.2.13-beta.1-x64.msi` — per-user установщик (WiX, без прав администратора);
- `DualSenseMouse-0.2.13-beta.1-win64.zip` — portable-сборка (**без DOOM и без драйвера**):
  `DualSenseMouse.exe` + `.sig`, `dsm-security.exe` + `.sig`;
- `swipe-keypad-0.3.2.zip`, `stt-0.2.7.zip` — модули расширений (обновления из
  «Настройки → Обновления»);
- `update-manifest.json` + `update-manifest.json.sig`, `SHA256SUMS.txt`.

```powershell
msiexec /i dist\DualSenseMouse-0.2.13-beta.1-x64.msi /qn AUTOSTART=0 TRAYSTART=0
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
```

QA:

```powershell
powershell -ExecutionPolicy Bypass -File tests\qa\run-qa.ps1 -SkipUnit
powershell -ExecutionPolicy Bypass -File tests\qa\run-qa.ps1 -Vm
```

Текущая база QA `0.2.13-beta.1`: `cargo test --workspace --locked` — 699 passed,
0 failed, 5 ignored; `suite-web-ui.ps1` — 246/246; `quietloop quick` — PASS; живые
прогоны WASAPI (Song Engine, шкурки) — OK. Ключи подписи обновлений и лицензий
хранятся вне репозитория (`docs/UPDATES.md`).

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
- TPM-путь ключа устройства и Windows Hello/WebAuthn не протестированы; платежи не
  подключены, Swipe-KeyPad не гейтится лицензией (готовится контур токенов расширений).
- Релизные артефакты не содержат DOOM; локальный запуск возможен только при наличии
  файлов у пользователя.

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
  [`docs/SKINS-V2.md`](docs/SKINS-V2.md) — Skin API v2.
- [`docs/SKINS.md`](docs/SKINS.md) — формат шкурок, безопасность, звук оболочки;
  [`docs/STEAM-WORKSHOP.md`](docs/STEAM-WORKSHOP.md) — контур Steam Workshop.
- [`docs/ELECTRONIKA.md`](docs/ELECTRONIKA.md) — «Электроника»: картриджи, парсер, звук;
  [`docs/AUDIO.md`](docs/AUDIO.md) — Audio Engine и плеер/конвертер;
  [`docs/ORCHESTRA.md`](docs/ORCHESTRA.md) — Master Orchestra.
- [`docs/VOICE-OPERATOR.md`](docs/VOICE-OPERATOR.md), [`docs/STT.md`](docs/STT.md),
  [`docs/SWIPE-KEYPAD.md`](docs/SWIPE-KEYPAD.md), [`docs/EXTENSIONS.md`](docs/EXTENSIONS.md) —
  расширения и голосовой оператор.
- [`docs/UPDATES.md`](docs/UPDATES.md), [`docs/TRUST.md`](docs/TRUST.md),
  [`docs/ROLLBACK.md`](docs/ROLLBACK.md) — обновления, безопасность, откат;
  [`docs/UPDATES.md`](docs/UPDATES.md) также содержит историю релизов.
- [`docs/release-notes-0.2.13-beta.1.md`](docs/release-notes-0.2.13-beta.1.md) —
  release notes текущей версии; полный список — в [`docs/UPDATES.md`](docs/UPDATES.md)
  и [`docs/CHANGELOG.md`](docs/CHANGELOG.md) (архив подробной истории).

---

© 2026 Just4Sense — продукт бренда Just4KL. All rights reserved.
Лицензия и условия: [`LICENSE`](LICENSE), [`EULA.md`](EULA.md),
[`LICENSE-POLICY.md`](LICENSE-POLICY.md), [`THIRD-PARTY-NOTICES.md`](THIRD-PARTY-NOTICES.md).
