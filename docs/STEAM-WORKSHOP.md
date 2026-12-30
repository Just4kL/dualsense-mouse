# Steam Workshop: шкурки Just4Sense Mouse

Дата: 2026-12-30. Статус: контур спроектирован и согласован с документами
Steamworks; в сборке без AppID работает локальный импорт ZIP и заглушка
`workshop.available=false` в `GET /api/skins` (`src/skins.rs`).

## 1. Документы Steamworks, с которыми нужно сверяться

- Steam Workshop Implementation Guide:
  https://partner.steamgames.com/doc/features/workshop/implementation
- ISteamUGC API:
  https://partner.steamgames.com/doc/api/ISteamUGC
- Steam Workshop Legal Agreement (принимается в клиенте Steam/overlay перед
  первой публикацией):
  https://steamcommunity.com/workshop/workshop_legal_agreement
- Steamworks Documentation — Uploading to Workshop, Updating Items,
  Moderation/Reports, Steam Subscriber Agreement и правила UGC.

Перед публикацией владелец/издатель принимает Legal Agreement и проверяет,
что EULA (`EULA.md`, раздел 13) и `docs/SKINS.md` не противоречат текущей
редакции документов Steam. При изменении правил Steam обновляем EULA и этот
документ; чек-лист ниже повторяется перед каждым релизом с Workshop.

## 2. Модель распространения

- Шкурка — **UGC-пакет** (ZIP: `skin.json` + инертные SVG/PNG/GIF/WebP),
  который Steam Workshop доставляет подписчику. Никаких исполняемых файлов,
  DLL, скриптов, установщиков и внешних загрузчиков.
- Приложение **не запускает** ничего из Workshop-папки: только читает
  `skin.json` и ассеты после той же валидации/санитизации, что и локальный
  импорт (`src/skins.rs`: строгая схема, лимиты, SVG-allowlist, проверка
  растров, запрет path traversal/zip-slip/симлинков).
- Один item = одна шкурка; теги Workshop: `Skin`, `Just4Sense Mouse`;
  описание содержит версию, автора, лицензию, changelog и
  `min_app_version`.
- Бесплатные/платные? На старте — бесплатные UGC; если появится монетизация,
  сначала отдельная проверка правил Steam Workshop/Paid Mods.

## 3. Интеграция Steamworks (при сборке с AppID, фича `steam`)

Использовать официальный Steamworks SDK через существующий feature-seam
`steam` (без жёсткой зависимости в обычной сборке):

- `ISteamUGC::CreateItem` — создать Workshop item (для первого релиза).
- `ISteamUGC::SubmitItemUpdate` + `GetItemUpdateProgress` — загрузка/обновление
  item'а: `changeNotes` (changelog), `contentPath` (папка с валидированным
  `skin.json` и ассетами), preview-изображение, видимость, теги.
- `ISteamUGC::GetNumSubscribedItems` / `GetSubscribedItems` — список подписок.
- `ISteamUGC::GetItemState` — состояния, включая `k_EItemStateInstalled`,
  `k_EItemStateNeedsUpdate`, `k_EItemStateDownloadPending`.
- `ISteamUGC::DownloadItem` + `GetItemInstallInfo` — загрузка/путь установки;
  после скачивания пакет копируется в карантин, валидируется `skins.rs`,
  только потом атомарно устанавливается в `%LOCALAPPDATA%\DualSenseMouse\skins`.
- `ISteamUGC::GetQueryUGCResult` — метаданные (название, автор, описание,
  версия) для карточки шкурки в UI.
- Перед `CreateItem`/`SubmitItemUpdate` проверить, что пользователь принял
  Workshop Legal Agreement; если нет — показать ссылку/открыть Steam overlay
  и не продолжать загрузку.

Загрузка publisher-стороной — отдельный dev-скрипт
`scripts/publish-skin-workshop.ps1` (появится при подключении AppID):
валидация пакета тем же `skins.rs`-контуром, сборка ZIP, SHA-256, вызов
Steamworks CLI/бинаря, логирование без секретов. В обычной (Direct/Free)
сборке кнопка «Открыть Workshop» показывает пояснение и локальный импорт ZIP.

## 4. Обновления и безопасность подписчиков

- **Проверка обновлений:** при старте/по кнопке «Проверить обновления» —
  `GetItemState` для подписанных item'ов; при `k_EItemStateNeedsUpdate` —
  `DownloadItem`, затем валидация и атомарная замена версии с откатом на
  предыдущую/default при ошибке. Активная шкурка не подменяется «на живую»
  без перерисовки через доверенный рантайм.
- **Changelog/версии:** версия в `skin.json` (`version`, `min_app_version`);
  несовместимая версия не активируется, показывается причина.
- **Никакого исполнения UGC:** запрещены `.exe/.dll/.js/.html/.ps1/...`,
  скрипты, внешние URL, сетевые загрузки; аудио — только встроенный
  процедурный синтез Audio Engine (в манифесте только allowlist-стили).
- **Анти-вредоносный контур:** валидация до установки, карантин, опциональная
  проверка скачанных файлов Windows Defender (без запуска), лимиты размера/
  пикселей/XML, отказ от symlink/hardlink, журнал установок и ошибок.
- **Модерация/жалобы:** ссылка на страницу item'а Steam и правила сообщества;
  при жалобе/нарушении — отзыв item'а, блокировка автора в локальном
  каталоге, сброс на default. Локальный импорт ZIP — только по явному
  действию пользователя.

## 5. EULA и правила UGC

В `EULA.md` добавлен раздел 13 «Пользовательский контент и шкурки
(UGC / Steam Workshop)»: пользовательские шкурки распространяются через
Steam Workshop по правилам Steam и Steam Workshop Legal Agreement; автор
подтверждает права на ассеты и отсутствие вредоносного кода; приложение
лицензирует использование UGC только как оформления и оставляет за собой
право отклонить/удалить невалидный пакет; Steam не является стороной
лицензии на сам UGC. При подключении AppID согласовать текст с актуальной
редакцией Steam Subscriber Agreement и Workshop Legal Agreement.

## 6. Чек-лист перед публикацией в Workshop

- [ ] AppID получен; Steamworks SDK подключён за фичей `steam`.
- [ ] Workshop Legal Agreement принят владельцем/издателем в Steam.
- [ ] EULA/`docs/SKINS.md`/`docs/STEAM-WORKSHOP.md` сверены с документами Steam.
- [ ] Пакет прошёл `validate_manifest` + `sanitize_svg`/растр-проверки; нет
      исполняемых файлов, внешних URL, чужих ассетов без лицензии.
- [ ] Проверены лимиты (8/12 МБ, 48 файлов, 24 слоя, 32 реакции, 16 Мпикс).
- [ ] Changelog/версия/min_app_version/preview и теги заполнены.
- [ ] Тест подписчика: DownloadItem → валидация → активация → откат на default.
- [ ] Проверены обновление item'а, `k_EItemStateNeedsUpdate` и откат при
      повреждённом пакете.
- [ ] Модерация/жалобы/удаление задокументированы и проверены.
- [ ] QA (unit/CDP/security/EN) и релизный чек-лист пройдены; старые
      QA-прогоны и временные файлы удалены — остался только последний прогон.
