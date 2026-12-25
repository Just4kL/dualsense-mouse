# Just4Sense Mouse 0.2.10-beta-rc3 (Бета, RC3) — заметки к релизу

Дата: 2026-12-25. Тег: `v0.2.10-beta-rc3`. База: 0.2.10-beta-rc2. Состав:
ядро/UI **0.2.10-beta-rc3**, голосовой оператор **STT 0.2.2**,
**Swipe-KeyPad 0.3.0**, драйвер HID **1.0.0** (без изменений). Схема настроек
ядра — **v11** (поле `app.ui_effects` добавлено аддитивно, без миграции);
журнал батареи — v2.

## Главное

- **Тема и первый запуск:** в онбординге появился выбор темы **«Как в системе /
  Светлая / Тёмная»** — системная определяется автоматически и выбрана по
  умолчанию, с подсказкой «В системе сейчас светлая/тёмная тема»; выбор
  сохраняется в `app.ui_theme` (Auto/light/dark, как раньше), `auto` следует за
  Windows. Порог/подписи светлой темы проверены скриншотами и QA.
- **«Что за окно»:** в шапке — SVG-виджет времени суток: утро/день/вечер/ночь,
  положение солнца/луны на дуге по локальному времени, подсказка «За окном:
  вечер · 19:42», 12 вариантов неба/светила по 2-часовым слотам (`data-daypart`,
  `data-slot`), обновление раз в минуту.
- **Два слоя эффектов:** нижний `#fx-under` — мягкий фон-небо по времени суток
  (12 градиентных вариантов для тёмной и светлой темы, `pointer-events: none`,
  не влияет на раскладку); верхний `#fx-over` — canvas-снежинки в стиле Telegram
  (22 частицы, медленное падение 10–26 px/s, случайный спавн, лёгкое покачивание,
  пауза в скрытой вкладке, отключение при `prefers-reduced-motion`, не
  перехватывает клики). Тумблер **«Эффекты оформления: Авто / Вкл / Выкл»**
  (`app.ui_effects`: `auto` — снег зимой декабрь–февраль; `on` — всегда;
  `off` — выключено) в простом режиме и «Система → Ввод».
- **«Найти геймпад» (SOS-вибрация):** кнопка в простом режиме и «Система →
  Подключение». Если контроллер подключён и античит не активен, отправляется
  вибрация SOS (азбука Морзе `... --- ...`: точка 120 мс, тире 360 мс, паузы
  120/360 мс), **6 повторов с периодом 5 с** (30 с всего). Остановка — **любая
  кнопка/стик/триггер/тачпад** на геймпаде (через `controller_active`), повторное
  нажатие кнопки в UI или `DELETE /api/gamepad/find`. В конце всегда отправляется
  нулевой rumble-пакет, чтобы моторы не «залипали». API: `GET/POST/DELETE
  /api/gamepad/find`, статус `locator` в `/api/bootstrap` и полных кадрах
  `/api/live`. Без геймпада/при античите — понятная ошибка (fail-closed).
  Вибрация кодируется по SDL/Linux: для прошивки DualSense ≥ 0x0224 (и Edge) —
  улучшенная эмуляция (`valid_flag0` bit 1 + `valid_flag2` bit 2), для старых
  прошивок — compatible vibration + haptics select (`valid_flag0` bits 0+1).
  Живой тест на DualSense (прошивка 0x0630, USB): вибрация ощущалась, кнопка на
  геймпаде сразу остановила поиск.
- **Схема DualSense в простом режиме:** карточка «Что нажимаете сейчас» с
  SVG-диаграммой (кнопки, D-pad, стики, L1/R1, L2/R2, тачпад, PS/Mute,
  Create/Options): подсветка нажатых кнопок, движение точек стиков, заполнение
  триггеров и активный тачпад в реальном времени — для понятной записи клавиш и
  макросов; строка «Сейчас: …».

## Технические детали

- `src/model.rs`: `UiEffectsMode { Auto, On, Off }`, поле `AppSettings.ui_effects`
  (default `Auto`), сериализация snake_case; `clamped()` сохраняет.
- `src/locator.rs` (новый): `sos_pulse_at` (чистая функция таймингов),
  `LocatorState`, `start/cancel/tick/json`; `Shared.locator`. `start()` также
  будит энергосбережение (`energy::note_activity`), чтобы поиск работал после
  30+ минут простоя.
- `src/feedback.rs`: `RumbleMode { Legacy, Enhanced }` (`from_firmware`),
  `apply_rumble`, `encode_with_mode`/`encode_for_mode`,
  `encode_rumble_for(kind, transport, left, right, mode)`. Для DualSense
  обязателен haptics-select (`valid_flag0` bit 1) вместе с valid-битами
  вибрации: только bit 0 (`0x01`) на прошивке 0x0630 писался без ошибок, но
  моторы не двигались. Enhanced (прошивка ≥ 0x0224 / Edge): `valid_flag0` bit 1
  + `valid_flag2` bit 2 (improved rumble emulation); Legacy: `valid_flag0` bits
  0+1; для явных нулей valid-биты сохраняются. DualSense USB/BT (CRC
  подписывается) и DualShock 4 USB/BT.
- `src/hid.rs`: при открытии читается feature report 0x20 (прошивка, байты
  44–45) и выбирается `RumbleMode`; режим пишется в журнал («DualSense:
  прошивка 0x0630, вибрация — улучшенная (improved rumble)»). При активном
  локаторе обычные эффекты подавляются; rumble-пакет отправляется по фронтам и
  обновляется каждые 40 мс, пока пульс активен (OFF — один явный нулевой
  пакет); ошибка записи логируется warn один раз; любая активность контроллера
  отменяет поиск; при отключении — cancel. В режиме энергосбережения «Сон»
  активный локатор не пропускается.
- `src/web.rs`: маршруты `/api/gamepad/find` (GET/POST/DELETE), поле `locator`.
- UI: `#fx-under`, `#fx-over`, `#hdr-daypart` (SVG-иконка), `#ob-theme-seg`,
  `data-simple-effects`/`data-app-effects`, `data-find-gamepad`,
  `#simple-gamepad-card`/`data-pad-btn`/`data-pad-stick`; CSS-слой не меняет
  сетку (`.app { position: relative; z-index: 1; }`, `fx-over` z-index 40 ниже
  модальных окон/онбординга 60+, `pointer-events: none`).
- `docs/ROUNDTABLE-0.2.10-rc3-UX.md`, `docs/TODO.md`: стол UX/UI и список задач.
- `extensions/swipe-keypad` (0.3.0): тест-онли правка — при `test_editable`
  (unit-тесты) не опрашивается физическая клавиатура/мышь, иначе нажатия
  пользователя во время прогона закрывали оверлей в тестах и давали плавающие
  падения; поведение продукта не изменилось. Zip пересобран, манифест обновлён.

## Проверки

- Unit: `dualsense-mouse` **235 passed, 4 ignored** (+6 к rc2: тайминги
  локатора 2, кодирование вибрации 4 — выбор режима по прошивке, Enhanced-
  пакет и CRC, rich-event пульс, rumble-only пакеты); `dsm-security` **11
  passed, 1 ignored**; STT 62; `dsm-reporter` 11; Swipe-KeyPad 43.
- Host QA (`tests\qa\run-qa.ps1`): **171 passed, 0 failed, 0 critical**
  (unit 4, artifacts 27, web-ui 83, buttons-smoke 10, reporter-smoke 13,
  stt-smoke 34); отчёт `tests/qa/reports/qa-20261225-035153/qa-report.md`.
  Новые проверки web-ui: `ui_effects_default_auto`, `ui_effects_roundtrip_off`,
  `ui_effects_restored_auto`, `rc3_theme_daypart_fx_gamepad_js_present`,
  `rc3_theme_daypart_fx_gamepad_css_present`, `gamepad_find_idle_contract`,
  `gamepad_find_start_or_fail_closed`, `gamepad_find_cancel_idle`, headless Edge:
  `edge_rc3_daypart_snow_gamepad_rendered` (виджет времени суток, `data-fx="snow"`,
  диаграмма геймпада, кнопка «Найти геймпад», переключатель эффектов),
  `edge_advanced_rc3_effects_and_find_controls`.
- VM QA (Windows 11, `run-qa.ps1 -Vm`): **314 passed, 0 failed, 0 critical**
  (включая `windows-vm`: **142 passed, 0 failed**; новая проверка
  `ui_effects_default_auto_in_vm`); отчёт
  `tests/qa/reports/qa-20261225-035258/qa-report.md`.
- Живой тест SOS (DualSense по USB, прошивка 0x0630, сборка
  `dist\DualSenseMouse.exe` в `--dry-run --paused`): `POST /api/gamepad/find`
  → вибрация в ритме SOS ощущалась, нажатие кнопки на геймпаде немедленно
  остановило её (журнал: «Поиск геймпада остановлен: нажата кнопка/стик на
  геймпаде»), ошибок записи нет. Bluetooth-вибрация живьём не проверялась
  (unit: CRC и раскладка BT-пакета).
- Ручная проверка MSI rc3: финальный MSI установлен на хост (`msiexec /i ... /qn`,
  exit=0); SHA-256 установленных `DualSenseMouse.exe` и `dsm-security.exe`
  совпали с `dist` (`3693e33b…` / `72f5fe76…`); `/api/bootstrap` установленного
  приложения: `version=0.2.10-beta-rc3`, `ui_effects=auto`, DualSense USB
  подключён; журнал: «DualSense: прошивка 0x0630, вибрация — улучшенная
  (improved rumble)».
- Артефакты: MSI `b5a67a2b461084a8…cde02780` (3 674 112 байт), portable
  `2d71ce8a8c67bca6…05a3ddecd` (3 395 864), `stt-0.2.2.zip`
  `0ed2bab83b8023b5…7a9670a62c` (36 714 686), `swipe-keypad-0.3.0.zip`
  `d63356c67a8d5554…5f42c89a` (1 219 661), `dsmvmouse-1.0.0.zip`
  `8feb0a174b3b3f1f…a4a57db0` (31 495), `update-manifest.json`
  `8927eab433b1bf39…6a841b06` + `.sig` `351dee4f04f31121…5d903c2c`
  (RSA-3072 PSS/SHA-256), `SHA256SUMS.txt` `fbba66319bba491a…cc5fac3`.

## Осознанные ограничения

- Анимация «что за окно» намеренно лёгкая (SVG-виджет + CSS-переходы, без
  тяжёлых Canvas-сцен); полноценные 12 иллюстраций — в rc4+.
- Снег — только зимний сезон в `auto`; другие сезонные эффекты (дождь, листья)
  не входят в rc3.
- Обои из топ-игр Steam за 2 недели (нижний слой) — будущее (rc4+), требуют
  решения по источнику (локальные файлы Steam или Web API) и приватности.
- «Найти геймпад» проверен unit-тестами таймингов/пакетов и API и живым тестом
  на DualSense (USB, прошивка 0x0630: вибрация и остановка кнопкой); на
  DualShock 4 и по Bluetooth вибрация SOS живьём не проверялась.
- Драйвер 1.0.0 и STT 0.2.2 без изменений; Swipe-KeyPad 0.3.0 — только
  тест-онли правка и пересборка zip (поведение продукта то же); остальные
  ограничения rc2 (EULA — черновик, Steamworks — скелет, Windows Hello,
  Authenticode, реальный откат драйвера на Driver Store) сохраняются.
