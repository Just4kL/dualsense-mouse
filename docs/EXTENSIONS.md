# Расширения DualSense Mouse

Основная программа не содержит кода виртуальной клавиатуры или распознавания
свайпов. Она умеет только **читать и запускать необязательные расширения** из
папок; если папок нет, манифест битый или процесс расширения упал/удалён —
сервис продолжает работать как обычно.

Swipe-KeyPad — опциональное встроенное расширение: исходники лежат в
`extensions/swipe-keypad/`, готовая сборка — в `dist/extensions/swipe-keypad/`
(рядом с `DualSenseMouse.exe`; в MSI и portable-архив не входит, но в GitHub
Release публикуется отдельным ассетом `swipe-keypad-0.2.0.zip`). Оно
**выключено по умолчанию** и не запускается без явного включения пользователем;
ядро полностью работает и без него.

## Где искать расширения

`src/extensions.rs` сканирует по приоритету:

1. `DUALSENSE_MOUSE_EXTENSIONS` — один или несколько путей через `;`; только
   debug-сборка или `DSM_TEST_HOOKS=1` (dev/QA), в обычном release-запуске
   переменная игнорируется;
2. `<папка DualSenseMouse.exe>\extensions` (например, `dist\extensions` —
   встроенная сборка);
3. `<data_dir>\extensions` (`%LOCALAPPDATA%\DualSenseMouse\extensions` — сюда
   апдейтер устанавливает обновлённые версии);
4. `<текущая папка>\extensions` — только в debug-сборке.

Каждая непосредственная подпапка — одно расширение; имя папки обязано
совпадать с `id` в манифесте. Служебные папки с точкой в начале
(`.swipe-keypad.old-…`) игнорируются.

Правила для дубликатов `id`: **битая копия никогда не скрывает валидную**;
из двух валидных копий побеждает строго более новая версия, а при равной
версии — корень с более высоким приоритетом (встроенная сборка). Так
установленная апдейтером новая версия из `<data_dir>\extensions` побеждает
встроенную, но подменённая пользовательская копия той же или старой версии её
не перекрывает. Битая копия показывается в списке как `invalid`, только если
валидной копии этого `id` нет ни в одном корне. Доверие к пользовательской
папке — на уровне текущего пользователя Windows; апдейтер проверяет подписанный
манифест, SHA-256 и Windows Defender перед установкой новой версии.

## Манифест `extension.json`

```json
{
  "schema": 1,
  "id": "swipe-keypad",
  "name": "Swipe-KeyPad",
  "version": "0.3.2",
  "api": 2,
  "min_app": "0.2.1",
  "entry": "swipe-keypad.exe",
  "premium": true,
  "description": "Gamepad keyboard: touchpad swipe typing with RU/EN dictionary, predictions, D-pad hops, stick cursor and quick replies. / Клавиатура для геймпада: свайпы по тачпаду, словарь RU/EN, предсказания, D-pad, курсор, быстрые ответы.",
  "capabilities": ["input.raw", "input.capture", "overlay", "uia.probe", "text.inject", "swipe"],
  "package": ["swipe-keypad.exe", "extension.json", "model.json", "lexicon.bin", "SOURCES.md", "THIRD_PARTY_NOTICES.md"]
}
```

`package` — список файлов (относительно папки расширения) для плоского zip
модульного апдейтера (`scripts\build-update-manifest.ps1`). С rc7 хост проверяет
каждый файл `package` при `validate_package`: имя безопасно, файл существует,
не пуст и канонический путь внутри папки (это preflight моделей/словарей/лицензий).
Если поле отсутствует (старые расширения), проверка не применяется.

Проверки (ошибка → расширение получает статус `invalid`, в лог пишется
предупреждение, остальные расширения и основная программа работают):

- `extension.json` — файл не больше 64 КБ, корректный JSON, `schema == 1`;
- `id` — `^[a-z0-9][a-z0-9-]{1,31}$`, совпадает с именем папки;
- `api == 2`; `version` — `X.Y.Z`; `min_app` (если задан) не новее текущей
  версии приложения. Старый API 1 (Swipe-KeyPad 0.1.x) отклоняется как
  несовместимый: ядро продолжает работать, расширение не запускается;
- `entry` — **только имя файла** `.exe` внутри папки расширения (без `/`, `\`,
  `:`, `..`, зарезервированных имён `CON`, `NUL`, …), файл существует,
  канонический путь остаётся внутри канонической папки расширения;
- `package` (если задан): каждый файл — безопасное имя без `/`, `\`, `:`, `..`,
  существует, не пуст и лежит внутри папки расширения;
- `capabilities` фильтруются по белому списку: `input.raw`, `input.capture`,
  `input.observe`, `overlay`, `uia.probe`, `text.inject`, `swipe`. Неизвестные
  capability молча отбрасываются (поэтому новый манифест остаётся валидным на
  старом хосте).

Модульные обновления (хост 0.2.2+) поддерживают **любое** расширение из
подписанного манифеста: id расширения — допустимый `valid_extension_id`, не
совпадающий с `app`/`hid-driver`; `scripts\build-update-manifest.ps1`
обнаруживает расширения в `dist\extensions\*\extension.json`, собирает
`<id>-<version>.zip` и добавляет их в манифест и `SHA256SUMS.txt`. `title`
модуля берётся из `name` расширения. Установка идёт в
`<data_dir>\extensions\<id>` с сохранением флага включения; автообновление —
только для уже установленных расширений. `app` и `hid-driver` остаются
встроенными модулями.

## Включение и «pay-wall»

Включение хранится не в `config.json`, а в `<data_dir>\extensions.json`:

```json
{ "enabled": { "swipe-keypad": true } }
```

Расширение **не запускается**, пока пользователь явно не включит его в
«Система → Расширения» (`POST /api/extensions/toggle {id, enabled}`). Для
платных расширений (флаг `premium: true` **или** id из встроенного в хост
списка `extensions::PAID_EXTENSION_IDS`, сейчас Swipe-KeyPad) дополнительно
действует лицензионный гейт: включить и запустить расширение можно только при
действующем токене, который проверила **основная программа**. Процесс
расширения токен не получает и не проверяет — «активировать себя» произвольно
или подделать токен нельзя. Флаг `premium` в пользовательском
`extension.json` не может отключить гейт для известного платного id:
`validate_package` принудительно ставит `premium = true`, а
`requires_license()` проверяет и список хоста. Встроенный Swipe-KeyPad
поставляется опционально (`dist/extensions/swipe-keypad`), но по умолчанию
выключен: отсутствие файла `extensions.json` означает «все выключены».

### Токен платного расширения (0.2.13-beta.2)

- **Claims.** JSON `LicenseClaims` (`schema: 1`, `license_id`, `subject`,
  `entitlements`, `device_thumbprint`, `issued_at`, `expires_at`, `nonce`)
  содержит `extensions: [{ id, min_version, max_version, plan }]`. Грант
  привязан к id расширения и диапазону версий
  (`min_version <= версия <= max_version`). Для запуска расширения нужен
  **явный** грант `extensions`; голого `entitlements` (в т.ч. токенов без
  `extensions`) недостаточно, грант одного расширения не открывает другое.
- **Подпись и ротация.** Домен `DSM-ENTITLEMENT-TOKEN-V1`, RSA-3072 PSS/SHA-256,
  закреплённое кольцо `LICENSE_SIGNING_KEYS` (`src/license.rs`). Для токена
  расширения принимается **только** конверт `DSM-ROT1` (делегированный ключ с
  сертификатом корня, `generation`, `issued_unix..valid_until_unix ± 1 сутки`,
  срок жизни ≤ 400 суток); прямой `DSM-SIG2 key_id=<id>` и legacy raw
  отклоняются (`verify_extension_token` проверяет `signer.is_rotating()`).
  Подпись проверяется **до** разбора JSON; подделать или подобрать токен
  нельзя. Дополнительно проверяются привязка к `device_thumbprint`
  (CNG-ключ устройства), `issued_at`/`expires_at` (обязателен, разница
  `expires_at - issued_at` ≤ 400 суток) и отсутствие управляющих символов.
  Общая лицензия (`verify_token`) по-прежнему принимает `DSM-ROT1`,
  `DSM-SIG2` и legacy raw.
- **Где хранится.** Отдельный токен расширения:
  `<data_dir>\licenses\extensions\<id>.json` + `.sig` (приоритет) или общая
  лицензия `<data_dir>\licenses\license.json` + `.sig` с явным грантом
  `extensions` (fallback, тоже только `DSM-ROT1`). Невалидный/просроченный
  токен никогда не заменяет ранее установленный; установка и чтение пары
  `token + .sig` сериализуются блокировкой, временные файлы уникальны
  (`PID + счётчик`).
- **Установка.** UI «Настройки → Расширения → Лицензионный токен» (выбор файлов
  `.json` и `.sig`) или `POST /api/extensions/license` с телом
  `{ "id": "swipe-keypad", "token": "<содержимое token.json строкой>", "signature": "<hex | DSM-ROT1>" }`.
  UI принимает и бинарный 384-байтный `.sig`, и текстовый hex, но хост
  пропустит только `DSM-ROT1`-конверт (requirement ограничения ротации).
- **Проверка.** `extensions::set_enabled` отклоняет включение платного
  расширения без гранта с понятной ошибкой; супервизор `extensions::run` не
  запускает и останавливает процесс, если `licensed == false`. Гранты
  перепроверяются по epoch-сигналу установки токена, при
  добавлении/обновлении платного пакета (кэш вердикта привязан к версии
  пакета) и не реже раза в 1,5 с; для выключенных расширений предупреждения в
  лог не пишутся. Элемент списка расширений содержит `license_required`,
  `licensed`, `license_error`, а `status` может быть `unlicensed`.
- **Выпуск.** `scripts\new-extension-token.ps1 -ExtensionId swipe-keypad
  -MinVersion 0.3.0 -MaxVersion 0.3.99 -Subject buyer` — по умолчанию грант
  365 дней и `DSM-ROT1` с ротацией каждые 180 дней (≤ 400 суток, при
  отсутствии корня/токена ротации скрипт падает без файлов); приватный ключ
  лицензий остаётся вне репозитория. `scripts\sign-license-token.ps1`
  подписывает готовый JSON (`-ForceNewToken`, `-RequireRotation`);
  `-NoTokenRotation` остался для общей лицензии и для расширений не
  используется. Подробнее — `docs/STEAM-LICENSE.md`, `docs/TRUST.md`.

Если папка исчезла, `extensions.json` может хранить старую запись — это
безопасно: загрузчик просто не находит расширение, пишет одно предупреждение в
лог и продолжает работу; при возврате папки расширение снова подхватится.
Если папка удалена во время работы, хост увидит пропажу при следующем скане
(≤ 0,35 с), остановит процесс расширения и снимет захват ввода.

## Жизненный цикл

Поток `dsm-ext-host` (опрос 30 мс, пересканирование 350 мс):

- валидное и включённое расширение запускается отдельным процессом
  (`CreateProcess`, `CREATE_NO_WINDOW`, `cwd` = папка расширения) с аргументами
  `--shm <имя> --api 2 --parent-pid <pid> --data-dir <data_dir> --app-dir <exe_dir>`;
- падение/аварийный выход процесса: запись в лог (однократно на код выхода),
  `capture_input` немедленно снимается, повторный запуск — не чаще раза в 3 с
  (`SPAWN_RETRY = 3 с`); неудачный запуск (spawn) тоже выдерживает паузу 3 с.
  Это защищает от crash-loop (битые данные, несовместимый API, падение);
- при выключении/выходе приложения процесс расширения завершается;
- одновременно активным каналом ввода (`Shared::ext_link`) может быть только
  одно запущенное расширение с capability `input.capture` (первое по `id`);
  остальные включённые расширения могут работать, но не получают поток ввода.

## Встроенное расширение Swipe-KeyPad

- Исходники: `extensions/swipe-keypad/` (отдельный Cargo-крейт), готовая
  сборка: `dist/extensions/swipe-keypad/` (`swipe-keypad.exe`, `extension.json`,
  `model.json`, `lexicon.bin` 75 000 RU + 65 000 EN слов (2 418 095 Б),
  `SOURCES.md`, `THIRD_PARTY_NOTICES.md`; zip ~1,26 МБ).
- Манифест: `id = swipe-keypad`, `version = 0.3.2`, `api = 2`,
  `min_app = 0.2.1`, `premium = true`, `entry = swipe-keypad.exe`.
- Настройки (0.3.1+): `<data_dir>\swipe\config.json` (`opacity`, `language`,
  `auto_cap`, `quick_replies`, `reset_adaptation`), API `/api/swipe/config`,
  карточка в «Системе → Расширения → Swipe-KeyPad: настройки»; изменение
  перезапускает включённое расширение.
- По умолчанию выключено; включается в «Система → Расширения» или
  `POST /api/extensions/toggle`. Состояние — в `<data_dir>\extensions.json`.
  В VM-прогоне 0.2.1 (`tests/vm/`, `FINAL RESULT: PASS`) `/api/bootstrap`
  подтвердил, что расширение найдено (`valid=true`, версия `0.2.0`) и
  выключено (`enabled=false`); затем оно включалось и получало gyro-данные
  через канал API 2.
- **UIA-предохранитель живёт в самом расширении, а не в хосте.** Проба фокуса
  (`extensions/swipe-keypad/src/uia.rs`) вызывает UI Automation в отдельном
  потоке; если ответа нет 450 мс, поток бросается. После 3 таймаутов подряд
  UIA ставится на паузу на 30 с или до смены foreground-окна, чтобы зависший
  провайдер не порождал новый брошенный поток каждые ~600 мс; Win32-fallback
  (`GetGUIThreadInfo` + белый список классов) при этом продолжает работать.
  Хост лишь публикует сырой ввод и снимает захват по heartbeat/guard.
- Архитектура, управление, декодер, тесты (65 + 2 в `cargo test --release`) и
  ограничения — `docs/SWIPE-KEYPAD.md`; краткое описание и размеры —
  `extensions/swipe-keypad/README.md`. Обновление расширения идёт через
  модульный апдейтер (`docs/UPDATES.md`): перед загрузкой zip требуется
  подтверждение PIN в защищённом окне `dsm-security.exe`, сам zip приходит
  только из подписанного манифеста (`update-manifest.json` + `.sig`), сверяется
  по размеру/SHA-256, сканируется Windows Defender, распаковывается строгим
  плоским `extract_zip_flat` и проверяется тем же `validate_package`; ставится в
  `<data_dir>\extensions\swipe-keypad` с сохранением флага включения. При
  `app.auto_update = true` уже установленное расширение обновляется
  автоматически (с запросом PIN), отсутствующее — только по кнопке
  «Установить».

## Голосовой ввод (STT, опционально)

Отдельное расширение `stt` (`extensions/stt/`, API 2, `min_app = 0.2.7`, версия 0.2.3,
по умолчанию выключено): офлайн speech-to-text на tinyasr (GPL-3.0-or-later,
чистый Rust, пак en-ru-uk ~38 МБ + Silero VAD + tinypar). Манифест использует
capability `overlay`, `uia.probe`, `text.inject` и **не** запрашивает
`input.capture`, поэтому не конфликтует со Swipe-KeyPad. Микрофон (WASAPI)
открывается только на время удержания `Ctrl+Alt+Pause` и закрывается до
распознавания и вставки; аудио не пишется на диск, сеть не используется.
Подробности, лицензии и проверка — `extensions/stt/README.md`, `docs/STT.md`.

## Канал данных (shared memory)

Имя отображения: `Local\DualSenseMouse.Ext.<id>.<random8hex>.v2` (случайный nonce на каждый запуск; `CreateFileMappingW` отклоняет уже существующее имя), размер 112 байт, API 2. Расширение открывает канал с `FILE_MAP_READ|FILE_MAP_WRITE`. В командной строке хост также передаёт `--app-version <версия>` для отчётов об ошибках. Хост
создаёт его через `CreateFileMappingW`, расширение открывает через
`OpenFileMappingW`; все поля — `#[repr(C)]`, little-endian x64. Байты 0..96
побайтно совпадают с API 1 (смещения блока управления не сдвигались), а хвост
движения дописан в конец.

```
offset  size  поле
0       4     in_seq        seqlock хоста (нечёт = идёт запись)
4       4     in_magic      0x58534D44 ("DSMX")
8       4     in_api        2
12      4     in_flags      IN_CONNECTED=1, IN_FULL=2, IN_GUARD_BLOCKED=4,
                            IN_CAPTURE_GRANTED=8, IN_INPUT_ALLOWED=16,
                            IN_MOTION_VALID=32 (хвост движения валиден)
16      4     tick_ms       GetTickCount() на момент публикации
20      4     frame_no      монотонный номер кадра
24      4     buttons       битовая маска кнопок (см. ниже)
28      8     lx, ly, rx, ry, l2, r2, l2_digital, r2_digital (u8)
36      4     touch0_active, touch0_id, touch1_active, touch1_id (u8)
40      4     touch_x[2]    u16, 0..1919
44      4     touch_y[2]    u16, 0..1079
48      4     pad0
52      4     ctl_seq       seqlock расширения (нечёт = идёт запись)
56      4     ctl_magic     "DSMX"
60      4     ctl_api       2
64      4     capture_input 1 = расширение захватывает ввод
68      4     overlay_visible 1 = оверлей расширения показан
72      4     heartbeat_ms  GetTickCount(), обновлять не реже 1 раза в 500 мс
76      4     status_code   произвольный код расширения для отладки
80      16    ctl_reserved
96      6     gyro[3]       i16, сырые оси DualSense X/Y/Z (наклон/поворот/крен)
102     6     accel[3]      i16, сырые оси акселерометра X/Y/Z
108     4     sensor_timestamp u32, метка датчиков DualSense (3 тика/мкс)
```

Биты `buttons`: `0 square, 1 cross, 2 circle, 3 triangle, 4 dpad_up,
5 dpad_right, 6 dpad_down, 7 dpad_left, 8 l1, 9 r1, 10 l2_digital,
11 r2_digital, 12 create, 13 options, 14 l3, 15 r3, 16 ps, 17 touchpad_click,
18 mute`. Стики: `0..255`, `128` — нейтраль (как в HID-отчёте DualSense).

Хост пишет входной блок в каждом тике движка (~500 Гц) через seqlock; хвост
движения пишется внутри того же окна `in_seq` (нечёт → чёт). `IN_MOTION_VALID`
выставляется только для полного отчёта при разрешённом вводе; для нейтральных
кадров (пауза, passive, handoff, guard, DOOM) и простых Bluetooth-отчётов
(`full=false`) хвост обнуляется, а флаг снимается — устаревшее движение не
утекает. Расширение обязано читать хвост только при установленном флаге.
Расширение пишет контроль-блок через собственный seqlock. Сердцебиение
считается устаревшим через 1000 мс — захват снимается.

## Захват ввода (`capture_input`)

1. Движок вычисляет `capture_granted = input_allowed && есть свежее состояние
   геймпада && !tester_move`, где `input_allowed` — ввод включён, режим
   `Normal` или `Mismatch`, нет UIPI/secure-desktop guard, DOOM, Handoff,
   Passive. Флаг `IN_CAPTURE_GRANTED` публикуется в input-блоке, а
   `Shared::extension_capture_granted` доступен хосту.
2. Хост читает `capture_input` из контроль-блока; захват активен только если
   `capture_input != 0 && heartbeat свежий && capture_granted && процесс жив`.
   Результат пишется в `Shared::extension_capture`.
3. Движок при `TickFlags.capture_input = true` один раз вызывает
   `release_all`, очищает профильное состояние, системный слой (включая прогресс
   секретного кода), тестер-перетаскивание и **ничего не инжектит** — ни биндов,
   ни □-хорд, ни жестов, ни `L3+R3`, ни стрелок+свайпов. Сырое состояние
   геймпада при этом продолжает уходить расширению через `ExtLink`.
4. При снятии захвата движок заново защёлкивает `prev`/`prev_sys` (первый тик
   без фронтов), поэтому зажатые кнопки не дают ложных нажатий и залипаний.
5. Guard (UAC/повышенное окно), пауза, Handoff, Passive, DOOM, tester-move
   снимают `capture_granted`; расширение обязано немедленно скрыть оверлей и
   сбросить `capture_input`.

## Наблюдатель ввода (`input.observe`, хост 0.2.5+)

Расширения с capability `input.observe` (сейчас — `stt` 0.2.7 для кнопки Mute
голосового оператора Jarvis)
получают **read-only** копию разрешённого потока ввода, не становясь активным
захватчиком:

- host выбирает наблюдателей среди `valid && enabled && running` пакетов с
  `input.observe`, кроме активного `input.capture`-расширения (чтобы не
  дублировать кадры), и хранит их ссылки в `Shared::ext_observe_links`;
- в каждом тике движка observer-ссылки получают тот же `publish_input`, что и
  активное расширение, но с принудительно снятым `IN_CAPTURE_GRANTED`; при
  guard-блокировке им публикуется нейтральный кадр с `IN_GUARD_BLOCKED`;
- `capture_input` из контроль-блока наблюдателя игнорируется: он не может
  отключить встроенные слои или забрать ввод у ядра/Swipe-KeyPad;
- наблюдатель обязан сам проверять `IN_INPUT_ALLOWED`, `IN_CONNECTED` и
  свежесть `tick_ms` (STT использует порог 200 мс). `input.observe`
  аддитивен: старые хосты просто отбрасывают capability и не публикуют кадры,
  расширение продолжает работать без него.

## API

- `GET /api/extensions` → `{ok, extensions: [...]}`;
- `POST /api/extensions/toggle` `{id, enabled}` → `{ok, extensions: [...]}`;
- `POST /api/extensions/license` `{id, token, signature}` → `{ok, grant, extensions}`
  (устанавливает токен платного расширения после проверки основной программой;
  при ошибке `{ok: false, error}`);
- список также приходит в `/api/bootstrap` (`extensions`) и в `display.extensions`
  потока `/api/stream`.

Элемент списка: `id, name, version, description, premium, installed, valid,
enabled, running, status (disabled|starting|running|active|unlicensed|invalid|error),
error, capabilities, license_required, licensed, license_error`.

Dev/QA-хук `POST /api/dev/pad` (только при `DSM_TEST_HOOKS=1`) дополнительно
принимает `touch: [{active, id, x, y}, ...]` (0..1919 / 0..1079), а также
`gyro: [x,y,z]`, `accel: [x,y,z]` (i16) и `sensor_timestamp` (u32), чтобы
проверять свайпы, оверлей, `/api/live.motion` и передачу движения в расширение
без физического контроллера. Пока синтетическое состояние активно, блок
`live.motion` берётся из него; `live.aim` показывает активность и скорость
гироскоп-прицеливания (`active`, `speed_dps`, `gain`).

## Сборка и отладка расширения

Расширение — отдельный Cargo-крейт в своей папке (со своим `[workspace]`,
`Cargo.lock`, `target/` в `.gitignore`). Для встроенного Swipe-KeyPad:

```powershell
# cargo test --release + cargo build --release + копирование в dist\extensions\swipe-keypad
powershell -ExecutionPolicy Bypass -File extensions\swipe-keypad\build.ps1
# только сборка и копирование без тестов:
powershell -ExecutionPolicy Bypass -File extensions\swipe-keypad\build.ps1 -SkipTests
# или вручную:
cargo build --release --manifest-path extensions\swipe-keypad\Cargo.toml
# затем скопировать swipe-keypad.exe, extension.json, model.json, lexicon.bin
# в dist\extensions\swipe-keypad\ (build.ps1 делает это сам)
```

Готовая сборка лежит рядом с `DualSenseMouse.exe` в
`dist\extensions\swipe-keypad\`; при запуске из `dist\` хост находит её без
настройки. Для релизного zip (`dist\swipe-keypad-<ver>.zip`) и манифеста
обновлений используется `scripts\build-update-manifest.ps1` (см.
`docs/UPDATES.md`). На машине без MSVC используется тот же GNU-тулчейн и
`.cargo/config.toml` (см. README). Запуск вручную для отладки: приложение само
передаёт аргументы `--shm/--api/--parent-pid/--data-dir/--app-dir`; без
запущенного хоста отображение можно создать самостоятельно (dev-режим) —
CLI-контракт одинаков.

## Безопасность и ограничения

- Загрузчик не запускает ничего, кроме `.exe` строго внутри папки расширения,
  прошедшей валидацию; произвольные командные строки из манифеста не
  исполняются; `entry` не может выйти за пределы папки (включая junction/..
  после `canonicalize`).
- Расширение — обычный пользовательский процесс без прав администратора; оно
  не может инжектить ввод в повышенные окна (UIPI), игры с античитами и
  защищённый рабочий стол. Оверлей не виден поверх эксклюзивного
  полноэкранного DirectX.
- Основная программа не обязана доверять расширению: даже при `capture_input`
  она лишь перестаёт инжектить собственный ввод; текст в поля ввода пишет само
  расширение через `SendInput`.
- Лицензионный токен платного расширения проверяет только основная программа
  (`src/license.rs`): подпись закреплённым ключом лицензий, окно ротации
  `DSM-ROT1`, привязка к устройству, id и диапазону версий. Токен хранится в
  `licenses/` и не передаётся расширению аргументами/переменными окружения;
  расширение не может «принять» себя само — без разрешения хоста его процесс не
  запускается. Это не защищает от вредоносного кода, запущенного в обход
  приложения с теми же правами пользователя (как и любые другие файлы
  `%LOCALAPPDATA%`).
- Апдейтер из `docs/UPDATES.md` перед установкой zip-архива расширения
  скачивает его только после подтверждения PIN-кодом (в защищённом окне
  `dsm-security.exe`), проверяет подпись манифеста RSA-3072, размер и SHA-256,
  сканирует файл Windows Defender и распаковывает строгим плоским
  `extract_zip_flat` (только обычные файлы в корне, безопасные ASCII-имена,
  ≤32 файлов и ≤128 МиБ, без папок/ссылок/обхода путей); затем запускается тот
  же `validate_package` (id, версия, манифест, `entry`), после чего папка
  атомарно заменяется. Автоматически (при `app.auto_update = true`) обновляется
  только уже установленное расширение; первая установка отсутствующего —
  вручную, кнопкой.
- Никаких DLL-инъекций, хуков клавиатуры, драйверов или ViGEmBus.
