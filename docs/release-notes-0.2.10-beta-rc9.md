# Just4Sense Mouse 0.2.10-beta-rc9 (Бета, RC9) — заметки к релизу

Дата: 2026-12-25. Тег: `v0.2.10-beta-rc9`. База: 0.2.10-beta-rc8. Состав:
ядро/UI **0.2.10-beta-rc9**, голосовой оператор **STT 0.2.3**,
**Swipe-KeyPad 0.3.1**, драйвер HID **1.0.0** (без пересборки). Схема настроек
ядра — **v11** (без изменений); журнал батареи — v2.

RC9 — третий релиз цикла RC7–RC10: правка копирайта Credit, лёгкий LCD-движок
**«Электроника СССР»** с парсером картриджей, визуализацией и четырьмя играми
(Автослалом, Ну погоди!, Весёлый повар, Тайны океана).

## Главное

- **Credit — копирайт:** внизу экрана «О программе», в API `/api/about` и в
  SVG-заставке теперь `© 2026 Just4Sense product of Just4KL brand. All rights
  reserved.`
- **«Электроника СССР» — новый экран** (`data-nav="electronika"`, доступен в
  простом и расширенном режиме): карманные LCD-игры в духе советской
  «Электроники». Вся графика — оригинальные векторные сегменты и фигуры, без
  копирования спрайтов/кадров и мелодий.
- **Лёгкий движок и парсер (`src/ui/electronika.js`):**
  - `Electronika.parseCartridge(def)` валидирует и нормализует «код картриджа»
    (id, title, tag, tickMs 20–200 мс, controls, JSON-vars, LCD-палитра,
    sounds, хуки `init/step/ghosts/render`) и возвращает `parsed`-метаданные;
  - `Game` — детерминированный исполнитель с фиксированным тиком, вводом
    `left/right/up/down/action` (held + edge), событиями `g.sfx(name)` и
    `snapshot()`; `Frame` — дисплей-лист LCD (rect/rrect/line/circle/ellipse/
    poly/text/7-сегментные digits);
  - Canvas-рендер (760×480, LCD 480×280) рисует «погашенный» слой `ghosts(f)`
    и зажжённый `render(f)` внутри корпуса карманной игры;
  - панель **«Парсер картриджа и состояние»**: метаданные разбора, последние
    звуковые события и живой JSON состояния; self-тесты
    `Electronika.__test.run()`.
- **Четыре картриджа (`src/ui/electronika-games.js`):**
  - **Автослалом** — 4 полосы, перестроение ←/→, встречные машины, рост
    скорости, 45 секунд; очки за дистанцию и объезд, штраф за ДТП;
  - **Ну, погоди!** — ловля яиц корзиной в 4 лотках, золотое яйцо +30, три
    промаха, 60 секунд;
  - **Весёлый повар** — ловля еды сковородой (булочка/помидор/яйцо), уголь
    отнимает жизнь, 3 жизни, 60 секунд;
  - **Тайны океана** — сбор жемчуга и сундуков, медузы отнимают жизнь,
    3 жизни, 60 секунд, «морская» палитра LCD.
- **Интеграция:** `src/web.rs` отдаёт `/electronika.css`, `/electronika.js`,
  `/electronika-games.js`; `src/ui/index.html` подключает их и добавляет пункт
  навигации/экран; `app.js` монтирует движок и останавливает цикл при уходе с
  экрана; управление — кнопки под экраном и клавиатура (←/→/A/D, Enter/Space).
  Рекорды хранятся локально (`dsm-electronika-best-v1`).
- **Звук:** картриджи уже испускают звуковые события (`start`, `catch`, `miss`,
  `crash`, `over` и др.), UI показывает последние. Реальное воспроизведение
  через `dsm-audio v0.1.1` (WASAPI) — следующий шаг (этап 4 интеграции
  аудиодвижка), без WebAudio.
- **Документы:** `docs/ELECTRONIKA.md` (формат картриджа, API, игры, тесты),
  `docs/ROUNDTABLE-0.2.10-rc9.md`, README/TRUST/UPDATES/BATTERY/TODO,
  changelog rc9.

## Технические детали

- `src/about.rs`: `COPYRIGHT = "© 2026 Just4Sense product of Just4KL brand.
  All rights reserved."`; `src/ui/app.js` — фолбэк футера Credit;
  `assets/credit-splash.svg` — строка копирайта.
- `src/ui/electronika.js`: `parseCartridge`, `registerCartridge`,
  `getCartridges`, `Game`, `Frame`, `drawOps`/`drawSegDigit`/`drawDevice`,
  `mount`/`setActive`, `__test.run()`; `src/ui/electronika-games.js` — 4
  картриджа; `src/ui/electronika.css` — экран/карточки/панель кода.
- `src/web.rs`: `ELECTRONIKA_JS`, `ELECTRONIKA_GAMES_JS`, `ELECTRONIKA_CSS`
  в `embedded_asset` и статических маршрутах.
- `src/ui/app.js`: `SCREENS.electronika`, `renderElectronikaScreen()`,
  `go()` пропускает `electronika` в простом режиме и вызывает
  `Electronika.setActive(screen === 'electronika')`.
- `src/ui/index.html`: `electronika.css`, defer-скрипты, пункт навигации
  «Электроника», `#screen-electronika`.

## Проверки

- Unit: `dualsense-mouse` **271 passed, 4 ignored**; `dsm-security` **16 passed, 1 ignored**;
  STT **72 passed**, Swipe-KeyPad **65 + 2 passed**, `dsm-reporter` 11;
  `cargo check --bins` — 0 предупреждений.
- Host QA (`tests\qa\run-qa.ps1`): **231 passed, 0 failed, 0 critical (web-ui 140/140)**.
- VM QA (Windows 11, `run-qa.ps1 -Vm`): **379 passed, 0 failed, 0 critical (включая `windows-vm` 148/148)**.
- Ручные проверки: финальный MSI `DualSenseMouse-0.2.10-beta-rc9-x64.msi` установлен на хост поверх rc8 (`msiexec /i … /qn AUTOSTART=0 TRAYSTART=0`, exit=0); SHA-256 установленных `DualSenseMouse.exe`, `dsm-security.exe`, `doom.exe` и `doom1.wad` совпали с `dist`; `/api/bootstrap`: `version=0.2.10-beta-rc9`, штатные дефолты, `doom.layout=classic`; `/api/license`: `edition=direct`, `gating_enabled=false`; `/api/about`: копирайт `© 2026 Just4Sense product of Just4KL brand. All rights reserved.`; экран «Электроника» проверен в тёмной/светлой теме и на 390×844 (simple: Главная + Электроника + О программе, без горизонтальной прокрутки), self-тесты `Electronika.__test.run()` — `ok:true` (4 картриджа, у бота положительный счёт), скриншоты игр сохранены; `Open Audio engine` не затрагивался.
- Артефакты: `DualSenseMouse-0.2.10-beta-rc9-x64.msi`, `DualSenseMouse-0.2.10-beta-rc9-win64.zip`, `stt-0.2.3.zip`, `swipe-keypad-0.3.1.zip`, `dsmvmouse-1.0.0.zip`, `update-manifest.json` + `.sig`, `SHA256SUMS.txt`; SHA-256 и размеры — в `SHA256SUMS.txt` и GitHub Release.

## Осознанные ограничения

- Звук «Электроники» пока не воспроизводится: `dsm-audio v0.1.1` готов, но
  интеграция (этап 4: `/api/audio/*`, WASAPI) в RC9 не выполнялась; издаются
  только звуковые события.
- Игры — оригинальные векторные LCD-интерпретации механик; названия
  «Ну, погоди!» и др. используются как рабочие обозначения, перед коммерческим
  релизом нужна юридическая проверка.
- Оригинальный SVG-заставки владельца в рабочей папке нет — в Credit остаётся
  оригинальная заглушка `assets/credit-splash.svg`.
- Аудиоинтеграция, Steamworks/AppID, коммерческая подпись драйвера, живое
  железо и English EULA/UI — внешние блокеры/следующие шаги RC10.
