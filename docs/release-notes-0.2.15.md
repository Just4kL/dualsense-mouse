# Just4Sense Mouse 0.2.15

**Финальный beta-релиз 0.2.15: Skin API v2/v3, PS-оболочка как второй вариант
UI и Just4Sense OS-рендерер сцены.** Промежуточные шаги 0.2.15-beta.1…4
разрабатывались локально и не публиковались на GitHub — этот релиз содержит
весь накопленный список изменений.

## Skin API v2 — токены, движение, оболочка, звук

- Манифест `schema_version: 2`: `tokens` (radius/density/glass/shadow/
  accent_ink/focus/cursor, контраст ≥4.5), `motion` (pack/speed/easing/
  screen_in/tile_focus/press), `shell` (home/boot/splash/suspend/resume,
  пресеты, `logo_asset`, звуки), `audio` (`ui_pack`, `spatial_mode`, `hooks`,
  `song-*` ambient).
- 8 новых `layers[].kind` + `params` (particles ≤48, один слой particles,
  фильтры ≤3), 10 новых эффектов, 24 новых триггера, псевдо-цели
  `@shell/@tiles/@active-tile/@home-hero/@topbar`, `duration_ms`/`cooldown_ms`.
- v1-шкурки читаются строго и мигрируют в памяти (`source_schema: 1`,
  исходный `skin.json` не переписывается); контраст-гард применяется к v2/v3.
- `POST /api/skins/validate` — dry-run JSON/ZIP без установки; безопасность:
  allowlist SVG-атрибутов и лимиты SMIL/фильтров, GIF ≤240 кадров, WebP
  VP8/VP8L/VP8X, blocked Windows-имена, `min_app_version`, bidi-фильтр, квоты.
- Рантайм `skins.js`: токены → CSS-переменные и `data-motion*/data-shell-*`,
  звуковые хуки с rate-limit и autoplay-политикой (ambient только после первого
  жеста, `ambient-stop` при скрытии вкладки), live-триггеры (`/api/live`:
  `connected`, `battery.state`, цифровые `l2/r2`); при активной шкурке
  сезонный `#fx-over` отключается.

## PS-оболочка — второй вариант UI (classic остаётся по умолчанию)

- `app.ui_variant`: `classic` (лёгкая прежняя оболочка, по умолчанию, без
  изменений) и `playstation`. Переключатель — «Настройки → Оформление»
  (`#sys-ui-variant-card`) и «Главная» (`#simple-ui-variant`).
- `ps-shell.js` + `ps-shell.css` (все правила под
  `body[data-ui-variant="playstation"]`): `#home-hero`, 6 home-плиток
  `#home-tiles` → существующий `go(screen)` (roving tabindex, `aria-current`,
  цели ≥44 px, ≤760 px — горизонтальная scroll-snap-лента), виджеты
  (геймпад/сейчас играет/профиль), Canvas2D-визуализатор.
- Shell state machine `booting → splash → ready → suspending → suspended →
  resuming → powering-off`: `#shell-boot`/`#shell-splash`, пресеты шкурок v2
  (`wave-bloom`, `ring-pulse`, …), скип клик/Esc/Enter/Space, reduced-motion
  статичный кадр 300 мс, `visibilitychange`/`pagehide`, `powering-off` при
  смене варианта; события уходят в `Skins.fire`/`Skins.playHook`.
- FPS-губернатор L0–L3: пороги 22/28/40 мс, 3 подряд кадра >50 мс, возврат
  при среднем <15 мс не чаще раза в 10 с, старт L1 при `cores ≤2`/`saveData`,
  DPR ≤2; `data-perf-level` виден в `PSShell.__test` и `Skins.__test`;
  LOD связан с `SkinRenderer.setLod`.
- Доступность: `:focus-visible`, reduced-motion, reduced-transparency,
  forced-colors; RU/EN (словарь `i18n-en.js`); адаптив 1440×900 и 390×844 без
  горизонтального overflow.

## Skin API v3 `scene` и доверенный рендерер

- `schema_version: 3`: `renderer: "css"|"vector3d"` + декларативная `scene`:
  камера (fov/position/target/parallax/drift/DOF/fog), ≤64 узлов 11 типов
  (`gradient`, `rect`, `circle`, `ring`, `line`, `polygon`, `path`, `image`,
  `particles3d`, `group`, `light`), ≤8 материалов 17 типов, ≤16 таймлайнов
  (≤8 треков ×≤32 ключа), реакции сцены (10 эффектов), `audio_reactive`.
- Лимиты и безопасность: `path d` ≤16 КБ/≤256 команд (allowlist символов),
  частицы ≤128, никаких GLSL/JS/HTML/URL, неизвестные поля отклоняются;
  v1/v2-формат не изменён.
- `src/ui/skins-renderer.js` (`window.SkinRenderer`): WebGL2 → WebGL1 →
  Canvas2D-lite → CSS-фолбэк; фиксированные встроенные шейдеры, CPU-проекция
  сцены, таймлайны/реакции, `setLod`/`setPaused`/`setEnergy`/`fire`,
  обработка `webglcontextlost`, reduced-motion статичный кадр; `skins.js`
  монтирует/освобождает рендерер и отдаёт `rendererState` в `__test.state()`.
- Встроенная тема **`liquid-glass`** («Just4Sense OS · Liquid Glass») на
  `vector3d`; встроенные `vice-pastel`/`aurora-glass` не изменены.
- Материалы и audio-reactive: `glass_liquid`/`glass_tinted`/`glass_frosted`/
  `glass_clear`, `gradient_mesh`, `water`, `hologram`, `grain`/`crt`/
  `blur_layer`; `GET /api/audio/visualizer` (`dsm.audio.visualizer.v1`,
  огибающая `low/mid/high/energy`, `synthetic: true`) + `setEnergy`.

## Документация

- `docs/SKINS.md`, `docs/SKINS-V2.md`, `docs/SKINS-V3-SCENE.md`,
  `docs/PS-SHELL.md`, `docs/PLAN-0.2.15-BETA.md`,
  `docs/CHANGELOG-0.2.15-NOTES.md`, `docs/UPDATES.md`, `README.md`.

## Проверки и состав релиза

- `cargo test --workspace --locked` — **783 passed, 0 failed, 5 ignored**.
- `tests/qa/suite-artifacts.ps1` — **27/27 PASS** (подписанные EXE, MSI,
  portable zip, `update-manifest.json` + `.sig`, `SHA256SUMS.txt`).
- `tests/qa/suite-web-ui.ps1` — **282/282 PASS** (включая новые проверки
  Skin API v2/v3, PS-оболочки, сцены/рендерера, `/api/audio/visualizer`).
- `quietloop quick` — **PASS** (`stt` 45/45, `reporter` 13/13, `buttons`
  10/10, `unit` 5/5 suites; `RESULT: PASS`).
- Состав: `DualSenseMouse.exe` + `.sig`, `dsm-security.exe` + `.sig`, MSI
  `DualSenseMouse-0.2.15-x64.msi`, portable
  `DualSenseMouse-0.2.15-win64.zip`, `swipe-keypad-0.3.2.zip`,
  `stt-0.2.7.zip`, `update-manifest.json` + `.sig`, `SHA256SUMS.txt`.
  **Без DOOM и без HID-драйвера** (драйвер — ветка `extensions/driver`).

## Ограничения

- Рендерер v3 использует фиксированные встроенные шейдеры и CPU-проекцию:
  bloom/DOF/SDF-преломление и вершинный path-morph пока аппроксимированы;
  Canvas2D-lite рисует упрощённые формы; контекст-лост откатывает на CSS.
- `audio_reactive` использует синтетическую огибающую, а не FFT.
- Полный список ограничений — в `README.md` и `docs/SKINS-V3-SCENE.md`.
