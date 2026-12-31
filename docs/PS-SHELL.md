# PS-оболочка — второй вариант UI (classic сохраняется)

Дата: 2027-01-01. Версия: `0.2.15-beta.2` (Шаг 7, локально без публикации).
Статус: реализовано локально; `classic` остаётся оболочкой по умолчанию.
Связанные документы: `docs/SKINS-V2.md` (§3), `docs/SKINS.md`,
`docs/PLAN-0.2.15-BETA.md`.

## 1. Назначение и границы

В одном бинаре два варианта интерфейса:

- **`classic`** (по умолчанию) — прежняя лёгкая и быстрая оболочка; её DOM,
  разметка, CSS-файлы `style.css`/`skins.css` и сценарии `go()` не изменены.
- **`playstation`** — PlayStation-подобная оболочка: домашние плитки, hero и
  виджеты, Canvas2D-визуализатор, boot/splash-сцены, плавные переходы экранов,
  интеграция токенов/событий шкурок v2 и FPS-губернатор L0–L3.

PS-вариант **аддитивен**: он не заменяет экраны `#screen-*` и не меняет
классический контент «Главной» (`.simple-col-main` / `.simple-col-side` остаются
ниже домашнего блока). Шкурки v1/v2, i18n, Electronika, аудио и онбординг общие
для обоих вариантов.

## 2. Включение: `app.ui_variant`

- Поле модели: `AppSettings.ui_variant: UiVariant` (`src/model.rs`), значения
  `"classic"` (дефолт) и `"playstation"`; неизвестное значение отвергается
  десериализацией (fail-closed), старые конфиги без поля получают `classic`
  (тест `app_ui_variant_is_additive_and_defaults_to_classic`).
- Схема конфига не меняется (`SCHEMA_VERSION = 11`), поле аддитивное;
  сохраняется обычным `PUT /api/config`.
- Переключатель в UI:
  - «Настройки → Оформление»: карточка `#sys-ui-variant-card` с группой
    `[data-shell-variant="classic|playstation"]`;
  - «Главная» (`.simple-extra`): селект `#simple-ui-variant`
    (`data-simple-ui-variant="1"`).
- При применении варианта `app.js` выставляет `body[data-ui-variant]`
  (`classic|playstation`), синхронизирует контролы, вызывает
  `window.PSShell.setVariant(v)`; до ответа `/api/bootstrap` вариант берётся из
  `localStorage['dsm-ui-variant']` (без мигания разметки).
- В варианте `playstation` навигация `go(screen)` не ограничивается режимом
  Simple/Advanced (`ensureScreenAllowed()` не редиректит), пункт «Главная»
  остаётся видимым в сайдбаре; в classic поведение `go()` прежнее.

## 3. Два варианта: различия

| Элемент | `classic` | `playstation` |
|---|---|---|
| `body[data-ui-variant]` | `classic` | `playstation` |
| CSS | `style.css`, `electronika.css`, `skins.css` | + `ps-shell.css` (все правила с префиксом `body[data-ui-variant="playstation"]`) |
| `#ps-home` | пустой, `hidden` | hero, `#home-tiles`, `#home-widgets`, `#home-visualizer` |
| `#screen-simple` | как раньше | `#ps-home` + прежний Simple-контент ниже |
| `#nav [data-nav="simple"]` | скрыт в Advanced | всегда видим |
| boot/splash | `#boot-overlay` + онбординг | + `#shell-boot` / `#shell-splash` (`z-index:105`) |
| `#fx-over` при шкуре | выключен при `body.has-skin` | так же (событие `dsm:skin-change`) |
| FPS-губернатор | отсутствует | `data-perf-level="L0..L3"` на `body` |

`ps-shell.css` не трогает `#retro-splash`, `.onboarding`, `#auth-overlay`,
`#mode-curtain`, `#skin-stage` (кроме LOD-правил под PS-вариантом). Проверка
скоупа встроена в `suite-web-ui.ps1` (`ps_shell_static_assets_scoping_and_docs`).

## 4. Home-плитки и hero

- Контейнер `#home-tiles` (`role="group"`, `aria-label="Разделы"`) — внутри
  `#ps-home`, который вставляется первым ребёнком `.simple-wrap` в
  `#screen-simple` (в classic остаётся `hidden` и пустым). Порядок
  `.simple-col-main > section` не меняется.
- 6 плиток (`data-home-tile` → существующий `go(screen)`):
  `gamepad` (Геймпад), `audio` (Аудио), `electronika` (Электроника),
  `profiles` (Профили), `look` (Оформление → `go('system')` с `sysTab='look'`),
  `system` (Система).
- Доступность: нативные `<button>`, roving tabindex (`0` у активной, `-1` у
  остальных), `aria-current="page"` и `.is-active` у активной, навигация
  стрелками/Home/End/Enter/Space; цель ≥44 px (фактически ≥108×144 px).
- Адаптив: 1440×900 — 6 колонок; ≤1319 px — 3 колонки; ≤760 px — горизонтальная
  лента `scroll-snap-type: x mandatory` (`grid-auto-flow: column`,
  `grid-auto-columns: minmax(144px, 58%)`), без горизонтального overflow
  страницы (проверено CDP 390×844: `scrollWidth=390`).
- `#home-hero` (`aria-label` «Обзор»): приветствие по времени суток, часы,
  дата, блок «Сейчас играет» (снимок `state.audio`/`state.music`), декоративные
  орбы (отключаются на L2/L3, reduced-motion и forced-colors).
- Виджеты `#home-widgets`: геймпад (связь/заряд из `state.display`), «Сейчас
  играет», профиль, `#home-visualizer` с `<canvas id="ps-visualizer">`.

## 5. Визуализатор

- Canvas2D, 26/18/12 полос на L0/L1/L2 (L3 — статичный кадр/скрыт), цвета из
  `--skin-accent`/`--skin-accent2` (fallback — палитра темы), DPR ≤2
  (площадь >2 Мпикс → ≤1.5, L2 → 1).
- Один rAF на PS-оболочку; тикает только на `simple` при видимой вкладке и
  фазе `ready`/`resuming`; при `prefers-reduced-motion` рисует один статичный
  кадр и не анимируется.
- Честно: серверного FFT/спектра нет, визуализатор — синтетическая
  «энергия» (активнее, когда играет музыка/аудио) от Canvas2D; реальный
  audio-reactive визуализатор и WebGL2-сцена — Шаги 8–9.

## 6. Shell state machine

Состояния (`window.PSShell.__test.state().phase`):
`classic` (в classic) → `ready` → `booting` → `splash` → `ready` →
`suspending` → `suspended` → `resuming` → `ready`; при смене варианта
`powering-off` → `splash` → `ready`.

| Переход | Кто запускает | Звук/события |
|---|---|---|
| `booting` | `bootLoad(true)` после онбординга/проверки (или переключение на PS) | `Skins.fire('boot-enter')`, `playHook('power-on')` |
| `splash` | таймер boot (`duration_ms` из `shell.boot`, кламп 80–4000, дефолт 1200; reduced-motion 300) | `#shell-splash`, `data-splash-preset` |
| `ready` | конец splash или скип | `Skins.fire('splash-end')`, `Skins.fire('boot-exit')` при пропуске boot |
| `suspending/suspended` | `visibilitychange → hidden`, `pagehide`, `PSShell.sleep()` | `Skins.fire('suspend')`, `playHook('back','suspend-down')`, остановка rAF/таймера |
| `resuming/ready` | `visibilitychange → visible`, `PSShell.wake()` (240 мс; reduced-motion 0) | `Skins.fire('resume')`, `playHook('resume','resume-up')` |
| `powering-off` | переключение PS → classic/PS заново при `bootedOnce` | `playHook('power-off')`, затем splash |

- Boot-сцена: оверлеи `#shell-boot` / `#shell-splash` создаются в `body`
  (`role="status"`, `aria-live="polite"`), `#shell-boot-art[data-boot-preset]`
  поддерживает allowlist пресетов шкурки v2:
  `minimal | wave-bloom | ring-pulse | aurora-veil | sunset-bloom | prism`.
- Скип: клик по оверлею/`#shell-boot-skip`, `Escape`, `Enter`, `Space`;
  `PSShell.skipBoot()`; онбординг-проверка при этом не пропускается.
- Boot не задерживает `bootLoad()`/онбординг: оверлей живёт поверх, пока
  приложение загружается; при `#onboarding` PS boot не запускается до
  завершения/пропуска онбординга.
- `visibilitychange`/`pagehide` не ломают classic (ветки выходят сразу при
  `variant !== 'playstation'`); DOOM retro-splash (`#retro-splash`, z=6000)
  остаётся отдельным доверенным сценарием.

## 7. Интеграция со шкурками v2

- Токены v2 (`--sk-radius-card|control|tile`, `--sk-density`,
  `--sk-glass-*`, `--sk-focus-width|offset`, `--sk-motion-speed`, `--sk-shadow`)
  используются PS-поверхностями; при снятии шкурки CSS-переменные и
  `data-motion*/data-shell-*` очищаются `skins.js` (teardown), PS-оболочка
  остаётся рабочей.
- `shell.boot/splash.preset` → `#shell-boot-art[data-boot-preset]` /
  `#shell-splash-art[data-splash-preset]`; `shell.home.hero` →
  `data-shell-hero` (`clock` скрывает now-playing, `none` скрывает hero).
- События PS-оболочки уходят в `Skins.fire(trigger)` и `Skins.hook/playHook`:
  `tile-focus`, `tile-open`, `tile-close`, `screen-change`, `boot-enter`,
  `boot-exit`, `splash-end`, `suspend`, `resume`, `song-change`; псевдо-цели
  `@tiles` (`#home-tiles`), `@active-tile`, `@home-hero` теперь находят реальные
  узлы. Автоплей-политика звука: `power-on/off/splash` — один раз при видимом
  запуске; ambient/UI-хуки — только после первого жеста; при скрытой вкладке
  отправляется `ambient-stop`.
- Сезонный `#fx-over` при активной шкуре не запускается (событие
  `dsm:skin-change` из `skins.js`).

## 8. FPS-губернатор L0–L3

- Окно 60 кадров rAF; пороги: среднее >22 мс → L1, >28 мс → L2, >40 мс или
  3 подряд кадра >50 мс → L3; возврат вверх — по одному уровню, при среднем
  <15 мс и не чаще 1 раза в 10 с (после любого перехода окно сбрасывается).
- Старт: `hardwareConcurrency ≤ 2` или `navigator.connection.saveData` → L1.
- LOD (только под `body[data-ui-variant="playstation"]`):
  - L1 — без анимации орбов, DPR ≤1.5 при площади >2 Мпикс;
  - L2 — скрыты орбы/фон boot, `backdrop-filter: none` у карточек и PS-
    поверхностей, скрыты particles/bokeh/grain/aurora шкурки в `#skin-stage`,
    визуализатор 12 полос, DPR ≤1;
  - L3 — статичная сцена (слои шкурки, частицы и визуализатор скрыты,
    анимации/переходы выключены).
- Уровень пишется в `body[data-perf-level="L0..L3"]` и виден в
  `PSShell.__test.state().perfLevel` и `Skins.__test.state().perfLevel`.
- Детерминированные тесты: `PSShell.__test.resetGovernor()`,
  `simulateFrames(dtMs, count)`; в classic атрибут отсутствует, rAF не
  запускается. Губернатор PS-оболочки управляет визуализатором/PS-слоями; rAF
  частиц `skins.js` остаётся отдельным (единый планировщик сцены — Шаг 9).

## 9. Доступность и локализация

- `:focus-visible`: `outline` от `--sk-focus-width`/`--sk-focus-offset`
  (fallback 2px/2px) с контрастным кольцом `--focus-ring`; цели ≥44 px.
- `prefers-reduced-motion: reduce`: boot/splash 300 мс, переходы/анимации
  выключены (`transitionDuration: 0s`, `animationName: none`), визуализатор —
  статичный кадр, смена media-query на лету обрабатывается.
- `prefers-reduced-transparency: reduce`: `backdrop-filter: none` и
  непрозрачные поверхности (с учётом `--skin-surface` при активной шкурке).
- `forced-colors: active`: поверхности `Canvas/CanvasText`, активная плитка
  `Highlight`, декор (орбы, canvas, арт boot) скрыт, системный фокус.
- RU/EN: все статические строки добавлены в `src/ui/i18n-en.js`, динамические
  формируются через `t(ru, en)`/`isEn()`; переключение языка пересобирает
  плитки/виджеты и подписи оверлеев (EN-проверка: 0 кириллицы в `#ps-home` и
  `.shell-overlay`).

## 10. API и конфиг

- `config.app.ui_variant`: `classic|playstation` (дефолт `classic`, строгий
  enum; `PUT /api/config` с `"xbox"` → HTTP 400).
- `GET /api/bootstrap` отдаёт поле в `config.app`; `PUT /api/config`
  roundtrip-ит его.
- `/api/live` (Шаг 6): `connected`, `battery.state`
  (`discharging|charging|charged|unknown`), цифровые `l2/r2` в `pressed`.
- JS API: `window.PSShell` — `setVariant`, `onVariantSwitch`, `onBootReady`,
  `onScreenChange`, `onSimpleRendered`, `onLangChange`, `onA11yChange`,
  `replayBoot`, `skipBoot`, `sleep`, `wake`, `emit`, `__test.state()`,
  `__test.simulateFrames`, `__test.resetGovernor`.
  `window.DSMApp` — `go`, `ensureAllowed`, `state`, `uiVariant`.

## 11. Адаптив 1440×900 / 390×844

- 1440×900: hero/виджеты на всю ширину контента, `#home-tiles` 6 колонок
  (≈180×112 px), `scrollWidth ≤ innerWidth + 1` (проверено CDP).
- 390×844: `#home-hero` в одну колонку, виджеты 2 колонки, плитки —
  горизонтальная лента со snap, `scrollWidth = 390`, `#home-tiles`
  `clientWidth=358`, `scrollWidth=922`, `scroll-snap-type: x mandatory`.
- В classic мобильные проверки (`edge_cdp_mobile_390_no_horizontal_overflow`)
  не затронуты: `#ps-home` пуст и `hidden`.

## 12. QA

- Rust unit: `model::tests::app_ui_variant_is_additive_and_defaults_to_classic`,
  `web::tests::ps_shell_assets_are_embedded_and_scoped` (+ все прежние).
- `tests/qa/suite-web-ui.ps1`:
  - `ui_variant_default_classic`;
  - `ui_variant_config_roundtrip_and_strict_enum` (PUT playstation → bootstrap,
    `"xbox"` → 400, возврат classic);
  - `ps_shell_static_assets_scoping_and_docs` (ассеты отдаются, CSS-скоуп
    только `body[data-ui-variant="playstation"]`, маркеры JS/HTML/i18n, docs);
  - `edge_cdp_0215_ps_shell_home_tiles_widgets_navigation_governor` (1440×900:
    плитки/tabindex/цели, hero/виджеты/визуализатор, клик плитки → gamepad,
    возврат home, EN без кириллицы, boot replay + skip, sleep/wake, губернатор
    L0→L1→L2→L3);
  - `edge_cdp_0215_ps_shell_mobile_390_scroll_snap` (390×844: без overflow,
    лента scroll-snap, цели ≥44 px);
  - `edge_cdp_0215_ps_shell_reduced_motion` (`-Media reduce`: 300/300 мс,
    переходы/анимации выключены, плитки на месте);
  - catch-блок `edge_cdp_0215_ps_shell_cdp_block`.
- Точечный `step7-smoke.ps1` (вне репозитория) подтвердил все сценарии выше до
  добавления проверок в suite; full `suite-web-ui.ps1` и полный QA-прогон —
  на Шаге 10 перед финальным релизом (см. `docs/PLAN-0.2.15-BETA.md`).
- CDP-флаги: используется существующий `-Media`; детерминированные проверки
  губернатора идут через `__test.simulateFrames`, без CPU-throttle.

## 13. Ограничения

- Шаг 8: WebGL2-рендерер `skins-renderer.js`, `scene` v3, стекло Liquid Glass —
  `docs/JUST4SENSE-OS.md`.
- Шаг 9: материалы, path-morph, реальный audio-reactive визуализатор,
  единый rAF-планировщик сцены, третья встроенная шкурка v2 и превью.
- `audio.ui_pack`/`audio.spatial_mode` пока валидируются и хранятся в манифесте
  как резерв (UI-пак/пространственный режим звука — Шаг 9).
- Курсорные токены v2 (`tokens.cursor`) выставляют CSS-переменные/атрибут
  `data-cursor-fx`, отдельный слой `#skin-cursor` — Шаг 9.
- `shell.home.layout` из шкурки v2 читается в `data-shell-layout`, но
  переключение оболочки выполняет только `app.ui_variant` (шкурка не может
  сменить classic на PS и наоборот).

## 14. Ссылки

- `docs/SKINS-V2.md` — дизайн v2 и статус реализации.
- `docs/SKINS.md` — формат шкурок v1/v2, `/api/skins/validate`.
- `docs/PLAN-0.2.15-BETA.md` — цепочка шагов 6–10 и правило публикации.
- `docs/CHANGELOG-0.2.15-NOTES.md` — краткие заметки по шагам для финального
  релиза.
