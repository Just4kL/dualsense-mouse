# Стол переговоров 0.2.11-beta.2 — Master-оркестр, дирижёр и обучение на 11 референсах (3 итерации)

Дата: 2026-12-30 (вечер). База: `main` HEAD `4d713f8` (`0.2.11-beta.1`),
версия `0.2.11-beta.2`. Вход владельца:
- «Продолжай 3 итерации над Audio Engine. Для пользователя это должен быть
  Master-оркестр — его личный оркестр: хоровые, клавишные, духовые,
  барабанные, струнные, ударные и все остальные. Уметь держать темп, сбавлять
  темп, нагнетать, держать в напряжении, лавировать между быстрым и медленным
  темпом. Положил 3 новых файла — пусть движок на них учится; не только MIDI,
  но и 8-16-32-битные композиции»;
- затем владелец добавил ещё 2 файла (`Renegade`, `Rad Cat`) и ещё 5
  (`Interstellar`, `The Line`, `POP/STARS`, `Know My Name`, `Firestarter`) —
  все 11 референсов обработаны тем же анализатором без изменения кода;
- «не делай коммиты в github» — коммиты только локальные, push не выполнялся.

## 1. Итерации

| Итерация | Что сделано | Коммит |
| --- | --- | --- |
| 1. Оркестр | `crates/dsm-audio/src/orchestra.rs`: 32 секции в 9 семействах (струнные, хор, медные, духовые, клавишные, арфа, оркестровая перкуссия, ударные, синтезатор), `OrchestraScore` (24 партии/32 такта), рендер по секциям с панорамой/гейном/залом/лимитером, `compose_orchestra` (epic 18 / chamber 10 / hybrid 15 / arcade 12), `orchestra_to_smf` | `3a70a71` |
| 2. Дирижёр | `crates/dsm-audio/src/conductor.rs`: `TempoMove` (`hold`, `accelerando`, `ritardando`, `tension`, `suspense`, `rubato`, `release`), кривые, `ConductorPlan` (полу-дольная карта темпа, CC11-динамика, точная длительность), пресеты `hold`/`build`/`slowdown`/`suspense`/`maneuver`/`master-arc`; интеграция в рендер/SMF/`compose_orchestra_conducted`; темы «Электроники» `master-epic/hybrid/chamber/arcade` + `descriptor.conductor`; селекторы «Тема»/«Темп» в UI | `403cac0` |
| 3. Обучение и 8/16/32 бит | `crates/dsm-audio/src/learn.rs`: `analyze_style` → `StyleCard` (темп/кандидаты/уверенность, тональность/лад/хрома, яркость, энергия, динамика, нагнетание, атаки, кривая интенсивности), `compose_from_style_card`, `render_bit_score`, `encode_bit_wav` (8 бит NES/APU `u8`, 16 бит консольный ансамбль `i16`, 32 бит мастер-оркестр `f32`); пример `learn_reference.rs`; 11 карт (`docs/audio-style-cards.json`, `src/learned_cards.rs`); 11 тем `learned-*`; `descriptor.bit`, селектор «Битность», WAV-экспорт 8/16/32 бит | (этот коммит) |

## 2. Позиции стола

| Роль | Что проверяла | Позиция |
| --- | --- | --- |
| **Audio lead / председатель** | Полнота «оркестра», дирижёр, обучение, 8/16/32 бит | **PASS:** 32 секции/9 семейств; 7 типов темповых ходов и 6 пресетов; 11 карт из 11 референсов; 3 бит-характера с разными движками и форматами WAV |
| **Realtime/DSP** | Нагрузка и корректность рендера | **PASS:** на секцию свой банк (24 голоса), общий микс через `mix_tracks` + `Limiter::safe_master`; `live.rs`/`conductor.rs`/`orchestra.rs`/`learn.rs` без `unsafe`; 8-бит идёт через `nes_apu::render_smf_chip` |
| **Композитор** | Музыкальность дуги и манёвров | **PASS:** `master-arc` (0.75× → 0.86–1.10× → 1.10× → 0.75×), `maneuver` (1.05× → 0.72× → rubato 0.74↔1.10× → 0.90–1.18×); динамика CC11 на каждую долю; для карт — `learned_bpm` (60→120, 77→154, 199→99 и т.д.) |
| **Security / приватность** | Сырые файлы, сеть, «нейросеть» | **PASS:** сырые m4a/mp3 не копируются в репозиторий/продукт; в картах только статистика; сети/моделей/зависимостей нет. Честная формулировка: это статистическое извлечение признаков, **не** нейросетевые веса |
| **QA lead** | Unit/API/CDP/живой прогон | **PASS:** `cargo test --workspace --locked` — `685 passed, 0 failed, 5 ignored (`dsm-audio` 268 unit + 69 integration; `dsm-reporter` 11; `dsm-security` 17 passed/1 ignored; хост 320 passed/4 ignored; `suite-unit` 5/5: host+helper 17/1 ignored + 320/4 ignored, `dsm-audio` 268 + интеграции, `dsm-reporter` 11, Swipe-KeyPad 2+65, STT 75)`; `suite-web-ui` `239/239 PASS / 0 FAIL / 0 critical (включая `electronika_master_orchestra_themes_and_conductor_api`, `electronika_learned_cards_8_16_32_bit_composition_and_export`, `edge_cdp_0211_master_orchestra_learned_and_bit_selects`, `edge_cdp_0211_simple_mode_live_photo_gamepad_and_settings`; статические проверки ассетов обновлены под общий живой геймпад)`; живой прогон — `все 4 картриджа (chiptune-темы `tokyo-drift`/`variant-1`/`variant-2`/`variant-4`) — `apiOk=True`, `uiOk=True`; **master-epic** (18 партий, ходы `hold/tension/hold/ritardando`, 128→92–151 BPM, луп 16,79 с): батч 3 события принят, `playing`, позиция 0,55→1,03 с, `recent_peak=0,0042`, пауза/возобновление; **learned-winter** (8 бит NES/APU, карта winter, 4 канала, 161 BPM, луп 13,35 с): батч 2 события, `playing`, позиция 0,55 с, `recent_peak=0,0146`; `LIVE_SUMMARY apiOk=True uiOk=True masterOk=True learned8Ok=True`.` |
| **Red team** | Чего прогон не доказывает | Анализ тональности/темпа на плотных коммерческих миксах приблизителен (у `interstellar` уверенность темпа 0.000, у части карт тональность «C мажор»/«F мажор» — статистическая оценка, не музыковедческая экспертиза); `Interstellar` проанализирован только первые 300 с; 8-битный рендер — моно-сигнал в стерео-обёртке; 128 КБ WAV-лимиты и т.д. |

## 3. Что именно извлечено из 11 референсов

| Карта | Тема | BPM (оценка → композиция) | Тональность | Яркость | Энергия | Динамика | Нагнетание | Атак/с | Бит по умолч. |
| --- | --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `endfield` | `learned-endfield` | 156 → 156 | F минор | 0.78 | 0.35 | 0.79 | +0.18 | 4.17 | 32 |
| `shirabe` | `learned-shirabe` | 60 → 120 | F мажор | 0.51 | 0.55 | 0.84 | +0.35 | 2.97 | 16 |
| `winter` | `learned-winter` | 161 → 161 | F мажор | 0.60 | 0.39 | 0.89 | +0.78 | 2.77 | 8 |
| `threelaps` | `learned-threelaps` | 55 → 110 | D минор | 0.68 | 0.52 | 0.66 | −0.22 | 3.49 | 32 |
| `renegade` | `learned-renegade` | 77 → 154 | C мажор | 0.80 | 0.75 | 0.69 | +0.42 | 4.33 | 16 |
| `radcat` | `learned-radcat` | 61 → 122 | D минор | 0.79 | 0.31 | 0.80 | +0.35 | 5.13 | 8 |
| `interstellar` | `learned-interstellar` | 99 → 99 | C мажор | 0.54 | 0.24 | 0.90 | +0.09 | 3.21 | 32 |
| `theline` | `learned-theline` | 71 → 142 | C мажор | 0.70 | 0.55 | 1.00 | +0.03 | 3.43 | 16 |
| `popstars` | `learned-popstars` | 170 → 170 | C мажор | 0.79 | 0.72 | 0.66 | −0.04 | 4.41 | 16 |
| `knowmyname` | `learned-knowmyname` | 138 → 138 | C мажор | 0.80 | 0.34 | 0.80 | −0.10 | 5.18 | 32 |
| `firestarter` | `learned-firestarter` | 131 → 131 | F мажор | 0.80 | 0.41 | 0.75 | +0.04 | 4.52 | 8 |

## 4. Артефакт и проверки

- Release EXE `0.2.11-beta.2`: **5 864 448 Б**, SHA-256 `68a7769b260a9feea533744a3ad206b4d4f9352762cd72006c2699ba6f31353b`; staging-EXE в
  `dsm-work\stage`; `dist/` (rc9.7) не перезаписывался.
- `cargo test --workspace --locked`: `685 passed, 0 failed, 5 ignored (`dsm-audio` 268 unit + 69 integration; `dsm-reporter` 11; `dsm-security` 17 passed/1 ignored; хост 320 passed/4 ignored; `suite-unit` 5/5: host+helper 17/1 ignored + 320/4 ignored, `dsm-audio` 268 + интеграции, `dsm-reporter` 11, Swipe-KeyPad 2+65, STT 75)`.
- `suite-web-ui.ps1`: `239/239 PASS / 0 FAIL / 0 critical (включая `electronika_master_orchestra_themes_and_conductor_api`, `electronika_learned_cards_8_16_32_bit_composition_and_export`, `edge_cdp_0211_master_orchestra_learned_and_bit_selects`, `edge_cdp_0211_simple_mode_live_photo_gamepad_and_settings`; статические проверки ассетов обновлены под общий живой геймпад)` (новые проверки:
  `electronika_master_orchestra_themes_and_conductor_api`,
  `electronika_learned_cards_8_16_32_bit_composition_and_export`,
  `edge_cdp_0211_master_orchestra_learned_and_bit_selects`).
- `suite-unit.ps1`: 5/5; smoke: buttons 10/10, reporter 13/13, stt 45/45.
- Живой прогон WASAPI: `все 4 картриджа (chiptune-темы `tokyo-drift`/`variant-1`/`variant-2`/`variant-4`) — `apiOk=True`, `uiOk=True`; **master-epic** (18 партий, ходы `hold/tension/hold/ritardando`, 128→92–151 BPM, луп 16,79 с): батч 3 события принят, `playing`, позиция 0,55→1,03 с, `recent_peak=0,0042`, пауза/возобновление; **learned-winter** (8 бит NES/APU, карта winter, 4 канала, 161 BPM, луп 13,35 с): батч 2 события, `playing`, позиция 0,55 с, `recent_peak=0,0146`; `LIVE_SUMMARY apiOk=True uiOk=True masterOk=True learned8Ok=True`.`.

## 4a. Дополнительно по ходу раунда: Simple режим — тот же живой геймпад

Замечание владельца: «в простом режиме вместо нашего красивого, удобного
изображения геймпада стоит старая заглушка. Это неприемлемо. перенести такие
же настройки в Simple режим из Продвинутого».

- Старая SVG-заглушка `ds-pad` в карточке «Геймпад» Simple-экрана заменена
  клоном продвинутого `#pad-wrap`: те же три скина (фото DualSense, фото Xbox,
  нейтральная векторная схема), те же зоны `.pad-zone`, подписи `.pad-tags`,
  вспомогательные кнопки `.pad-aux`; id внутри клона префиксуются (`sp-…`),
  чтобы SVG-градиенты работали автономно, зоны в Simple не фокусируются и не
  открывают инспектор.
- Синхронизация: `applyPadShape` обновляет оба контейнера (`.pad-wrap`) и оба
  переключателя `#pad-shape-seg`/`#simple-pad-shape-seg`; `updateLiveDom`
  подсвечивает `.pad-zone` и цвет световых полос (`data-mode`) в обоих;
  `renderPadTags` заполняет оба `.pad-tags`; `syncPadModePanel` зеркалит
  панель фактов (режим/источник, HID/INF, HID-мост, тачпад) в
  `#simple-pad-mode-*`.
- Настройки в Simple: переключатель «Авто / Нейтральная / DualSense / Xbox»,
  тумблер «Сохранять выбор после перезагрузки» (`#simple-pad-remember`),
  панель фактов; `setPadMode` читает тумблер активного режима, `onSimpleChange`
  и `onSimpleClick` обрабатывают переключатели.
- CSS: все 44 селектора `#pad-wrap` заменены на `.pad-wrap` (общие стили
  скинов/фото/лейблов), добавлены `.simple-gamepad-stage`,
  `.simple-pad-tools`, `.simple-pad-mode-panel`, `#simple-pad-wrap .pad-tag
  { pointer-events: none; }`; в `i18n-en.js` добавлен EN-перевод нового
  описания карточки. Старый `.ds-pad` CSS оставлен (на него ссылается
  статическая QA-проверка ассетов), но в DOM Simple его больше нет.
- Попутно: в «Электронике» номер запроса `reqSeq` защищает карточку от гонки
  ответов при быстром переключении темы/темпа/битности; CDP-хелпер QA выбирает
  только страницу приложения (`http://127.0.0.1`, `--disable-sync`), устойчиво
  к служебным вкладкам Edge (`edge://sync-confirmation-dialog`).
- Проверка: `edge_cdp_0211_simple_mode_live_photo_gamepad_and_settings` —
  Simple-экран активен, `#simple-pad-wrap` с фото-скином и 19 подписями,
  старого `.ds-pad` нет, 4 кнопки режима, тумблер и панель фактов; переключение
  Xbox/DualSense из Simple синхронно меняет и Продвинутый; live-подсветка
  `cross`+`l2` через `/api/dev/link` работает в обоих контейнерах и снимается;
  горизонтального переполнения страницы нет; возврат в Продвинутый — экран
  «Геймпад». Живой пробник подтвердил: режим DualSense (авто по HID),
  ширина схемы 561 px, 19 подписей, подсветка и сброс.

## 5. Ограничения

- «Обучение» — детерминированное статистическое извлечение признаков и
  генерация по ним оригинальной партитуры; нейросетевых весов, обучения
  градиентом и загрузки моделей нет (zero-dep, без сети).
- Сырые референсы владельца (m4a/mp3) не входят в репозиторий и продукт;
  юридическая чистота референсов — на стороне владельца.
- `dist/` не пересобирался; `main` не запушен; `docs/ROUNDTABLE-AUDIO-ENGINE.md`
  не трогался и не входит в коммиты.
