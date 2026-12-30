# Стол переговоров 0.2.11-beta.3 — UX/UI-рефакторинг и внутренняя ротация токена подписи (DSM-ROT1)

Дата: 2026-12-30 (вечер). База: `main` HEAD `887669b` (`0.2.11-beta.2`),
версия `0.2.11-beta.3`. Вход владельца:
- «UX — UI рефакторинг — поехали» (после переноса живого фото-геймпада в Simple
  режим в beta.2);
- «не забудь про токен, который не имеет ротации. Необходим механизм по типу
  Google Authentication для внутренней ротации токена подписи».

## 1. Состав стола и позиции

| Роль | Что проверяла | Позиция |
| --- | --- | --- |
| **UX lead / председатель** | Иерархия Simple, плотность, читаемость | **PASS:** Simple начинается с подключения и живого геймпада; часы компактны (цвета свёрнуты), баннер dry-run — одна строка 33 px вместо двух строк |
| **Visual design** | Сетки «Аудио» и «Электроники», скругления | **PASS:** 6 плиток-показателей 3×2 без наложений (мин. ширина 197 px), транспорт в 3 колонки, селекторы «Электроники»: тема во всю ширину (385 px), темп и битность по 187 px в одной строке, высота 34 px |
| **Accessibility / i18n** | Подписи, клавиатура, EN | **PASS:** новые строки не добавлялись (все подписи уже в `i18n-en.js`), `summary` часов доступен с клавиатуры, EN-аудит 0 |
| **Security / crypto** | Ротация токена подписи | **PASS:** `DSM-ROT1`: корневой RSA-3072 ключ сертифицирует короткоживущий токен; проверка цепочки и окна `issued..valid_until ±1 сутки`; авто-перевыпуск (14/180 дней) с перекрытием; старые подписи совместимы |
| **QA lead** | Unit/API/CDP/PowerShell-roundtrip/живой прогон | **PASS:** `cargo test --workspace` — `687 passed, 0 failed, 5 ignored (`dsm-audio` 268 unit + 69 integration; `dsm-reporter` 11; `dsm-security` 18 passed/1 ignored; хост 321 passed/4 ignored — включая `rotation_token_envelope_accepts_valid_window_and_rejects_tampering`)`; `suite-web-ui` — `242/242 PASS / 0 FAIL / 0 critical, EN-аудит 0 остатков`; живой прогон — `chiptune-темы 4 картриджей, `master-epic`, `learned-winter` 8-бит — `apiOk=True uiOk=True masterOk=True learned8Ok=True`; дополнительно вручную: `dsm-security.exe verify-rotation` (exit 0, rotating:true для валидного конверта; exit 1 для изменённого payload) и `verify-license` с ротационным `DSM-ROT1`-конвертом (valid=true; подмена JSON → valid=false)` |
| **Red team** | Границы | Ротация защищает от компрометации *активного токена* (срок жизни 30 дней у обновлений, перекрытие 16 дней) и от подмены старого токена после `valid_until`; компрометация корневого ключа по-прежнему требует выпуска нового кольца прошивкой. Время проверяется по системным часам (±1 сутки), поэтому «откат часов» в пределах суток не ломает, а больший — отклоняется. Токен-файлы хранятся вне репозитория с ACL текущего пользователя |

## 2. UX/UI-рефакторинг

### 2.1. Simple режим: новая иерархия
- Порядок карточек основной колонки: **hero (подключение/ввод/поиск) →
  живой геймпад → сценарии → гироскоп → часы → драйвер** (было: часы →
  hero → геймпад → …). Геймпад и статус подключения видны на первом экране.
- **Часы в Simple:** панель «Цвета цифр и надписей» обёрнута в
  `<details class="clock-colors-fold">` (закрыта по умолчанию, `summary` с
  «+/−»); все 9 маркеров и кнопки «Применить ко всему»/«Сбросить цвета»
  остаются внутри и работают. В «Настройках → Оформление» панель раскрыта как
  раньше (общий `clockControlsHtml`, ветка `isSimple`).
- Карточки «Обновления», «Батарея», «Оформление» остаются в боковой колонке.

### 2.2. Компактный баннер
- У `.banner.is-compact` (dry-run и др.) переопределены устаревшие правила
  `.banner-copy/.banner-title`: теперь это одна строка (`display:flex`,
  `align-items:center`, `padding:7px 12px`, заголовок и текст в строку с
  переносом при нехватке места). Высота dry-run баннера на 1440×900 — 33 px
  (было ~56 px).

### 2.3. Экран «Аудио»
- Разметка: кнопки транспорта сгруппированы в `.audio-btns`, остальное — без
  изменения селекторов/`data-audio-*` (QA-контракт сохранён).
- CSS: `.audio-grid` — 2 колонки (источник 1fr / показатели 1.3fr);
  `.audio-meta` — 3×2 плитки (подпись сверху, значение снизу, `--bg-soft`,
  рамка, радиус 10 px); `.audio-transport` — сетка
  `auto minmax(0,1fr) minmax(150px,210px)` в общей панели (кнопки | позиция |
  громкость); экспорт — отдельная строка с разделителем. На ≤1080 px
  транспорт складывается в одну колонку, на ≤760 px — одна колонка сетки,
  плитки 2×3. Проверено: 1440×900 — 3 колонки плиток, наложений нет; 390×844 —
  2 колонки плиток, транспорт 1 колонка, `scrollW=390/390`.

### 2.4. «Электроника»: «Звук игры»
- Разметка: три поля `.el-audio-field` (тема — `.el-audio-field-theme`).
- CSS перенесён в `electronika.css` (он подключается после `style.css` и
  перекрывал старые правила): сетка 2 колонки, тема на всю ширину, темп и
  битность в одной строке, `height:34px`, `width:100%`, радиус 9 px; на
  ≤520 px — одна колонка.

### 2.5. Дизайн-токены
- `:root { --radius-xs:6px; --radius-sm:9px; --radius-md:10px; --radius-lg:12px;
  --radius-xl:16px; --radius-pill:999px; }`; применены к `.card` (16), `.btn`
  (10), `.btn-sm` (9), `.banner.is-compact` (12), новым блокам.

## 3. Ротация токена подписи (DSM-ROT1)

- **Rust (`src/secure_pin.rs`, `src/license.rs`):**
  - `ROTATION_ENVELOPE_PREFIX = "DSM-ROT1"`, `ROTATION_CERT_DOMAIN =
    "DSM-ROT1-CERT\0"`, `ROTATION_MAX_TOKEN_LIFETIME_SECONDS = 400 сут`,
    `ROTATION_CLOCK_SKEW_SECONDS = 86 400` (1 сутки — TOTP-подобная льгота),
    `ROTATION_MAX_ENVELOPE_BYTES = 16 КБ` (поднят `MAX_SIGNATURE_BYTES`).
  - `verify_rotation_envelope(roots, token_prefix, domain, payload, signature,
    now_unix)` — разбор полей, проверка `token_id == prefix + sha256(modulus)[..8]`,
    RSA-3072 токен, `root_id` в кольце, подпись сертификата корнем
    (`DSM-ROT1-CERT\0`), окно `issued..valid_until ± skew`, подпись payload
    токеном в домене артефакта; возвращает `VerifiedRotationToken`.
  - `verify_rsa_pss_signature_ring_at(...) -> VerifiedSigner` (`Pinned(&'static
    str)` | `Rotating(VerifiedRotationToken)`); `describe()` даёт строку для
    логов (`update-… (rot token gen N, root …, valid until …)`).
  - `verify_update_manifest_signature_with_key[_at]` возвращает описание
    подписанта; `verify_pinned_signature` (бинари) использует кольцо с ротацией;
    `license::verify_token` — `verify_rsa_pss_signature_ring_at(...,
    "license-", ..., now)`.
  - `dsm-security.exe verify-rotation --domain <D> --data <f> --sig <f> --out
    <f>` — ручная/скриптовая проверка конверта (exit 0/1, JSON).
- **PowerShell (`scripts/signing-rotation.ps1`, подключается из
  `signing-common.ps1`):** `New-RotationToken`, `Get-ActiveRotationToken`
  (переиспользует токен, перевыпускает по возрасту `RotationDays` или за сутки
  до истечения, поколение +1), `Write-RotationSignatureFile`,
  `Sign-ArtifactWithRotatingToken` (откат к `false`, если нет корня/токена),
  `Test-EnvelopeSignatureWithRotation` (ROT1/SIG2/raw).
  `scripts/rotate-signing-token.ps1` — `-Status` / `-ForceNew` / `-Role`.
  `build-update-manifest.ps1`, `sign-release-binaries.ps1`,
  `sign-license-token.ps1` — ротация по умолчанию, флаги `-NoTokenRotation`,
  `-TokenDir`, `-TokenValidDays`, `-TokenRotationDays`; проверка бинарей в
  `build-update-manifest.ps1` — через `Test-EnvelopeSignatureWithRotation`.
- **Хранение:** `%LOCALAPPDATA%\DualSenseMouse\release-signing\tokens\*
  -token.json` (ACL только текущий пользователь), корневой ключ — там же, вне
  репозитория.
- **Проверено вживую:** создание токена `update-e3154a13` gen 1 → повторное
  использование → `-ForceNew` → `update-2f540bdf` gen 2; подпись конверта;
  PowerShell verify: good=True, tampered=False, wrongDomain=False; Rust
  `dsm-security.exe verify-rotation`: exit 0, `{"ok":true,"rotating":true,
  "signer":"update-2f540bdf (rot token gen 2, root update-5eb46e9a, valid
  until 1801229327)"}`; изменённый payload → exit 1, `ok:false`. Лицензия:
  `sign-license-token.ps1` (ротация, `license-5e61d029` gen 1, 365 дн) →
  `dsm-security.exe verify-license`: exit 0, `valid=true`; подмена JSON →
  exit 1, `valid=false`.

## 4. Проверки

- Release EXE `0.2.11-beta.3`: **5 879 808 Б**, SHA-256 `6de6fa8090e8f42d4b4eca649d960bbf9e336e2fb98d9fce844eeb5d4ba96575`; stage-EXE в
  `dsm-work\stage`; `dist/` (rc9.7) не перезаписывался.
- `cargo test --workspace --locked`: `687 passed, 0 failed, 5 ignored (`dsm-audio` 268 unit + 69 integration; `dsm-reporter` 11; `dsm-security` 18 passed/1 ignored; хост 321 passed/4 ignored — включая `rotation_token_envelope_accepts_valid_window_and_rejects_tampering`)`.
- `suite-web-ui.ps1`: `242/242 PASS / 0 FAIL / 0 critical, EN-аудит 0 остатков` — новые проверки
  `security_rotation_token_static_and_script_roundtrip`,
  `edge_cdp_0211_ux_refactor_simple_order_clock_fold_banner_audio_electronika`,
  `edge_cdp_0211_ux_refactor_audio_mobile_390`; все прежние 239 проверок
  сохранены и зелёные.
- `suite-unit.ps1` 5/5; smokes: buttons 10/10, reporter 13/13, stt 45/45.
- Живой прогон WASAPI: `chiptune-темы 4 картриджей, `master-epic`, `learned-winter` 8-бит — `apiOk=True uiOk=True masterOk=True learned8Ok=True`; дополнительно вручную: `dsm-security.exe verify-rotation` (exit 0, rotating:true для валидного конверта; exit 1 для изменённого payload) и `verify-license` с ротационным `DSM-ROT1`-конвертом (valid=true; подмена JSON → valid=false)`.
- **QA-инфраструктура: quietloop 0.24.0** (https://github.com/litsense-labs/quietloop,
  MIT; Node.js 26.15.1 установлен в `%LOCALAPPDATA%\Programs\nodejs`).
  Добавлены `quietloop.yml` и адаптер `tests/qa/quietloop-suite.ps1` (JSON-отчёт
  `suite-*.ps1` → JUnit XML, ненулевой exit при fail), `tests/qa/README.md`
  дополнен разделом. `quietloop quick` (unit + buttons + reporter + stt через
  кэш входов и SHA-256 EXE): первый прогон — PASS (unit 5/5, buttons 10/10,
  reporter 13/13, stt 45/45), повторный — все 4 job'а `SKIP` за **2.33 s**
  (кэш в `.claude/state/`, в `.gitignore`). `web-ui` — отдельный job
  `quietloop full` (в этом раунде 242 проверки прогнаны напрямую).
- Скриншоты 1440×900 (`dsm-work\tour\simple.png`, `audio.png`,
  `electronika.png`) проверены вручную: Simple — hero + фото-геймпад на первом
  экране, dry-run баннер в одну строку, часы ниже; «Аудио» — плитки и панели
  без наложений.

## 5. Ограничения и изменения файлов

- Изменены: `src/secure_pin.rs`, `src/license.rs`, `src/ui/app.js`,
  `src/ui/style.css`, `src/ui/electronika.js`, `src/ui/electronika.css`,
  `scripts/signing-common.ps1`, `scripts/signing-rotation.ps1` (новый),
  `scripts/rotate-signing-token.ps1` (новый), `scripts/build-update-manifest.ps1`,
  `scripts/sign-release-binaries.ps1`, `scripts/sign-license-token.ps1`,
  `tests/qa/suite-web-ui.ps1`, `tests/qa/quietloop-suite.ps1` (новый),
  `tests/qa/README.md`, `quietloop.yml` (новый), `.gitignore`, `Cargo.toml`, `Cargo.lock`, `README.md`,
  `docs/UPDATES.md`, `docs/TRUST.md`, `docs/release-notes-0.2.11-beta.3.md`,
  этот документ.
- `docs/ROUNDTABLE-AUDIO-ENGINE.md` не трогался и не входит в коммит; `main`
  не запушен; коммиты только локальные.
- Ротация — асимметричная (RSA-токен, сертифицированный корнем), а не
  симметричный TOTP-секрет: встраивать общий HMAC-секрет в клиент было бы
  уязвимостью; сходство с Google Authenticator — в коротком сроке жизни,
  временном окне с льготой ±1 шаг и автоматической смене поколений.
