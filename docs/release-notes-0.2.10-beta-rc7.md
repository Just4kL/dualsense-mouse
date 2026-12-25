# Just4Sense Mouse 0.2.10-beta-rc7 (Бета, RC7) — заметки к релизу

Дата: 2026-12-25. Тег: `v0.2.10-beta-rc7`. База: 0.2.10-beta-rc6. Состав:
ядро/UI **0.2.10-beta-rc7**, голосовой оператор **STT 0.2.3**,
**Swipe-KeyPad 0.3.1**, драйвер HID **1.0.0** (без пересборки). Схема настроек
ядра — **v11** (без изменений); журнал батареи — v2.

RC7 — первый релиз цикла RC7–RC10: закрывающие QA, тонкая настройка и
балансировка, подготовка к Steam и User Market (Free + Shareware).

## Главное

- **Архитектура версий и редакций (подготовка к Steam / User Market):**
  - единый числовой компаратор версий `src/version.rs`: `beta-rc6 < rc7 <
    beta-rc10`, стабильные выше prerelease; используется апдейтером и
    совместимостью расширений (`min_app`), 5 табличных тестов;
  - `src/edition.rs`: compile-time редакции **Direct** (по умолчанию), **Free**,
    **Shareware**, **Steam** (cargo features `edition-*`) и `UpdatePolicy`
    (self-update/модули/драйвер, DOOM, гейтинг, канал по умолчанию); конфликт
    нескольких edition-feature — ошибка компиляции;
  - `license.rs`: mock-энтайтлменты (`DSM_STEAM_MOCK`/`DSM_MOCK_ENTITLEMENTS`)
    компилируются только в test/debug и недоступны в релизной сборке;
    `feature = "steam"` реально гейтит Steam-провайдер; `/api/license` отдаёт
    `edition`; в default Direct гейтинг по-прежнему выключен («Все функции
    доступны»);
  - `build-update-manifest.ps1`: необязательное поле манифеста `edition`
    (`direct` по умолчанию, `-Edition` для будущих вариантов);
  - `Model::UpdateChannel::default()` учитывает редакцию (Direct → prerelease,
    Free/Shareware/Steam → stable); в Steam-редакции апдейтер и DOOM отключены.
- **Безопасность обновления драйвера (user-space, драйвер 1.0.0 не менялся):**
  - `snapshot_oem_infs` теперь fail-closed (`Result`): ошибка чтения Driver Store
    отменяет обновление до UAC; после сбоя установки откат не удаляет ничего, если
    не удалось перечитать снимок;
  - перед elevated `/delete-driver` INF обязан быть драйвером DSM:
    `ROOT\DSMVMOUSE`, `CatalogFile = dsmvmouse.cat`, корректный `DriverVer`;
    чужой/неопознанный `oemNN.inf` не удаляется;
  - на время UAC/`pnputil`/health/rollback движок закрывает handle драйвера
    (`Shared.driver_update` / `driver_handle_open`) и временно работает через
    SendInput — PING проверяет новый инстанс;
  - после отката проверяется исчезновение пакета и PING (10 с); результат
    честно пишется в сообщение/лог;
  - `parse_inf_driver_version` безопасен для UTF-8 BOM и не-ASCII строк;
    `DriverError::Abi { expected, got }` + подсказки Win32 (5/1167);
    `probe_driver_version` не считает сломанный драйвер здоровым;
  - UI/доки без dev-путей и «без драйвера ядра»; исправлены противоречия
    TRUST/ROLLBACK/HID-DRIVER/README-COMMERCIAL-CERT/install.ps1 (OV/IV достаточно
    для обычной Windows 10/11, attestation/WHQL — для S mode/Server/WU/WDAC).
- **UX/UI — тонкая настройка и балансировка:**
  - **Обновления в простом режиме:** компактная сводка + основная кнопка +
    `<details>Все компоненты (N)</details>` (без changelog, `upd-foot` и
    dev-заметок); `updateVersionsHtml` показывает «доступно: vX» только если
    версия действительно новее; время проверки без секунд;
  - **Обои:** баланс яркости/блюра/вуали и прозрачности сайдбара/шапки — обои
    заметны в тёмной и светлой теме при непрозрачных карточках; QA-проверка
    сравнивает пиксели сайдбара (light 1440: Δmean 6.5/255, std 2.1 vs 0.7);
  - **Единые высоты контролов:** `--ctl-h: 38px`, `.seg` 38 px, `.seg-sm` 34 px,
    `.ui-mode-switch`/`.theme-toggle`/`.save-pill`/`.btn-pause` 38 px; единые
    паддинги simple-карточек; CDP-проверка: все 6 контролов = 38 px;
  - **Xbox в простом режиме:** `controller_kind === 'xbox_wireless'` → схема с
    A/B/X/Y, LB/RB, LT/RT, подписи тачпада/mute/PS скрыты, заголовок «Схема
    Xbox-геймпада», карточка гироскопа скрыта;
  - **Шеврон `<select>` в светлой теме:** `#4B5B70` (контраст 6.4:1 на
    `--surface-2`), проверено QA;
  - **Чистый копирайт:** убраны «rc2», «гейтинг выключен», `driver/install.ps1`,
    `driver/ репозитория`, `.vdf`/`librarycache` из пользовательских текстов;
    «Все функции доступны» в лицензии; технические детали — в advanced;
  - **Адаптив и доступность:** планшет ≤1080 px переходит на компактную
    статичную шапку (1024: topbar 108 px, без переполнения); мобильная шапка
    компактнее (бренд+навигация в одной строке, первый баннер/карточка на 293 px
    при 390×844); `scroll-padding-top: 132px`; стрелки ←/→/Home/End в
    ARIA-вкладках «Системы»; `aria-live` у статуса сохранения; `<h2>` у
    заголовка подключения;
  - **Баннеры/тема/логи/DOOM:** грамматика «откройте карточку обновлений»,
    «Геймпад не найден» не дублируется в simple, компактный dry-run баннер;
    `theme-early.js` применяет последнюю тему до первой отрисовки (CSP-safe,
    без inline-скрипта); логи скроллятся с липким заголовком; ретро-заставка
    DOOM пропускается кликом или Esc; микротипографика 11.5→12 px.
- **STT 0.2.3 (новый zip):**
  - `--check-config` валидирует **сырой** JSON (неизвестный `type`, пустой
    `target`, битый JSON, дубли фраз, shell без `shell_enabled=true` → exit 2,
    `ok:false`); 72 unit-теста (было 62);
  - будильники: все просроченные группируются в один сигнал, состояние
    «звонит», «Jarvis, стоп/отмена» останавливает сигнал и overlay; следующий
    запуск считается DST-безопасно через Windows timezone API;
  - удалён `#![allow(dead_code)]`/мёртвый код, убраны прод-`expect`/
    `unreachable!`; ошибки/overlay/манифест двуязычны (EN/RU), заголовок overlay
    `Just4Sense Voice`; config/alarms/API 2 без изменений;
  - host: `package` в манифесте проверяется preflight'ом; битый
    `stt/config.json` сохраняется как `config.json.corrupt-<unix>`, UI показывает
    предупреждение; карточка STT без «0.2.1»; включение PowerShell/cmd требует
    явного подтверждения; QA-версии читаются из manifest.
- **Swipe-KeyPad 0.3.1 (новый zip):**
  - **P0-атрибуция:** в `dist/extensions/swipe-keypad` и zip входят `SOURCES.md`
    и `THIRD_PARTY_NOTICES.md` (FrequencyWords MIT, Leipzig/synth-inc CC BY 4.0
    с полным текстом и изменениями, FlorisBoard-мотивы, Rust-крейты); root
    `THIRD-PARTY-NOTICES.md` обновлён; `package` проверяется `build.ps1` и хостом;
  - настройки: `<data_dir>\swipe\config.json` (`opacity` 10–100, `language`
    auto/ru/en, `auto_cap`, `quick_replies` до 32 фраз, `reset_adaptation`),
    `swipe/adaptation.json`; API `/api/swipe/config` и карточка «Swipe-KeyPad:
    настройки» в UI; EN/RU подписи и статусы overlay;
  - надёжность: preflight `model.json`/`lexicon.bin` с кодами `E_*`, пустой/
    одноязычный словарь отклоняется, reporter инициализируется до загрузки
    ресурсов; хост ограничивает респавны (backoff 3→48 с, остановка после 6
    быстрых сбоев до ручного переключения);
  - LMB-reopen только по реальному редактируемому элементу через UIA
    ElementFromPoint; исправлены fallback предсказаний при пустом префиксе и
    pending-кандидат; 65 + 2 теста (было 43 + 1).
- **QA-долги:** новые CDP-проверки (высоты контролов, видимость обоев по
  пикселям, планшет 1024×768, стрелки ARIA-вкладок), API настроек Swipe-KeyPad,
  предупреждение о битом конфиге STT, статическая проверка отсутствия
  dev-жаргона, де-хардкод версий STT/Swipe в host/VM QA; Swipe-KeyPad 0.3.0→0.3.1
  и STT 0.2.2→0.2.3 в manifest/changelog/доках.

## Технические детали

- `src/version.rs` (новый): `Version`, natural prerelease compare, `core_at_least`;
  `updater.rs` и `extensions.rs` используют общий компаратор.
- `src/edition.rs` (новый): `Edition`, `UpdatePolicy`, `policy_for`,
  `current()/current_policy()`; cargo features `edition-free`,
  `edition-shareware`, `edition-steam`; `Cargo.toml` дополнен, версия
  `0.2.10-beta-rc7`.
- `src/license.rs`: `compose_status_with(edition, …)`, cfg-gated mock/provider,
  `edition`/`note` в `/api/license`; `src/model.rs`, `src/doom.rs`,
  `src/updater.rs` используют `edition::current_policy()`.
- `src/updater.rs`: fail-closed `snapshot_oem_infs() -> Result`, `validate_dsm_inf_text`,
  `is_dsm_driver_store_inf`, `DriverUpdatePause`, проверка PING после отката,
  `parse_inf_driver_version` байтово-безопасен; `src/driver.rs`: `DriverError::Abi`,
  `win32_hint`; `src/inject2.rs`, `src/state.rs`: `driver_update`/`driver_handle_open`.
- `src/swipe_config.rs` (новый) + `src/web.rs`: `GET/PUT /api/swipe/config`
  (санитизация, `reset_adaptation` one-shot, перезапуск включённого расширения).
- `src/extensions.rs`: `package` preflight в `validate_package`, backoff/лимит
  респавнов (`MAX_CONSECUTIVE_CRASHES=6`, 3→48 с), сброс при переключении.
- `src/stt_config.rs`: резервная копия битого `config.json` + `config_warning`.
- `src/web.rs` + `src/ui/theme-early.js` (новый): CSP-safe ранняя тема.
- UI: `src/ui/app.js` (updates, `versionCmp`, Xbox-схема/гироскоп, Swipe-карточка,
  STT-подтверждение shell и предупреждение, баннеры, стрелки вкладок, DOOM skip),
  `src/ui/style.css` (RC7-блок: высоты, обои, адаптив ≤1080/560, логи, skip,
  Swipe-карточка), `src/ui/index.html` (`theme-early.js`, `aria-live`, кнопка
  пропуска заставки).
- Расширения: `extensions/stt` 0.2.3 (14 изменённых файлов, +11 тестов),
  `extensions/swipe-keypad` 0.3.1 (config/resources/ui/notices, +22 теста).
- Документы: `docs/ROUNDTABLE-0.2.10-rc7.md` (пять ревизий + план RC7–RC10),
  README/TRUST/UPDATES/BATTERY/STT/VOICE-OPERATOR/SWIPE-KEYPAD/EXTENSIONS/
  HID-DRIVER/ROLLBACK/TODO, `THIRD-PARTY-NOTICES.md`, changelog.

## Проверки

- Unit: `dualsense-mouse` **269 passed, 4 ignored**; `dsm-security` **16 passed, 1 ignored**;
  STT **72 passed**; Swipe-KeyPad **65 + 2 passed**; `dsm-reporter` 11;
  `cargo check --bins` — 0 предупреждений (также `--features steam`,
  `edition-shareware`).
- Host QA (`tests\qa\run-qa.ps1`): **220 passed, 0 failed, 0 critical**; отчёт `tests/qa/reports/qa-20261225-142849/qa-report.md`.
- VM QA (Windows 11, `run-qa.ps1 -Vm`): **368 passed, 0 failed, 0 critical (включая `windows-vm` 148/148)**; отчёт `tests/qa/reports/qa-20261225-144849/qa-report.md`.
- Ручные проверки: финальный MSI `DualSenseMouse-0.2.10-beta-rc7-x64.msi` установлен на хост поверх rc6 (`msiexec /i … /qn AUTOSTART=0 TRAYSTART=0`, exit=0); SHA-256 установленных `DualSenseMouse.exe` (`43923c56…`), `dsm-security.exe` (`2b48c414…`), `doom.exe` и `doom1.wad` совпали с `dist`; `/api/bootstrap` установленного приложения: `version=0.2.10-beta-rc7`, `ui_theme=auto`, `ui_effects=auto`, `ui_effect_theme=auto`, `ui_steam_wallpaper=false`, `auto_update=false`, `update_pin_required=false`, `energy_saver=true`, `game_haptics.enabled=false`, `gyro_enabled=false`/`gyro_activation=l3`, `doom.layout=classic`; `/api/license`: `edition=direct`, `gating_enabled=false`, `source=none`; модули обновлений: app/swipe-keypad/stt/hid-driver; рабочий набор при старте 21,3 МБ (UI не выгружен). Первый VM-прогон выявил только устаревшие синтетические версии и старое имя STT в VM-тестах; исправлены `stage2.ps1`/`20-app-smoke.ps1`/`30-updates-pin.ps1` без изменения продукта.
- Артефакты: MSI `78fe5992149d0a58bf6727d0aad7db888ce34f810e1e030cecee702999356a61` (3 731 456 байт); portable `78d65cec43d5c3d6cf3a000b88c00950483673b2d5ae928b162274dcbc2350b4` (3 454 188); `stt-0.2.3.zip` `7475d471f7cbef92fab3d9015fed0c57b67735856c5e1a9fa2b5a72877714cb2` (36 729 302); `swipe-keypad-0.3.1.zip` `a6c140df380e489d6adddcdae39b55c95b54a134efb6374cb73b1c522a0f6222` (1 266 234); `dsmvmouse-1.0.0.zip` `8feb0a174b3b3f1fb3431bc82651e2c99fb11a1becd03bdf240b1fa8a4a57db0` (31 495); `update-manifest.json` `843029e31744599fc54f3a489efdefb410e658a9e9b819ff84dbb3f5fcfb0a26` (93 479; `edition=direct`, app rc7/swipe 0.3.1/stt 0.2.3/hid-driver 1.0.0); `update-manifest.json.sig` `fce4ef401a3243a98ec92193d78cd99eba7ce439839bdba413a58a15ca75debc` (384, RSA-3072 PSS/SHA-256); `SHA256SUMS.txt` `cc58c2988c5117ccb07a55ffdafb7461fc19da534434bae7ac6b234d6bb35227` (645).

## Осознанные ограничения

- Живая проверка Xbox-геймпада и микрофона STT на физическом железе не
  выполнялась (устройств нет на хосте); XInput/HID и голосовой контур покрыты
  unit/QA, ручной прогон — за владельцем.
- Драйвер 1.0.0 не пересобирался; коммерческая подпись (OV/IV или EV +
  attestation), реальный откат на подписанном пакете в Driver Store, стресс
  сна/WUDFHost и end-user установщик без devcon — внешние блокеры (сертификат,
  стенд).
- Реальные варианты сборок Free/Shareware/Steam, гейтинг Shareware, установка
  лицензии в VM, Steamworks за `feature="steam"` с AppID, English EULA/UI и
  генерация notices по Cargo.lock — запланированы на RC8–RC9 (см.
  `docs/ROUNDTABLE-0.2.10-rc7.md`).
- Крупные модули (`web.rs::handle_inner`, `updater.rs`, `engine2.rs`) не
  дробились; общий `crates/dsm-uia`/`dsm-ext-proto` и allocation-free декодер
  Swipe — RC8+.
- Внешние ограничения rc2–rc6 (EULA/English, Steamworks, Windows Hello/WinRT,
  Authenticode, реальный `pnputil`-откат, BT/DS4 SOS живьём) сохраняются.
