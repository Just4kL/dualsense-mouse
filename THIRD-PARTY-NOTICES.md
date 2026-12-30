# Third-party notices / Уведомления о сторонних компонентах

Дата: 2026-12-25. Продукт: **Just4Sense Mouse** (DualSense Mouse v2).

Ядро, веб-интерфейс и проприетарные модули распространяются по EULA
(`EULA.md`/`LICENSE`). Ниже перечислены сторонние компоненты и их лицензии;
полные тексты лицензий находятся в репозитории и/или поставляются вместе с
соответствующими компонентами.

## 1. Голосовой ввод (STT) — отдельный процесс-расширение

- `extensions/stt` (Voice Input / голосовой оператор) — **GNU GPL v3.0 or
  later** (`extensions/stt/LICENSE`). Исходный код доступен в репозитории;
  расширение является отдельным процессом и не линкуется в проприетарное ядро.
- `tinyasr` (vendor/tinyasr, https://github.com/dkaraush/tinyasr) —
  **GPL-3.0-or-later**; исходники включены в `extensions/stt/vendor/tinyasr`.
- Модели tinyasr (`stt.tzf`, `tinypar.tpar`, `silero_vad.onnx`), источник
  https://huggingface.co/TelegramMessenger/TinyASR — **GPL-3.0-or-later**
  (см. `extensions/stt/THIRD_PARTY_NOTICES.txt`).
- Silero VAD (https://github.com/snakers4/silero-vad) — **MIT**.
- Обучающие данные tinyasr: YODAS v3 (ESPnet, **CC BY 3.0**) — атрибуция в
  `extensions/stt/THIRD_PARTY_NOTICES.txt`.
- При распространении бинарников STT в комплекте поставляются `LICENSE` и
  `THIRD_PARTY_NOTICES.txt`; исходники GPL-компонентов доступны в репозитории
  и по письменному запросу.

## 2. Swipe-KeyPad — проприетарное расширение

- Словарь частот: FrequencyWords (hermitdave/FrequencyWords, Copyright (c) 2016
  Hermit Dave) — **MIT** (полный текст — `extensions/swipe-keypad/THIRD_PARTY_NOTICES.md`).
- Словесные биграммы (`lexicon.bin` v2): производные от `synth-inc/predictive-bigrams`
  (`data/ru_bigrams_50k.txt`, `data/en_bigrams_50k.txt`), первоисточник — Leipzig
  Corpora Collection (D. Goldhahn, T. Eckart, U. Quasthoff, Universität Leipzig,
  https://corpora.uni-leipzig.de/), лицензия **CC BY 4.0**
  (https://creativecommons.org/licenses/by/4.0/legalcode). Атрибуция, описание
  изменений и полный текст лицензии — в `extensions/swipe-keypad/data/SOURCES.md`
  и `extensions/swipe-keypad/THIRD_PARTY_NOTICES.md` (раздел 2, приложение A).
- Языковая модель/раскладки (`data/model.json`), параметры и алгоритм декодера —
  оригинальные, по мотивам FlorisBoard (**Apache-2.0**); исходные компоненты
  FlorisBoard не включены.
- В пакет расширения (`dist/extensions/swipe-keypad`, zip `swipe-keypad-0.3.1.zip`)
  входят `SOURCES.md` и `THIRD_PARTY_NOTICES.md` (список — `package` в
  `extensions/swipe-keypad/extension.json`).

## 3. DOOM (пасхалка; не входит в платную Steam-сборку)

- `doom/doomgeneric` (https://github.com/ozkl/doomgeneric) — **GNU GPL v2.0**
  (`doom/LICENSE`, `doom/doomgeneric/LICENSE`); исходники включены в
  репозиторий. При распространении бинарника `doom.exe` исходники или
  письменная оферта должны быть доступны получателю.
- `doom1.wad` — официальная бесплатная shareware-версия DOOM v1.9 (id
  Software); **не GPL**, распространяется как отдельный ассет. DOOM — товарный
  знак id Software/ZeniMax; в платной Steam-сборке не поставляется.

## 4. Библиотеки и SDK

- Rust-крейты (см. `Cargo.lock`): преимущественно **MIT / Apache-2.0 / BSD**;
  полный перечень с текстами лицензий генерируется в rc2/rc3 (`cargo-about`).
  Ключевые: `windows-sys` (MIT/Apache-2.0), `serde`/`serde_json` (MIT/Apache-2.0),
  `hidapi` (MIT), `argon2` (MIT/Apache-2.0), `zeroize` (Apache-2.0/MIT),
  `zip` (MIT), `windows-sys` (MIT/Apache-2.0).
- Steam-сборка: `steam_api64.dll` — **Steamworks SDK**, распространяется по
  Steamworks SDK Access Agreement (Valve Corporation); исходники SDK не
  распространяются.
- `crates/dsm-audio` (`dsm-audio 0.2.0-alpha.11`, Audio Engine) — оригинальный
  код проекта под проприетарной лицензией ядра; DSP/форматы не имеют внешних
  зависимостей, `windows-sys` используется только в `wasapi.rs` для WASAPI.
  GPL/CC-код эмуляторов, ассеты Sony, внешние сэмплы и ASR-модели в него не
  входят. FFmpeg в поставку не входит (dev-инструмент вне репозитория).
- `sori-mp3-dec 0.1.2` и `sori-mp3-core 0.1.1` (MP3-декодер для оболочки,
  `src/mp3.rs`; https://github.com/p14jeffwest/sori-mp3) — лицензия
  **MIT OR Apache-2.0**, чистый Rust без `unsafe`; поставляются как отдельные
  Rust-крейты без изменений. В `crates/dsm-audio` не входят.
- Тестовые MP3-фикстуры `tests/fixtures/audio/*.mp3` — синтезированные нами
  оригинальные тона (440/660 Гц и 523/784 Гц), сгенерированы локально для
  тестов; сторонних записей и мелодий нет.
- Иконки/графика интерфейса — оригинальные (SVG/собственные), если не указано
  иное.

## 5. Примечание

Этот файл не является исчерпывающим юридическим заключением. Перед
коммерческим релизом в Steam перечень и тексты лицензий должны быть
проверены (в т.ч. автоматической генерацией notices по `Cargo.lock`).

## Оригинальные ассеты шкурок

- `assets/skins/vice-pastel/*` (манифест, `palms.svg`, `vice-sign.svg`) —
  оригинальная графика Just4Sense, созданная для проекта; сторонние
  изображения/логотипы/музыка не используются.
- Звуки оболочки (`src/skins.rs`, `render_skin_sound`) синтезируются
  процедурно кодом проекта; внешние сэмплы и музыка не используются.
