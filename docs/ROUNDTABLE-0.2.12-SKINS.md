# Стол переговоров 0.2.12-beta.1 — анимированные шкурки и звук оболочки

Дата: 2026-12-30. База: `main` HEAD `6890ac8` (`0.2.11-beta.3` +
`docs/TODO-SKINS.md`). Версия: `0.2.12-beta.1`.
Вход владельца: анимированные шкурки «как в PlayStation/WinAMP» — фоновые
3D/2D-объекты, плавные анимации, реакции на нажатия, эффекты; первая шкурка
в стиле GTA 6 (палитра, пастельные тона, движения, SVG-gif); 0-dependency;
безопасность (Steam Workshop); Audio Engine озвучивает оболочку (эмбиент,
UI-звуки, эффекты, пространственные действия, заставка, power-on/off).

## 1. Позиции стола

| Роль | Что проверяла | Позиция |
| --- | --- | --- |
| **UX / Visual** | Слои, палитра, реакции, адаптив | **PASS:** `vice-pastel`: 11 слоёв (sky, sun, clouds, ocean, grid, palms, cruiser, sign, particles, scanlines, vignette), 12 реакций, CSS/Canvas-анимации, параллакс, 1440×900 и 390×844 без overflow |
| **Security** | Импорт, SVG, ZIP, рантайм | **PASS:** строгий манифест, allowlist SVG-тегов/атрибутов, запрет script/foreignObject/on*/style/внешних URL/DOCTYPE, лимиты ZIP 8/12 МБ/48 файлов, проверка PNG/GIF/WebP, атомарная установка, токен на API и CSP `default-src 'none'; sandbox` |
| **Audio Engine** | Эмбиент, UI-звуки, splash, power | **PASS:** `render_skin_sound`: 20 с бесшовный эмбиент, 3,6 с splash, power-on/off, click/hover/transition/error/spatial; 48 кГц stereo, limiter, детерминизм; dry-run рендер без WASAPI |
| **Steam / Legal** | Workshop, UGC, EULA | **PASS (док.):** `docs/STEAM-WORKSHOP.md` (ISteamUGC, Legal Agreement, обновления/откат, модерация), EULA раздел 13; в сборке без AppID — локальный ZIP и `workshop.available=false` |
| **QA** | Unit, API, CDP, static, mobile | **PASS:** см. раздел 3 |

## 2. Реализация

- **Rust `src/skins.rs`:** манифест `SkinManifest` (`deny_unknown_fields`),
  валидация палитры/слоёв/реакций/аудио, `sanitize_svg` (allowlist тегов и
  атрибутов, стек тегов, запрет опасных конструкций), `validate_raster`
  (PNG/GIF/WebP + пиксели), `import_zip`/`delete_skin`/`asset_bytes`/
  `catalog_json`, встроенная `vice-pastel` через `include_str!`, звуковой
  синтез `render_skin_sound` (оригинальные осцилляторы/шум/лимитер).
- **Web API (`src/web.rs`):** `/api/skins`, `/api/skins/active`,
  `/api/skins/import` (лимит тела 8 МБ), `/api/skins/activate`,
  `/api/skins/delete`, `/api/skins/settings`, `/api/skins/audio`,
  `/api/skins/audio/status`, `/api/skins/asset/<id>/<name>` (токен + CSP);
  статические `/skins.css`, `/skins.js`; CSP дополнен `blob:` для img.
- **Конфиг (`src/model.rs`):** `app.ui_skin = "default"`,
  `app.ui_skin_sounds = true` (аддитивно, `#[serde(default)]`).
- **Audio (`src/audio_service.rs`):** `play_skin_sound` (Player для
  one-shot, LivePlayer для эмбиента), `stop_skin_audio`,
  `skin_audio_status_json`; в `--dry-run` web-слой рендерит офлайн.
- **Frontend (`src/ui/skins.js`, `skins.css`, `index.html`):** рантайм
  слоёв/реакций/частиц/параллакса, карточка в Настройки → Оформление,
  импорт ZIP, превью splash, переключатель звука, опрос `/api/live` для
  кнопок/стиков, звуковые хуки.
- **Ассеты:** `assets/skins/vice-pastel/{skin.json,palms.svg,vice-sign.svg}` —
  оригинальная графика; сторонние ассеты не использовались.
- **Документы:** `docs/SKINS.md`, `docs/STEAM-WORKSHOP.md`, EULA раздел 13,
  `THIRD-PARTY-NOTICES.md`, `LICENSE-POLICY.md`, этот файл,
  `docs/release-notes-0.2.12-beta.1.md`, `tests/qa/README.md`.

## 3. Проверки

- `cargo test --workspace --locked`: 692 passed, 0 failed, 5 ignored (`dsm-audio` 268 unit + 69 integration; `dsm-reporter` 11; `dsm-security` 18/1 ignored; хост 326 passed/4 ignored, включая 5 новых `skins::tests`; `suite-unit` 5/5).
- `suite-web-ui.ps1`: 246/246 PASS / 0 FAIL / 0 critical, EN-аудит 0 остатков (`security`/`ui`/`audio` сохранены) — новые проверки
  `skins_catalog_assets_audio_zip_import_and_settings`,
  `skins_static_security_guards_and_docs`,
  `edge_cdp_0212_skins_vice_pastel_layers_reactions_and_teardown`,
  `edge_cdp_0212_skins_mobile_390_no_overflow`.
- `suite-unit.ps1` 5/5; smokes — buttons 10/10, reporter 13/13, stt 45/45; quietloop quick — 4/4 job PASS (unit 5/5, buttons 10/10, reporter 13/13, stt 45/45), повторный запуск — все SKIP.
- Release EXE `0.2.12-beta.1`: 6 207 488 Б, SHA-256 `ee327fce40805d293597a8766023f8b260ff7b2d9731bac4341f870a700314b0`.
- Живой прогон: Electronika (4 картриджа + `master-epic` + `learned-winter` 8-бит) + `live_test_skins.ps1`: активация `vice-pastel`, `click` (WASAPI Player), `ambient` (LivePlayer 20 с), `ambient-stop`, `power-on`; статус `ok=True`; офлайн-рендер звуков проверен в API-тесте QA.
- Очистка: старые QA-отчёты/временные артефакты удалены, оставлен только
  последний прогон.

## 4. Ограничения

- Steam Workshop UGC-API (`ISteamUGC`) не подключён в этой сборке: нет
  AppID/Steamworks SDK; работает локальный импорт ZIP и заглушка статуса.
- GTA 6 — только настроение/палитра; чужие логотипы/арты/названия не
  используются.
- **DOOM не входит в сборку (RC9.8):** `doom.exe`/`doom1.wad` исключены из
  `installer/DualSenseMouse.wxs`, `installer/build-msi.ps1` и `tests/qa/suite-artifacts.ps1`;
  stage/EXE 0.2.12-beta.1 содержит только основной бинарь и подписи, DOOM не встраивается.
- Звук оболочки — процедурный синтез (не сэмплы); эмбиент 20 с зациклен.
- `docs/ROUNDTABLE-AUDIO-ENGINE.md` не трогался и не входит в коммит; `main`
  не запушен; коммиты только локальные.

## Дополнение 0.2.12-beta.2 — громкость и предпросмотр звуков

- Добавлены `app.ui_skin_volume` (0–100, default 60), ползунок «Громкость
  оболочки», селектор звука для кнопки «Послушать» (7 видов), масштабирование
  `Player`/`LivePlayer` в `AudioService`; API `/api/skins/settings {volume}`
  и `GET /api/skins` (`skin_volume`).
- QA: новые проверки громкости (35 → 35, 150 → clamp 100, возврат 60),
  ползунка/селектора в CDP, статические маркеры `skin-volume` /
  `skin-preview-kind`; EN-строки добавлены.
- Проверки beta.2: `cargo test --workspace --locked` — 692 passed/5 ignored;
  `quietloop quick` — PASS (unit 5/5, buttons 10/10, reporter 13/13,
  stt 45/45); `suite-web-ui.ps1` — 246/246 PASS; живые тесты Electronika и
  звука шкурок — OK; EXE 0.2.12-beta.2 — 6 210 048 Б, SHA-256
  `3e6462aca0dfc0295149342d2a6af398d3483adc100800908a37b9df4dad2791`;
  очистка: старые QA-отчёты и временные файлы удалены, оставлен только последний прогон.

## Дополнение 0.2.12-beta.3 — вторая встроенная шкурка и звуковые стили

- `BUILTIN_SKIN_IDS = ["vice-pastel", "aurora-glass"]`, `builtin_manifests()`,
  `builtin_asset(id, name)`; `aurora-glass`: 8 слоёв, 12 реакций, палитра
  `#5CE1E6`/`#9B8CFF`/`#9BFFD6`/`#070B1C`, SVG `aurora-orb.svg`; CSS-слой
  `rings` (blend `screen`, `skin-ring-drift`).
- `AUDIO_STYLES` расширен до 8 стилей; `render_skin_sound_styled` +
  `sound_style_for`; `AudioService::play_skin_sound` принимает `style`;
  dry-run `POST /api/skins/audio` возвращает `audio.style`.
- Unit: проверки детерминированности/пиков/длительностей стилей
  `aurora-flow/splash/power-on/off` и `sound_style_for` (5 тестов `skins::tests`).
- QA: `skins_catalog_assets_audio_zip_import_and_settings` расширен блоком
  `aurora-glass`; CDP-тест ждёт 3 пункта селектора и переключает
  `vice-pastel` → `aurora-glass` → `default`.
- Проверки beta.3: `cargo test --workspace --locked` — 692 passed/5 ignored;
  `quietloop quick` — PASS; `suite-web-ui.ps1` — 246/246 PASS; живые тесты
  Electronika и звука шкурок (aurora-glass: click, ambient 20 с, ambient-stop,
  power-on через реальный WASAPI) — OK; EXE 0.2.12-beta.3 — 6 222 848 Б, SHA-256
  `f10abf4a550cb06ae53416de64d3dae25432f852b8dd1bfa03c52fd94c6bf832`.
