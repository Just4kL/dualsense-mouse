# Skin API v2 и Playstation-OS-подобная оболочка (проект)

Дата: 2026-12-31. Статус: **P0 реализован локально (Шаг 6, 0.2.15-beta.1):
`SkinManifest` v1→v2, migration, tokens/motion/shell/audio hooks, `POST /api/skins/validate`,
strict allowlists + security hardening (SVG/GIF/WebP/SVG limits, blocked names,
`min_app_version`, bidi), runtime tokens/motion/hooks/reactions, CDP+unit;
Шаг 7 (0.2.15-beta.2) — PS-оболочка как второй вариант `app.ui_variant`:
home-плитки/hero/виджеты, boot/splash/suspend/resume, FPS-губернатор L0–L3,
`docs/PS-SHELL.md`.**
P1/P2 (WebGL2-рендерер/стекло, материалы, 3-я встроенная шкурка v2) — шаги 8–9 плана;
база формата — `docs/SKINS.md`. Источник: отчёт архитектора роя (PlayStation OS
UX + Skin API v2, 2 субагента).

## 1. Аудит текущего состояния

**Есть:** `schema_version: 1` (строгая схема), 12 видов слоёв, 21 триггер,
9 эффектов, 8 звуковых стилей (`vice-*`, `aurora-*`), 10 видов звуковых
событий, `/api/skins/*`, карточка в Настройки → Оформление, 2 встроенные
шкурки (`vice-pastel`, `aurora-glass`), ZIP/SVG/растровые лимиты, CSP и токен.

**Разрывы:**
- Оболочка не PlayStation-подобная: sidebar/topbar/карточки, нет home-плиток,
  boot-сценария шкурки (только нейтральный `#boot-overlay` и DOOM-splash),
  переходов между темами/power-off/suspend.
- Связь shell ↔ шкурка односторонняя: `app.js`/`electronika.js` не вызывают
  `Skins.fire()/sound()`, нет shell-событий (`boot/splash/tile/song/suspend`).
- Часть деклараций не работает: `button-l2/r2` (нет в `/api/live.pressed`),
  `stick-right` (шлётся только `stick-left`), `charging` (в `/api/live` нет
  `battery.state`), `power-on/off/startup/ambient/idle` не вызываются,
  `parallax-tilt` не обрабатывается, `palm-sway` — заглушка; CSS привязан к
  id `palms/cruiser/sign/rings`; `speed=0` → `calc(14s / 0)`.
- Токены палитры красят только часть контролов; `prefers-reduced-motion` не
  отключает ripple и не слушает смену media-query; нет
  `prefers-reduced-transparency`/`forced-colors`; skins.js дублирует live-канал
  (`/api/live` вместо `/api/stream`); тяжёлые фильтры/blur на всех карточках;
  нет FPS-губернатора; эмбиент синтезируется заново; ambient не глушится при
  скрытии вкладки и может конфликтовать с музыкой Electronika; `power-on/off`
  шлются в обход `audio.enabled=false`.
- Безопасность/валидация: WebP проверяется только по сигнатуре, у GIF нет
  лимита кадров; SVG SMIL/фильтры без лимитов узлов/stdDeviation; проходят
  зарезервированные имена Windows (`con.png`, `nul.svg`); нет квот на число
  шкурок/объём; `min_app_version` не сравнивается с версией приложения.

## 2. Skin API v2 (декларативно, без кода)

Версионирование: `serde_json::Value` → ветка по `schema_version` (`1` →
`SkinManifestV1` → `migrate_v1_to_v2()`, `2` → `SkinManifestV2`, иначе ошибка).
v1-поля остаются строгими (новые поля в v1 запрещены); API отдаёт
нормализованную v2-форму + `source_schema`; исходный `skin.json` не
переписывается. Встроенные шкурки в P0 остаются v1.

```json
{
  "schema_version": 2,
  "tokens": {
    "radius": { "card": 22, "control": 14, "tile": 20 },
    "density": "comfortable",
    "glass": { "blur": 16, "alpha": 0.62, "saturate": 1.15 },
    "shadow": "elevated",
    "accent_ink": "#0B0E14",
    "focus": { "style": "ring-glow", "width": 2, "offset": 2 },
    "cursor": { "fx": "spotlight", "radius": 120, "opacity": 0.22 }
  },
  "motion": { "pack": "fluid", "speed": 1.0, "easing": "standard",
    "screen_in": "zoom-soft", "tile_focus": "lift-glow", "press": "ripple" },
  "shell": {
    "home": { "layout": "tiles", "hero": "gamepad" },
    "boot": { "preset": "wave-bloom", "duration_ms": 2200, "logo_asset": "boot-mark.svg", "sound": "splash" },
    "splash": { "preset": "ring-pulse", "duration_ms": 1400, "sound": "power-on" },
    "suspend": { "preset": "dim", "duration_ms": 260 },
    "resume": { "preset": "brighten", "duration_ms": 380 }
  },
  "layers": [ { "id": "waves", "kind": "waves", "params": { "bands": 5, "amplitude": 0.32 } } ],
  "reactions": [ { "trigger": "tile-open", "effect": "tile-bounce", "target": "@tiles",
    "strength": 0.8, "duration_ms": 420, "cooldown_ms": 80 } ],
  "audio": { "enabled": true, "ambient": "aurora-flow", "ui_pack": "glass",
    "spatial_mode": "pan_filter",
    "hooks": { "confirm": "ui-confirm", "back": "ui-back", "suspend": "suspend-down", "resume": "resume-up" } }
}
```

**Блоки:**
- `tokens` — только числа/перечисления/hex: радиусы 0–32 px, `density`
  (`comfortable|compact`), `glass` (blur 0–18 px, alpha 0.5–0.95, saturate
  0.8–1.4), `shadow` (`flat|soft|raised|glow`), `focus` (2–4 px, offset 0–6),
  `cursor` (только `hover:hover` + `pointer:fine`, `pointer-events:none`,
  opacity ≤ 0.35, системный курсор не скрывается). `accent_ink` и
  `text`/`muted` проверяются на контраст ≥ 4.5:1. Рантайм применяет значения
  в `setProperty` только под `body.has-skin`.
- `motion` — `pack` (`calm|snappy|fluid|cinematic|retro|none`), `speed`
  0.5–2.0, `easing` и переходы — только enum; длительности задаёт пак.
  `prefers-reduced-motion` принудительно включает `none`.
- `shell` — `home.layout` (`classic|tiles`), `hero` из списка; `boot/splash/
  suspend/resume`: `preset` из allowlist (`minimal|wave-bloom|ring-pulse|
  aurora-veil|sunset-bloom|prism`), `duration_ms` 400–4000, опциональный
  `logo_asset` (объявленный, санитайзер), скип всегда доступен; шкурка не
  скрывает и не переставляет обязательные элементы.
- `audio` — один блок: `ui_pack` (`classic|glass|arcade|organic|mechanical`)
  и `hooks` (`hover, focus, click, toggle, confirm, back, error, tile-open,
  tile-close, dialog-open, dialog-close` → cue из allowlist); `ambient` +
  `song-racer|song-toon|song-kitchen|song-ocean` (бесшовные лупы
  `render_song_loop` с кэшем и fallback на 20-с эмбиент); `suspend-down`/
  `resume-up` cue; `spatial_mode` (`pan|pan_filter|pan_reverb`);
  `audio.enabled=false`/`ui=false`/`spatial=false` — жёсткие выключатели,
  включая power-on/off.
- **Новые слои (+8):** `waves`, `mesh`, `bokeh`, `starfield`, `beam`, `orbit`
  (заменяет хардкод `rings`), `horizon`, `grain`; у `particles` — `variant`
  (`dust|stars|snow|rain|embers|petals`) и `count` 8–48; у `image` — `anchor`,
  `scale`, `fit`, `motion` (`none|float|sway|drive|breathe|rotate`).
- **Новые триггеры (+24):** `dpad-up/down/left/right`, `button-l3/r3/create/
  options/ps/touchpad`, `charging-start/stop`, `battery-full`, `connected`,
  `disconnected`, `boot-enter/exit`, `splash-end`, `suspend`, `resume`,
  `tile-focus/open/close`, `song-change` (для этого `/api/live` дополняется
  `battery.state` и цифровыми `l2/r2` в `pressed`; `charging` — алиас).
- **Новые эффекты (+10):** `wave-pulse`, `orbit-spin`, `star-twinkle`,
  `shockwave`, `tile-bounce`, `shine-sweep`, `hue-shift`, `zoom-pulse`,
  `focus-beacon`, `particle-magnet`; `target` — псевдо-цели `@shell`, `@tiles`,
  `@active-tile`, `@home-hero`, `@topbar` (allowlist, без селекторов);
  `duration_ms` 120–1500, `cooldown_ms` 0–5000.
- **Лимиты:** ≤24 слоёв, ≤48 реакций, ≤48 частиц суммарно, ≤3 слоя с
  фильтром/blur, blur ≤18 px, ≤32 анимационных узлов SVG, ≤4 фильтров.

## 3. Playstation-OS-подобная оболочка

**Композиция z-order:** `#fx-under` (обои, 0) → `#skin-stage` (фон шкурки, 0)
→ `.app` (1) → `#skin-cursor` (курсор-эффект, 35) → `#fx-over` (40) →
mode-curtain (55) → onboarding (60) → HUD (70) → toasts (80) → оверлеи (100)
→ DOOM retro-splash (6000). При активной шкурке сезонный `#fx-over` не
запускается; обои — только под полупрозрачными слоями или отключаются.

**Home-плитки:** блок `#home-tiles` в начале существующего `#screen-simple`
(«Главная»): 4–6 плиток — «Геймпад» (статус/заряд), «Аудио» (сейчас играет),
«Электроника», «Профили», «Оформление», «Система»; клик/Enter → существующий
`go(screen)`. Roving tabindex, `aria-current`, цели ≥44 px; ≤760 px —
горизонтальная лента `scroll-snap`; Simple-контент ниже сохраняется.

**Состояния:** `booting → splash → ready → suspending → suspended → resuming →
powering-off`.
- **Boot:** существующий `#boot-overlay` + `#shell-boot-art[data-boot-preset]`,
  WAAPI/CSS-таймлайн; не задерживает `bootLoad()` (fade-out по готовности или
  `duration_ms`); скип кликом/Esc/клавишей; reduced-motion — статичный кадр
  300 мс.
- **Смена шкурки:** power-off (растворение сцены + звук) → кроссфейд/замена
  слоёв → splash-сцена активации (0.8–1.8 с, скип) → power-on.
- **Suspend/resume:** `visibilitychange`/`pagehide` — пауза rAF/CSS-анимаций
  сцены, `ambient-stop`; возврат — fade-in 240 мс и тихий `resume`.
- DOOM retro-splash остаётся отдельным доверенным сценарием.

**Звук оболочки:** приоритеты — power-on/off и splash one-shot; UI-hooks
короткие с rate-limit (hover 140 мс, click 70 мс, transition 160 мс);
ambient — единственный фоновый `LivePlayer`. Autoplay-политика: power-on/splash
допустимы один раз при видимом запуске и `ui_skin_sounds=true`; ambient и
UI-хуки — только после первого жеста в сессии. Выключенный тумблер глушит всё,
кроме `ambient-stop`. Пока играет музыка Electronika/«Аудио» — ambient
приглушается/останавливается (общее состояние в `AudioService`). Кэш буферов
по `(kind, style, pan-bucket)`; `song-*` лупы рендерятся лениво с fallback на
эмбиент. Громкость — мастер-настройки `ui_skin_sounds`/`ui_skin_volume`.

**Влияние шкурки:** токены → CSS-переменные и `data-motion`/`data-shell` на
`html`/`body.has-skin`; motion-пак → классы переходов; `shell` → boot/splash/
home; слои → фон; реакции → эффекты на слои/@-цели; `audio` → звуковой профиль.
Запрещено менять DOM вне allowlist, скрывать критичные кнопки, задавать
селекторы/CSS/шрифты/URL. Ошибка → teardown и откат на `default`. Без
`body.has-skin` тема `default` не меняется.

**Доступность:** reduced-motion → `motion.pack=none`, без частиц/ripple/boot-
звука, живая реакция на смену media-query; reduced-transparency → `glass.alpha=1`,
без `backdrop-filter`; forced-colors → сцена скрыта, системный фокус;
контраст-гард v2-палитры; `:focus-visible` 2–4 px контраст ≥3:1; вспышки
≤3/с с cooldown.

**Производительность (60 FPS):** анимировать только `transform`/`opacity`,
glow без анимации `filter`; `backdrop-filter` только sidebar/topbar и 1–2
hero-карточки; один rAF-планировщик; DPR ≤2 (при площади >2 Мпикс — 1.5/1);
частицы ≤48. Авто-деградация с гистерезисом: среднее >22 мс (60 кадров) → L1
(частицы ×0.5, cursor-glow off); >28 мс → L2 (скрыть particles/bokeh/grain/
aurora, убрать blur карточек); >40 мс или 3 кадра >50 мс → L3 (статичный
фон/палитра). Возврат вверх — не чаще 1 раза в 10 с при среднем <15 мс;
`hardwareConcurrency ≤2`/`saveData` → старт с L1; уровень виден в
`Skins.__test.state()`.

### 3.0 Статус реализации (Шаги 6–7, 0.2.15-beta.1/2 — локально)

- **Токены/движение:** `skins.js` пишет `--sk-*`/`--skin-*` на `<html>` и
  `data-motion*`, `data-density`, `data-cursor-fx`, `data-shell-layout`,
  `data-shell-hero`, `data-source-schema` на `<body>`; teardown снимает всё,
  включая `data-cursor-fx`. Значения проходят `safeHex/safeNum/safeEnum`.
  Контраст-гард ≥4.5 применяется к v2; мигрированные v1 сохраняют палитру.
- **Звук:** `audio.hooks` → UI-cue с rate-limit; autoplay-политика (power-on/
  off/splash — при видимом запуске; ambient/UI — после первого жеста);
  `visibilitychange` шлёт `ambient-stop`; при активной шкуре `#fx-over`
  отключается событием `dsm:skin-change`. `audio.ui_pack`/`spatial_mode`
  валидируются и хранятся как резерв (движок — Шаг 9).
- **PS-оболочка (Шаг 7):** `app.ui_variant = classic|playstation` (дефолт
  `classic`), `ps-shell.js`/`ps-shell.css` под
  `body[data-ui-variant="playstation"]`; реальные узлы `#home-hero`,
  `#home-tiles` (6 плиток), `#home-widgets`; псевдо-цели `@tiles`,
  `@active-tile`, `@home-hero` находят их; `shell.boot/splash.preset` →
  `data-boot-preset`/`data-splash-preset`; `shell.home.hero` →
  `data-shell-hero`; события `boot-enter/exit`, `splash-end`, `tile-open/close`,
  `tile-focus`, `screen-change`, `suspend`, `resume`, `song-change` уходят в
  `Skins.fire`/`Skins.playHook`. Boot/splash — отдельные оверлеи `#shell-boot`/
  `#shell-splash` поверх приложения (существующий `#boot-overlay` classic не
  изменён); скип кликом/Esc/Enter/Space, reduced-motion 300 мс; смена
  шкурки/варианта — power-off → splash → ready.
- **FPS-губернатор:** L0–L3 (пороги 22/28/40 мс, 3×>50 мс, возврат <15 мс не
  чаще 10 с, старт L1 при `cores ≤2`/`saveData`, DPR ≤2); `data-perf-level` на
  `body`; LOD-правила для PS-слоёв и `#skin-stage` под PS-вариантом; в classic
  атрибута и rAF нет. Единый rAF-планировщик сцены (частицы + визуализатор) —
  Шаг 9.
- **A11y:** `:focus-visible` от `--sk-focus-*`, reduced-motion (в т.ч. живая
  смена media-query), reduced-transparency и forced-colors (CSS для PS и
  `skins.css` для `body.has-skin`); `data-shell-hero="none"` скрывает hero.
- **Шаги 8–9 (0.2.15-beta.3/4, локально):** `scene` v3 + доверенный
  `src/ui/skins-renderer.js` (WebGL2 → WebGL1 → Canvas2D-lite → CSS-фолбэк,
  фиксированные шейдеры, 11 типов узлов, 17 материалов, таймлайны/реакции,
  контекст-лост, reduced-motion статичный кадр) и встроенная тема
  `liquid-glass` на `vector3d`; `audio_reactive` + `/api/audio/visualizer`
  (синтетическая огибающая `low/mid/high/energy`) + `setEnergy`; LOD
  губернатора связан с `SkinRenderer.setLod`; см. `docs/SKINS-V3-SCENE.md`.
- **Ещё не реализовано:** полноценные пост-проходы bloom/DOF/SDF-преломления
  и вершинный path-morph, пружинные драйверы, курсорный слой `#skin-cursor`,
  live-превью в карточке, `-Dpr`/`-CpuThrottle`/lifecycle в `cdp-eval.ps1`.

### 3a. Дальше v2: `vector3d`-сцена и стеклянные темы iOS-like

Токены/`glass`/motion/shell v2 — это CSS-уровень (blur, полупрозрачность,
переходы), но для PlayStation-подобных UX-тем и **стеклянных тем в духе iOS
(Liquid Glass)** нужен отдельный рендерер: см. `docs/JUST4SENSE-OS.md`
(2D + псевдо-3D векторная `scene` v3, `glass_liquid`/`glass_tinted`,
squircle-геометрия, преломление/блики/rim-light, встроенная тема «Liquid
Glass», Just4Sense OS-оболочка). `tokens.glass` из v2 остаётся CSS-фолбэком
для v1/v2-шкурок и оболочки без WebGL.

## 4. Этапы и QA

| Этап | Содержание | Критерий выхода |
|---|---|---|
| **P0** | `SkinManifestV1/V2` + миграция + валидация tokens/motion/shell/audio hooks; `applyTokens`/`data-motion`; шина `DSMShell` (boot/tile/focus/screen/song) + починка мёртвых триггеров и `/api/live`; `#home-tiles` в Simple; skin-boot + скип; политика звука, стоп ambient при hidden, ducking с Electronika; закрытие дыр WebP/GIF/SVG/зарезерв. имён; reduced-motion/forced-colors; unit+CDP. Встроенные шкурки не трогаем. | v1-тесты и `default` зелёные; v2 импорт/активация; негативы отклоняются |
| **P1** | 8 новых kind + параметры particles/image, снятие хардкода id; 10 эффектов и 24 триггера; `ui_pack`/`hooks`/`spatial_mode`/suspend-resume + `song-*` эмбиент с кэшем; курсор-слой; токены на все контролы; FPS-губернатор; 3-я встроенная шкурка на v2; карточка с превью/тегами; `docs/SKINS.md`, сборщик ZIP | 60 FPS + деградация; 1440×900 и 390×844 без overflow; v2-шкурка проходит CDP-цикл |
| **P2** | `POST /api/skins/validate` (dry-run), live-превью/редактор, перевод встроенных на v2, `publish-skin-workshop.ps1` при AppID, опциональная подпись/квоты, авторский стартер | Автор видит ошибки до установки; Workshop и подпись не ломают offline-импорт |

**QA/CDP:** расширить `tests/qa/cdp-eval.ps1` (`-Media`, `-Dpr`, `-CpuThrottle`,
`-Touch`, `Page.setWebLifecycleState`). Сценарии: boot/skip; home-плитки
1440×900 и 390×844 (overflow ≤1 px, цели ≥44 px, roving tabindex, `go()`);
тиринг токенов (переменные/data-атрибуты удаляются после `default`);
reduced-motion (нет анимаций/частиц, boot ≤400 мс, нет ambient/splash, смена
на лету); reduced-transparency/forced-colors; звук (до жеста нет ambient,
после клика `confirm`, выключение тумблера → `ambient-stop`, hidden → stopped,
dry-run `ui-confirm/suspend-down/resume-up/song-ocean` → `rendered`); реакции
через `DSM_TEST_HOOKS=1` (dpad/l3/touch/l2/r2/зарядка, `stick-right`); перф
(DPR=3 → canvas ≤ innerWidth×2; throttle ×6 → уровень губернатора растёт;
frozen → rAF не тикает); EN/RU и скриншоты.

**Безопасность:** per-tag allowlist SVG-атрибутов, лимиты SMIL/фильтров/
`stdDeviation`/`viewBox`; парсинг размеров и кадров WebP (VP8/VP8L/VP8X) и GIF;
blocked-list `con, prn, aux, nul, com1..9, lpt1..9`; квоты на число шкурок и
объём; политика обновления по `id` (версия/подтверждение), очистка `.old-*`;
только типизированные значения и enum (никаких строк в `setProperty`/
`innerHTML`), `textContent`/`esc()`, запрет bidi/форматных Unicode в
метаданных; SVG только blob в `<img>`, CSP не ослаблять; звук — после жеста,
`ambient-stop` при hidden/pagehide, лимиты полифонии/громкости; `min_app_version`
реально проверяется; старый клиент отклоняет v2 целиком (fail-closed).
