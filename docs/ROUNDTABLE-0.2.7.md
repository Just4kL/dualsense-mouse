# Стол переговоров 0.2.7 (Бета): голосовой оператор Jarvis (STT 0.2.0)

Дата: 2026-12-24. Предмет: превращение голосового ввода DualSense Mouse из
диктовщика в локального голосового оператора Windows: диктовка + команды,
кодовое слово **Jarvis / Джарвис**, адаптивный словарь (включая мат и
разговорные формы), контролируемые PowerShell/cmd действия, будильники и
таймеры, переключатель языка **AUTO / РУС / ENG**.

База: DualSense Mouse 0.2.6 (Бета), STT 0.1.1. Цель релиза: **DualSense Mouse
0.2.7 (Бета) / STT 0.2.0**. Решение принято после согласования с владельцем
продукта: «Ок. Поехали».

## 1. Решения, принятые к реализации

1. **Кодовое слово — «Jarvis» / «Джарвис».** Команда всегда начинается с него
   (допускаются распознанные варианты `jarvis`, `джарвис`, `жарвис`, а также
   вводное `эй`/`hey`). В режиме «Авто» и в режиме «Команды» префикс
   обязателен; в режиме «Диктовка» команды отключены.
2. **Режимы:** `auto` (по умолчанию), `dictation`, `commands`.
   - `auto`: фраза с «Jarvis» → команда; фраза без префикса, которая точно
     совпадает с известной командой или найденным приложением → **не
     вставляется и не выполняется**, оверлей подсказывает сказать «Jarvis, …»;
     остальное — обычная диктовка с прежней проверкой редактируемого поля.
   - `commands`: только команды; запись разрешена без текстового поля.
   - `dictation`: только диктовка, как в STT 0.1.1.
3. **Никакого произвольного выполнения речи.** PowerShell/cmd выполняются
   только для **явно описанных пользователем** команд в `stt/config.json`
   (`custom_commands`), при включённом `shell_enabled` (по умолчанию `false`)
   и с голосовым подтверждением (`Jarvis, подтверди` / `Jarvis, отмена`).
   Распознанный текст никогда не подставляется в командную строку.
   Встроенные команды — только фиксированный allowlist.
4. **Адаптивный словарь:**
   - встроенные русские и английские синонимы глаголов, включая разговорные и
     матерные формы запуска (`ебани-ка`, `въеби`, `вруби`, `запусти`, `открой`,
     `launch`, `fire up` и т.п.);
   - удаление слов-паразитов и частиц (`пожалуйста`, `ка`, `ну`, `давай`,
     `please`, `now`, `just`, …);
   - `app_aliases` — пользовательские голосовые псевдонимы приложений
     (`"танки": "tanki.exe"`), встроенный псевдоним `танки → tanki.exe`;
   - `custom_commands` — произвольные фразы (в том числе с матом) → действие
     `launch` / `powershell` / `cmd`.
   - «Джарвис, ебани-ка танки» разбирается как `launch` цели `танки` →
     `tanki.exe` (через `app_aliases`/PATH/каталог).
5. **Язык: AUTO / РУС / ENG.** В STT добавляется переключатель с подсветкой
   выбранного; по умолчанию **AUTO**: берётся язык системы
   (`GetUserDefaultUILanguage`): русский → `ru`, остальные → `en` (пока
   поддерживаются только RU/EN; таблица расширяется на Kaz/Esp и др. в
   будущем: система → предпочтительная пара). Parser команд двуязычный,
   ответы оверлея локализованы RU/EN. Полная англоязычная версия всего
   веб-UI внесена в list to do (не входит в 0.2.7).
6. **Безопасность и обратная связь:** оверлей показывает, что услышано, что
   выполнено или что требуется подтверждение/уточнение; неоднозначное
   приложение → нумерованный список и выбор «первый/второй» или «отмена»;
   строгий якорный разбор вместо порога уверенности (tinyasr не отдаёт
   вероятность); `dry_run` и CLI `--route-command` для проверки маршрутизации
   без побочных эффектов; аудио не пишется на диск, сеть не используется
   (кроме открытия поиска в браузере по явной команде).

## 2. Встроенные команды 0.2.0

| Группа | Команды (RU / EN) |
|---|---|
| Громкость | «прибавь/убавь звук», «сделай громче/тише», «громкость 30 процентов», «выключи/включи звук» / «volume up/down», «volume 30 percent», «mute/unmute» (Core Audio, шаг `volume_step`, по умолчанию 10%) |
| Окна | «сверни окно», «сверни все окна» / «покажи рабочий стол», «закрой окно» (с подтверждением) / «minimize window», «show desktop», «close window» |
| Приложения | «открой / запусти / включи / вруби / ебани-ка <имя>», «запусти косынку», «открой Telegram» / «open/launch/start/run <app>»; поиск по Start Menu, App Paths/алиасам, UWP (Solitaire Collection и др.) |
| Поиск | «найди в интернете / поищи / загугли <запрос>» / «search for / google <query>» — открывает браузер |
| Буфер и правка | «скопируй», «вырежи», «вставь», «удали [выделенное]», «отмени [последнее]» / «copy», «cut», «paste», «delete», «undo» (SendInput) |
| Будильники | «таймер на N минут/секунд», «будильник через N минут», «будильник на 7:30», «отмени будильник/таймер», «какие будильники» / «timer for N minutes», «alarm at 7:30», «cancel alarm/timer», «list alarms»; хранение в `stt/alarms.json` |
| Подтверждение | «подтверди / да / выполняй», «отмена / нет», «первый / второй / …» / «confirm / yes», «cancel / no», «first / second / …» |
| Пользовательские | `custom_commands`: `launch` (exe/lnk), `powershell`, `cmd`; shell — только при `shell_enabled=true` и подтверждении (если не указано `confirm:false`) |

Полный список глаголов будет пополняться в следующих версиях; парсер и
словарь вынесены в отдельные модули `command/parser.rs`, `command/apps.rs`,
`command/actions.rs`.

## 3. Архитектура STT 0.2.0

```
extensions/stt/src/
  command/
    mod.rs      — Router: режимы, wake-word, pending-подтверждения/выбор, dry-run, i18n
    parser.rs   — нормализация, числа/время, RU/EN-грамматика и сленг
    actions.rs  — Action allowlist и исполнение (dry-run описание)
    apps.rs     — каталог Start Menu, алиасы, UWP/ShellExecute, разрешение неоднозначностей
    volume.rs   — Core Audio IAudioEndpointVolume (raw COM, без новых зависимостей)
    windows.rs  — сворачивание/закрытие окон, SendInput-комбинации
    alarm.rs    — AlarmStore: stt/alarms.json, таймеры/будильники, тик срабатывания
  config.rs     — voice_mode, wake_word, language(auto/ru/en), dry_run,
                  shell_enabled, volume_step, app_aliases, custom_commands
  main.rs       — гейтинг записи по режиму, маршрутизация после ASR, оверлей,
                  подтверждения/будильники, CLI --route-command (dry-run/--route-run)
```

Новые поля конфига аддитивны; старые `stt/config.json` (0.1.x) загружаются с
безопасными значениями по умолчанию (`voice_mode=auto`, `language=auto`,
`dry_run=false`, `shell_enabled=false`).

## 4. Хост 0.2.7: настройки голосового ввода

- `GET /api/stt/config` и `PUT /api/stt/config` — чтение/запись
  `<data_dir>/stt/config.json` (только разрешённые поля UI: `language`,
  `voice_mode`, `dry_run`, `shell_enabled`, `mute_button`, `volume_step`);
  остальные поля файла (hotkey, `app_aliases`, `custom_commands`) сохраняются.
- После сохранения, если расширение STT включено, хост перезапускает его, чтобы
  новые язык/режим применились сразу.
- В «Система → Расширения» добавляется карточка **«Голосовой оператор Jarvis»**:
  сегменты `AUTO / РУС / ENG` и `Авто / Диктовка / Команды`, тумблеры
  «Mute запускает запись», «Пробный режим (dry-run)», «Разрешить
  PowerShell/cmd команды»; подсказки по кодовому слову и примеры фраз.
- Версия ядра 0.2.7; Swipe-KeyPad 0.3.0 без изменений; STT 0.2.0.

## 5. Ворота качества 0.2.7

- Unit-тесты STT: config (auto-язык, clamp, старые конфиги), parser (RU/EN,
  числа/время, сленг/мат, «ебани-ка танки», guard без префикса), router
  (диктовка/команда/подсказка/неизвестная команда, подтверждение, выбор
  приложения, dry-run, shell off/on), apps (скоринг/неоднозначность/алиасы),
  alarm store (persist/load/cancel/due), inject (комбинации в dry-run),
  host `stt_config` (patch/clamp/roundtrip).
- CLI `stt.exe --route-command "<фраза>" [--data-dir <dir>]` — JSON-результат
  маршрутизации без побочных эффектов; `--route-run`/`--route-confirm` — для
  ручной проверки реальных действий.
- Host QA: API настроек STT, статические проверки UI, `--route-command`
  сценарии (Jarvis + громкость, «ебани-ка танки», диктовка, guard, shell
  off/on dry-run, будильник, EN).
- VM QA: установка MSI 0.2.7, STT 0.2.0 discovered/valid/running/selftest,
  `--version` 0.2.0, новые проверки API/CLI, отсутствие регрессий Mute/STT.
- Релиз: GitHub prerelease `DualSense Mouse 0.2.7 — Бета`, тег `v0.2.7`,
  ассеты app/MSI/zip/Swipe/STT 0.2.0/драйвер/manifest/суммы.
## 6. Реализация и результаты (после правок)

Раздел добавлен по итогам реализации; план в разделах 1–5 сохранён как
согласованный до начала работ.

### 6.1. Что реализовано в STT 0.2.0

- **Кодовое слово «Jarvis» / «Джарвис»** (`parser::strip_wake`): принимаются
  `jarvis`, `джарвис`, `жарвис`, вводные `hey`/`эй`/`ок`/`окей` и пользовательский
  `wake_word` из конфига. Команда без кодового слова в `auto`/`commands` не
  выполняется; в `auto` фраза без префикса, точно совпадающая с командой или
  найденным приложением, **не вставляется и не выполняется** — показывается
  подсказка «Скажите: Jarvis, …».
- **Режимы `auto` / `dictation` / `commands`**: проверка `probe.editable()`
  оставлена для диктовки (и для `auto`, когда результат — диктовка); в
  `auto`/`commands` запись команды разрешена без текстового поля, в том числе
  с Mute геймпада. В `dictation` поведение Mute/подсказок как в 0.1.1.
- **Модули:** `command/parser.rs` (нормализация, числа/время RU/EN, глаголы,
  сленг/мат, слова-паразиты, guard), `command/apps.rs` (Start Menu `.lnk`,
  встроенные псевдонимы, UWP AUMID, `ShellExecuteW`,
  `IApplicationActivationManager`, скоринг и неоднозначность, запрет
  `.bat`/`.ps1` из речи), `command/volume.rs` (raw COM Core Audio),
  `command/windows.rs` (сворачивание/закрытие окон, minimize-all без Win+D),
  `command/alarm.rs` (`stt/alarms.json`, одноразовые таймеры/будильники),
  `command/actions.rs` (allowlist действий, PowerShell `-EncodedCommand`, cmd
  `raw_arg`, скрытые окна), `command/mod.rs` (Router, pending-подтверждения и
  выбор приложений, dry-run, i18n RU/EN).
- **Встроенные команды:** громкость ±/процент/mute/unmute; свернуть окно,
  свернуть все окна/рабочий стол, закрыть окно (подтверждение); запуск
  приложений; копировать/вырезать/вставить/удалить/отменить (SendInput);
  поиск в браузере; таймеры и будильники (создание/список/отмена). Полный
  перечень — `docs/VOICE-OPERATOR.md`.
- **Адаптивный словарь:** встроенные разговорные/матерные глаголы запуска
  (`ебани-ка`, `въеби`, `вруби`, `долбани`, `жахни`, …), удаление филлеров
  (`ка`, `пожалуйста`, `нахуй`, `бля`, `please`, `just`, …), `app_aliases`
  (включая встроенный `танки → tanki.exe`) и `custom_commands`
  (`launch`/`powershell`/`cmd`). «Джарвис, ебани-ка танки» разбирается в
  запуск `tanki.exe` (unit-тест + CLI dry-run).
- **PowerShell/cmd под контролем:** `shell_enabled=false` по умолчанию;
  только `custom_commands`; голосовое подтверждение по умолчанию для shell;
  распознанная речь никогда не попадает в командную строку. PowerShell
  запускается через `-NoProfile -NonInteractive -EncodedCommand` (UTF-16LE
  Base64 — без проблем с кавычками/кириллицей), cmd — `cmd.exe /C` через
  `raw_arg`; `CREATE_NO_WINDOW`, stdio отключён. Реальные запуски проверены
  на хосте маркерными файлами (cmd и PowerShell), громкость — реальным
  изменением/восстановлением, mute/unmute — реальным вызовом Core Audio.
- **Язык AUTO / РУС / ENG:** `resolve_language(language, system_lang)`:
  русская система → `ru`, остальные → `en` (таблица расширяема на будущие
  пары); парсер двуязычный, ответы оверлея и сообщения роутера — RU/EN;
  `--lang`/`language` позволяют явно выбрать. Полная ENG-версия веб-UI
  внесена в list to do (карточка настроек и остальной UI пока на русском).
- **Будильники:** персистентный `AlarmStore` (`stt/alarms.json`, атомарная
  запись, лимит 64, повреждённый файл игнорируется), проверка ~4 раза/с,
  откладывание во время записи, звук `PlaySoundW` + оверлей, одноразовое
  удаление после срабатывания. Ограничение: срабатывают, пока Windows и STT
  запущены; пробуждение из сна/выключенного ПК — отдельный будущий этап.

### 6.2. Хост 0.2.7 и интерфейс

- `src/stt_config.rs`: `GET/PUT /api/stt/config` — валидируемое частичное
  обновление UI-полей (`language`, `voice_mode`, `wake_word`, `dry_run`,
  `shell_enabled`, `mute_button`, `volume_step`), сохранение остальных полей
  файла (hotkey, `app_aliases`, `custom_commands`), атомарная запись.
- `extensions::restart`: при сохранении настроек работающее расширение STT
  перезапускается (disable → wait stop → enable → wait running до 4 с), чтобы
  язык/режим применились без ручного перезапуска; выключенное расширение
  остаётся выключенным.
- Карточка **«Голосовой оператор Jarvis»** в «Система → Расширения»: сегменты
  `Авто / Диктовка / Команды` и `AUTO / РУС / ENG` с подсветкой выбранного,
  тумблеры `Mute запускает запись`, `Пробный режим (dry-run)`, `Разрешить
  PowerShell/cmd команды`, примеры фраз, счётчики команд/псевдонимов, статус
  расширения. Карточка проверена в headless Edge: клики меняют конфиг на
  сервере, STT перезапускается и остаётся `running`; ошибок JS нет. Высота
  вкладки «Расширения» с карточкой — 1314 px (1.46 экрана, 1440×900).
- Версия ядра 0.2.7, STT 0.2.0 (`min_app = 0.2.7`); Swipe-KeyPad 0.3.0 и
  драйвер 1.0.0 не менялись; `dev_inject` для будущих синтетических
  обновлений использует STT `0.2.1`.

### 6.3. Проверки

- Unit-тесты STT: **55 passed, 0 failed** (было 21).
- Host unit: `dualsense-mouse` — **214 passed, 4 ignored** (+2 теста
  `stt_config`), `dsm-security` — 9 passed, 1 ignored, `dsm-reporter` — 11,
  Swipe-KeyPad — 43 (+1 `gen_lexicon`), STT — 55.
- Host QA (`tests\qa\run-qa.ps1`): **122 passed, 0 failed, 0 critical**
  (unit 4, artifacts 27, web-ui 40, buttons-smoke 10, reporter-smoke 13,
  stt-smoke 28); отчёт `tests/qa/reports/qa-20261224-205502/qa-report.md`.
  В stt-smoke: CLI dry-run (volume, guard, dictation, alias, shell off/confirm,
  alarm, unknown, отсутствие alarms.json), API `/api/stt/config` (умолчания,
  roundtrip, перезапуск running STT), манифест STT 0.2.0 / min_app 0.2.7.
- Полный VM QA (`tests\qa\run-qa.ps1 -Vm`): **239 passed, 0 failed, 0 critical** (unit 4, artifacts 27, web-ui 40, buttons-smoke 10, reporter-smoke 13, stt-smoke 28, windows-vm 117); VM **`FINAL RESULT: PASS`**; отчёт `tests/qa/reports/qa-20261224-205618/qa-report.md`, serial-лог `tests/vm/last-run-serial.txt`. В VM пройдены установка MSI 0.2.7, проверка версии 0.2.7 / метки «Бета», Swipe-KeyPad 0.3.0 и STT 0.2.0, CLI `--version`/`--selftest` 0.2.0, dry-run маршрутизация (volume, guard без кодового слова, алиас «танки → tanki.exe», shell off, подтверждение PowerShell, unknown), `/api/stt/config` (умолчания, roundtrip, перезапуск STT `restarted=true` и `running`), energy/game_haptics, синтетическая телеметрия Forza, PIN-гейт, reporter 0.2.7 и rollback приложения 0.2.7 → 9.9.9.
- Установка MSI 0.2.7 на рабочий ПК: установлен MSI 0.2.7 (per-user, `AUTOSTART=0 TRAYSTART=0`, `msiexec` exit 0; установленный `DualSenseMouse.exe` — 2 685 440 байт, SHA-256 `4b5f680c81fc63115a5791e9351fc36c8960ad8a33d40dcde3cce723d8ebc126` совпадает с dist). Расширение STT 0.2.0 установлено в пользовательскую папку `%LOCALAPPDATA%\DualSenseMouse\extensions\stt` (как после обновления модуля; новая версия перекрывает встроенную 0.1.1). Запуск с реальным `%LOCALAPPDATA%\DualSenseMouse`: `/api/bootstrap` — `version=0.2.7`, `version_label=Бета`; физический DualSense по USB (`controller_name=DualSense`, `connected=True`, `transport=usb`, `dry_run=False`); STT 0.2.0 и Swipe-KeyPad 0.3.0 — `running=True`, `error=None`; `GET /api/stt/config` — умолчания (`language=auto, voice_mode=auto, wake_word=jarvis, dry_run=false, shell_enabled=false, volume_step=10`), `PUT` с дефолтами вернул `restarted=true`, STT 0.2.0 снова `running=True`; `energy_saver=true`, `game_haptics.enabled=false`, `live.energy` активен.
- Ручные проверки на хосте: `--route-run` — реальное изменение громкости
  (+1%/−1%), mute/unmute, реальный запуск cmd- и PowerShell-команд из
  `custom_commands` после подтверждения; dry-run — без побочных эффектов.

### 6.4. Осознанные ограничения и следующие шаги

- Полная ENG-локализация веб-UI — в list to do; в 0.2.7 ENG покрывает
  команды/парсер/оверлей, переключатель AUTO/РУС/ENG и API/UI-поля.
- Пары Kaz/Eng, Esp/Rus и др. в `resolve_language` пока не добавлены (AUTO
  для не-русских систем выбирает `en`); архитектура готова к расширению.
- Будильники не будят выключенный ПК/сон (нужна задача Планировщика —
  отдельный этап); сейчас работают при запущенных Windows + STT.
- Файловые «заменить/переместить/удалить» — через `custom_commands`; список
  встроенных команд будет пополняться (парсер и словарь вынесены отдельно).
- tinyasr не отдаёт confidence — вместо порога используется строгий якорный
  разбор и кодовое слово.
