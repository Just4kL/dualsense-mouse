# Стол переговоров RC8: Credit, управление DOOM, «Электроника» и второй UX-проход

Дата: 2026-12-25. База: `0.2.10-beta-rc7` (`cd75eed`, тег `v0.2.10-beta-rc7`).
Статус: **в работе**.

## 0. Вход владельца (2026-12-25)

- **Credit / «О программе»:** сделать отдельным пунктом навигации; загружать
  SVG-заставку (пока как заглушку). Там же: release notes, third-party
  components, user agreement, license policy и другие «кредитные» материалы;
  внизу `© 2026 … All rights reserved.`
- **DOOM:** либо заменить простой браузерной игрой с эффектами и звуками, либо
  переопределить управление. Нужное управление: левый стик — вперёд/назад/
  стрейф влево-вправо; правый стик — камера; `□` — огонь; `×` — прыжок;
  `L1/R1` — предыдущее/следующее оружие.
- **Браузерная мини-игра (если делать):** «Электроника СССР» — LCD-игры в духе
  советских карманных игр (ловить яйца и др.), несколько «картриджей» по ~20 КБ,
  случайный выбор при запуске, звуки через собственный аудиодвижок.
- **Аудиодвижок:** `C:\Open Code projects\Open Audio engine` — чужая зона
  ответственности, не трогать; интеграция и звук — только после готовности
  движка. См. `docs/ROUNDTABLE-AUDIO-ENGINE.md`.

## 1. Решения

- **DOOM остаётся** в default-сборке как ретро-пасхалка; управление исправляем,
  а не удаляем игру. `×`-прыжок требует минимального патча `doomgeneric`
  (в ванильном Doom прыжка нет); `L1/R1` — фиксированные клавиши в `g_game.c`
  (работают и со старым `default.cfg`).
- **«Электроника СССР» — отдельная мини-игра**, не замена DOOM. Реализуется
  после готовности аудиодвижка; до этого — только план/подготовка без звука.
  Оригинальные «Ну, погоди!»/волк/заяц/мелодии не копируются (авторские права
  Союзмультфильма): делаем оригинальные LCD-сюжеты и синтезированные звуки.
- **Credit** доступен и в простом, и в расширенном режиме; всё офлайн, тексты
  встроены в бинарник, внешние запросы не выполняются.
- **Порядок:** RC8 — Credit + DOOM + документация/QA; мини-игра и
  аудиоинтеграция — отдельным этапом после передачи аудиодвижка (не блокирует
  RC8-релиз).

## 2. Работы RC8

### WP1. Credit / «О программе»
- Новый пункт навигации «О программе» (`data-nav="about"`), экран `screen-about`.
- Верх: SVG-заставка (`assets/credit-splash.svg`, маршрут `/credit-splash.svg`).
- Блоки (details/аккордеоны): Release notes (текущий файл релиза),
  Third-party components (`THIRD-PARTY-NOTICES.md`), User agreement (`EULA.md`),
  License policy (`LICENSE-POLICY.md`), текст `LICENSE`, статус лицензии
  (`/api/license` / `sys-license-card`).
- Внизу: `© 2026 Just4Sense. All rights reserved.`
- API `/api/about` (за токеном) отдаёт markdown-тексты; безопасный рендер
  markdown на клиенте (без inline-HTML/скриптов); старый `sys-about-fold`
  убирается из «Системы».
- QA: статические/CDP-проверки (пункт в simple/advanced, SVG загружен,
  секции и copyright, нет внешних сетевых запросов).

### WP2. DOOM: управление
- Новая стандартная раскладка: LS — `forward/backward/strafe_left/strafe_right`;
  RS — `turn_left/turn_right` (в оригинальном Doom нет look up/down);
  D-pad — дубль движения; `□` — `fire`; `×` — `jump`; `L1` — `prev_weapon`;
  `R1` — `next_weapon`; `L2` — `use`; `R2` — `fire`; `L3` — `run`;
  `○/Options` — `cancel`; `△` — `map`; `Create` — `confirm`; `PS` (удержание) — `close`.
- `model.rs`: новые действия `jump`, `prev_weapon`, `next_weapon`; пресет
  «Стандарт» (classic) обновлён, `modern` сводится к нему в `clamped()`;
  кастомные раскладки не трогаются; схема v11 без изменений.
- `engine2.rs`: `DK_JUMP = '/'` (0x2F), `DK_PREV_WEAPON = '['` (0x5B),
  `DK_NEXT_WEAPON = ']'` (0x5D); `jump` — held, оружие — taps по нажатию.
- `doomgeneric`: `p_user.c` — импульс прыжка при `onground && momz == 0`;
  `g_game.c`/`g_game.h` — `G_KeyDown`, фиксированные `[`/`]` для смены оружия;
  `m_controls.c` — дефолты `key_prevweapon='['`, `key_nextweapon=']'`.
  Пересобрать `doom.exe`, обновить `doom/README.md` и хэши.
- UI: `DOOM_ACTIONS`/`DOOM_LAYOUTS`/`DOOM_CLASSIC` в `app.js`, подсказка в
  карточке DOOM; unit-тесты маппинга; QA — проверка новых действий.

### WP3. «Электроника СССР» (после готовности аудиодвижка)
- Мини-игра в браузерном слое приложения (Canvas, без сети), 3–5 оригинальных
  LCD-«картриджей» (лови яйца, баскетбол, рыбалка и т.п.), случайный выбор.
- Звук и создание звуков — только через наш аудиодвижок, никаких
  WebAudio-костылей. До готовности движка звуковая часть не реализуется.
- Демонстрация триггеров (L2/R2) и вибрации через существующие API движка
  ввода/геймпада; без сети и без влияния на античит-режимы.

### WP4. UX/UI второй проход и i18n-каркас (следующие шаги)
- Вынести строки RU/EN (app + серверные note/error), консолидировать
  `prefers-reduced-motion`, эталонные скриншоты/diff-порог, отдельный экран
  DOOM, дальнейшая балансировка simple/advanced/sidebar.

### WP5. Архитектура (следующие шаги)
- `crates/dsm-uia` и `dsm-ext-proto` (убрать дубли STT/Swipe/ядра), декомпозиция
  `updater.rs`/`web.rs` (slice 2), оптимизация декодера Swipe.

### WP6. QA и релиз RC8
- Обновить версии/доки/чэнжлог, unit + host QA + VM QA, MSI/portable/манифест,
  подписи, заметки к релизу.

## 3. Реализация RC8 (итоги)

Статус: **завершён** (host QA 227/227, VM QA 375/375, релиз `v0.2.10-beta-rc8`).

- **WP1 Credit:** `src/about.rs` (встроенные через `include_str!` release notes
  по `CARGO_PKG_VERSION`, `EULA.md`, `THIRD-PARTY-NOTICES.md`,
  `LICENSE-POLICY.md`, `LICENSE`; `json(data_dir)`), `Edition::title()`,
  `GET /api/about` за токеном, статический `/credit-splash.svg` (заглушка
  `assets/credit-splash.svg` 1200×480); UI: `SCREENS.about`,
  `renderAboutScreen`/`loadAbout`/`aboutMdToHtml` (безопасный markdown без
  inline-HTML), пункт навигации «О программе» в simple и advanced, `#screen-about`,
  лицензионный статус переехал из «Системы» в Credit, копирайт
  `© 2026 Just4Sense. All rights reserved.`; CSS `.about-*`/`.md-body`.
- **WP2 DOOM:** `DOOM_ACTIONS` + `jump`/`prev_weapon`/`next_weapon`;
  `doom_bindings_classic()` — стандарт (LS движение/стрейф, RS поворот, □ огонь,
  × прыжок, L1/R1 оружие, L2 use, R2 fire, L3 run, D-pad движение); `modern`
  сводится к `classic` в `clamped()`, `custom` сохраняется; `engine2.rs`:
  `DK_JUMP='/'`, `DK_PREV_WEAPON='['`, `DK_NEXT_WEAPON=']'`, held/taps;
  `doomgeneric`: `p_user.c` (прыжок 8*FRACUNIT при `onground && momz==0`),
  `G_KeyDown` + фиксированные `[`/`]` (`g_game.c/h`), дефолты `m_controls.c`;
  `dist/doom.exe` пересобран (SHA-256 `36e5a777…`), `doom/README.md` обновлён;
  UI-редактор DOOM показывает новые действия и подсказку «Стандарт».
- **WP3 «Электроника»:** не реализовывалась — аудиодвижок ещё в разработке
  (`Open Audio engine` не затрагивался); план и ограничения по правам в разделе 2.
- **WP6 QA/релиз:** unit 271/4 ignored + helper 16/1 ignored, STT 72, Swipe
  65+2, reporter 11; `cargo check --bins` — 0 предупреждений; host QA
  **227/227** (web-ui 136/136; `qa-20261225-160025`); VM QA **375/375** (включая `windows-vm`
  148/148; `qa-20261225-160211`); MSI установлен, SHA-256 установленных `DualSenseMouse.exe` (`01da9f0a…`)/
  `dsm-security.exe` (`c80af9f9…`)/`doom.exe` (`36e5a777…`)/`doom1.wad` совпали с `dist`, `/api/bootstrap` — rc8/дефолты,
  `/api/about` — `edition=direct`; релиз `v0.2.10-beta-rc8` опубликован.

## 4. Внешние блокеры
- Аудиодвижок (`Open Audio engine`) — в активной разработке другой сессией;
  не затрагивается; интеграция звука и мини-игры ждёт передачу.
- Оригинальный SVG-заставка владельца не предоставлен в рабочую папку — в
  сборке оригинальная заглушка `assets/credit-splash.svg`.
- Остальные внешние блокеры RC7–RC10 сохраняются (Steam AppID, коммерческий
  сертификат драйвера, живое железо, English EULA/UI).
