# Шкурки Just4Sense Mouse (анимированные скины)

Дата: 2026-12-30. Версия: `0.2.12-beta.3`.

Шкурка — сменное визуальное оформление «как в старом WinAMP»: фоновые
2D/3D-слои, плавные анимации, реакции на геймпад/ввод и звуковая оболочка
Audio Engine. Шкурка — **декларативный пакет** (`skin.json` + инертные
ассеты), а не программа; исполняемого кода, HTML, JS и сетевых запросов в
шкурке нет.

## 1. Формат пакета

ZIP (или папка в `%LOCALAPPDATA%\DualSenseMouse\skins\<id>\`) с файлами в
корне:

- `skin.json` — манифест, строгая схема (`deny_unknown_fields`):
  ```json
  {
    "schema_version": 1,
    "id": "vice-pastel",
    "name": "Vice Pastel · Palms & Neon",
    "version": "1.0.0",
    "author": "Just4Sense",
    "description_ru": "…",
    "description_en": "…",
    "license": "Just4Sense original assets",
    "min_app_version": "0.2.12",
    "palette": {
      "bg": "#1B0F2E", "bg2": "#3A1450", "surface": "#2A1745",
      "accent": "#FF7EB6", "accent2": "#5CE1E6",
      "text": "#FFF1E0", "muted": "#F4C7DE", "glow": "#FF9E7A"
    },
    "layers": [
      { "id": "sky", "kind": "sky", "depth": 0.08, "opacity": 1.0, "speed": 0.35,
        "color_a": "#2B1756", "color_b": "#FF9E7A", "color_c": "#FFD37A" }
    ],
    "reactions": [
      { "trigger": "button-cross", "effect": "glow-pulse", "target": "sun", "strength": 0.85 }
    ],
    "audio": {
      "enabled": true, "ambient": "vice-sunset", "ui": true, "spatial": true,
      "splash": "vice-splash", "power_on": "vice-power-on", "power_off": "vice-power-off", "bpm": 96
    }
  }
  ```
- Ассеты — только `svg`, `png`, `gif`, `webp` (по ссылке `asset` из слоя),
  только в корне пакета, только объявленные в манифесте. SVG проходят
  allowlist-санитайзер, растровые — проверку сигнатуры и размеров.

Лимиты: ZIP ≤ 8 МБ, распакованный пакет ≤ 12 МБ, ≤ 48 файлов, ассет ≤ 3 МБ
(SVG ≤ 1 МБ), ≤ 24 слоёв, ≤ 32 реакций, растр ≤ 16 Мпикс.

### Слои (`layers[].kind`)

`sky`, `sun`, `clouds`, `ocean`, `grid`, `palms`, `image` (ассет), `particles`,
`scanlines`, `vignette`, `aurora`, `glow`. У каждого слоя: `id` (slug),
`depth` (−1..2.5, параллакс), `opacity` (0..1), `speed` (0..4), цвета
`color_a/color_b/color_c` (`#RRGGBB`), опционально `blend` (`normal`, `screen`,
`overlay`, `soft-light`).

### Реакции (`reactions[]`)

- Триггеры: `button-cross|circle|triangle|square|l1|r1|l2|r2|any`,
  `stick-left|right`, `screen-change`, `hover`, `click`, `battery-low`,
  `charging`, `startup`, `power-on`, `power-off`, `ambient`, `idle`.
- Эффекты: `ripple`, `glow-pulse`, `parallax-tilt`, `color-flash`,
  `particle-burst`, `palm-sway`, `screen-shimmer`, `scan-sweep`,
  `neon-flicker`.
- `target` — id слоя (опционально), `strength` — 0..2.

## 2. Встроенная шкурка `vice-pastel` (GTA 6 mood, оригинальная)

«Vice Pastel · Palms & Neon» — оригинальная шкурка Just4Sense в духе
пастельного Майами/synthwave: закатное небо, полосатое солнце, облака,
океан, перспективная неоновая сетка, пальмы (`assets/skins/vice-pastel/palms.svg`), ретро-кабриолет (`cruiser.svg`),
неоновая вывеска (`vice-sign.svg`), частицы, сканлайны и виньетка. Реакции:
рябь/вспышка от кнопок, пульс солнца/вывески, параллакс от стиков,
particle-burst, shimmer при смене экрана, color-flash при power-on/off.
Никакие логотипы/арты/названия Rockstar/GTA не используются — только общее
настроение и собственная графика.

## 2a. Встроенная шкурка `aurora-glass` (PS Pulse, оригинальная)

«Aurora Glass · PS Pulse» — вторая встроенная шкурка Just4Sense в духе
динамических тем PlayStation: полярное сияние (`aurora`), стеклянное ядро
(`orb` — kind `sun`), облака, вращающиеся кольца (`rings`,
`assets/skins/aurora-glass/aurora-orb.svg`, blend `screen`), частицы,
сканлайны и виньетка — 8 слоёв и 12 реакций. Палитра: `#070B1C` / `#101A3A` /
`#5CE1E6` / `#9B8CFF`. Встроена в бинарь (`include_str!`), не удаляется и не
переопределяется импортом.

## 3. Безопасность

- **Нет исполняемого кода:** запрещены `.js/.html/.exe/.dll/.ps1/.bat/...`,
  JSON — строгая схема, лишние поля/файлы отклоняются.
- **ZIP:** запрет абсолютных путей, `..`, `/`/`\`/`:` в именах, папок,
  symlink/hardlink, дубликатов; чтение с лимитом (защита от zip-bomb);
  атомарная установка через временный каталог с откатом.
- **SVG:** allowlist тегов и атрибутов; отклоняются `script`, `foreignObject`,
  `iframe/object/embed`, `on*`, `style`, `javascript:`, `vbscript:`, `data:`,
  внешние `http(s)://`/`//`/`url(...)`, XML DOCTYPE/ENTITY, незакрытые теги;
  выдача только с `Content-Disposition: inline` и CSP
  `default-src 'none'; style-src 'unsafe-inline'; sandbox`, в UI — через
  `<img>`/blob-URL, не inline HTML.
- **Растровые:** проверка сигнатуры PNG/GIF/WebP, размеров (≤ 16 Мпикс) и
  размера файла; внешние ссылки не поддерживаются.
- **Доступ к API:** все `/api/skins/*` требуют bearer-токен; ассеты
  отдаются только после токена и только из валидного пакета/встроенной шкурки;
  path traversal исключён валидацией имён.
- **UI:** фиксированный доверенный рантайм `src/ui/skins.js` не использует
  `eval`/`new Function`; строки манифеста экранируются; `prefers-reduced-motion`
  отключает анимации, вкладка в фоне останавливает частицы/опрос.

## 4. Звуковая оболочка (Audio Engine)

Звук шкурки синтезируется на лету (`src/skins.rs`, `render_skin_sound`), без
обязательных аудиофайлов и без сети:

- `ambient` — 20-секундный бесшовный процедурный эмбиент (пастельные
  аккорды/арпеджио + шум океана), запускается при активной шкурке и включённом
  звуке оболочки;
- `splash` — оригинальный звук заставки (3,6 с: аккорды, арпеджио, колокольчик);
- `power-on` / `power-off` — оригинальные звуки включения/выключения;
- `click`, `hover`, `transition`, `error`, `spatial` — короткие UI-звуки и
  пространственные эффекты (панорама от стика/события, −1..1).

Манифест `audio` выбирает стиль синтеза для активной шкурки
(`sound_style_for` -> `render_skin_sound_styled`):

| стиль | шкурка | длительность |
|-------|--------|--------------|
| `vice-sunset` / `aurora-flow` | `ambient` | 20 с (бесшовный цикл) |
| `vice-splash` / `aurora-splash` | `splash` | 3,6 с / 3,4 с |
| `vice-power-on` / `aurora-power-on` | `power-on` | ~1 с / 1,25 с |
| `vice-power-off` / `aurora-power-off` | `power-off` | ~1 с / 1,05 с |

`aurora-flow` — 4 аккорда по 5 с (арпеджио + стеклянные искры + шумовой
«полярный» фон). `click`, `hover`, `transition`, `error`, `spatial` всегда
используют общую тембровую подложку. Неизвестный стиль отклоняется
валидацией манифеста; в `--dry-run`/QA `POST /api/skins/audio` возвращает
`audio.style`. `audio.enabled=false`, `audio.ui=false`, `audio.spatial=false`
отключают соответствующие группы звуков в UI.

Все звуки 48 кГц stereo, детерминированы, проходят `Limiter::safe_master`;
настройка `app.ui_skin_sounds` (вкл/выкл) и `app.ui_skin` хранятся в
конфиге. API: `POST /api/skins/audio {kind, pan}`,
`GET /api/skins/audio/status`; в `--dry-run`/QA-режиме движок рендерит звук
офлайн (`state: "rendered"`) и не открывает WASAPI (без неожиданных звуков в
автотестах).

- В карточке шкурки также: ползунок **«Громкость оболочки»** (`app.ui_skin_volume`,
  0–100, по умолчанию 60; 60 = номинальный уровень, 0 = тишина) и селектор
  звука для кнопки **«Послушать»** (заставка, включение, выключение, клик,
  переход, ошибка, эмбиент). `POST /api/skins/settings` принимает `sounds`
  и `volume`; `GET /api/skins` отдаёт `skin_volume`.

## 5. API и UI

- `GET /api/skins` — каталог (встроенные `vice-pastel`, `aurora-glass` + установленные, активная,
  `skin_sounds`, статус Workshop-заглушки).
- `GET /api/skins/active` — активный манифест + `asset_base`.
- `POST /api/skins/import` — тело `application/zip`, установка пакета.
- `POST /api/skins/activate {id}` — выбрать шкурку или `default`.
- `POST /api/skins/delete {id}` — удалить установленную (встроенную нельзя).
- `POST /api/skins/settings {sounds, volume}` — звук оболочки вкл/выкл и громкость 0–100.
- `GET /api/skins/asset/<id>/<name>` — байты ассета (с токеном).
- Настройки → Оформление → карточка «Шкурка (анимация)»: выбор, импорт ZIP,
  удаление, «Послушать» (splash), переключатель звука оболочки, мини-палитра.

## 5a. Сборка ZIP для авторов

`powershell -File scripts\build-skin-package.ps1 -SourceDir assets\skins\vice-pastel -OutZip out\vice-pastel.zip`
проверяет имена/типы/лимиты файлов, пакует `skin.json` и ассеты в корень ZIP
и печатает SHA-256. Импорт: `POST /api/skins/import` (`application/zip`) или
кнопка «Импорт ZIP…» в Настройки → Оформление.

## 6. Steam Workshop

См. `docs/STEAM-WORKSHOP.md`. В текущей сборке без Steamworks AppID доступен
локальный импорт ZIP; контур UGC (ISteamUGC, Legal Agreement, обновления,
модерация) задокументирован и готов к подключению при сборке с AppID.
