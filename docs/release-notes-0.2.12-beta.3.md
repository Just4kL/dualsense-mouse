# Just4Sense Mouse 0.2.12-beta.3

Вторая встроенная шкурка и собственные звуковые наборы Audio Engine для
каждой шкурки.

## Что изменилось

- **Вторая встроенная шкурка `aurora-glass` — «Aurora Glass · PS Pulse».**
  Оригинальная шкурка Just4Sense в духе динамических тем PlayStation: 8 слоёв
  (`sky`, `aurora`, `orb`, `clouds`, `rings`, `particles`, `scanlines`,
  `vignette`), 12 реакций (кнопки, стики, смена экрана, hover, power-on/off,
  зарядка) и оригинальный SVG `assets/skins/aurora-glass/aurora-orb.svg`
  (стеклянные кольца и ядро). Палитра: бирюза `#5CE1E6`, лаванда `#9B8CFF`,
  мятный `#9BFFD6`, фон `#070B1C`. Слой `rings` выводится в режиме `screen`
  с медленным вращением (`skin-ring-drift`). Шкурка встроена в бинарь
  (`include_str!`), удалить или переопределить её нельзя.
- **Звуковые стили на шкурку (Audio Engine).** Манифест `audio` теперь
  реально выбирает синтез: активная шкурка определяет стиль `ambient`,
  `splash`, `power-on`, `power-off` через `sound_style_for` ->
  `render_skin_sound_styled`:
  - `vice-pastel`: `vice-sunset`, `vice-splash`, `vice-power-on`,
    `vice-power-off` (прежние звуки beta.1/beta.2 — без изменений);
  - `aurora-glass`: `aurora-flow` (20-с эмбиент: 4 аккорда по 5 с, арпеджио,
    стеклянные искры, шумовой «полярный» фон), `aurora-splash` (3,4 с),
    `aurora-power-on` (1,25 с), `aurora-power-off` (1,05 с).
  UI/пространственные звуки (`click`, `hover`, `transition`, `error`,
  `spatial`) используют общую тембровую подложку; неизвестный стиль в
  манифесте отклоняется валидацией, а в рендере — fail closed.
- **API/QA:** `POST /api/skins/audio` в dry-run (`--dry-run`/QA) возвращает
  `audio.style`; каталог `/api/skins` отдаёт обе встроенные шкурки. QA:
  проверки `aurora-glass` в API (каталог, активный манифест, SVG-ассет,
  стили `aurora-flow/splash/power-on/power-off`, запрет удаления встроенной)
  и в CDP (селектор из 3 пунктов, переключение `vice-pastel` →
  `aurora-glass` → `default`, 8 слоёв, `rings`, акцент `#5CE1E6`, blob-SVG,
  teardown).
- **Документация:** `docs/SKINS.md` (вторая шкурка, стили звука),
  `README.md`, `docs/UPDATES.md`, `tests/qa/README.md`,
  `docs/ROUNDTABLE-0.2.12-SKINS.md`.

## Проверки

- `cargo test --workspace --locked`, `quietloop quick`, `suite-web-ui.ps1`
  (246 проверок, включая расширенные skins-тесты), живые тесты Electronika и
  звука шкурок; итоговые числа — в `docs/ROUNDTABLE-0.2.12-SKINS.md`
  (дополнение beta.3).

---

## База 0.2.12-beta.2

Громкость звука оболочки (`app.ui_skin_volume` 0–100, ползунок «Громкость
оболочки»), выбор звука для кнопки «Послушать» (7 видов), полировка импорта
ZIP, `ambient-stop`, слой `cruiser.svg` в `vice-pastel`; DOOM не входит в
сборку. См. `docs/release-notes-0.2.12-beta.2.md`.
