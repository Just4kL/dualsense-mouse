# RC7 (`0.2.10-beta-rc7`) — стол переговоров: закрывающие QA, полировка и подготовка к Steam / User Market

Дата: 2026-12-25. База: `0.2.10-beta-rc6` (`b1c5cfd`). Статус: **в работе**.
Цикл: RC7–RC10 — финальные закрывающие QA по UX, UI, STT, Swipe-KeyPad, драйверу и
архитектуре; вход в режим тонкой настройки и полировки; подготовка к размещению
в Steam и User Market (Free + Shareware).

## 1. Пять независимых ревизий (read-only, 2026-12-25)

### 1.1. Архитектура и готовность к Steam / User Market

- **P1-баг:** сравнение prerelease лексикографическое (`updater.rs:374-394,
  434-453`): `beta-rc10 < beta-rc6`, т.е. RC10 будет предложен как downgrade;
  вторая копия сравнения — `extensions.rs:496-537` (`version_at_least`/`min_app`).
  Нужно числовое сравнение сегментов и единый компаратор.
- **P1:** mock-энтайтлменты `DSM_STEAM_MOCK`/`DSM_MOCK_ENTITLEMENTS` читаются в
  релизной сборке (`license.rs:284-301, 385-395`), `feature = "steam"` нигде не
  используется (`Cargo.toml:23`), `gating_enabled` жёстко `false`.
- **P1:** нет шва edition/update-policy: апдейтер жёстко на GitHub-репозиторий,
  MSI всегда включает DOOM, манифест без `edition`/канала; Steam-сборка не может
  отключить self-update.
- **P1:** божественные модули: `updater.rs` 5030 строк, `web.rs::handle_inner`
  608 строк, `engine2.rs` 5204 строки; UI-монолиты без сборщика; ручной релиз
  без CI; расхождения версий в доках.
- **Сильное:** подпись манифеста до парсинга, привязка версии к тегу, fail-closed
  подпись, откат/health-marker, API расширений 2, 253+62+43 unit, 199 host / 347
  VM QA.

### 1.2. UX/UI (тонкая настройка и балансировка)

- **P1:** карточка «Обновления» в простом режиме — визуальный центр и
  debug-панель: полные строки модулей, changelog-fold, `m.note` с
  `driver\install.ps1`, длинный `upd-foot`, время с секундами, а
  `updateVersionsHtml` печатает «доступно: v0.2.10-beta-rc5» рядом с
  «актуально» (сравнение latest/installed некорректно).
- **P1:** обои всё ещё слишком бледные: фильтр `brightness(.60/.95)` ×
  `opacity(.86/.50)` × вуаль 46–94% / 52–94%; в light-теме почти не видны
  (std в пустой зоне сайдбара 2.1/1.0 из 255). Карточки остаются непрозрачными,
  но хрому нужен собственный scrim и более читаемая картинка.
- **P1:** разъезд высот контролов: `.seg` 42 px, `.select/.input/.btn` 38 px,
  `.theme-toggle` 36 px, `.seg-sm` 40 px, `.seg-xs` 38 px; разные паддинги
  карточек.
- **P1:** Xbox не отражён в простом режиме: `controller_kind` не читается,
  схема DualSense показывает × для A, гироскоп-карточка видна Xbox-пользователю
  (IMU нет).
- **P1:** шеврон `<select>` в светлой теме — `%238A97AD`, контраст 2.73:1
  (< 3:1); нужен `mask`/токен `--muted`.
- **P1:** устаревший «внутренний» копирайт: «гейтинг выключен (rc2)», «В rc2…»,
  «из папки driver/ репозитория», `driver\install.ps1`, `.vdf`/`librarycache` в
  simple-режиме — выглядит как незавершённая сборка для покупателя.
- **P2:** якорные скроллы под sticky-шапкой (`scroll-padding-top`), планшет
  901–1100 px (высокая sticky-шапка), мобильная шапка занимает ~40% первого
  экрана, ARIA-вкладки «Системы» без стрелок, live-region для `#save-pill`,
  `<h2>` для заголовка подключения, грамматика баннера «откройте карточка
  обновлений», дубль баннера «Геймпад не найден» в simple, тяжёлый dry-run
  баннер, theme-flash при сохранённой теме ≠ теме ОС, логи без max-height,
  микротипографика 11.5 px, DOOM-сплэш без skip.

### 1.3. STT (0.2.2 → 0.2.3)

- **P0 нет.** 62 unit-теста проходят, сборка офлайн-безопасна (MinGW, модели в
  `dist`/кэше).
- **P1:** `--check-config` даёт ложный OK (валидируется уже `clamped()`-конфиг;
  `type:"python"`, пустой target, битый JSON → exit 0); очередь
  просроченных будильников звонит каждые 250 мс (до 64 наложенных сигналов);
  нет состояния «звонит» и команды «стоп/отмена»; нет preflight моделей в
  `validate_package` (package игнорируется); битый `stt/config.json` молча
  заменяется дефолтами и теряет `custom_commands`/`app_aliases`; QA хардкодит
  `0.2.2`.
- **P2:** DST-ошибка в `alarm.rs` (UTC + локальная дельта), Task Scheduler,
  safe no-wake, EN-локализация ошибок/overlay/manifest, `#![allow(dead_code)]`
  и прод-`expect`/`unreachable!`, шумный рестарт STT на каждый PUT, overlay без
  DPI, кэш каталога приложений, устаревшие доки.
- **Steam/User Market:** GPL-3.0-or-later/tinyasr, отдельный процесс — ок;
  модели 38.3 МБ бандлом; нужны честные privacy-формулировки
  (`command-journal.log`, shell_enabled=false), выбор канала обновлений.

### 1.4. Swipe-KeyPad (0.3.0 → 0.3.1)

- **P0:** в `dist`/zip нет `SOURCES.md`, текстов MIT/CC BY 4.0 и атрибуции
  Leipzig/synth-inc; `THIRD-PARTY-NOTICES.md` её не содержит. Блокирует
  распространение (Steam/User Market).
- **P1:** нет переноса настроек/карточки (opacity, язык, auto-cap, quick
  replies, сброс адаптации захардкожены; `--data-dir` игнорируется);
  RU-only overlay/подписи; при отсутствии/порче `model.json`/`lexicon.bin`
  валидация проходит, расширение выходит с кодом 4 до reporter, stderr
  теряется, хост перезапускает каждые 3 с; LMB-reopen срабатывает по любому
  клику в редактируемом окне; баг fallback предсказаний при пустом префиксе и
  pending-кандидата; устаревшие размеры/доки (память 24–26 МБ не измерена,
  подготовка путей ~28.5 МиБ).
- **P2:** multi-monitor DPI, авто-капитализация без чтения текста поля,
  `gen_lexicon`/доки, shared `uia.rs`/протокол, allocation-free декодер.
- **Steam/User Market:** размер 1.2 МБ zip ок; обязательна атрибуция; решить
  Free vs DLC (сейчас `premium` — только бейдж), EN-дефолты, onboarding/help.

### 1.5. Драйвер и безопасность

- **P0:** откат может удалить **чужой** `oemNN.inf`: `snapshot_oem_infs`
  глотает ошибки `read_dir`, при пустом `before` выбирается первый
  лексикографический `oemNN.inf` и elevated `/delete-driver … /uninstall
  /force` без проверки, что это DSM (`updater.rs:3903-3972`). Нужен fail-closed
  снапшот и валидация INF (`ROOT\DSMVMOUSE`, `dsmvmouse.cat`, версия).
- **P1:** обновление при открытом handle устройства (`WinSink.driver`):
  15-секундный PING может пройти по старому инстансу; нужно закрывать handle
  на время UAC/pnputil и проверять привязанную версию драйвера + PING после
  переоткрытия. Результат отката не проверяется (нет PING/rebind).
- **P1:** противоречия в доках (TRUST про EV+attestation vs
  README-COMMERCIAL-CERT про OV/IV; ROLLBACK.md; UPDATES.md; HID-DRIVER.md;
  install.ps1; README-COMMERCIAL-CERT). Нет end-user first-install без WDK
  `devcon` (внешний блокер подписи/установщика).
- **P2:** panic в `parse_inf_driver_version` на не-ASCII/BOM (`l[..9]`);
  `DriverError` без подсказок/ABI-ошибки; `probe_driver_version` путает
  «present-but-broken» с 1.0.0; dev-пути и «без драйвера ядра» в UI;
  обновление драйвера не пишет результат в файл; zip не whitelisted.
- Драйвер 1.0.0 (бинарник/INF/CAT) не пересобирается; подпись/attestation —
  внешний блокер.

## 2. План RC7 (в работе)

Тема RC7: **«Корректность и безопасность обновлений + первый слой тонкой
UX/UI-полировки + STT 0.2.3 и Swipe-KeyPad 0.3.1»**. Схема настроек — v11 (без
изменений), драйвер 1.0.0 (без пересборки).

### WP1. Архитектура: версии, edition, лицензии
- `src/version.rs`: числовое сравнение prerelease (`beta-rc6 < beta-rc7 <
  beta-rc10`, `alpha.10`, stable > prerelease), единый компаратор для
  `updater.rs` и `extensions.rs` (`version_at_least`/`min_app`), табличные
  тесты.
- `src/edition.rs`: `Edition` (`Direct`, `Free`, `Shareware`, `Steam`),
  `UpdatePolicy` (self-update/канал/DOOM/модули/драйвер/гейтинг) и чистый
  `resolve_entitlements`; выбор edition — compile-time cargo features
  (`edition-free`, `edition-shareware`, `edition-steam`, default `Direct`);
  поведение default-сборки не меняется.
- `license.rs`: убрать mock-энтайтлменты из релизной сборки (только
  `cfg(any(test, debug_assertions))`/QA-feature); `feature = "steam"`
  реально `cfg`-гейтит Steam-провайдер; `gating_enabled` — из edition
  (в Direct/Free по-прежнему false).
- Манифест: аддитивное поле `edition` (default `direct`); `build-update-manifest.ps1`
  и MSI-скрипт получают опциональные `-Edition`/`-NoDoom` (default — текущее
  поведение), без публикации отдельных вариантов в RC7.
- Декомпозиция: вынести чистые version/edition-модули; крупные `web.rs`/
  `updater.rs`/`engine2.rs` не трогать (RC8+).

### WP2. Драйвер: безопасность обновления/отката (user-space, без пересборки драйвера)
- `snapshot_oem_infs` → `Result`; при ошибке — отказ от обновления/отката.
- Валидация INF перед elevated-удалением: `ROOT\DSMVMOUSE`/`DSMVMOUSE`,
  `CatalogFile=dsmvmouse.cat`, `DriverVer`; запрет удаления при пустом
  валидном снапшоте и неопознанном кандидате.
- Закрытие handle драйвера на время обновления (флаг/пауза в `Shared`),
  проверка привязанной версии после установки и PING после переоткрытия;
  проверка результата отката (PING/rebind), понятные ошибки.
- `parse_inf_driver_version` — байтово-безопасно (BOM/не-ASCII); `DriverError`
  с `Abi{expected,got}` и подсказками Win32; `probe_driver_version` не врёт
  про 1.0.0; результат обновления драйвера сохраняется.
- UI-копирайт и доки: убрать dev-пути/«без драйвера ядра», согласовать
  TRUST/ROLLBACK/UPDATES/HID-DRIVER/README-COMMERCIAL-CERT/install.ps1.

### WP3. UX/UI: тонкая настройка и балансировка
- Simple «Обновления»: компактная сводка + основная кнопка + `<details>Все
  компоненты (N)</details>`; без changelog/`upd-foot`/`driver\install.ps1`;
  `updateVersionsHtml` показывает «доступно» только для реально более новой
  версии; время без секунд; батарея/сценарии выше обновлений (или обновления
  свёрнуты).
- Обои: подобрать blur/brightness/opacity/вуаль и прозрачность хрома
  (карточки непрозрачны!), проверить тёмную/светлую тему, контраст и hit-test;
  QA-замер видимости обоев по скриншоту/пустой зоне сайдбара.
- Контролы: `--ctl-h: 38px`, `.seg` 38 px, `.seg-sm` 34 px, `.theme-toggle`
  38 px, единые паддинги карточек; QA-проверка разброса высот ≤1 px.
- Xbox в simple: `controller_kind === 'xbox_wireless'` → схема с A/B/X/Y,
  скрытие тачпада/mute/PS, заголовок «Схема геймпада», скрытие гироскопа.
- Шеврон select: `mask` + `var(--muted)`, контраст ≥3:1 в обеих темах.
- Копирайт без «rc2/гейтинг/install.ps1/репозитория/.vdf»; «Все функции
  доступны»; технические детали — в advanced.
- P2: `scroll-padding-top`, планшет ≤1100 px (статичная/компактная шапка),
  мобильная шапка компактнее, стрелки Home/End/←/→ для вкладок «Системы»,
  `aria-live` для `#save-text`, заголовок подключения, грамматика/дубли
  баннеров, theme-flash через localStorage + inline-скрипт, max-height/scroll
  для логов, микротипографика 12 px, DOOM-сплэш со skip (клик/Esc).
- QA rc7: `rc7_*` проверки (высоты, обои, scroll под шапкой, планшет 1024,
  мобильный первый экран, no-dev-jargon, стрелки вкладок, контраст шеврона,
  Xbox simple).

### WP4. STT 0.2.3 (новый zip) + host-only исправления
- `--check-config` валидирует сырой JSON/поля без `clamped()` (exit 2 на
  неизвестный тип, пустой target, битый JSON); тесты.
- Просроченные будильники: группировка/один сигнал, состояние «звонит»,
  «Jarvis, стоп/отмена» останавливает сигнал/overlay; DST-безопасный расчёт
  следующего срабатывания; тесты.
- Убрать `#![allow(dead_code)]`/прод-`expect`/`unreachable!`; EN-манифест и
  заголовок overlay; README синхронизирован.
- Host: `package` в манифесте и preflight моделей в `validate_package`; битый
  `stt/config.json` сохраняется в резервную копию, UI показывает предупреждение,
  а не молча теряет команды; карточка STT без «0.2.1», подтверждение включения
  shell; де-хардкод версий в QA.
- Сборка `stt-0.2.3.zip`, manifest/SHA/размер, документация.

### WP5. Swipe-KeyPad 0.3.1 (новый zip)
- **P0-атрибуция:** `SOURCES.md`, тексты MIT/CC BY 4.0, `THIRD-PARTY-NOTICES`
  (Leipzig/synth-inc) в `dist`/zip; `package`/`files` в `extension.json`.
- Preflight в host (`model.json`/`lexicon.bin` обязательны), `Lexicon` не
  принимает пустой/одноязычный словарь, reporter до загрузки ресурсов,
  ограничение респавнов с backoff, stderr/ошибки в UI.
- Конфиг расширения (`--data-dir`, `swipe/config.json`): прозрачность, язык,
  auto-cap, быстрые ответы, сброс адаптации; карточка настроек в UI хоста;
  EN-подписи/статусы overlay; LMB-reopen только по редактируемому элементу
  (UIA); исправление fallback предсказаний/pending; актуальные доки/размеры.
- Сборка `swipe-keypad-0.3.1.zip`, manifest/SHA/размер, тесты (host + unit).

### WP6. Релиз RC7
- Версии: ядро/UI `0.2.10-beta-rc7`, STT `0.2.3`, Swipe-KeyPad `0.3.1`,
  драйвер `1.0.0`; схема v11.
- Доки: README, TRUST, UPDATES, BATTERY, STT, SWIPE-KEYPAD, HID-DRIVER,
  EXTENSIONS, TODO, changelog, release notes rc7, этот стол.
- QA: unit (ядро+helper+STT+Swipe+reporter), `cargo check --bins` 0
  предупреждений, host QA, VM QA, сборка/подписи/MSI/portable/manifest,
  установка MSI, отчёт.

### Критерии приёмки RC7
- `beta-rc6 < beta-rc7 < beta-rc10`; `min_app` использует тот же компаратор.
- В релизной сборке mock-энтайтлменты недоступны; default gating выключен;
  `--features steam` компилируется и не влияет на default-сборку.
- Откат драйвера fail-closed: невалидный/пустой снапшот не удаляет ничего;
  unit-тесты на чужой `oemNN.inf`, не-ASCII/BOM INF, ABI/коды ошибок.
- UX/UI P1 закрыты; `rc7_*` CDP-проверки зелёные; существующие 199 host / 347
  VM проверок не сломаны.
- STT 0.2.3: `--check-config` negatives, группировка/стоп будильников, DST;
  zip/manifest согласованы; host preflight и сохранение битого конфига.
- Swipe 0.3.1: атрибуция в zip/dist и root notices; preflight/backoff; конфиг и
  EN-подписи; тесты и zip/manifest согласованы.
- 0 предупреждений; все QA зелёные; релиз `v0.2.10-beta-rc7` опубликован.

## 3. Дорожная карта RC7 → RC10

- **RC7 (этот):** корректность версий/лицензий/драйверных обновлений, первый
  слой UX/UI-полировки, STT 0.2.3, Swipe-KeyPad 0.3.1 (атрибуция, preflight,
  настройки), де-хардкод QA и релиз.
- **RC8 — UX/UI второй проход + i18n-каркас + инфраструктура расширений:**
  вынести строки RU/EN (app + серверные note/error), консолидировать
  `prefers-reduced-motion`, эталонные скриншоты/порог diff, отдельный экран
  DOOM, дальнейшая балансировка simple/advanced/sidebar; `crates/dsm-uia` и
  `dsm-ext-proto` (убрать дубли STT/Swipe/ядра), оптимизация декодера Swipe,
  декомпозиция `updater.rs`/`web.rs` (slice 2).
- **RC9 — коммерческая готовность Steam / User Market:** реальные варианты
  сборок Free/Shareware/Steam (`-Edition`/`-NoDoom`), гейтинг Shareware
  (Swipe-KeyPad как платный модуль или выбранная модель), установка и проверка
  лицензии в VM, per-edition канал обновлений, Steam-провайдер за
  `feature="steam"` с mock-тестами, English EULA/UI, `THIRD-PARTY-NOTICES`
  из `Cargo.lock`, store-ассеты и скриншоты, юридическая проверка; драйвер —
  подготовка подписанного установщика (после получения сертификата).
- **RC10 / финал:** заморозка, полный QA, живые проверки на железе
  (Xbox/DS4/BT/микрофон), чистые Windows 24H2/25H2, установка драйвера с
  коммерческой подписью (если сертификат получен), Steamworks live-проверка
  (если есть AppID/аккаунт), стабильный релиз 0.2.10 (или 0.2.11), заметки и
  пост-релизный мониторинг. Внешние блокеры: AppID/Steamworks, сертификат
  OV/IV/EV, WDK/подписанный драйвер, юридическая проверка EULA.

## 4. Что НЕ трогаем в RC7

- Схема v11, миграции и дефолты конфига; драйвер 1.0.0 (бинарник/INF/CAT),
  ключи подписи и механику helper/MSI-отката (кроме fail-closed проверок).
- Визуальную концепцию (слои, токены, сценки, вкладки) — только балансировка;
  новые крупные фичи (Xbox-реворк, гироскоп, legacy-эмуляция, Task Scheduler).
- Включение платного гейтинга и публикация Shareware/Steam-вариантов — RC9.
- Сетевые/телеметрические изменения; DOOM остаётся в default free-сборке.

## 5. Реализация RC7 (итоги)

Статус: **завершён** (host QA 220/220, VM QA 368/368, релиз `v0.2.10-beta-rc7`).

- **WP1 Архитектура:** `src/version.rs` (числовой prerelease-компаратор,
  `beta-rc6 < rc7 < rc10`, `core_at_least`), `src/edition.rs` (Direct/Free/
  Shareware/Steam, `UpdatePolicy`, cargo features `edition-*`), mock-энтайтлменты
  только в test/debug, `feature="steam"` гейтит Steam-провайдер,
  `/api/license` отдаёт `edition`, манифест — необязательное поле `edition`
  (`-Edition`), default-сборка остаётся Direct с выключенным гейтингом.
- **WP2 Драйвер:** fail-closed `snapshot_oem_infs`, валидация INF
  (`ROOT\DSMVMOUSE`, `CatalogFile=dsmvmouse.cat`, `DriverVer`) перед удалением,
  пауза handle движка на время UAC/pnputil/health/rollback, проверка исчезновения
  пакета и PING после отката, `DriverError::Abi` + подсказки Win32, честный
  `probe_driver_version`, байтово-безопасный парсер INF; драйвер 1.0.0 не
  пересобирался; docs/TRUST/ROLLBACK/HID-DRIVER/README-COMMERCIAL-CERT/
  install.ps1 согласованы (OV/IV для обычной Windows, attestation/WHQL — для
  S mode/Server/WU/WDAC).
- **WP3 UX/UI:** компактные «Обновления» в simple (details «Все компоненты»,
  без changelog/dev-заметок, корректное «доступно» через `versionCmp`, время без
  секунд); баланс обоев (light 1440: sidebar mean Δ6.5/255, std 2.1 vs 0.7;
  карточки непрозрачны, hit-test/контраст зелёные); `--ctl-h: 38px` (CDP: все
  6 контролов = 38 px); Xbox-схема A/B/X/Y + скрытие гироскопа в simple;
  контраст шеврона select 6.4:1; копирайт без rc2/гейтинг/install.ps1/репозитория/
  .vdf; планшет ≤1080 px (1024: topbar static 108 px, scroll 1014≤1024);
  мобильная шапка компактнее (первый баннер/карточка top=293≤340, scroll 390);
  scroll-padding 132 px; стрелки ARIA-вкладок; `aria-live` сохранения; баннеры
  без грамматических ошибок/дубля noconn; `theme-early.js`; прокрутка логов;
  skip ретро-заставки DOOM; микротипографика 12 px.
- **WP4 STT 0.2.3:** сырой `--check-config` (exit 2 на неизвестный type/пустой
  target/битый JSON), группировка просроченных будильников и стоп-сигнал
  («Jarvis, стоп/отмена»), DST-безопасное расписание, удалён `allow(dead_code)`/
  прод-expect, EN/RU ошибки и overlay; 72 unit-теста; host: `package` preflight,
  резервная копия битого `stt/config.json` + предупреждение, подтверждение
  включения shell-команд, карточка без «0.2.1»; `stt-0.2.3.zip`.
- **WP5 Swipe-KeyPad 0.3.1:** `SOURCES.md` + `THIRD_PARTY_NOTICES.md` в
  `dist`/zip и root notices; `swipe/config.json` + `/api/swipe/config` + карточка
  настроек; RU/EN подписи; preflight `model.json`/`lexicon.bin`, reject пустого
  словаря, reporter до загрузки, backoff/лимит респавнов; UIA LMB-reopen;
  исправления предсказаний/pending; 65+2 теста; `swipe-keypad-0.3.1.zip`.
- **WP6 QA/релиз:** host QA **220/220** (`qa-20261225-142849`); VM QA
  **368/368** (включая `windows-vm` 148/148; `qa-20261225-144849`); unit: ядро 269/4 ignored, helper 16/1 ignored, STT 72,
  Swipe 65+2, reporter 11; `cargo check --bins` (и `--features steam`,
  `edition-shareware`, `edition-steam`) — 0 предупреждений; MSI установлен и
  проверен; релиз `v0.2.10-beta-rc7` опубликован.
- **Отклонения/перенос:** MSI-варианты `-NoDoom`/`-Edition` не собирались
  (остались cargo features + поле `edition` в манифесте); English EULA,
  генерация notices по `Cargo.lock`, Shareware-гейтинг и реальные варианты
  сборок перенесены в RC8–RC9; живая проверка Xbox/микрофона — за владельцем.
