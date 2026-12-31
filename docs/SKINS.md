# Шкурки Just4Sense Mouse (анимированные скины)

Дата: 2026-12-31. Версия: `0.2.15-beta.1` (Skin API v2; v1 совместим).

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
(SVG ≤ 1 МБ), ≤ 24 слоёв, ≤ 48 реакций, ≤ 48 частиц суммарно, ≤ 3 слоёв с
blur/фильтром, растр ≤ 16 Мпикс, GIF ≤ 240 кадров, ≤ 64 установленных шкурок.


## 1a. Skin API v2 (декларативно, `schema_version: 2`)

Манифест v2 — строгая схема (`deny_unknown_fields` на каждом блоке; неизвестные
поля, код, URL, селекторы, GLSL запрещены). v1-манифесты по-прежнему
принимаются строго (новые поля в v1 запрещены), мигрируют **в памяти** в
нормализованную v2-форму; `skin.json` на диске не переписывается. API отдаёт
`schema_version: 2`, `source_schema` (`1` для мигрированных, `2` для v2) и
`skin_api_version: 2`.

```json
{
  "schema_version": 2,
  "id": "my-skin", "name": "My Skin", "version": "1.0.0",
  "author": "Author", "license": "MIT", "min_app_version": "0.2.14",
  "palette": { "bg": "#101020", "bg2": "#202040", "surface": "#181830",
    "accent": "#FF7EB6", "accent2": "#5CE1E6", "text": "#FFFFFF",
    "muted": "#CCCCCC", "glow": "#FFAA88" },
  "tokens": {
    "radius": { "card": 22, "control": 14, "tile": 20 },
    "density": "comfortable",
    "glass": { "blur": 16, "alpha": 0.62, "saturate": 1.15 },
    "shadow": "soft", "accent_ink": "#0B0E14",
    "focus": { "style": "ring-glow", "width": 2, "offset": 2 },
    "cursor": { "fx": "spotlight", "radius": 120, "opacity": 0.22 }
  },
  "motion": { "pack": "fluid", "speed": 1.0, "easing": "standard",
    "screen_in": "zoom-soft", "tile_focus": "lift-glow", "press": "ripple" },
  "shell": {
    "home": { "layout": "tiles", "hero": "gamepad" },
    "boot": { "preset": "wave-bloom", "duration_ms": 2200, "logo_asset": "boot-mark.svg", "sound": "splash" },
    "splash": { "preset": "ring-pulse", "duration_ms": 1400, "sound": "power-on" },
    "suspend": { "preset": "dim", "duration_ms": 800, "sound": "suspend-down" },
    "resume": { "preset": "brighten", "duration_ms": 900, "sound": "resume-up" }
  },
  "layers": [ { "id": "waves", "kind": "waves", "params": { "bands": 5, "amplitude": 0.32 } } ],
  "reactions": [ { "trigger": "tile-open", "effect": "tile-bounce", "target": "@tiles",
    "strength": 0.8, "duration_ms": 420, "cooldown_ms": 80 } ],
  "audio": { "enabled": true, "ambient": "song-ocean", "ui_pack": "glass",
    "spatial_mode": "pan_filter",
    "hooks": { "confirm": "confirm", "back": "back", "toggle": "toggle" } }
}
```

- **`tokens`** (только числа/перечисления/hex; рантайм пишет CSS-переменные
  под `body.has-skin` и снимает их при teardown): radius 0–32 px; density
  `comfortable|compact`; glass blur 0–18, alpha 0.5–1.0, saturate 0.8–1.4;
  shadow `flat|soft|raised|glow`; focus `ring|ring-glow|bar`, width 2–4,
  offset 0–6; cursor `none|spotlight|ring|trail` (radius 40–240 для fx,
  opacity ≤ 0.35). Контраст `text/bg`, `muted/bg`, `accent_ink/accent` ≥ 4.5:1.
- **`motion`**: pack `calm|snappy|fluid|cinematic|retro|none`, speed 0.5–2.0;
  easing/screen_in/tile_focus/press — только enum. `prefers-reduced-motion`
  принудительно включает `data-motion="none"` (в т.ч. на лету).
- **`shell`**: home `classic|tiles`, hero `gamepad|now-playing|clock|none`;
  boot/splash/suspend/resume preset из allowlist, duration_ms 400–4000,
  опциональные `sound` и `logo_asset` (должен быть объявлен и упакован).
- **`layers`**: к 12 видам v1 добавлены `waves`, `mesh`, `bokeh`, `starfield`,
  `beam`, `orbit`, `horizon`, `grain`; `params` (allowlist): bands 1–12,
  amplitude 0–1, variant `dust|stars|snow|rain|embers|petals`, count 8–48
  (суммарно ≤48), anchor/fit/motion, scale 0.1–4, size 0.1–3, softness 0–1,
  angle ±180.
- **`reactions`**: 45 триггеров (+dpad, l3/r3/create/options/ps/touchpad,
  charging-start/stop, battery-full, connected/disconnected, boot-enter/exit,
  splash-end, suspend, resume, tile-focus/open/close, song-change), 19 эффектов
  (+wave-pulse, orbit-spin, star-twinkle, shockwave, tile-bounce, shine-sweep,
  hue-shift, zoom-pulse, focus-beacon, particle-magnet), псевдо-цели `@shell`,
  `@tiles`, `@active-tile`, `@home-hero`, `@topbar`; duration_ms 120–1500,
  cooldown_ms 0–5000.
- **`audio`**: `ui_pack` (`classic|glass|arcade|organic|mechanical`),
  `spatial_mode` (`pan|pan_filter|pan_reverb`), `hooks` (11 имён →
  allowlist cue, включая `confirm/back/toggle/tile-open/dialog-open/
  suspend-down/resume-up`); `ambient` допускает `song-racer|song-toon|
  song-kitchen|song-ocean` (лупы Song Engine, fallback на 20-с эмбиент);
  `audio.enabled/ui/spatial=false` — жёсткие выключатели. Новые cue-звуки
  детерминированно синтезируются Audio Engine.
- **`/api/live`** дополнен `connected`, `battery.state`
  (`discharging|charging|charged|unknown`) и цифровыми `l2/r2` в `pressed`.
- **Безопасность:** allowlist SVG-тегов/атрибутов, ≤32 анимационных узлов,
  ≤4 фильтров, `stdDeviation` ≤40, `viewBox`/opacity проверяются; GIF
  разбирается по блокам (≤240 кадров, обязательный трейлер); WebP
  VP8/VP8L/VP8X с проверкой размеров и кадров; blocked Windows-имена
  (`con/prn/aux/nul/com1..9/lpt1..9`); `min_app_version` сравнивается с
  версией приложения; bidi/control-символы в метаданных запрещены; квоты
  (≤64 шкурок, ZIP ≤8 МБ, распаковано ≤12 МБ, ≤48 файлов).
- **`POST /api/skins/validate`** — dry-run без записи: принимает ZIP-пакет
  (`application/zip`, проверяет манифест и все ассеты) или сырой `skin.json`
  (`application/json`, проверяет схему без ассетов). Ответ:
  `{ok, valid, dry_run, source_schema, package, assets_checked, assets, id,
  manifest}` или `{ok:false, valid:false, error}`. UI-импорт вызывает validate
  перед установкой.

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
- `POST /api/skins/validate` — dry-run проверка ZIP или `skin.json` (v1→v2
  нормализация, `source_schema`, `assets_checked`, без записи на диск).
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
