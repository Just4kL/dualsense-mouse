# DualSense Mouse 0.2.5 — Бета

Дата: 2026-12-24. Состав: приложение **0.2.5 (Бета)**, Swipe-KeyPad **0.3.0**,
голосовой ввод **STT 0.1.1**, драйвер HID **1.0.0**, `dsm-reporter` **0.1.0**.
GitHub Release помечен как prerelease; заголовок — **`DualSense Mouse 0.2.5 — Бета`**.

Релиз закрывает живой дефект Swipe-KeyPad и первоочередные пункты разбора
интерфейса. Протокол обсуждения, позиции участников, принятые решения и
отложенные кандидаты — в `docs/ROUNDTABLE-0.2.5.md`.

## Что сделано

### 1. Swipe-KeyPad 0.3.0: словарь, предсказания и пробелы

**Данные и декодер:**

- `data/lexicon.bin` обновлён до формата **v2** (1 967 438 байт):
  **60 000 RU + 50 000 EN** слов вместо 30 000 + 24 000. Исходники —
  полные частотные списки FrequencyWords (MIT, `ru_full.txt`/`en_full.txt`).
  `ё` сохраняется в отображаемом написании (`ещё`, `придётся`), а `chars` для
  геометрии свайпа нормализует `ё → е`; длина слов — до 18 букв. Версия v1
  явно отклоняется.
- **Словесные биграммы:** для каждого слова-контекста хранится до 8 следующих
  слов из корпуса Leipzig Corpora Collection через `synth-inc/predictive-bigrams`
  (CC BY 4.0; атрибуция — `extensions/swipe-keypad/data/SOURCES.md`).
  В словаре 18 645 RU и 19 029 EN пар. После зафиксированного слова строка
  подсказок показывает сначала курируемые разговорные переходы `model.json`,
  затем корпусные предсказания.
- **Контекстный свайп:** `Decoder::decode_with_context` добавляет кандидатам,
  которые обычно следуют за предыдущим словом, ограниченный бонус
  (`heatmap.context_weight = 0.12`). `decode()` остался совместимым вызовом без
  контекста.
- **Память:** подготовленные идеальные пути (`ideal`, `ideal_norm`) хранятся
  как `i16` с масштабом 2048 вместо пар `f32` — вдвое меньше RAM при 110 000
  слов; точность квантования ~0.0005 клавиши. Тест скорости декодера проходит.

**Ручной набор и подсказки:**

- `note_injected_text` и `do_backspace` теперь выставляют `pages_dirty`, поэтому
  при наборе букв D-pad/курсором и после Backspace строка подсказок
  перестраивается сразу и показывает частотные дополнения префикса
  (`прив` → `привет`, `ещ` → `ещё`, `hel` → `hello`, `help`).
- При выборе подсказки или свайпе с совпадающим префиксом вставляется только
  недостающий суффикс: набрано `прив`, выбрано `привет` → вставляется `ет `;
  префикс не дублируется. Несовпадающее слово отделяется пробелом.

**Автоматические пробелы и пунктуация:**

- Быстрый ответ больше не приклеивается к набранной букве: `А` + `Ок`
  → `А Ок ` (раньше было `АОк `). Для быстрых ответов добавлен общий
  `commit_phrase`: ведущий пробел при незавершённом ручном слове, завершающий
  пробел кроме `! ? . , ; :`.
- Ручная буква после свайпа/подсказки сбрасывает признак «наш пробел»:
  `Привет ` + ручная `д` + `.` → `Привет д. `, буква больше не удаляется
  Backspace’ом при вводе знака препинания.
- Свайп и подсказка всегда завершаются пробелом (кроме пунктуации); между
  ручным вводом, свайпом и быстрым ответом ровно один разделитель, двойные
  пробелы не появляются.

**Тесты:** 43 теста приложения + 1 тест `gen_lexicon`. Добавлены проверки
`ё`-форм, префиксных дополнений, словесных биграмм (`of → the`,
`как → можно`), контекстного свайпа, round-trip v2 и отклонения v1,
автоматических пробелов, пунктуации после ручной буквы и быстрых ответов.
Подробности — `docs/SWIPE-KEYPAD.md`, `extensions/swipe-keypad/README.md`.

### 2. STT 0.1.1: кнопка Mute через read-only `input.observe`

- Новое capability хоста **`input.observe`**: включённые валидные
  расширения-наблюдатели (кроме активного `input.capture`-расширения)
  получают разрешённый поток ввода в свой shared-memory канал, но с
  принудительно снятым `IN_CAPTURE_GRANTED`. Их `capture_input` игнорируется,
  встроенные слои и Swipe-KeyPad не отключаются. При guard-блокировке
  наблюдателям публикуется нейтральный кадр с `IN_GUARD_BLOCKED`.
- STT читает только `BTN_MUTE` и только при `IN_CONNECTED | IN_INPUT_ALLOWED`,
  свежести кадра ≤ 200 мс; сам канал API 2 не меняется.
- В `stt\config.json` добавлен `mute_button` (по умолчанию `true`).
  Комбинированный триггер: `Ctrl+Alt+Pause` **или** Mute; `toggle` работает
  для обоих. Вне активного редактируемого поля Mute **молча игнорируется**:
  без оверлея-подсказки и без открытия микрофона, до отпускания.
- Mute не потребляется: если он назначен на действие профиля, сработают оба
  действия; для отказа от Mute-триггера укажите `"mute_button": false`.
- Старые хосты отбрасывают неизвестную capability — STT продолжает работать по
  горячей клавише. Манифест STT: `input.observe`, `overlay`, `uia.probe`,
  `text.inject` (без `input.raw`/`input.capture`).
- `cargo test` в `extensions/stt`: **21 тест** (добавлены проверки
  комбинированного триггера, конфига без нового поля и фильтра
  observer-кадра Mute).

### 3. Гироскоп профиля

- В `Profile` добавлено необязательное поле `gyro: Option<GyroOverrides>` с
  теми же именами полей, что у `base` (`gyro_enabled`, `gyro_activation`,
  `gyro_sensitivity`, `gyro_deadzone`, `gyro_smoothing_ms`,
  `gyro_smooth_threshold`, `gyro_accel_strength`, `gyro_accel_max`,
  `gyro_accel_ref`, `gyro_accel_exp`, `gyro_invert_x`, `gyro_invert_y`).
  Отсутствующие поля наследуются от глобального `base`, пустой объект
  отбрасывается, `None`-поля не сериализуются. Схема остаётся v9.
- `Profile::effective_gyro(base)` накладывает переопределения и зажимает
  диапазоны; движок использует результат **только** в `process_gyro_aim`,
  поэтому стики, тачпад, прокрутка и кнопки не меняются, а глобальный `base`
  остаётся нетронутым.
- В редакторе профиля появилась секция **«Гироскоп профиля»**: переключатель
  переопределения и полный набор полей (включение, активация, 8 ползунков,
  инверсия X/Y). При выключении `profiles[].gyro` удаляется.
- Unit-тесты: слияние, зажим, NaN, разреженная сериализация, round-trip
  конфига; движок — оверрайд `always` + 24 px/° двигает курсор без L3, тогда
  как глобальный `base` остаётся hold-L3/12 px/°.
- Host QA и VM проверяют roundtrip и очистку `profiles[].gyro` через
  `/api/config`; статическая проверка UI — наличие элементов
  `data-prof-gyro-override`/`data-pg-range`.

### 4. Надёжность обновлений расширений

- `Shared::ext_crashes` считает неожиданные завершения процессов расширений.
  `install_extension_update` запоминает счётчик до замены папки;
  `wait_extension_healthy` требует неизменности счётчика, ожидаемой версии,
  `valid = true`, `running = true`, `error = null` в течение **1500 мс**
  (было 700 мс). Таймаут для включённого расширения увеличен до 10 с (для
  выключенного — 4 с).
- Падение и перезапуск расширения в окне проверки больше не могут дать ложный
  успех: проверка сбрасывается и завершается откатом с восстановлением
  предыдущей версии.
- Автоматический откат HID-драйвера (`pnputil`) в 0.2.5 **не реализован**:
  ошибка `pnputil` оставляет прежний пакет, а удаление нового `oemNN.inf` из
  Driver Store и возврат предыдущего требуют отдельного этапа и стенда.
  Ограничение явно зафиксировано в `README.md`, `docs/ROLLBACK.md` и
  `docs/ROUNDTABLE-0.2.5.md`.
- QA-хук `dev_inject` (`POST /api/dev/updates`) обновлён под новые версии:
  синтетический релиз теперь предлагает `swipe-keypad 0.3.1` и `stt 0.1.2`
  (раньше `0.2.1`/`0.1.1` оказались не новее установленных 0.3.0/0.1.1).
  Из-за этого первый VM-прогон не доходил до окна PIN в stage 30 (5 fail);
  после правки фикстуры и пересборки MSI VM-сценарий проходит до конца.

### 5. Документация

- `docs/ROUNDTABLE-0.2.5.md` — стол переговоров: разбор живого дефекта и
  критики, позиции экспертов, принятые/отложенные решения, ворота релиза и
  план 0.2.6.
- Обновлены `docs/SWIPE-KEYPAD.md`, `docs/STT.md`, `docs/GYRO.md`,
  `docs/ROLLBACK.md`, `docs/EXTENSIONS.md`, `README.md`,
  `extensions/swipe-keypad/README.md`, `extensions/stt/README.md`,
  `extensions/swipe-keypad/data/SOURCES.md`, `tests/vm/README.md`,
  `release/update-changelog.json`.
- В `tests/qa/suite-web-ui.ps1` добавлены проверки наличия профильного
  гироскопа в UI и roundtrip `profiles[].gyro`; в `suite-stt-smoke.ps1` —
  проверка read-only capability `input.observe`; VM stage 20 проверяет версии
  0.2.5 / Swipe 0.3.0 / STT 0.1.1, capability наблюдателя, roundtrip и очистку
  профильного гироскопа.

## Проверка

- **Host unit-тесты:** `host_and_helper_unit_tests` — 201 passed, 0 failed,
  4 ignored в `dualsense-mouse` + 9 passed, 1 ignored в `dsm-security`;
  `dsm_reporter_unit_tests` — 11 passed; `swipe-keypad` — 43 passed + 1 тест
  `gen_lexicon`; `stt` — 21 passed.
- **Host QA** (`tests\qa\run-qa.ps1`): **94 passed, 0 failed, 0 critical**
  (unit 4, artifacts 27, web-ui 25, buttons-smoke 10, reporter-smoke 13,
  stt-smoke 15); отчёт `tests/qa/reports/qa-20261224-113442/qa-report.md`.
  В web-ui пройдены `profile_gyro_override_ui_present`,
  `profile_gyro_override_roundtrip`, `profile_gyro_override_can_be_cleared`,
  headless Edge отрисовал Простой режим (DOM 116 641 символ) и карточку
  гироскопа; в stt-smoke — `stt_manifest_observes_input_readonly`
  (`caps=input.observe,overlay,uia.probe,text.inject`) и живой запуск STT 0.1.1
  в хосте (`status=running`, без захвата ввода).
- **Полный QA с офлайн Windows 11 VM** (`tests\qa\run-qa.ps1 -Vm`):
  **194 passed, 0 failed, 0 critical** (unit 4, artifacts 27, web-ui 25,
  buttons-smoke 10, reporter-smoke 13, stt-smoke 15, windows-vm 100);
  VM **`FINAL RESULT: PASS`**; отчёт
  `tests/qa/reports/qa-20261224-113541/qa-report.md`, VM-лог
  `tests/vm/last-run-serial.txt`. В VM пройдены установка MSI 0.2.5,
  обнаружение Swipe-KeyPad 0.3.0 и STT 0.1.1 (`input.observe` без
  `input.capture`), запуск обоих расширений в хосте,
  `profile_gyro_override_roundtrip`, окно PIN при первой установке
  (`pin_setup_window_appeared`, `pin_file_created`, `pin_marker_created`,
  `pin_configured_after_setup`), повторное окно PIN и попытка загрузки при
  офлайне (`pin_verify_window_appeared`, `pin_verify_then_download_attempted`),
  отчёты с версией 0.2.5 (`issue_title_has_module_version_date`) и rollback
  приложения из 0.2.5 в 9.9.9 (`rollback_result_written`,
  `rollback_old_app_relaunched`).
- **Примечание о первом VM-прогоне:** он завершился 180 passed / 5 failed
  (все — stage 30 `vm-updates-pin`: окно PIN не появлялось). Причина не в
  продукте: QA-хук `dev_inject` всё ещё предлагал `swipe-keypad 0.2.1`,
  которая не новее установленной 0.3.0, поэтому установка сразу возвращала
  «уже установлена более новая версия» и не доходила до `dsm-security.exe`.
  Дефолты хука подняты до `0.3.1`/`0.1.2`, unit-тест обновлён, MSI пересобран;
  повторный прогон — 194/194 PASS.

## Артефакты и контрольные суммы

- `DualSenseMouse-0.2.5-x64.msi` — 3 506 176 байт, SHA-256
  `75ea901736b11d26f0eaf367335df3e77c45bb8354119fa885c70fefe5c440fe`.
- `DualSenseMouse-0.2.5-win64.zip` — 3 241 793 байт, SHA-256
  `16489c7f51db431122ac2a1a9cf6c120e3d41843439153aa3544537249c56368`.
- `swipe-keypad-0.3.0.zip` — 1 219 664 байт, SHA-256
  `4e451ae26721c0bf9516b1f9508d231f7abe24c6b87cff3f65e5f697e1000fc7`.
- `stt-0.1.1.zip` — 36 594 983 байт, SHA-256
  `28a5c32b784701692c2f13728b8bbb85bcdc469683b448301bb3c827e6bd6c9a`.
- `dsmvmouse-1.0.0.zip` — 31 495 байт, SHA-256
  `8feb0a174b3b3f1fb3431bc82651e2c99fb11a1becd03bdf240b1fa8a4a57db0`.
- `update-manifest.json` — 48 618 байт, SHA-256
  `44888fdd7391ab37074ff5d87f840c86abaec3c74b36280f6c7a6b46b1be3d7a`;
  `update-manifest.json.sig` — SHA-256
  `7960ba04de3b6ccdff7b6141f057ba0cb350721f76e8fc14d8051b65f2a80385`.
- `SHA256SUMS.txt` — SHA-256
  `ec11fa1c483230922adf3a58d4c88400e20f878496e01bb7d4762c84e59f86b3`.
- Установка MSI 0.2.5 на рабочий ПК (per-user, `AUTOSTART=0 TRAYSTART=0`,
  `msiexec` exit 0): установленный `DualSenseMouse.exe` отдаёт
  `/api/bootstrap` с `version=0.2.5`, физический DualSense по USB определён
  (`controller=DualSense/dualsense`, `connected=True`, `transport=usb`);
  расширения в установленной папке обновлены до `swipe-keypad 0.3.0` и
  `stt 0.1.1`, оба валидны и запускаются в хосте
  (`status=running`, `error=null`), `stt.exe --version` печатает `0.1.1`,
  `stt.exe --selftest` — `STT SELFTEST PASS version=0.1.1 tinyasr=9
  langs=en,ru,uk`.

## Название релиза

GitHub Release называется **`DualSense Mouse 0.2.5 — Бета`** (продукт + версия +
метка «Бета»), тег `v0.2.5`, флаг prerelease.

## Ограничения

- Автоматический откат HID-драйвера при обновлении `pnputil` не реализован;
  см. `docs/ROUNDTABLE-0.2.5.md` (вынесено в 0.2.6).
- Проверка здоровья расширения стала строже (1500 мс + неизменный счётчик
  падений), но если новая версия падает уже после успешного окна, резервная
  копия к этому моменту удалена; автоматического отката по позднему падению
  нет.
- При ошибке MSI помощник восстанавливает файлы приложения и перезапускает
  прежнюю версию; запись в «Программы и компоненты» Windows Installer может
  остаться неконсистентной.
- Физический DualShock 4 не подключался к тестовому ПК/VM; в VM нет проброса
  HID и микрофона. Mute-триггер STT проверен unit/host-QA логикой фильтрации
  кадров и манифестом; на физическом геймпаде в активном поле — при первом
  удобном запуске.
- Mute не потребляется: возможен конфликт с биндом Mute в профиле; отключается
  через `"mute_button": false`.
- Полная RU/EN-локализация web-UI, дальнейшее снижение памяти web-UI,
  расширенная доступность Advanced-экранов и согласование ARP после rollback
  остаются в очереди 0.2.6.
- TPM/Windows Hello/WebAuthn в VM не тестировались; платежи и лицензионный
  сервер не подключены; GitVerse как второй источник обновлений не подключён;
  коммерческая Authenticode-подпись отсутствует.
