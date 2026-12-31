# Skin API v3 — декларативная сцена и trusted-рендерер (Шаг 8)

Дата: 2027-01-01. Версия: `0.2.15-beta.3`. Статус: реализовано локально.
Базовый дизайн: `docs/JUST4SENSE-OS.md` (§1.2–1.4). v1/v2-шкурки и их формат
не изменены; v3 — отдельная `schema_version: 3`.

## 1. Манифест v3

`skin.json` v3 — это v2-поля (`palette`, `tokens`, `motion`, `shell`,
`reactions`, `audio`, `layers`) плюс:

```json
{
  "schema_version": 3,
  "renderer": "vector3d",
  "layers": [],
  "scene": {
    "camera": { "fov_deg": 45, "position": [0, 0, 5], "target": [0, 0, 0],
                "parallax_x": 0.35, "parallax_y": 0.25, "drift_deg_s": 1.2,
                "dof": { "focus_z": 1.5, "aperture": 0.2 }, "fog": 0.12 },
    "materials": { "neon": { "type": "neon", "color": "#7BD8F5", "intensity": 1.4, "bloom": 0.8 } },
    "nodes": [ { "id": "sky", "type": "gradient", "rect": [-2.2, -1.3, 2.2, 1.3],
                 "z": -8, "colors": ["#0B1026", "#151B3D", "#2A1A5E"], "angle_deg": 90 } ],
    "timelines": { "pulse": { "tracks": [ { "property": "scale",
                   "keys": [[0, 1.0], [0.5, 1.06], [1, 1.0]],
                   "duration_ms": 4200, "repeat": "infinite", "easing": "ease_in_out" } ] } },
    "reactions": [ { "trigger": "tile-open", "effect": "scene-pulse", "target": "halo", "strength": 0.8 } ],
    "audio_reactive": { "enabled": true, "source": "any",
                        "bands": ["low", "mid", "high"], "targets": { "halo": "low" } }
  }
}
```

- `renderer`: `"css"` (по умолчанию, DOM-слои как v2) или `"vector3d"`
  (требует `scene`). Поле допустимо только в `schema_version: 3`; v1/v2-вход
  с `renderer`/`scene` отклоняется `deny_unknown_fields` (fail-closed).
- `layers` в v3 может быть пустым, если есть `scene`; DOM-слои при наличии
  рисуются поверх сцены (z-index слоёв 1..N, canvas сцены — z-index 0).
- Канонический ответ API сохраняет `schema_version: 3` и
  `source_schema: 3`; файл `skin.json` на диске не переписывается.

## 2. Камера

`scene.camera`: `fov_deg` 20–100, `position`/`target` (3 числа, −50…50),
`parallax_x`/`parallax_y` 0–1.5, `drift_deg_s` 0–20, `fog` 0–1,
`dof: { focus_z (−50…50), aperture 0–1 }`. Параллакс реагирует на наклон
(`Skins.setTilt`/стики/мышь), дрейф — медленное вращение камеры; все значения
типизированы и клампятся в рендерере.

## 3. Узлы (`scene.nodes`, 1–64)

Типы (allowlist `SCENE_NODE_KINDS`):
`gradient`, `rect`, `circle`, `ring`, `line`, `polygon`, `path`, `image`,
`particles3d`, `group`, `light`.

- `id` — slug `a-z0-9-` (2–32), уникальный.
- `rect` — `[x1, y1, x2, y2]` (x2>x1, y2>y1, −100…100).
- `radius` 0.001–50; `ring` требует `radius` и `inner_radius` < `radius`.
- `line`/`polygon` — `points: [[x,y],…]` (2–32 / 3–32, −100…100).
- `path` — `d` (SVG-подобные команды `M/m L/l H/h V/v C/c Q/q Z/z`,
  ≤16 КБ, ≤256 команд, только цифры/разделители) **или** `asset` (имя
  ассета из пакета). В `d` запрещены любые символы кроме allowlist
  (никаких `<`, `;`, кавычек, `url(`).
- `image` — только `asset` из пакета (SVG/PNG/GIF/WebP, прошедший общий
  санитайзер); ассеты сцены входят в `asset_names()` и обязательны в ZIP.
- `particles3d` — `count` 8–64 (суммарно по сцене ≤128), `box: [x,y,z]`
  0–20, `size: [min,max]` 0.001–1, `color` hex, `drift` −2…2, `additive`.
- `group` — `children` (≤16) ссылки на другие id сцены.
- `light` — `color` hex, `intensity` 0–4.
- Общие поля: `z`/`depth` (−100…100), `transform: { x, y, z,
  rot_x_deg, rot_y_deg, rot_z_deg, scale }` (`scale` 0.05–10, повороты
  ±720°), `opacity` 0–1, `material`, `fill`/`stroke`/`color` (#RRGGBB),
  `colors` 2–4 (#RRGGBB), `angle_deg` ±720, `stroke_width` 0–20,
  `timeline` (ссылка на таймлайн), `intensity` 0–4.
- Неизвестные поля узла/камеры/материала/трека отклоняются (serde
  `deny_unknown_fields`).

## 4. Материалы (`scene.materials`, ≤8)

Allowlist `SCENE_MATERIAL_TYPES`: `solid`, `linear_gradient`,
`radial_gradient`, `gradient`, `gradient_mesh`, `glass`, `glass_frosted`,
`glass_clear`, `glass_liquid`, `glass_tinted`, `neon`, `emissive`, `water`,
`hologram`, `grain`, `crt`, `blur_layer`.

Параметры: `color`/`tint`/`color_a`/`color_b` (#RRGGBB), `colors` (2–4 hex),
`blur` 0–1, `alpha` 0–1, `intensity` 0–4, `bloom` 0–1.5, `wave_hz` 0–2,
`refraction` 0–1, `edge_light` 0–1, `saturate` 0.5–2.

## 5. Таймлайны (`scene.timelines`, ≤16)

`timeline.tracks` 1–8; трек: `property` из allowlist (`x,y,z,
rot_x_deg,rot_y_deg,rot_z_deg,scale,opacity,camera_x,camera_y,parallax_x,
parallax_y,glow`), `keys: [[t, value],…]` 2–32 (t 0–1 по возрастанию,
|value|≤10000), `duration_ms` 100–60000, `repeat`: `once|infinite|pingpong`,
`easing`: `linear|ease_in|ease_out|ease_in_out|overshoot`.

## 6. Реакции сцены и audio-reactive

- `scene.reactions` (≤32): `trigger` из общего allowlist триггеров (45),
  `effect` из `SCENE_REACTION_EFFECTS` (`scene-pulse`, `camera-parallax`,
  `shockwave`, `glow-pulse`, `path-morph-pulse`, `orbit-spin`,
  `particle-burst`, `hue-shift`, `zoom-pulse`, `screen-shimmer`),
  `target` — id узла или псевдо-цель `@shell|@tiles|@active-tile|@home-hero|@topbar`,
  `strength` 0–2. Верхнеуровневые `reactions` v3 также могут использовать
  эффекты сцены и цели-узлы сцены.
- `audio_reactive`: `enabled`, `source` (`skin|electronika|any`), `bands`
  1–4 из `low|mid|high|energy` (без повторов), `targets` — id узла → полоса
  (id должен существовать).

## 7. Рендерер `src/ui/skins-renderer.js`

Доверенный файл из поставки (CSP `script-src 'self'`), без зависимостей и без
пользовательских шейдеров/GLSL/HTML/URL. Экспорт `window.SkinRenderer`:

- `mount(container, manifest, opts)` — создаёт `canvas.skin-scene-canvas` в
  `#skin-stage` (первым ребёнком, `z-index: 0`, `pointer-events: none`),
  выбирает бэкенд: **WebGL2 → WebGL1 → Canvas2D-lite → отказ** (вызывает
  `opts.onFallback(reason)`, `skins.js` сохраняет CSS-фолбэк палитры/слоёв);
  `opts`: `{ assets, onFallback, getTilt }`.
- `destroy()` — отменяет rAF, освобождает GL-ресурсы, удаляет canvas.
- `state()` / `__test.state()` — `{ supported, backend, contextLost, renderer,
  sceneNodes, drawCalls, frameMsAvg, frames, lodLevel, reducedMotion,
  staticFrame, canvasWidth, canvasHeight, fallbackReason, instances }`.
- `setLod(level 0..3)`, `setPaused(bool)`, `setEnergy(low, mid, high, energy)`,
  `fire(effect, targetId, strength)`.

Поведение:
- Математика перспективы (fov, look-at/параллакс, дрейф), CPU-проекция и
  батчинг вершин в фиксированные встроенные шейдеры (позиция в clip-space +
  цвет; отдельный шейдер для текстур `image`); никаких строк-шейдеров из
  манифеста.
- Геометрия: градиенты (per-vertex цвета), `rect`, `circle`, `ring`, `line`,
  `polygon`, `path` (flatten Безье + треугольники), `image` (blob → текстура),
  `particles3d` (точки/квады с аддитивным блендом), `light` (радиальное
  свечение), `group`. Слои/узлы сортируются по z.
- Материалы: `solid`/`gradient*`/`gradient_mesh` — цвета; `neon`/`emissive` —
  усиленный цвет + ореол; `glass*` — полупрозрачная заливка + кант
  (`edge_light`) и блик; `water` — градиент с волной; `hologram` — сканлайны;
  `grain`/`crt`/`blur_layer` — оверлейные аппроксимации. Всё — параметры
  данных, без пользовательского кода.
- DPR: ≤2; при площади >2 Мпикс — ≤1.5; LOD≥2 — ≤1. Resize по размерам
  контейнера/окна.
- Reduced-motion (`prefers-reduced-motion: reduce`, в т.ч. смена на лету):
  один статичный кадр (`staticFrame: true`, rAF не крутится), без анимаций
  таймлайнов/частиц/камеры; реакции — без вспышек.
- `visibilitychange`/`pagehide`/`setPaused`: rAF останавливается; возврат —
  перерисовка.
- `webglcontextlost`: `preventDefault`, остановка цикла, `contextLost: true`,
  `onFallback('context-lost')` → Canvas2D-постер/откат на CSS-палитру, без
  падения оболочки; `webglcontextrestored` (если поддерживается) —
  пересоздание ресурсов.
- `skins.js`: загружает ассеты сцены, монтирует рендерер после DOM-слоёв,
  вызывает `SkinRenderer.destroy()` в teardown, передаёт `setTilt`, `fire`
  (из `Skins.fire`), `setPaused` (visibility), ассеты из blob-URL.
  `Skins.__test.state()` дополнен полями `renderer`, `rendererState`,
  `sceneMounted`, `rendererError`.

## 8. Встроенная тема `liquid-glass`

`assets/skins/liquid-glass/skin.json` — встроенная v3-тема «Just4Sense OS ·
Liquid Glass» (`BUILTIN_SKIN_IDS` = `vice-pastel`, `aurora-glass`,
`liquid-glass`): псевдо-3D сцена с неоновым солнцем, стеклянными кольцами
(`glass_liquid`), водным озером, mesh-хребтом, 64 частицами и золотым
маяком; 4 таймлайна, 4 реакции сцены, `audio_reactive` (low→halo,
high→dust), звук `song-ocean`/`glass`. Встроенные v1/v2-темы не изменены.

## 9. Лимиты и безопасность

- ZIP: ≤8 МБ, распаковано ≤12 МБ, ≤48 файлов, ассет ≤3 МБ, SVG ≤1 МБ;
  `skin.json` ≤512 КБ (JSON-валидация), сцена — часть манифеста.
- Сцена: ≤64 узлов, ≤32 path-узлов, `d` ≤16 КБ/≤256 команд, ≤8 материалов,
  ≤16 таймлайнов ×≤8 треков ×≤32 ключа, ≤128 частиц, реакции сцены ≤32.
- Никаких внешних ссылок/URL/шейдеров/JS: `asset` — только имя файла из
  пакета (`valid_asset_name`), `d` — allowlist символов, материалы/узлы/
  свойства — allowlist, неизвестные поля отклоняются.
- SVG/растры сцены проходят существующий санитайзер пакета; CSP не ослаблен.
- Контраст палитры v3 проверяется тем же гардом ≥4.5:1, что v2.

## 10. QA

- Rust unit: `skins::tests::scene_v3_validates_strictly_and_rejects_unsafe_fields`
  (валидная v3-сцена, v2 не принимает v3-поля, негативы: неизвестный тип,
  путь ассета `../`, `<script>` в `d`, >128 частиц, неизвестный материал,
  эффект вне allowlist), `builtin_manifest_is_valid_and_original_assets_are_safe`
  (3 встроенные темы, `liquid-glass` → `vector3d`), `web` unit на встроенные
  ассеты.
- `tests/qa/suite-web-ui.ps1`: `skins_v3_scene_schema_validate_and_static`
  (каталог/validate/негативы/активация/статика рендерера/документ),
  `edge_cdp_0215_skins_v3_scene_renderer_webgl_fallback` (CDP: активная
  `liquid-glass`, `renderer=vector3d`, canvas/bekend, drawCalls/frames >0,
  реакция `tile-open`), `edge_cdp_0215_skins_v3_scene_reduced_motion_static`
  (`-Media reduce`: статичный кадр, rAF не тикает).
- Откат: при отсутствии WebGL рендерер использует Canvas2D-lite; при
  контекст-лосте/ошибке — `onFallback`, CSS-палитра/слои остаются.

## 11. Ограничения и следующие шаги (Шаг 9+)

- Шаг 9 (реализовано локально): материалы P1 в allowlist и рендерере
  (`glass_liquid`/`glass_tinted`/`glass_frosted`/`glass_clear`,
  `gradient_mesh`, `water`, `hologram`, `grain`/`crt`/`blur_layer`),
  `audio_reactive` + `setEnergy` + `GET /api/audio/visualizer`
  (`dsm.audio.visualizer.v1`, синтетическая огибающая `low/mid/high/energy`
  по состоянию playback, `synthetic: true`), связка LOD-губернатора с
  `SkinRenderer.setLod` (L3 → постер/`onFallback`), встроенная тема
  `liquid-glass`. `path-morph` выражен эффектом `path-morph-pulse`
  (масштаб/свечение, не вершинный морфинг).
- Честные ограничения текущего рендерера: преломление/DOF/bloom не являются
  полноценными пост-проходами (аппроксимации встроенными шейдерами), SDF-
  преломление `glass_liquid` и вершинный path-morph, пружинные драйверы и
  live-превью в карточке остаются эволюцией после 0.2.15; Canvas2D-lite
  рисует упрощённые плоские формы; контекст-лост откатывает на CSS-палитру.
- Рендерер намеренно использует фиксированные встроенные шейдеры и
  CPU-проекцию/батчинг; сложные 3D-материалы и пост-цепочка bloom/DOF —
  эволюция без изменения формата v3.
