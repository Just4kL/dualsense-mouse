# DOOM для DualSense Mouse (скрытый режим)

Самостоятельный `doom.exe` для Windows x64 — порт [doomgeneric](https://github.com/ozkl/doomgeneric)
с выводом через GDI в обычное окно `WS_OVERLAPPEDWINDOW`. Основное приложение
(`DualSenseMouse.exe`) запускает его как отдельный процесс; с Rust-кодом и
`Cargo.toml` этот компонент не связан.

## Что где лежит

```
doom/
├─ README.md              этот файл
├─ LICENSE                текст GPL-2.0 (из репозитория doomgeneric)
├─ doom1.wad              shareware WAD DOOM v1.9 (4 196 020 байт)
├─ smoke.png              скриншот smoke-теста (PrintWindow)
└─ doomgeneric/           исходники ozkl/doomgeneric (master)
   ├─ doomgeneric_win.c   Win32 GDI-бэкенд (адаптирован, см. ниже)
   ├─ p_user.c / g_game.c / g_game.h / m_controls.c  прыжок и смена оружия (RC8, см. ниже)
   ├─ Makefile.mingw      сборочный файл для MinGW-w64
   ├─ LICENSE             копия GPL-2.0
   ├─ README.upstream.md  README из upstream
   ├─ doom.exe            собранный exe (копия того, что лежит в dist/)
   ├─ build-mingw/        объектные файлы сборки
   └─ ...                 остальные исходники upstream без изменений

dist/
├─ DualSenseMouse.exe     основное приложение (не изменялось)
├─ doom.exe               скрытый DOOM (477 696 байт)
└─ doom1.wad              shareware WAD для неё (4 196 020 байт)
```

## Источники и лицензии

- **Код:** https://github.com/ozkl/doomgeneric, ветка `master`
  (`https://codeload.github.com/ozkl/doomgeneric/zip/refs/heads/master`,
  скачано 2026-12-20, распаковано в `doomgeneric/`).
  Лицензия — **GNU GPL v2.0** (`doom/doomgeneric/LICENSE`, полный текст также
  в `doom/LICENSE`). Исходники идут в комплекте с exe, как требует GPL-2.0.
- **WAD:** `doom1.wad` — официальная бесплатная shareware-версия DOOM v1.9
  (id Software). Взята из Debian-пакета `doom-wad-shareware` 1.9:
  `doom-wad-shareware_1.9.fixed.orig.tar.gz` (зеркало
  `https://archive.org/download/doom-wad-shareware_1.9_11apr2025-mirror/`).
  Проверка файла:
  - размер: `4 196 020` байт, сигнатура `IWAD`;
  - MD5: `f0cefca49926d00903cf57551d901abe`;
  - SHA-1: `5b2e249b9c5133ec987b3ea77596381dc0d6bc1d`.

  Shareware WAD свободно распространяется, но не является GPL; полные
  (`doom.wad`, `doom2.wad`) и пиратские WAD не использовались.

## Что изменено в `doomgeneric_win.c`

За основу взят upstream-файл `doomgeneric_win.c`; в RC8 дополнительно точечно
изменены `p_user.c`, `g_game.c`, `g_game.h` и `m_controls.c` (см. следующий
раздел), остальные `.c/.h` upstream не тронуты. Отличия Win32-бэкенда:

- **Окно:** `WNDCLASSEXW` + `RegisterClassExW` + `CreateWindowExW`,
  `WS_OVERLAPPEDWINDOW`, заголовок `DOOM — DualSense Mouse` (с длинным тире).
  `DG_SetWindowTitle` намеренно игнорирует переименование со стороны Doom,
  чтобы заголовок оставался фирменным. Иконка/курсор — системные, при
  ошибках создания окна выводится `MessageBoxW` (консоли у exe нет).
- **Отрисовка:** `DG_DrawFrame` прокачивает очередь сообщений и рисует
  `DG_ScreenBuffer` (640×400 BGRA, top-down DIB) через `StretchDIBits` в
  клиентскую область; при изменении размера окна картинка масштабируется.
  Добавлены `WM_PAINT` (перерисовка текущего кадра), `WM_ERASEBKGND` (без
  мерцания), `WM_SIZE`, `WM_GETMINMAXINFO` (минимальный клиент 640×400).
  Лишний `SwapBuffers` для оконного DC убран.
- **Полноэкранный режим:** `Alt+Enter` или `F11` переключают безрамочный
  полноэкранный режим на текущем мониторе (`WS_POPUP` + размер монитора) и
  обратно с восстановлением позиции/размера окна. `Alt+F4` по-прежнему
  закрывает окно.
- **Сворачивание:** когда окно свёрнуто (`IsIconic`), `DG_DrawFrame` продолжает
  прокачивать сообщения и игровое время, но пропускает GDI-отрисовку; родитель
  (`DualSenseMouse.exe`) выгружает рабочий набор процесса. Это кооперативная
  пауза вместо `NtSuspendProcess`, поэтому восстановление окна из панели задач
  не зависает.
- **Клавиатура (`DG_GetKey`):** очередь увеличена до 256 событий с защитой от
  переполнения; авто-повтор `WM_KEYDOWN` игнорируется; обрабатываются
  `WM_SYSKEYDOWN/UP` и `WM_SYSCHAR` (Alt для стрейфа без системного «бипа»,
  при этом Alt+F4 по-прежнему закрывает окно); при потере фокуса
  (`WM_KILLFOCUS`) отпускаются все зажатые клавиши. Раскладка:
  стрелки — движение, `Ctrl` — огонь, `Space` — действие, `Shift` — бег,
  `Alt` — стрейф, `Enter`, `Esc`, `Tab`, `Backspace`, `F1`–`F12`, `-`, `=`,
  буквы и цифры.
- **Поиск WAD:** если не передан `-iwad` и в текущем каталоге нет
  `doom1.wad`, `main` добавляет в аргументы `-iwad <папка exe>\doom1.wad`
  (если файл там есть). Т. е. `doom.exe` работает и при запуске из другой
  рабочей директории, и при `WorkingDirectory = dist`.
- **Прочее:** `DG_GetTicksMs` — `GetTickCount()`, `DG_SleepMs` — `Sleep()`,
  `main` вызывает `doomgeneric_Create(argc, argv)` и крутит
  `doomgeneric_Tick()`. Звук не подключён (`FEATURE_SOUND` не включён).

## RC8: управление геймпадом, прыжок и смена оружия

Стандартная раскладка геймпада в приложении (RC8): левый стик — вперёд/назад и
стрейф, правый стик — поворот, D-pad — дубль движения, `□` — огонь, `×` —
прыжок, `L1/R1` — предыдущее/следующее оружие, `L2` — использовать, `R2` —
огонь, `L3` — бег. Приложение передаёт в `doom.exe` через общую память
удерживаемые клавиши и одноразовые нажатия; изменения в порте:

- **`p_user.c` — прыжок.** В ванильном Doom прыжка нет. В `P_MovePlayer`
  при `onground && momz == 0` и зажатой `key_jump` (`'/'`, 0x2F) игроку
  задаётся импульс `momz = 8*FRACUNIT` и `z += FRACUNIT`; дальше работает
  штатная гравитация и проверка потолка.
- **`g_game.c` / `g_game.h` — `G_KeyDown(int)`.** Открывает состояние
  зажатых клавиш `gamekeydown[]` для проверки прыжка из `p_user.c`.
- **`g_game.c` — фиксированные `[` / `]`.** В `G_Responder` смена оружия
  срабатывает и по `key_prevweapon`/`key_nextweapon`, и по фиксированным
  кодам `[` (0x5B) / `]` (0x5D) — это работает, даже если старый
  `default.cfg` хранит для этих клавиш `0`.
- **`m_controls.c` — дефолты.** `key_prevweapon = '['`,
  `key_nextweapon = ']'` (рядом с upstream-дефолтом `key_jump = '/'`).
- **Совместимость:** `key_jump`/`key_prevweapon`/`key_nextweapon` остаются
  обычными настройками Doom; физическая клавиатура и мышь работают как
  раньше. Правый стик поворачивает по горизонтали (вертикального обзора
  в оригинальном Doom нет).

## Сборка (без Python)

Инструменты: MinGW-w64 UCRT (WinLibs, gcc 16.2.0), `mingw32-make`.
Upstream-овый `Makefile.win` неудобен в cmd (правило `mkdir -p` создаёт
каталог `-p`, нет `rm` для `clean`, отладочные символы раздувают exe до ~9 МБ,
консольная подсистема), поэтому рядом лежит `Makefile.mingw`.

PowerShell (из любого каталога):

```powershell
# MinGW-w64 UCRT из WinGet (пример; подставьте свой путь, если ставили иначе):
$mingw = (Get-ChildItem "$env:LOCALAPPDATA\Microsoft\WinGet\Packages\BrechtSanders.WinLibs.POSIX.UCRT_*\mingw64\bin" | Select-Object -First 1).FullName
$env:Path = "$mingw;$env:Path"
Set-Location doom\doomgeneric
mingw32-make -f Makefile.mingw
# при необходимости: mingw32-make -f Makefile.mingw clean

Copy-Item .\doom.exe '..\..\dist\doom.exe' -Force
Copy-Item ..\doom1.wad '..\..\dist\doom1.wad' -Force
```

Флаги сборки: `gcc -O2 -Wall -std=gnu99 -D_DEFAULT_SOURCE`, линковка
`-O2 -s -mwindows ... -lgdi32 -luser32 -lm`. Получается PE32+ (x64),
подсистема Windows GUI (без консольного окна), 477 696 байт.
SHA-256 лежащего в `dist\` exe (RC8, с прыжком и сменой оружия):
`36e5a777d221f02b052e53190370600704d76c7d04122c6bffebe62ebd69fa85`

Предыдущая сборка RC6 (без патча управления):
`9db5c457452bb4ff0f3ba48718e7091324a21fa1f9930c6f45045ce291af3343`
(у пересобранного заново файла хеш может отличаться из-за метки времени PE;
размер и поведение те же — проверено чистой пересборкой).

Зависимости только системные: `GDI32.dll`, `USER32.dll`, `KERNEL32.dll` и
UCRT (`api-ms-win-crt-*.dll`, входит в Windows 10/11).

## Запуск

```powershell
Start-Process 'C:\Open Code projects\dualsense-mouse\dist\doom.exe' -WorkingDirectory 'C:\Open Code projects\dualsense-mouse\dist'
```

`doom1.wad` должен лежать рядом с `doom.exe` (в `dist\`) либо в текущем
каталоге; можно также явно указать `doom.exe -iwad путь\doom1.wad`.
Закрытие — крестик окна, `Alt+F4` или `Esc` → меню Quit Game.

Примечания:

- Doom хранит конфиг в текущем каталоге: при старте создаётся пустая папка
  `.savegame\`, а при штатном выходе может появиться `default.cfg`. Это
  штатное поведение upstream; на работу DOOM не влияет.
- Звука нет (заглушки upstream).
- Exe собран с подсистемой GUI, поэтому консольное окно не появляется;
  сообщения `printf` никуда не выводятся, ошибки `I_Error` показываются
  через `MessageBoxW`.

## Smoke-тест (2026-12-20)

1. Запуск `dist\doom.exe` с рабочей директорией `dist`: через 3 с процесс жив
   (PID 19680, `Responding = True`), `MainWindowHandle = 3345274`,
   `MainWindowTitle = DOOM — DualSense Mouse` (U+2014 на месте тире).
2. `PrintWindow(hwnd, hdc, PW_RENDERFULLCONTENT)` → `doom\smoke.png`: в окне
   отрисовывается демо-ролик Doom (движок и графика работают).
3. `PostMessage(WM_KEYDOWN/WM_KEYUP, VK_RETURN)` → открывается главное меню
   Doom (New Game / Options / ...) — ввод с клавиатуры работает.
4. `PostMessage(WM_CLOSE)` → процесс завершается; `Stop-Process -Force` также
   завершает процесс.
4a. Позже добавлены `Alt+Enter`/`F11` (безрамочный полный экран) и
   кооперативная пауза отрисовки при сворачивании; exe пересобран
   `mingw32-make -f Makefile.mingw`, `dist\doom.exe` обновлён.
5. Запуск из другого каталога (без WAD рядом) → игра стартует через
   fallback `-iwad <папка exe>\doom1.wad`.
6. После чистки и пересборки (`mingw32-make -f Makefile.mingw clean` + сборка,
   ~22 с) exe скопирован в `dist\` и повторно проверен: PID 24624, процесс
   жив, `Responding = True`, `MainWindowHandle = 3869084`, заголовок
   `DOOM — DualSense Mouse`; затем снят `Stop-Process -Force`.
7. После тестов в `dist\` остались только `DualSenseMouse.exe`, `doom.exe`,
   `doom1.wad` (`.savegame` и временные файлы тестов удалены).
