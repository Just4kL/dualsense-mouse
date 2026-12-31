# 0.2.15 — заметки по шагам (черновик к финальному релизу)

Краткая сводка для итогового CHANGELOG NOTES; полный текст релиза — на Шаге 10.
Промежуточные шаги не публикуются на GitHub (см. `docs/PLAN-0.2.15-BETA.md`).

## Шаг 6 — Skin API v2 (0.2.15-beta.1)

- Манифест `schema_version: 2`: `tokens`, `motion`, `shell`, `audio`
  (`ui_pack`, `spatial_mode`, `hooks`), 8 новых видов слоёв, 10 эффектов,
  24 новых триггера, псевдо-цели `@shell/@tiles/@active-tile/@home-hero/@topbar`;
  v1 читается строго и мигрирует в памяти (`source_schema`, исходный
  `skin.json` не переписывается). WCAG-контраст применяется к новым v2.
- `POST /api/skins/validate` (dry-run JSON/ZIP) и безопасность: allowlist
  SVG-атрибутов, лимиты анимаций/фильтров/`stdDeviation`, GIF ≤240 кадров,
  WebP VP8/VP8L/VP8X, blocked Windows-имена, `min_app_version`, bidi-фильтр,
  квоты; один слой particles.
- Рантайм `skins.js`: токены → CSS-переменные и `data-motion*/data-shell-*`,
  звуковые хуки с rate-limit и autoplay-политикой (gesture/visible,
  `ambient-stop` при скрытой вкладке), реакции с `duration_ms`/`cooldown_ms`,
  live-триггеры (`/api/live`: `connected`, `battery.state`, цифровые `l2/r2`).
- Проверки: unit 11, 5 новых web-ui/CDP-проверок; встроенные шкурки не изменены.

## Шаг 7 — PS-оболочка как второй вариант UI (0.2.15-beta.2)

- `app.ui_variant`: `classic` (по умолчанию, прежняя лёгкая оболочка) и
  `playstation` — PS-подобная; strict enum, переключатель в «Настройки →
  Оформление» и на «Главной»; classic не изменён и остаётся по умолчанию.
- PS-вариант (`ps-shell.js` + `ps-shell.css`, всё под
  `body[data-ui-variant="playstation"]`): hero, 6 home-плиток (`#home-tiles` →
  `go(screen)`, roving tabindex, `aria-current`, цели ≥44 px, на ≤760 px —
  scroll-snap-лента), виджеты (геймпад/сейчас играет/профиль), Canvas2D-
  визуализатор, boot/splash/suspend/resume-сцены (пресеты шкурок v2, скип
  клик/Esc/клавиша, reduced-motion 300 мс), интеграция токенов/событий
  `Skins.fire`/`playHook`.
- FPS-губернатор L0–L3 (пороги 22/28/40 мс, 3×>50 мс, гистерезис 10 с,
  DPR ≤2, LOD-правила для PS-слоёв и `#skin-stage` под PS-вариантом);
  `data-perf-level` виден в `PSShell.__test` и `Skins.__test`.
- A11y: `:focus-visible`, reduced-motion/reduced-transparency/forced-colors,
  RU/EN (словарь `i18n-en.js`), адаптив 1440×900 и 390×844 без overflow;
  сезонный `#fx-over` отключается при активной шкурке.
- Проверки: unit (включая `ps_shell_assets_are_embedded_and_scoped`),
  web-ui/CDP-сценарии плиток/навигации/EN/boot+skip/sleep+wake/губернатора,
  390×844 scroll-snap, reduced-motion; новый `docs/PS-SHELL.md`.

## Шаг 8 — Skin API v3 `scene` и trusted vector3d-рендерер (0.2.15-beta.3)

- `schema_version: 3`: `renderer: "css"|"vector3d"` + декларативная `scene`
  (камера/параллакс/DOF/fog, ≤64 узлов 11 типов, ≤8 материалов 17 типов,
  ≤16 таймлайнов, реакции сцены, `audio_reactive`); строгий allowlist без
  GLSL/JS/URL, лимиты `path d` ≤16 КБ/≤256 команд, частицы ≤128; v1/v2
  формат не изменён.
- `src/ui/skins-renderer.js` (`window.SkinRenderer`): WebGL2 → WebGL1 →
  Canvas2D-lite → CSS-фолбэк, фиксированные встроенные шейдеры, CPU-проекция
  сцены, градиенты/примитивы/path/изображения/частицы, материалы включая
  `glass_*`/`neon`/`water`/`gradient_mesh`, `setLod`/`setPaused`/`setEnergy`/
  `fire`, контекст-лост и reduced-motion статичный кадр.
- Встроенная тема `liquid-glass` («Just4Sense OS · Liquid Glass») на
  `vector3d`; каталог/validate/activate и `Skins.__test.state()` дополнены
  (`renderer`, `rendererState`, `sceneMounted`, `rendererError`).
- Проверки: unit валидации v3/негативов и встроенной темы, web-ui/CDP
  `skins_v3_scene_schema_validate_and_static`,
  `edge_cdp_0215_skins_v3_scene_renderer_webgl_fallback`,
  `edge_cdp_0215_skins_v3_scene_reduced_motion_static`; новый
  `docs/SKINS-V3-SCENE.md`.

## Шаг 9 — материалы, P1-оболочка и стабилизация (0.2.15-beta.4)

- Материалы сцены P1 в allowlist и рендерере: `glass_liquid`/`glass_tinted`/
  `glass_frosted`/`glass_clear` (тонированное стекло, кант, блик),
  `gradient_mesh`, `water`, `hologram`, `grain`/`crt`/`blur_layer`, `neon`/
  `emissive`; аппроксимации без пользовательского GLSL.
- Audio-reactive: `scene.audio_reactive` (bands/targets), `setEnergy`,
  `GET /api/audio/visualizer` (`dsm.audio.visualizer.v1`: `playing`,
  `bands.low/mid/high`, `energy`, `synthetic: true`); оболочка/скины
  используют огибающую; LOD-губернатор связан с `SkinRenderer.setLod`.
- Встроенная тема `liquid-glass` на `vector3d`; v1/v2-темы и формат не
  изменены; аудит безопасности сцены (allowlist, лимиты, CSP, без eval/GLSL/
  URL), обновлены `docs/SKINS-V3-SCENE.md` и `docs/PLAN-0.2.15-BETA.md`.
