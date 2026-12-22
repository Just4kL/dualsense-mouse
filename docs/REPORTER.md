# Отчёты об ошибках (`dsm-reporter`)

Самописный модуль `crates/dsm-reporter` (без сторонних HTTP-крейтов, только
`serde`/`serde_json`/`windows-sys`) используется ядром и расширением Swipe-KeyPad.
Расширение не зависит от ядра: оба процесса пишут отчёты в общую локальную очередь
`<data_dir>\reports\pending`, а отправляет их фоновый поток ядра.

## Что происходит при сбое

- **Panic (Rust):** hook сохраняет отчёт `kind=crash`, `severity=critical` с
  контекстом из crash-safe слота.
- **Аварийное завершение (SEH):** `SetUnhandledExceptionFilter` без аллокаций
  записывает в `reports\pending\crash-raw-*.json` заранее сериализованный контекст и
  код исключения. При следующем запуске (или перед отправкой) файл превращается в
  обычный отчёт.
- **Зависание:** watchdog ядра следит за heartbeat потоков `main`, `engine`, `hid`
  (critical), `watcher`, `ext-host` (moderate). Расширение имеет собственный watchdog
  основного цикла (severe; хост сам снимает захват ввода по таймауту heartbeat).
- **Ошибка модуля:** модуль может сформировать отчёт `kind=error` с нужной важностью.

## Приватность

В отчёт попадают только:

- версия приложения, имя и версия модуля, тип события, важность, дата UTC;
- заголовок и описание от модуля (до 120/600 символов);
- поля слепка из строгого allow-list (`mode`, `transport`, `connected`,
  `battery_percent`, `backend`, `active_extension`, `extension_status`,
  `memory_*_mb`, `uptime_secs`, `watchdog_state`, `layout`, `overlay_visible`,
  `stroke_active`, `editable`, `probe_source`, `capture_granted`,
  `input_allowed` и т.п.);
- последние до 12 событий (для ядра — записи журнала) и последние строки слепка.

Санитайзер вырезает абсолютные пути (`C:\...`, `\\?\...`), e-mail, длинные
токеноподобные строки (≥ 40 символов), управляющие символы; неизвестные ключи
слепка отбрасываются. Не собираются: текст ввода и слова из Swipe-KeyPad, буфер
обмена, заголовки окон, имена пользователей/процессов, содержимое файлов, токены.
Для Swipe-KeyPad слепок содержит только раскладку, флаги оверлея/свайпа, источник
пробы фокуса и разрешения ввода.

## Отправка в GitHub Issues

- Репозиторий: `Just4kL/dualsense-mouse`, endpoint
  `https://api.github.com/repos/Just4kL/dualsense-mouse/issues` (WinHTTP, HTTPS).
- Заголовок: `[auto-report][<severity>] <module> <version> <YYYY-MM-DD> — <kind>: <title>`.
- Тело: модуль, версии, тип, важность (1–5), дата, описание, таблица слепка,
  последние события и пояснение о приватности.
- Токен не встраивается в бинарник (иначе его мог бы извлечь любой): задаётся
  переменной `DSM_REPORTER_TOKEN` / `DSM_GITHUB_ISSUE_TOKEN` или файлом
  `%LOCALAPPDATA%\DualSenseMouse\reporter-token.txt` (не коммитить). Без токена
  отчёты остаются в очереди, ошибка отправки не влияет на ввод.
- Повторные одинаковые события (fingerprint: kind + module + version + title +
  description) подавляются на 24 часа. Успешные отправки пишутся в
  `reports\sent.jsonl` без токена.
- Для QA-стенда при `DSM_TEST_HOOKS=1` разрешён endpoint `DSM_REPORTER_ENDPOINT`
  только на loopback (`http://127.0.0.1`/`localhost`); в обычном запуске override
  игнорируется.

## API и QA

- `GET /api/reports` — статус: `token_configured`, `pending`, `sent`,
  `duplicates`, `last_issue_url`, `last_error`, `dev_endpoint`, возрасты heartbeat.
- `POST /api/dev/report` (только `DSM_TEST_HOOKS=1`) — синтетический отчёт для
  smoke-теста очереди/отправки/дедупликации без реального сбоя.
- Живая проверка: тестовый отчёт был отправлен в issue #1 репозитория и закрыт
  после проверки; VM-тест использует локальный mock-endpoint (офлайн).

## Шкала багов QA

`low` (1) · `average` (2) · `moderate` (3) · `severe` (4) · `critical` (5 —
**need patch immediately**: блокировка курсора/ввода или зависание процесса,
мешающее пользоваться ПК). Отчёт QA: `tests/qa/reports/qa-<время>/qa-report.{json,md}`.
