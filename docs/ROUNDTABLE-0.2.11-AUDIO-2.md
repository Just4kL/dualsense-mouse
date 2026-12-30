# Стол переговоров 0.2.11-beta.1 — непрерывная музыка, 128 событий/с, «Токийский дрифт» и ротация ключей

Дата: 2026-12-30 (день). База: `main` HEAD `8b992d1` (`0.2.11-beta`),
версия `0.2.11-beta.1`. Вход:
- владелец: «Audio engine должен обрабатывать до 128 событий в секунду (если
  слишком сложно — 64). Музыкальная тема должна проигрываться на протяжении
  всей игры, допускается уменьшение громкости отдельных инструментов или темы.
  Для слалома возьми тему композиции „Токийский дрифт“ и переработай её под
  игру. В папке Audio engine лежит 2 файла: один содержит 5 разных музыкальных
  вариантов, другой 1 тему — Токийский дрифт»;
- Security: «SHA-256-битный ключ у нас только один, нет rotation-ключа».

## 1. Состав стола и позиции

| Роль | Что проверяла | Позиция |
| --- | --- | --- |
| **Audio lead / председатель** | Пропускная способность событий, непрерывность музыки, границы | **PASS:** 128 событий/с достижимы (окно 128/с, очередь 256, 32 голоса, батчи UI); тема зациклена на всю игру, ducking 0.55 |
| **Realtime/DSP** | Аудио-колбэк без блокировок/аллокаций, WASAPI-поток | **PASS:** `LiveCore::fill` — атомики + иммутабельные буферы; один ленивый WASAPI-поток; `live.rs` без `unsafe` |
| **Композитор/аранжировщик** | «Токийский дрифт» для «Автослалома», 5 вариантов из референса | **PASS:** хук `B4–D#5–A#4–A#4–A#4` (128 BPM, A# minor/Phrygian), бас Bb–Bb–Eb–Bb, пэд Bbm/Ebm, ударные; 5 вариантов (120–150 BPM), маппинг на картриджи и выбор полем `theme` |
| **Security / crypto** | Ключи подписи обновлений и лицензий | **PASS:** кольца `UPDATE_SIGNING_KEYS`/`LICENSE_SIGNING_KEYS`, `DSM-SIG2 key_id`, legacy-сырые подписи, скрипты и порядок ротации (`docs/UPDATES.md`) |
| **QA lead** | Unit/API/CDP/живой прогон | **PASS:** `suite-web-ui` `235/235 PASS / 0 FAIL / 0 critical, EN-аудит 0`, unit `667 passed, 0 failed, 5 ignored (`dsm-audio` 252 unit + 69 integration, включая 3 теста `live::tests`; `dsm-reporter` 11; `dsm-security` 17 passed/1 ignored; хост 318 passed/4 ignored, включая новый live-тест `audio_service`, тест кольца ключей `secure_pin` и хук Tokyo Drift; `suite-unit` 5/5)`, живой прогон 4 игр — `apiOk/uiOk` |
| **Red team** | Чего прогон не доказывает | 128/с проверены на уровне движка/API (burst 128 + 129-е отклоняется) и UI-батчами; реальные 128 одновременных голосов не слышны как «128 голосов» — при 32 голосах вытесняется старейший; сырые m4a-референсы не входят в продукт и не проверялись на юридическую чистоту (ответственность владельца) |

## 2. Проблемы и решения

### 2.1. 128 событий в секунду
- **Было:** `POST /api/electronika/audio/event` на каждое событие, каждый вызов
  перезапускал одноразовый `Player` (WASAPI), музыки не было.
- **Стало:** `dsm_audio::LivePlayer`/`LiveCore` (`crates/dsm-audio/src/live.rs`):
  - один поток WASAPI на игру; `LiveCore::fill` в аудио-колбэке читает очередь и
    миксует без блокировок/аллокаций;
  - **лимит 128 событий/с** — скользящее окно на `Instant` (producer-side Mutex,
    не в колбэке): burst 128 принимается целиком, 129-е в том же окне →
    `LiveEventOutcome::RateLimited` (`rate_limited_events++`, `last_outcome =
    "rate_limited"`), очередь на 256 слотов, до 64 стартов за колбэк;
  - **32 голоса** (`LIVE_MAX_VOICES`), при переполнении вытесняется самый
    старый (`voice_steals`), мягкое ограничение `tanh` + зажим;
  - UI копит `g.sfx` в `outbox` и отправляет массив раз в ~35 мс
    (`POST /api/electronika/audio/events {events:[…]}`, до 256 за запрос) —
    HTTP-раунд-трип на событие не нужен;
  - статус отдаёт `live.accepted_events/played_events/rate_limited_events/
    dropped_events/voice_steals/events_last_second/max_events_per_second=128`.
- **Почему не 64:** 128 реализуемо и проверено; 64 было бы запасным вариантом.

### 2.2. Непрерывная музыка и громкость
- Тема — **8-тактовый бесшовный луп** (`render_theme_loop`): два 4-тактовых
  `ComposerPlan` (A/B), хвост A (1.0 с release) подмешивается в начало B, хвост
  B заворачивается в начало A, границы обрезаны по точному числу кадров
  (`4*60/bpm*48000` — все выбранные BPM делят кадры нацело). Позиция лупа
  хранится в `LiveCore`, музыка играет всё время, пока игра запущена.
- **Ducking:** базовая громкость музыки `DEFAULT_MUSIC_GAIN = 0.52`; при
  событии `duck_hold = 120 мс`, цель `LIVE_DUCK_GAIN = 0.55` (музыка тише в
  0.55×), атака 12 мс, возврат 300 мс. Громкость музыки регулируется
  `POST /api/electronika/audio/music {gain}`, эффектов — `…/volume {volume}`.
- **Пауза/возобновление:** `…/pause` → `paused=true`, колбэк плавно гасит выход
  и замораживает позицию/голоса; `…/resume` продолжает с той же позиции; UI
  вызывает их вместе с паузой/продолжением игры. Уход с экрана → `stop`
  (WASAPI закрыт, план сохранён). «Послушать тему»/«Тема + эффекты» — разовый
  `Player` (live останавливается, два потока не открываются).

### 2.3. «Токийский дрифт» и 5 музыкальных вариантов
- Референсы владельца в `C:\Open Code projects\Open Audio engine`:
  `R3AZcFOFrmqM85bo6Ave+iuJDhFRDx9M.m4a` (4:17, тема «Токийский дрифт») и
  `Most_Listened_ToSongs_of_2026_by_HoYoverse…m4a` (1:55, 5 музыкальных
  вариантов). Файлы **не копируются** в репозиторий/продукт; из них выполнен
  разбор (темп, тональность, контур/хук, спектрограммы) и написаны оригинальные
  chiptune-аранжировки.
- **«Токийский дрифт» (`tokyo-drift`)** — по разбору записи: 128 BPM,
  A# minor/Phrygian; фирменный хук: `B4` (8-я), `D#5` (8-я), `A#4` (четверть),
  `A#4` (четверть), `A#4` (четверть) — в 16-х шагах `2,2,4,4,4`. В плане
  `ComposerPlan`: Square Lead (хук; во втором 4-тактовом проходе — октавой ниже
  для плотности), Synth Bass (Bb–Bb–Eb–Bb, синкопированный рисунок с октавным
  скачком), Warm Pad (Bbm, Bbm, Ebm, Bbm), аркадные ударные (бочка 0/4/8/12,
  снейр 4/12, клэп 12, хэты 8-ми, открытый хэт 14, том-филл в конце B).
  Длина лупа 15.0 с (8 тактов). Название в UI: «Токийский дрифт · ремикс».
- **5 вариантов** (`variant-1`…`variant-5`) — оригинальные темы по мотивам
  пяти фрагментов второго файла (разные тональности/темпы/контуры):
  | id | BPM | Тональность | Луп | Картридж по умолчанию |
  | --- | ---: | --- | ---: | --- |
  | `tokyo-drift` | 128 | A# minor (Phrygian) | 15.00 с | `avtoslalom` |
  | `variant-1` | 128 | E minor | 15.00 с | `nu-pogodi` |
  | `variant-2` | 144 | G major | 13.33 с | `vesely-povar` |
  | `variant-3` | 120 | C# minor | 16.00 с | новые игры (чётный хеш) |
  | `variant-4` | 125 | C# minor | 15.36 с | `tainy-okeana` |
  | `variant-5` | 150 | C minor | 12.80 с | новые игры (нечётный хеш) |
  Любой вариант выбирается полем `theme` в дескрипторе `prepare`; все 6 тем
  офлайн-тестируемы и экспортируемы.
- Эффекты (`start`, `over`, `pass`, `crash`, `catch`, `bonus`, `miss`, `burn`,
  `pearl`, `chest`, `hit`…) остались пищалкой ИМ (`render_beeps`) с высотами
  из лада темы; они короткие (30–600 мс) и миксуются поверх музыки.

### 2.4. Security: ротация ключей подписи
- **Было:** один вшитый RSA-3072 PSS/SHA-256 ключ обновлений
  (`UPDATE_SIGNING_MODULUS_HEX`) и один ключ лицензий
  (`LICENSE_SIGNING_MODULUS_HEX`), без `key_id` и второго слота.
- **Стало:**
  - `PinnedRsaKey { id, modulus_hex, exponent_hex }`, кольца
    `UPDATE_SIGNING_KEYS` (`update-5eb46e9a`) в `src/secure_pin.rs` и
    `LICENSE_SIGNING_KEYS` (`license-4255e438`) в `src/license.rs`;
  - `verify_rsa_pss_signature_ring`: конверт `DSM-SIG2 key_id=<id>\n<hex>` —
    ключ выбирается по id (неизвестный id отклоняется); legacy-сырые 384-байтные
    подписи проверяются перебором кольца; результат — id ключа (апдейтер пишет
    его в журнал);
  - скрипты `signing-common.ps1` (`Get-SigningKeyId`,
    `Write-UpdateSignatureFile`), `build-update-manifest.ps1`,
    `sign-release-binaries.ps1`, `sign-license-token.ps1` пишут конверт и
    печатают id; `new-update-signing-key.ps1`/`new-license-signing-key.ps1`
    печатают строку `PinnedRsaKey` и порядок ротации;
  - порядок ротации (добавить новый ключ в кольцо → выпустить обновление,
    подписанное старым ключом → перейти на новый ключ → убрать старый в
    следующем релизе) — `docs/UPDATES.md`; приватные ключи остаются вне
    репозитория.
- **Проверки:** unit-тест кольца (посторонний ключ первым, legacy-подпись,
  конверт, неизвестный `key_id`, порча данных), QA-проверка
  `security_signing_keys_rotation_ring_static`.

## 3. Изменённые файлы

- `crates/dsm-audio/src/live.rs` (новый) — `LiveCore`/`LivePlayer`/`LiveStatus`/
  `LiveEventOutcome`, лимит 128/с, 32 голоса, ducking, пауза, offline-тесты.
- `crates/dsm-audio/src/wasapi.rs` — `StreamCore::{File,Live}`, `start_live`,
  общий рендер-цикл; `playback.rs` — `prepare_playback_buffer`/`error_description`
  pub(crate); `lib.rs` — экспорт `LivePlayer` и констант.
- `src/electronika_audio.rs` — темы `tokyo-drift` + `variant-1..5`, 8-тактовый
  луп, маппинг картриджей, план `theme`/`music`/`events`.
- `src/audio_service.rs` — live-сессия, `play_electronika_events` (батч),
  pause/resume, `set_electronika_music_gain`, статус `live`/`last_batch`.
- `src/web.rs` — `/api/electronika/audio/events|pause|resume|music`.
- `src/ui/app.js` (мост), `src/ui/electronika.js` (очередь/батч 35 мс, пауза/
  resume, тема/луп в карточке), `i18n-en.js` — RU/EN.
- Security: `src/secure_pin.rs`, `src/license.rs`, `src/updater.rs`,
  `scripts/signing-common.ps1`, `scripts/build-update-manifest.ps1`,
  `scripts/sign-release-binaries.ps1`, `scripts/sign-license-token.ps1`,
  `scripts/new-update-signing-key.ps1`, `scripts/new-license-signing-key.ps1`.
- Документы: `docs/AUDIO.md`, `docs/ELECTRONIKA.md`, `docs/UPDATES.md`,
  `docs/TRUST.md`, `README.md`, `docs/release-notes-0.2.11-beta.1.md`,
  `tests/qa/suite-web-ui.ps1`.

## 4. Проверки

- `cargo build --release --locked`: без предупреждений; EXE `5 676 032 Б`,
  SHA-256 `a523e3cb1fee328603edcbd96acf6d1391cafc94a65aceff035af907049ec96e`.
- `cargo test --workspace --locked`: `667 passed, 0 failed, 5 ignored (`dsm-audio` 252 unit + 69 integration, включая 3 теста `live::tests`; `dsm-reporter` 11; `dsm-security` 17 passed/1 ignored; хост 318 passed/4 ignored, включая новый live-тест `audio_service`, тест кольца ключей `secure_pin` и хук Tokyo Drift; `suite-unit` 5/5)`, 0 failed (включая
  `live::tests` — луп/ducking/128 событий/пауза; `electronika_audio` — хук
  Tokyo Drift и 6 тем; `audio_service` — live-батч 128, rate limit, pause/
  resume, music gain; `secure_pin` — кольцо/конверт/legacy).
- `tests/qa/suite-web-ui.ps1`: `235/235 PASS / 0 FAIL / 0 critical, EN-аудит 0` (0 failed, 0 critical), EN-аудит 0;
  новые проверки: `electronika_live_music_and_128_events_per_second`,
  `electronika_themes_tokyo_drift_and_five_variants`,
  `edge_cdp_0211_electronika_live_music_batch_pause_resume`,
  `security_signing_keys_rotation_ring_static`.
- Smoke/unit: `suite-unit` 5/5, `buttons-smoke` 10/10, `reporter-smoke` 13/13,
  `stt-smoke` 45/45.
- Попутно (найдено EN-аудитом в UI-прогоне): динамический текст заряда
  «35% · зарядка»/«35 % · разряд» не переводился в EN — добавлены `charging`/
  `discharging` в `trBattery`/`BAT` (`src/ui/i18n-en.js`), EN-аудит 0 остатков.
  В UI добавлено лёгкое обновление статуса live-микшера (~350 мс, пока игра
  Playing/идёт) и применение ответа pause/resume к карточке «Звук игры».
- **Живой прогон (не dry-run, реальный WASAPI, громкость 0.05):**
  `все 4 картриджа (`avtoslalom`→`tokyo-drift` 128 BPM/15.0 с, `nu-pogodi`→`variant-1` 128/15.0, `vesely-povar`→`variant-2` 144/13.33, `tainy-okeana`→`variant-4` 125/15.36) — `prepare` (тема/луп/непрерывность/128 событий/с), батч событий → `accepted=played`, музыка идёт (`position_seconds` растёт/заворачивается по лупу, `recent_peak≈0.020–0.024`), пауза замораживает позицию лупа (<0.03 с), resume продолжает, серия 10×64 событий за ~1.2 с: принято 256, отклонено по лимиту 384; живой UI в Edge/CDP: `tokyo-drift` 15.0 с, Space → `playing`/`start`/`accepted=1`/`played=1`, кнопка паузы → `paused`, продолжить → `playing`, картридж `tainy-okeana` → `variant-4`/15.36 с/пауза; `apiOk=True`, `uiOk=True`. Штатные smoke-сьюты: `buttons-smoke` 10/10, `reporter-smoke` 13/13, `stt-smoke` 45/45.`.

## 5. Релизные ворота и ограничения

- `dist/` не пересобирался (подписанные артефакты rc9.7); `main` не запушен;
  `docs/ROUNDTABLE-AUDIO-ENGINE.md` не трогался и не входит в коммит.
- 128 событий/с — это скорость **приёма/постановки** событий (окно 128/с,
  очередь, 32 голоса с вытеснением); одновременное звучание ограничено 32
  голосами, при плотном потоке слышен не каждый отдельный «клик», а плотный
  слой эффектов — это осознанный компромисс CPU/памяти.
- Музыка «Токийского дрифта» и 5 вариантов — оригинальные аранжировки по
  мотивам предоставленных владельцем референсов; сырые записи в репозиторий,
  тесты и продукт не добавлены. Юридическая чистота референсов — на стороне
  владельца (см. также `docs/ROUNDTABLE-AUDIO-ENGINE.md` §0).
- Ротация ключей поддерживает несколько ключей и `key_id`, но фактическая
  новая ключевая пара не генерировалась (приватный ключ вне репозитория);
  процедура описана и проверена тестами на существующей подписи.
