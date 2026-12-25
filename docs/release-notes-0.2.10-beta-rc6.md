# Just4Sense Mouse 0.2.10-beta-rc6 (Бета, RC6) — заметки к релизу

Дата: 2026-12-25. Тег: `v0.2.10-beta-rc6`. База: 0.2.10-beta-rc5. Состав:
ядро/UI **0.2.10-beta-rc6**, голосовой оператор **STT 0.2.2**,
**Swipe-KeyPad 0.3.0**, драйвер HID **1.0.0** (без изменений). Схема настроек
ядра — **v11** (без изменений); журнал батареи — v2.

RC6 добавляет поддержку Xbox Wireless Controller и закрывает накопленные
legacy- и QA-долги; крупных изменений политики безопасности нет.

## Главное

- **Xbox Wireless Controller (Xbox One / One S / Series X|S / Elite) — по проводу
  и Bluetooth:**
  - провод и беспроводные геймпады, видимые Windows как XInput, читаются через
    **XInput 1.4** (динамическая загрузка `xinput1_4.dll` с фолбэком на 1.3 /
    9.1.0): `XInputGetState` (слоты 0–3, ~250 Гц), `XInputSetState` (вибрация),
    `XInputGetBatteryInformation` (транспорт и примерный заряд),
    `XInputGetCapabilities`;
  - геймпады, доступные только как Bluetooth HID (например Xbox One S по
    Bluetooth), читаются HID-фолбэком (отчёт `0x01`): стики 16-бит, триггеры
    10-бит, hat, кнопки; layouts Series X|S (разреженный 15-кнопочный + Share),
    Elite Series 2 (компактный + Guide на длинных отчётах), One S (компактный
    16-байтный / разреженный длинный);
  - маппинг: A/B/X/Y → ×/○/□/△, View → Create, Menu → Options, Guide → PS,
    Share → Mute, LB/RB → L1/R1, LT/RT → L2/R2, LS/RS, D-pad, стики;
  - «Найти геймпад» (SOS-вибрация) работает через `XInputSetState` или HID-отчёт
    `0x03`; DualSense-пакеты эффектов для Xbox не отправляются;
  - тачпада и гироскопа у Xbox нет; при одновременном подключении приоритет у
    Sony-геймпада (Sony HID → Xbox Bluetooth HID → XInput);
  - UI (заголовок подключения, онбординг, boot-оверлей, подсказки) упоминает
    Xbox Wireless Controller; `controller_name`/`controller_kind` в API —
    «Xbox Wireless Controller» / `xbox_wireless`.
- **«Система → Оформление»:** эффекты, набор эффектов и обои Steam вынесены из
  сворачиваемого блока под «Вводом» в отдельную вкладку **«Оформление»** (id
  `look`). В карточке и в простом режиме показывается **превью выбранной
  обложки** (`.steam-preview`) с названием игры; превью синхронизируется после
  отрисовки экрана «Система». Подзаголовок «Системы» обновлён под состав
  вкладок.
- **Закрытие legacy-долгов:**
  - удалены 6 мёртвых файлов Rust (~4000 строк): `src/app.rs`, `src/config.rs`,
    `src/engine.rs`, `src/inject.rs`, `src/shared.rs`, `src/hid_worker.rs`;
  - `wide()` в `tray.rs`, `overlay.rs`, `shortcut.rs`, `tester.rs`, `updater.rs`
    сведён к `win::to_wide`; чтение HKCU в `updater.rs` — к
    `win::reg_query_hkcu_sz`;
  - удалены мёртвые заглушки `_unused`, `_assert_handle`,
    `ARROW_DEADZONE_UNITS`, `is_foreground_window`; добавлены unit-тесты
    HTTP-слотов `state` и `memtrim::memory_info`;
  - удалены 7 определений неиспользуемых CSS-переменных; декоративным SVG в
    `index.html` добавлен `aria-hidden="true"` (3 интерактивные схемы геймпада
    сохранили `role="group"`/`aria-label`).
- **Закрытие QA-долгов:**
  - `tests/qa/cdp-eval.ps1` — CDP-хелпер на PowerShell + `ClientWebSocket`:
    точный viewport (390×844 / 1440×900), ожидание загрузки, `PreExpression`,
    JS-метрики, PNG-скриншоты;
  - `suite-web-ui.ps1`: проверки `scrollWidth<=390` и hit-test слоёв
    (`#fx-over`/обои не перехватывают клики), синтетический локальный
    Steam-фикстур (`New-QaSteamFixture`, `DSM_STEAM_ROOT` при
    `DSM_TEST_HOOKS=1`) для обоев и превью, RC6-проверки вкладки «Оформление»
    и Xbox-текстов;
  - `tests/vm`: де-хардкод путей и версий — версия из `Cargo.toml` →
    `version.txt` в ISO → `$version` в stage-скриптах; `DSM_REPO_ROOT`,
    `DSM_VM_DIR`, `DSM_PYLIBS`, `DSM_LICENSE_KEY`; порты QEMU из env;
  - `run-qa.ps1`: Python через `DSM_PYTHON`/стандартные пути/`PATH`,
    автоочистка старых отчётов (`-KeepReports`, по умолчанию 12).
- **UX/UI-тест обоев с картинкой из стандартной папки тем Windows** (временный
  Steam-фикстур, после теста путь и хвосты удалены): сняты 2 скриншота 1440×900
  (тёмная/светлая), мобильный 390×844 и вкладка «Оформление». Перекрытий нет:
  карточки непрозрачны, `#fx-over` (z-index 0) и обои (`pointer-events: none`)
  под `.app` (z-index 1), hit-test в центре переключателя темы и первой
  карточки возвращает элементы внутри `.app`; контраст текста 6.17–17.77:1;
  `scrollWidth` 1430≤1440 и 390≤390; обои видны в сайдбаре/топбаре/зазорах.

## Технические детали

- Новый модуль `src/xbox.rs`: динамическая загрузка XInput, преобразование
  `XINPUT_GAMEPAD` → `ControllerState`, `xinput_transport_and_battery`,
  `is_xbox_hid_product`, `parse_bt_report(product_id, buf)` (компактный/
  разреженный layouts), `encode_bt_rumble(left, right)` (отчёт 0x03).
- `src/dualsense.rs`: `ControllerKind::XboxWireless` (`xbox_wireless`,
  «Xbox Wireless Controller»), `is_xbox()`; `parse_report_for` для Xbox
  возвращает `None` (парсит `xbox::parse_bt_report`). `src/feedback.rs`:
  `encode_for_mode`/`encode_rumble_for` для Xbox не формируют DualSense-пакеты.
  `src/game_feedback.rs`: `effects_for` для Xbox возвращает `None`.
- `src/hid.rs`: единый воркер — Sony HID (приоритет) → Xbox Bluetooth HID-фолбэк
  (тот же `read_loop`, без Sony-tickle/эффектов, SOS через HID 0x03) → XInput
  (`read_loop_xinput`, опрос ~250 Гц, батарея/транспорт раз в 2 с, SOS-вибрация
  через `XInputSetState`). При отмене локатора на Xbox вибрация явно гасится
  (у Xbox нет эффект-рантайма).
- `src/steam_art.rs`: QA-хук `DSM_TEST_HOOKS=1` + `DSM_STEAM_ROOT` (добавляет
  временный локальный Steam-корень первым; в продакшене не активен).
- UI: `SYSTEM_TABS` (`input`, `gamepad`, `gyro`, `look` → «Оформление»,
  `extensions`, `updates`, `system`), `sys-look-card`, `.steam-preview`
  (CSS-блок rc6), `applySteamWallpaperDom()` обновляет все превью и вызывается
  после `layoutSystemTabs`, обновлённые тексты онбординга/подсказок.
- `tests/qa/common.ps1`: `DSM_STEAM_ROOT` в `Start-QaApp`, `New-QaSteamFixture`;
  `tests/qa/cdp-eval.ps1`; `tests/qa/suite-web-ui.ps1` — RC6/CDP/фикстур;
  `tests/qa/run-qa.ps1` — `-KeepReports`, поиск Python, `DSM_VM_DIR`.
- `tests/vm/build_app_media.py`, `run_app_vm.py`, `stage2.ps1`, `stages/*.ps1` —
  пути/версия из env/Cargo.toml/`version.txt`.
- Документы: `README.md`, `docs/TRUST.md`, `docs/UPDATES.md`, `docs/BATTERY.md`,
  `docs/TODO.md` (A4), `docs/ROUNDTABLE-0.2.10-rc6.md`,
  `release/update-changelog.json` (запись rc6), `tests/qa/README.md`,
  `tests/vm/README.md`.

## Проверки

- Unit: `dualsense-mouse` **253 passed, 4 ignored** (включая 11 `xbox::tests`);
  `dsm-security` **11 passed, 1 ignored**; STT 62; `dsm-reporter` 11; Swipe 43;
  `cargo check --bins` — 0 предупреждений.
- Host QA (`tests\qa\run-qa.ps1`): **199 passed, 0 failed, 0 critical**; отчёт `tests/qa/reports/qa-20261225-084702/qa-report.md`.
  Новые проверки: `rc6_look_tab_and_steam_preview_js_present`,
  `rc6_look_tab_and_steam_preview_css_present`,
  `rc6_xbox_wireless_controller_copy_present`,
  `steam_qa_fixture_art_size`, `edge_rc6_steam_wallpaper_and_preview_rendered`,
  `edge_cdp_mobile_390_no_horizontal_overflow`,
  `edge_cdp_layers_and_wallpaper_hit_test`,
  `edge_rc6_look_tab_panel_rendered`; усилен
  `steam_recent_enabled_local_contract` (фикстур).
- VM QA (Windows 11, `run-qa.ps1 -Vm`): **347 passed, 0 failed, 0 critical** (включая `windows-vm` **147 passed, 0 failed**; агрегированная строка `windows-vm` — 148/148 с `vm_run_completed`); отчёт `tests/qa/reports/qa-20261225-084809/qa-report.md`.
- Ручные проверки и UX-тест обоев: финальный MSI `DualSenseMouse-0.2.10-beta-rc6-x64.msi` установлен на хост (`msiexec /i … /qn`, exit=0); SHA-256 установленных `DualSenseMouse.exe`/`dsm-security.exe` совпали с `dist` (`9b66cafa…` / `9c1c0c2d…`); `/api/bootstrap`: `version=0.2.10-beta-rc6`, DualSense USB подключён, `ui_theme=auto`, `ui_effects=auto`, `ui_effect_theme=auto`, `ui_steam_wallpaper=false`. Замер памяти сервиса rc6 после «Выгрузить UI из памяти»: рабочий набор 0,1 МБ (131 КБ), приватные байты 7,4 МБ (до выгрузки 5,5–26,8 МБ). UX-тест обоев: 2 скриншота 1440×900 (тёмная/светлая) + 390×844 + «Оформление»; hit-test и контраст (6,17–17,77:1) пройдены, обои не перекрывают контент; временный фикстур, путь к картинке и хвосты удалены.
- Артефакты: MSI `aef279b4a99e47f6…24d2647270` (3 706 880 байт), portable
  `08e74f85d9165392…be9aeceb0f` (3 426 719), `stt-0.2.2.zip`
  `0ed2bab83b8023b5…7a9670a62c` (36 714 686), `swipe-keypad-0.3.0.zip`
  `d63356c67a8d5554…f05f42c89a` (1 219 661), `dsmvmouse-1.0.0.zip`
  `8feb0a174b3b3f1f…a8a4a57db0` (31 495), `update-manifest.json`
  `42b7aafb8f0657b8…a1b9aec4fc` + `.sig` `f8ceca54c887eaf2…5f4dd2ea63`
  (RSA-3072 PSS/SHA-256), `SHA256SUMS.txt` `f94a47eea962029b…68c6c7f3ec`.

## Осознанные ограничения

- Живая проверка Xbox-геймпада на физическом устройстве (USB и Bluetooth) на
  хосте не выполнялась — устройства нет; XInput DLL загружается, слоты
  опрашиваются, маппинг и HID-отчёты покрыты 11 unit-тестами.
- `XInputGetBatteryInformation` даёт 4 градации заряда (5/25/60/100%);
  HID-фолбэк заряд не читает. Guide/Share недоступны через XInput.
- Приоритет Sony → Xbox HID → XInput фиксируется при открытии; автоматического
  переключения между одновременно подключёнными Xbox и Sony нет.
- STT 0.2.2 / Swipe-KeyPad 0.3.0 / драйвер 1.0.0 не пересобирались; прод-
  `unwrap/expect` в расширениях и общий `crates/dsm-uia` — со следующими
  версиями расширений.
- Остаются на 0.2.11+: разбиение `web.rs::handle_inner`/крупных функций
  `updater.rs`, отдельный экран DOOM, полная консолидация 7 блоков
  `prefers-reduced-motion`, попиксельный регресс скриншотов; внешние
  ограничения (EULA/English, Steamworks, Windows Hello/WinRT, Authenticode,
  реальный `pnputil`-откат, BT/DS4 SOS живьём) сохраняются.
