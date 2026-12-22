# DualSense Mouse 0.2.0-alpha.3

Третий публичный prerelease (alpha) для Windows 10/11 x64. Главная тема
выпуска — **фундамент платёжного слоя**: аппаратно-привязанный ключ устройства
в Windows CNG и офлайн-проверка лицензионных токенов, подписанных отдельным
ключом. Платёжный провайдер, сервер, онлайн-активация/отзыв и UI покупки пока
не подключены, а существующие функции (включая Swipe-KeyPad) **не гейтятся** и
оплаты не требуют.

Вторая тема — **переиспользуемый VM-стенд проверки безопасности**
(`tests/vm/`): установка подписанного MSI alpha.3, ключ устройства, лицензии,
реальное нативное окно PIN и fail-closed при подмене helper проверены в чистой
офлайн-Windows 11 без TPM (итог последнего прогона — `FINAL RESULT: PASS`).

Версия приложения — `0.2.0-alpha.3`, опциональное расширение Swipe-KeyPad —
`0.1.0`, пакет драйвера HID — `1.0.0`. Схема `config.json` осталась **v7** —
миграция существующих настроек не требуется. Возможности 0.2.0-alpha.2
(защищённые автообновления, PIN-гейт, автоматическая установка) сохранены.

## Added

### Фундамент платёжного слоя (пока не enforced)

- **Ключ устройства (`src/device_key.rs`).**
  - При первом обращении создаётся per-user неперемещаемый (non-exportable)
    RSA-2048 ключ CNG `DualSenseMouse.DeviceKey.v1`. Сначала используется
    `Microsoft Platform Crypto Provider` (TPM-backed, `backend = "tpm"`), при
    любой ошибке — fallback на `Microsoft Software Key Storage Provider`
    (`backend = "software"`, non-exportable ключ под защитой Windows/DPAPI).
  - Приватный ключ никогда не покидает CNG; наружу экспортируется только
    публичный `BCRYPT_RSAPUBLIC_BLOB`. Отпечаток (`thumbprint`) — SHA-256 hex
    публичного блоба (64 hex-символа).
  - `sign_challenge(challenge)` подписывает домен
    `DSM-DEVICE-CHALLENGE-V1\0 || challenge` по RSA PKCS#1 v1.5 SHA-256
    (256-байтовая подпись); `verify_challenge_signature` проверяет подпись по
    публичному ключу (так её будет проверять будущий сервер).
  - `device_info_json()` создаёт случайный 32-байтовый challenge, подписывает
    его, проверяет подпись и возвращает JSON
    `{schema: 1, backend, public_key_hex, thumbprint, challenge_hex,
    challenge_signature_hex, possession_verified: true}`.
  - `sign_challenge_hex` (CLI `sign-challenge`) подписывает внешний challenge
    (hex, 1…1024 байта).
- **Офлайн-лицензии (`src/license.rs`).**
  - Токен — JSON schema 1: `{schema, license_id, subject, entitlements[],
    device_thumbprint, issued_at, expires_at?, nonce}`. Отсоединённая подпись
    `license.sig` — RSA-3072 PSS/SHA-256 (salt 32, домен
    `DSM-ENTITLEMENT-TOKEN-V1\0`).
  - Ключ подписи лицензий **отдельный** от ключа подписи обновлений: публичные
    константы `LICENSE_SIGNING_MODULUS_HEX` / `LICENSE_SIGNING_EXPONENT_HEX`
    зашиты в `src/license.rs`, приватный ключ в репозиторий не входит.
  - Подпись проверяется **до** разбора JSON через обобщённую
    `secure_pin::verify_rsa_pss_signature`. Затем проверяются: `schema == 1`,
    границы строк, от 1 до 32 entitlements вида `[a-z0-9_-]{1,64}`, совпадение
    `device_thumbprint` с текущим ключом устройства (копия на другом ПК
    отклоняется), `issued_at` не более чем на 300 с в будущем, `expires_at`
    (если задан) больше текущего времени.
  - Хранение — `<data_dir>\licenses\license.json` + `license.sig`. Запись
    атомарная и только после успешной проверки: невалидный токен не заменяет
    установленную лицензию.
  - API: `verify_token(...)`, `install_license(...)`, `load_installed(...)`,
    `installed_license_json(...)`, `has_entitlement(...)` (в коде есть, но
    пока нигде не вызывается — функции не гейтятся).
- **Новые команды `dsm-security.exe`** (кроме
  `authorize-update --data-dir <dir>`):

  | Команда | Назначение | Коды возврата |
  | --- | --- | --- |
  | `device-info --out <file>` | JSON ключа устройства с доказательством владения | `0` / `2` |
  | `sign-challenge --challenge-hex <hex> --out <file>` | 256-байтовая подпись challenge неперемещаемым ключом | `0` / `2` |
  | `verify-license --data-dir <dir> --out <file>` | проверка установленной лицензии; JSON `{schema, valid, device_backend, device_thumbprint, license \| error}` | `0` валидна, `1` невалидна/нет лицензии, `2` ошибка |
  | `selftest --data-dir <dir> --out <file>` | самопроверка PIN (создание, проверка, неверный PIN, подмена шифротекста), ключа устройства и подписи challenge | `0` PASS, `2` FAIL/ошибка |

  `selftest` пишет строки `PASS ...`/`FAIL ...` и итог `RESULT PASS` или
  `RESULT FAIL`. `dsm-security.exe` по-прежнему подписан `dsm-security.sig`, и
  его подпись проверяется перед показом окна PIN.
- **Скрипты лицензий.**
  - `scripts\new-license-signing-key.ps1` создаёт отдельный ключ подписи
    лицензий RSA-3072 вне репозитория (по умолчанию
    `%LOCALAPPDATA%\DualSenseMouse\release-signing\license-signing-key.xml`;
    переопределение `-KeyPath` / `DSM_LICENSE_SIGNING_KEY`) и печатает
    публичные константы для `src/license.rs`.
  - `scripts\sign-license-token.ps1 -TokenPath <json> -SigPath <sig>
    [-SigningKeyPath <xml>]` подписывает токен доменом
    `DSM-ENTITLEMENT-TOKEN-V1\0`. Предназначен для локальных/VM-тестов; в
    продакшене подпись должен делать сервер, а приватный ключ — оставаться на
    сервере.
- **Обобщённая проверка RSA-PSS.** В `src/secure_pin.rs` появились
  `verify_rsa_pss_signature(modulus_hex, exponent_hex, domain, payload,
  signature)`, `sha256_hex` и `sha256_domain`; проверка подписи манифеста
  обновлений и подписей бинарников использует ту же функцию.

### VM-стенд тестирования безопасности

- В репозиторий добавлен переиспользуемый стенд `tests/vm/`:
  `stage1.ps1`, `stage2.ps1`, `build_app_media.py`, `run_app_vm.py`,
  `README.md` и лог последнего прогона `last-run-serial.txt`.
- Сценарий: чистая Windows 11 Enterprise Evaluation 24H2 (build 26100) под
  QEMU + WHPX, полностью офлайн (`-nic none`), **без TPM**
  (`tpm_present=False`, `tpm_ready=False`) — поэтому в прогоне проверен именно
  fallback ключа устройства (`backend = "software"`).
- В VM проверяются: тихая установка подписанного MSI alpha.3; `selftest`,
  `device-info`, `sign-challenge`; лицензии (валидная, чужое устройство,
  истёкшая, подмена токена, подмена подписи); запуск установленного приложения
  с `DSM_TEST_HOOKS=1` и `/api/bootstrap`; реальное нативное окно PIN;
  отсутствие открытого PIN/KDF-маркеров в `pin.dat`; fail-closed при подмене
  подписи helper и его отсутствии.
- Для запуска стенда нужны: MSI `dist\DualSenseMouse-0.2.0-alpha.3-x64.msi`,
  Python 3 с `pycdlib`/`Pillow` в `%LOCALAPPDATA%\Temp\opencode\vm\pylibs`,
  QEMU и ISO Windows 11 Enterprise Evaluation 24H2 в
  `%LOCALAPPDATA%\Temp\opencode\vm`, а также локальный ключ лицензий вне
  репозитория (он кладётся только внутрь изолированного офлайн-бандла VM и не
  коммитится).

## Changed

- `dsm-security.exe` теперь собирается с модулями `secure_pin.rs`,
  `device_key.rs` и `license.rs` и поддерживает команды `device-info`,
  `sign-challenge`, `verify-license`, `selftest` помимо `authorize-update`.
- Проверка RSA-PSS вынесена в общую функцию `verify_rsa_pss_signature`;
  поведение проверки обновлений не изменилось.
- Документация обновлена: `README.md`, `docs/UPDATES.md` (новый раздел
  «Платёжный слой: ключ устройства и лицензии (фундамент 0.2.0-alpha.3)»),
  `docs/EXTENSIONS.md` (уточнение, что Swipe-KeyPad не гейтится).

## Сохранено из 0.2.0-alpha.2

- Защищённые модульные автообновления: обязательные `update-manifest.json` +
  `update-manifest.json.sig` (RSA-3072 PSS/SHA-256, домен
  `DSM-UPDATE-MANIFEST-V1\0`), проверка подписи до разбора манифеста, проверка
  размера и SHA-256, скан Windows Defender, строгая плоская распаковка zip.
- PIN-гейт обновлений: нативное окно PIN из 4 цифр в отдельном подписанном
  `dsm-security.exe`, Argon2id (64 МиБ, t=3, p=1) + DPAPI + блокировка попыток
  в `security\pin.dat`, проверка подписей `DualSenseMouse.exe.sig` и
  `dsm-security.sig` перед показом окна, fail-closed при отсутствии/подмене
  helper или exe.
- Автоматическая проверка и установка обновлений уже установленных модулей
  (`app` → `swipe-keypad` → `hid-driver`) при `app.auto_update = true`, всегда
  с подтверждением PIN; установка app через `dsm-update-helper.exe` и
  `msiexec /passive`, драйвера — через `pnputil` с UAC.
- Опциональное расширение Swipe-KeyPad 0.1.0 (выключено по умолчанию, в
  MSI/portable-zip не входит, публикуется отдельным `swipe-keypad-0.1.0.zip`) и
  драйвер мыши 1.0.0.

## Безопасность и честные ограничения

**Что добавлено для будущих платежей:** неперемещаемый ключ устройства в CNG
(TPM → software fallback), подпись challenge с разделением доменов, отдельный
ключ подписи лицензий, проверка подписи токена до разбора JSON, привязка
лицензии к отпечатку ключа устройства, срок действия с запасом на расхождение
часов, атомарная установка после проверки, отклонение подмены токена/подписи и
копий с другого устройства.

**Честные ограничения:**

- **Оплата не подключена.** Нет платёжного провайдера, бэкенда, сервера
  активации/отзыва и UI покупки. `has_entitlement` пока нигде не вызывается:
  Swipe-KeyPad и другие функции не гейтятся и оплаты не требуют (бейдж
  «Премиум-расширение» — только маркер).
- **Локальная лицензия — только офлайн-кэш.** Онлайн-активации и отзыва нет;
  источником истины для оплат/возвратов/отзыва должен быть сервер (в будущем).
- **Ключ лицензий.** Для продакшена приватный ключ должен переехать на сервер и
  быть надёжно сохранён в резервной копии; его потеря/компрометация ломает
  выдачу/проверку лицензий. Сейчас он создаётся локальным скриптом и
  используется для локальных/VM-тестов.
- **TPM vs software fallback.** Код предпочитает TPM (`Microsoft Platform
  Crypto Provider`), но в VM без TPM проверялся только fallback
  (`backend = "software"`, non-exportable ключ под защитой Windows/DPAPI); путь
  TPM в VM не тестировался.
- **Windows Hello и WebAuthn не реализованы.** Локальный атакующий с кодом того
  же пользователя (malware, патчинг памяти процесса, кейлоггеры) остаётся вне
  защиты user-mode проверок PIN/лицензий; 4-значный PIN — это 10 000
  комбинаций. `SetWindowDisplayAffinity` — лишь best effort против захвата
  экрана.
- **VM-стенд покрывает не всё:** реальная загрузка обновлений, ответы Windows
  Defender, цикл `dsm-update-helper.exe` → `msiexec /passive` и UAC для
  `pnputil` в офлайн-прогон не входят; MSI по-прежнему не подписан
  Authenticode, а драйвер HID dev-подписан самоподписанным сертификатом.

## Состав релиза

| Ассет | Размер (на момент релиза) | Примечание |
| --- | ---: | --- |
| `update-manifest.json` | ~9 КБ | schema 1; модули `app` 0.2.0-alpha.3, `swipe-keypad` 0.1.0, `hid-driver` 1.0.0 (генерируется при сборке релиза) |
| `update-manifest.json.sig` | 384 байта | обязательная подпись манифеста (RSA-3072 PSS/SHA-256; генерируется при сборке релиза) |
| `DualSenseMouse-0.2.0-alpha.3-x64.msi` | 3 375 104 байта (~3.2 МиБ) | per-user MSI: `DualSenseMouse.exe`, `DualSenseMouse.exe.sig`, `dsm-security.exe`, `dsm-security.sig`, `doom.exe`, `doom1.wad` |
| `swipe-keypad-0.1.0.zip` | 632 731 байт (~0.6 МБ) | опциональное расширение Swipe-KeyPad (плоский zip из 4 файлов) |
| `dsmvmouse-1.0.0.zip` | 31 495 байт (~31 КБ) | опциональный пакет драйвера HID (`inf`/`dll`/`cat`) |
| `DualSenseMouse-0.2.0-alpha.3-win64.zip` | 3 109 841 байт (~3.0 МБ) | portable: `DualSenseMouse.exe`, `.sig`, `dsm-security.exe`, `dsm-security.sig`, `doom.exe`, `doom1.wad`, `doom\LICENSE`, `doom\README.md` |
| `SHA256SUMS.txt` | — | SHA-256 всех ассетов, включая `update-manifest.json.sig` |

`DualSenseMouse.exe` — ~2.25 МБ (2 252 800 байт), `dsm-security.exe` — 460 800
байт (~0.44 МБ). MSI `DualSenseMouse-0.2.0-alpha.3-x64.msi` — 3 375 104 байта
(ProductVersion в ARP — `0.2.0`, полная версия — в имени файла). Расширение
Swipe-KeyPad и драйвер в MSI/portable-zip не входят. DOOM: `doom.exe`
(doomgeneric, GPL-2.0; исходники в `doom/`) и shareware `doom1.wad` (DOOM v1.9).

## Проверка

**Изолированная VM (Windows 11 Enterprise Evaluation 24H2, build 26100, QEMU +
WHPX, `-nic none`, без TPM):** последний прогон — **`FINAL RESULT: PASS`**
(все проверки пройдены, exit 0). Полный лог — `tests/vm/last-run-serial.txt`.

Что подтверждено в прогоне:

- тихая установка подписанного `DualSenseMouse-0.2.0-alpha.3-x64.msi` (exit 0) и
  наличие `DualSenseMouse.exe`, `DualSenseMouse.exe.sig`, `dsm-security.exe`,
  `dsm-security.sig`, `doom.exe`, `doom1.wad`;
- `dsm-security.exe selftest`: PIN enroll/verify/неверный PIN/обнаружение
  подмены шифротекста, ключ устройства `backend=software` с thumbprint из 64
  hex, подпись challenge проверяется, чужой challenge отклоняется;
  `RESULT PASS`;
- `device-info`: `backend=software` (fallback на `Microsoft Software Key Storage
  Provider`, т.к. в VM нет TPM), `thumbprint` 64 hex,
  `possession_verified=true`; `sign-challenge` даёт подпись длиной 256 байт;
- `verify-license`: валидный токен с entitlements `swipe-keypad` и
  `future-feature` принимается (exit 0), а токен чужого устройства, истёкший,
  с подменённым токеном или подписью — отклоняется; токены подписывались
  тестовым ключом лицензий внутри изолированного офлайн-бандла (в репозиторий
  ключ не входит);
- установленное приложение с `DSM_TEST_HOOKS=1`: `/api/bootstrap` показывает
  версию `0.2.0-alpha.3`, найденный и выключенный Swipe-KeyPad 0.1.0,
  `pin_required=true`, `pin_configured=false`; реальное нативное окно PIN
  (создание PIN `4821` с подтверждением, затем ввод; неверный PIN `0000`
  оставляет окно открытым, верный — продолжает и приводит к ожидаемой в
  офлайн-VM ошибке загрузки); `pin.dat` с магией `DSMPSEC1` без открытого PIN и
  маркеров `argon2id`/`verifier`; при подмене подписи helper окно PIN не
  появляется и установка завершается ошибкой, при отсутствии helper — тоже.

**Модульные тесты:** новые счётчики `cargo test` на хосте для alpha.3 не
заявляются (в alpha.2 было 157 passed / 4 ignored — историческая цифра).
Чувствительные к безопасности интеграционные проверки выполнены в VM; в
исходниках добавлены unit-тесты валидации лицензий (`thumbprint_validation`,
`claims_validation_rejects_expired_and_foreign_device`) и сохранены прежние
тесты `secure_pin`/`updater`.

**Как проверить релиз вручную:**

1. Скачайте ассеты и сверьте SHA-256 с `SHA256SUMS.txt`, например:
   ```powershell
   Get-FileHash .\DualSenseMouse-0.2.0-alpha.3-x64.msi -Algorithm SHA256
   Get-Content .\SHA256SUMS.txt
   ```
2. Установите MSI (или распакуйте portable zip) и убедитесь, что рядом с
   `DualSenseMouse.exe` лежат `DualSenseMouse.exe.sig`, `dsm-security.exe` и
   `dsm-security.sig`.
3. Проверьте helper (из папки установки или `dist\`):
   ```powershell
   .\dsm-security.exe selftest --data-dir "$env:TEMP\dsm-selftest" --out "$env:TEMP\dsm-selftest.txt"
   Get-Content "$env:TEMP\dsm-selftest.txt"      # ожидается RESULT PASS, exit 0
   .\dsm-security.exe device-info --out "$env:TEMP\device.json"
   Get-Content "$env:TEMP\device.json"
   .\dsm-security.exe sign-challenge --challenge-hex 00112233445566778899aabbccddeeff --out "$env:TEMP\challenge.sig"
   (Get-Item "$env:TEMP\challenge.sig").Length   # 256
   ```
4. Для проверки лицензии без сервера (только тестовый ключ вне репозитория!):
   нужен приватный ключ, соответствующий закреплённому в сборке публичному
   ключу (`LICENSE_SIGNING_MODULUS_HEX`/`LICENSE_SIGNING_EXPONENT_HEX` в
   `src/license.rs`) — по умолчанию он ожидается в
   `%LOCALAPPDATA%\DualSenseMouse\release-signing\license-signing-key.xml`
   (переопределение — `-SigningKeyPath` или `DSM_LICENSE_SIGNING_KEY`).
   Сформируйте `<data_dir>\licenses\license.json` с `device_thumbprint` из
   `device.json`, подпишите его
   `scripts\sign-license-token.ps1 -TokenPath <json> -SigPath <data_dir>\licenses\license.sig`
   и выполните
   `dsm-security.exe verify-license --data-dir <data_dir> --out result.json`
   (exit 0 и `valid: true`; для чужого thumbprint или истёкшего `expires_at` —
   exit 1 и `valid: false`). Если вы создали **новый** ключ скриптом
   `scripts\new-license-signing-key.ps1`, его публичные константы нужно
   подставить в `src/license.rs` и пересобрать `dsm-security.exe` — иначе
   подпись не совпадёт с закреплённым ключом.
5. Запустите приложение → «Система → Обновления»: поведение PIN-гейта и
   автообновлений не изменилось по сравнению с alpha.2 (первое обновление
   просит создать PIN из 4 цифр, следующие — ввести его).

Обновление с `0.2.0-alpha.2` возможно обычной установкой MSI или через прежний
подписанный апдейтер; схема конфига не менялась. Новые команды helper и
проверка лицензий начинают работать сразу после установки alpha.3.
