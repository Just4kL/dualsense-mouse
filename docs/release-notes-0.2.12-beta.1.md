# Just4Sense Mouse 0.2.12-beta.1

Анимированные **шкурки** (отдельный модуль визуального оформления, как в
старом WinAMP) + первая оригинальная шкурка **«Vice Pastel · Palms & Neon»**
в настроении GTA 6 + звуковая оболочка Audio Engine.

## Шкурки

- **Отдельный модуль:** `src/skins.rs` (Rust) + `src/ui/skins.js` /
  `src/ui/skins.css` — доверенный рантайм и реестр установленных/встроенных
  шкурок. Шкурка — декларативный `skin.json` + инертные SVG/PNG/GIF/WebP
  ассеты; никакого исполняемого кода, HTML, JS, сети.
- **Анимации и 3D/2D-слои:** небо/закат, полосатое солнце, облака, океан,
  перспективная неоновая сетка, пальмы/вывеска (ассеты), частицы, сканлайны,
  виньетка, aurora/glow; параллакс от указателя/стиков, плавные CSS/Canvas
  анимации, `prefers-reduced-motion`, пауза в скрытой вкладке.
- **Реакции на ввод:** кнопки геймпада (ripple, glow-pulse, particle-burst,
  color-flash), стики (parallax-tilt), смена экрана (screen-shimmer),
  hover/click, батарея, power-on/off; конфигурируются в `reactions[]`.
- **UI:** Настройки → Оформление → «Шкурка (анимация)»: выбор, импорт ZIP,
  удаление, «Послушать» (splash), переключатель звука оболочки, мини-палитра
  и статус; настройки `app.ui_skin` и `app.ui_skin_sounds` сохраняются в конфиге.
- **Безопасность:** строгая схема манифеста (`deny_unknown_fields`), лимиты
  ZIP (8 МБ / 12 МБ / 48 файлов / 3 МБ ассет / 24 слоя / 32 реакции / 16 Мпикс),
  запрет path traversal/zip-slip/симлинков/исполняемых файлов, SVG-allowlist
  санитайзер (без script/foreignObject/iframe/on*/style/внешних URL/DOCTYPE),
  проверка сигнатур PNG/GIF/WebP, атомарная установка с откатом; ассеты
  отдаются только с bearer-токеном и CSP `default-src 'none'; sandbox`.
- **Первая шкурка `vice-pastel`:** пастельная палитра (персик/розовый/лаванда/
  мята/крем/фиолет), 11 слоёв, 12 реакций, оригинальные `palms.svg`, `cruiser.svg` и
  `vice-sign.svg`; общее настроение GTA 6 без чужих логотипов/артов.

## Звук оболочки (Audio Engine)

- **Процедурный эмбиент:** 20-секундный бесшовный луп (аккорды/арпеджио +
  океан), генерируется на лету, без аудиофайлов.
- **Оригинальный звук заставки (`splash`)**, **power-on** и **power-off**,
  короткие UI-звуки (`click`, `hover`, `transition`, `error`) и
  пространственные эффекты (`spatial`, панорама от стика).
- Всё синтезируется 48 кГц stereo, проходит limiter, детерминировано;
  `POST /api/skins/audio {kind, pan}`, `GET /api/skins/audio/status`;
  отключается настройкой «Звук оболочки». В `--dry-run`/QA звук рендерится
  офлайн без открытия WASAPI.

## Steam Workshop

- Добавлен `docs/STEAM-WORKSHOP.md`: ISteamUGC (`CreateItem`,
  `SubmitItemUpdate`, `GetItemState`, `DownloadItem`, `GetItemInstallInfo`,
  `GetQueryUGCResult`), Workshop Legal Agreement, обновления/откат, модерация,
  проверка пакетов перед установкой; обновлён `EULA.md` (раздел 13, UGC),
  `docs/SKINS.md`, `THIRD-PARTY-NOTICES.md`, `LICENSE-POLICY.md`.
- В сборке без AppID: локальный импорт ZIP + статус
  `workshop.available=false`.

## Проверки

- Unit: `cargo test --workspace --locked` (включая `skins::tests`: манифест,
  SVG-санитайзер, ZIP-импорт/удаление, негативные zip-slip/executable/bad-svg,
  детерминизм и лимиты всех звуков).
- QA `suite-web-ui.ps1`: `skins_catalog_assets_audio_zip_import_and_settings`,
  `skins_static_security_guards_and_docs`,
  `edge_cdp_0212_skins_vice_pastel_layers_reactions_and_teardown`,
  `edge_cdp_0212_skins_mobile_390_no_overflow`; прежние проверки сохранены.
- Очистка: после успешного релиза старые QA-отчёты/временные артефакты
  удаляются, остаётся только последний прогон.

---

## База 0.2.11-beta.3

UX/UI-рефакторинг (Simple-иерархия, компактные часы/баннер, экран «Аудио»,
сетка «Электроники») и внутренняя ротация токена подписи `DSM-ROT1`; см.
`docs/release-notes-0.2.11-beta.3.md`.
