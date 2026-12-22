# Расширения DualSense Mouse

Основная программа не содержит кода виртуальной клавиатуры или распознавания
свайпов. Она умеет только **читать и запускать необязательные расширения** из
папок; если папок нет, манифест битый или процесс расширения упал/удалён —
сервис продолжает работать как обычно.

Swipe-KeyPad — опциональное встроенное расширение: исходники лежат в
`extensions/swipe-keypad/`, готовая сборка — в `dist/extensions/swipe-keypad/`
(рядом с `DualSenseMouse.exe`; в MSI и portable-архив не входит, но в GitHub
Release публикуется отдельным ассетом `swipe-keypad-0.1.2.zip`). Оно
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
  "version": "0.1.0",
  "api": 1,
  "min_app": "0.2.0",
  "entry": "swipe-keypad.exe",
  "premium": true,
  "description": "Виртуальная клавиатура: свайпы по тачпаду и перебежки D-pad",
  "capabilities": ["input.raw", "input.capture", "overlay", "uia.probe", "text.inject", "swipe"]
}
```

Проверки (ошибка → расширение получает статус `invalid`, в лог пишется
предупреждение, остальные расширения и основная программа работают):

- `extension.json` — файл не больше 64 КБ, корректный JSON, `schema == 1`;
- `id` — `^[a-z0-9][a-z0-9-]{1,31}$`, совпадает с именем папки;
- `api == 1`; `version` — `X.Y.Z`; `min_app` (если задан) не новее текущей
  версии приложения;
- `entry` — **только имя файла** `.exe` внутри папки расширения (без `/`, `\`,
  `:`, `..`, зарезервированных имён `CON`, `NUL`, …), файл существует,
  канонический путь остаётся внутри канонической папки расширения;
- `capabilities` фильтруются по белому списку: `input.raw`, `input.capture`,
  `overlay`, `uia.probe`, `text.inject`, `swipe`.

## Включение и «pay-wall»

Включение хранится не в `config.json`, а в `<data_dir>\extensions.json`:

```json
{ "enabled": { "swipe-keypad": true } }
```

Расширение **не запускается**, пока пользователь явно не включит его в
«Система → Расширения» (`POST /api/extensions/toggle {id, enabled}`). Флаг
`premium: true` — маркер премиум-дополнения для бейджа «Премиум-расширение» в
UI; реальной оплаты/биллинга в проекте нет, и Swipe-KeyPad не гейтится
лицензией. В 0.2.0-alpha.3 добавлен только фундамент платёжного слоя (ключ
устройства и офлайн-лицензии, см. `docs/UPDATES.md`); `has_entitlement` пока
нигде не вызывается, расширение включается без оплаты. Встроенный Swipe-KeyPad
поставляется опционально (`dist/extensions/swipe-keypad`), но по умолчанию
выключен: отсутствие файла `extensions.json` означает «все выключены».

Если папка исчезла, `extensions.json` может хранить старую запись — это
безопасно: загрузчик просто не находит расширение, пишет одно предупреждение в
лог и продолжает работу; при возврате папки расширение снова подхватится.
Если папка удалена во время работы, хост увидит пропажу при следующем скане
(≤ 0,35 с), остановит процесс расширения и снимет захват ввода.

## Жизненный цикл

Поток `dsm-ext-host` (опрос 30 мс, пересканирование 350 мс):

- валидное и включённое расширение запускается отдельным процессом
  (`CreateProcess`, `CREATE_NO_WINDOW`, `cwd` = папка расширения) с аргументами
  `--shm <имя> --api 1 --parent-pid <pid> --data-dir <data_dir> --app-dir <exe_dir>`;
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
  сборка: `dist/extensions/swipe-keypad/` (`swipe-keypad.exe`,
  `extension.json`, `model.json`, `lexicon.bin`; ~1,25 МБ).
- Манифест: `id = swipe-keypad`, `version = 0.1.0`, `api = 1`,
  `min_app = 0.2.0`, `premium = true`, `entry = swipe-keypad.exe`.
- По умолчанию выключено; включается в «Система → Расширения» или
  `POST /api/extensions/toggle`. Состояние — в `<data_dir>\extensions.json`.
  В VM-прогоне alpha.3 (`tests/vm/`, `FINAL RESULT: PASS`) `/api/bootstrap`
  подтвердил, что расширение найдено (`valid=true`, версия `0.1.0`) и
  выключено (`enabled=false`).
- **UIA-предохранитель живёт в самом расширении, а не в хосте.** Проба фокуса
  (`extensions/swipe-keypad/src/uia.rs`) вызывает UI Automation в отдельном
  потоке; если ответа нет 450 мс, поток бросается. После 3 таймаутов подряд
  UIA ставится на паузу на 30 с или до смены foreground-окна, чтобы зависший
  провайдер не порождал новый брошенный поток каждые ~600 мс; Win32-fallback
  (`GetGUIThreadInfo` + белый список классов) при этом продолжает работать.
  Хост лишь публикует сырой ввод и снимает захват по heartbeat/guard.
- Архитектура, управление, декодер, тесты (18 в `cargo test --release`) и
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

## Канал данных (shared memory)

Имя отображения: `Local\DualSenseMouse.Ext.<id>.<random8hex>.v1` (случайный nonce на каждый запуск; `CreateFileMappingW` отклоняет уже существующее имя), размер 96 байт. Расширение открывает канал с `FILE_MAP_READ|FILE_MAP_WRITE`. В командной строке хост также передаёт `--app-version <версия>` для отчётов об ошибках. Хост
создаёт его через `CreateFileMappingW`, расширение открывает через
`OpenFileMappingW`; все поля — `#[repr(C)]`, little-endian x64.

```
offset  size  поле
0       4     in_seq        seqlock хоста (нечёт = идёт запись)
4       4     in_magic      0x58534D44 ("DSMX")
8       4     in_api        1
12      4     in_flags      IN_CONNECTED=1, IN_FULL=2, IN_GUARD_BLOCKED=4,
                            IN_CAPTURE_GRANTED=8, IN_INPUT_ALLOWED=16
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
60      4     ctl_api       1
64      4     capture_input 1 = расширение захватывает ввод
68      4     overlay_visible 1 = оверлей расширения показан
72      4     heartbeat_ms  GetTickCount(), обновлять не реже 1 раза в 500 мс
76      4     status_code   произвольный код расширения для отладки
80      16    ctl_reserved
```

Биты `buttons`: `0 square, 1 cross, 2 circle, 3 triangle, 4 dpad_up,
5 dpad_right, 6 dpad_down, 7 dpad_left, 8 l1, 9 r1, 10 l2_digital,
11 r2_digital, 12 create, 13 options, 14 l3, 15 r3, 16 ps, 17 touchpad_click,
18 mute`. Стики: `0..255`, `128` — нейтраль (как в HID-отчёте DualSense).

Хост пишет входной блок в каждом тике движка (~500 Гц) через seqlock.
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

## API

- `GET /api/extensions` → `{ok, extensions: [...]}`;
- `POST /api/extensions/toggle` `{id, enabled}` → `{ok, extensions: [...]}`;
- список также приходит в `/api/bootstrap` (`extensions`) и в `display.extensions`
  потока `/api/stream`.

Элемент списка: `id, name, version, description, premium, installed, valid,
enabled, running, status (disabled|starting|running|active|invalid|error),
error, capabilities`.

Dev/QA-хук `POST /api/dev/pad` (только при `DSM_TEST_HOOKS=1`) дополнительно
принимает `touch: [{active, id, x, y}, ...]` (0..1919 / 0..1079), чтобы
проверять свайпы и оверлей без физического тачпада.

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
