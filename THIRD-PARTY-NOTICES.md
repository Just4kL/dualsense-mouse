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

- Словарь частот: FrequencyWords (hermitdave/FrequencyWords) — **MIT**.
- Языковая модель/раскладки (`data/model.json`) — оригинальная, по мотивам
  FlorisBoard (**Apache-2.0**); исходные компоненты FlorisBoard не включены.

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
- Иконки/графика интерфейса — оригинальные (SVG/собственные), если не указано
  иное.

## 5. Примечание

Этот файл не является исчерпывающим юридическим заключением. Перед
коммерческим релизом в Steam перечень и тексты лицензий должны быть
проверены (в т.ч. автоматической генерацией notices по `Cargo.lock`).
