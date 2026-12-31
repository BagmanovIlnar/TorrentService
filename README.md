# TorrentService

Веб-клиент торрентов на Rust (librqbit) с веб-компонентами на фронте — по мотивам
qBittorrent WebUI. Мультипользовательский: изоляция закачек, дедуп одного торрента
между пользователями, refcount-удаление. Совместим с qBittorrent API v2 —
radarr/sonarr/lidarr и мобильные клиенты qBittorrent подключаются как к qBittorrent.
Интерфейс — в одном стиле с [hls-dl](https://github.com/BagmanovIlnar/hls_dl) (та же палитра,
формы, диалоги, плитки, окно входа и самообновление из браузера).

## Возможности

- magnet + .torrent (в т.ч. несколько файлов), пауза/resume, прогресс/скорости/ETA/пиры/ратио
- категории с вложенностью через `/` (как в qBittorrent): `movies/action`; у категории —
  свои лимиты раздачи; смена категории переносит файлы завершённых торрентов
- теги (per-user), фильтр по трекерам, состояния (качаются / раздаются / завершённые / …)
- таблица как в qBittorrent: 20 колонок (вкл/выкл через ☰ или ПКМ по заголовку, запоминается),
  сортировка, поиск (с regex), мультивыделение, контекстное меню (категория, теги, лимиты,
  очередь, копировать, экспорт .torrent, открыть папку); «Категория…» — список существующих
  категорий + «без категории» + «+ новая…»
- панель торрента: **Общие**, **Трекеры** (добавить/удалить), **Пиры**, **Файлы** (что качать);
  ▶ у видео/аудио/книг и «▶ Воспроизвести» в контекстном меню — просмотр **прямо из торрента**
  (`GET /torrents/{hash}/stream/{file}`, HTTP Range): недокачанные куски запрашиваются
  у пиров в приоритете, на диск в браузер ничего не скачивается
- лимиты раздачи: глобально / на категорию / на торрент (ратио, время, время без отдачи;
  действие — пауза или удаление с файлами), очередь (макс. активных загрузок/раздач),
  лимиты скорости (глобальные + «черепаха»), автотрекеры, старт на паузе — всё в вебе (⚙)
- статус-бар: связь, DHT, свободное место, ↓/↑ за сессию и всего, «черепаха»
- вкладки Журнал (лог сервиса), Статистика, Создать .torrent (раздать папку из downloads/),
  Файлы — плитки как в hls-dl (кадр из видео рисует сам браузер, папке — кадр из видео внутри;
клик = выделить, двойной = открыть: папку войти, видео в плеере с перемоткой, аудио — там же,
картинку, текст (txt/md/srt/nfo/json…; UTF-8, fallback windows-1251, до 4 МБ) и книги — в просмотрщике:
PDF открывает сам браузер (встроенный просмотрщик), DJVU — библиотека [DjVu.js](https://github.com/RussCoder/djvujs)
(чистый JS + WASM в воркере, страницы рендерятся по мере прокрутки, масштаб −/+ и переход по номеру
страницы; проверено на 600-страничных сканах 300–600 dpi), FB2 — свой парсер (кодировка из XML-декларации,
картинки из `<binary>`, сноски-ссылки); в панели «Файлы» торрента у всех книг тоже ▶ — прямо из торрента;
кнопки плитки ⬇ скачать / ▶ просмотр / ℹ информация (разрешение, длительность, откуда — торрент
и его трекеры, «Показать в списке») / ✕ удалить; «⬆ вверх», 30 плиток на страницу; path-traversal закрыт),
Пользователи (админ)
- **Импорт из qBittorrent** (⇩ в шапке, любому пользователю — торренты попадают тому, кто импортирует): адрес WebUI + логин/пароль → переносятся все торренты
  как .torrent (экспорт): категории, метки → теги, трекеры, пропущенные файлы, «на паузе».
  Данные: есть в загрузках — остаются на месте; нет — копируются из папки qBittorrent тем же относительным
  путём, если она смонтирована в сервис read-only и задан `QBT_COPY_FROM` (так делают «100% совпадение»
  без перекачки из сети). Без источника данных нет → пропуск, не качает заново. Путь при необходимости
  заменяется по префиксу (`map_from`/`map_to`). Данные многофайловых торрентов лежат в `<категория>/<имя>/`
  как в qBittorrent, поэтому с галкой «Категории → папки» торрент с меткой-категорией переносится
  в её папку (rename). Повторный импорт безопасен.
- **Обновление из браузера** (админ): Настройки → «Обновление» → «Проверить обновления» (автоматически —
  раз за заход) → «Обновить»: сервис скачивает статический бинарник из GitHub Releases репозитория,
  сверяет sha256, подменяет свой файл и перезапускается (Docker `restart: always` поднимает новую версию),
  страница ждёт перезапуска и показывает «✓ Обновление завершено». CI (`.github/workflows/release.yml`)
  собирает релиз на каждый push в `main`, тег = короткий sha. Версию сборки показывает `GET /api/version`
- дедуп: два пользователя добавили один торрент — качается один экземпляр; второй получает уведомление
  «уже есть у X — расшарен вам» (мгновенно, без ожидания метаданных: хеш magnets проверяется по сессии);
  файлы остаются в папке первого подписчика (`<категория>/<имя>/`), отдельный каталог для общих не нужен;
  категория и лимиты владельца не меняются, пустая категория второго убирается; удаление = отписка,
  файлы сносятся, когда ушёл последний подписчик; per-user пауза: движок встаёт, только
  когда паузу хотят все подписчики
- auth: `local` (users из env, argon2) или `ad` (LDAP bind против Samba AD), Kerberos SSO (SPNEGO)
- админка в вебе: создание/удаление пользователей, смена паролей, роли
- Swagger UI: `/swagger-ui`
- qBittorrent API v2 (`/api/v2/*`): `sync/maindata` с rid, `torrents/info|properties|trackers|
  files|pieceStates|pieceHashes|add|delete|pause|resume|setCategory|setTags|setShareLimits|
  filePrio|*Prio`, `transfer/*`, `categories`, `tags`, `sync/torrentPeers`, `log/main`,
  `app/preferences|setPreferences` и др. — всё, что умеет librqbit (см. ограничения)

## Ограничения librqbit (не реализуемо в принципе)

- веб-сиды (BEP 19), последовательная загрузка, первый-последний кусок, супер-сид
- переименование торрента/файлов, принудительная проверка и reannounce
- статус анонса трекера (сиды/личи/следующий анонс) — показываем только URL
- прогресс/скорость/флаги/страна пира — только адрес, клиент и объёмы
- приоритеты файлов — только «качать / пропустить»
- интерфейс адаптивный: до 820 px панель фильтров — выдвижная за ☰, детали торрента — нижний лист поверх списка, настройки — вкладки сверху
- обновление из браузера — только x86_64 (CI собирает только её); после пересоздания контейнера
  (`docker compose up --build`) ставится версия из образа
- просмотр в браузере `.ts`/`.avi` — нет (в hls-dl их ремуксит ffmpeg; здесь его нет): только скачать
- лимит скорости на торрент применяется при запуске торрента (изменение = перезапуск)
- то же с трекерами: изменить список = перезапуск торрента (проверка файлов в фоне)
- RSS и поиск — не клиентская функция, это *arr / Prowlarr

## Запуск (dev)

```sh
cp .env.example .env          # SECRET можно не задавать: ключ сессий генерится сам и хранится в /state
docker compose up --build     # http://localhost:8280
```

## Интеграция с home_server

1. В `home_server` сервис уже описан (`service_torrent_service`): сборка прямо из github
   (`context: https://github.com/BagmanovIlnar/TorrentService.git`), исходники копировать не нужно.
   `docker-compose.home.yml` — справочный фрагмент, откуда взят блок
2. В `.env` домашнего сервера ничего не обязательно: вход через AD, ключ сессий генерится сам;
   при желании `ADMINS` (порты `TORRENT_HTTP_PORT`/`TORRENT_BT_PORT` необязательны, default 8280/6882)
3. DNS сервиса — `service_dns` (CoreDNS 172.28.0.54): после «Обновить» бинарник — статический musl,
   а DNS-прокси Keenetic отвечает REFUSED на пустые AAAA → без этого трекеры «Host not found»
4. `make up-torrent`
5. `AUTH_MODE=ad` — логин доменными учётками против `service_samba_addc`
6. В radarr/sonarr/lidarr: Download Client → qBittorrent,
   host `service_torrent_service`, port 8280, логин сервисной учётки

### Kerberos SSO (опционально)

На DC один раз:
```sh
samba-tool spn add HTTP/torrentsvc torrentsvc
samba-tool domain exportkeytab ./folders/torrent_service/keytab/torrent.keytab --principal=HTTP/torrentsvc
```
В `.env`: `SSO_ENABLED=true`. Доменная машина в сети с тикетом входит в веб
без пароля (браузер сам ответит на `WWW-Authenticate: Negotiate`); остальные
логинятся паролем как раньше. krb5.conf генерится автоматически в `/state`.

jellyfin/bazarr не требуют настройки — пути `/downloads` и `/media` общие.

## Конфиг (env)

Всё, что меняется на лету, живёт в вебе (⚙ Настройки, админ) и хранится в `state.json`.
Env — только то, что нужно до старта, и дефолты при первом запуске.

| Переменная | По умолчанию | Описание |
|---|---|---|
| PORT | 8280 | HTTP |
| BT_PORT | 6882 | BitTorrent listener |
| DOWNLOADS_DIR | ./downloads | куда качается |
| PERSIST_DIR | ./state | state.json + сессия librqbit |
| AUTH_MODE | local | local \| ad |
| LOCAL_USERS | — | user:pass,... для local (первый = админ; сидируется при пустой БД) |
| ADMINS | — | доменные логины-админы для AUTH_MODE=ad |
| ADMIN_GROUP | Domain Admins | AD-группа, члены которой — админы (как ADMIN_GROUP в hls_dl); пустая — только ADMINS |
| PUID / PGID | 65534 | uid/gid процесса; ставь как у qBittorrent, если делите с ним каталог загрузок |
| QBT_COPY_FROM | — | папка qBittorrent (read-only), откуда импорт копирует данные, которых нет в загрузках; пусто — не копировать |
| AD_URL | — | ldap://service_samba_addc:389 для ad |
| AD_DOMAIN | HOME.ARPA | realm для bind user@DOMAIN |
| SECRET | генерится | HMAC-ключ сессий (hex) |
| SSO_ENABLED | false | SPNEGO/Kerberos вход (сборка с `--features sso`) |
| SSO_SPN | — | HTTP/host@REALM (пусто = default keytab principal) |
| PROXY_URL | — | socks5://host:port для исходящих соединений (только при старте) |
| DHT_DISABLED / LSD_DISABLED | false | выключить DHT / обнаружение в LAN (только при старте) |
| SEED_RATIO_LIMIT / SEED_TIME_MINUTES | 0 | дефолт лимитов раздачи при первом старте, дальше — в вебе |

## API (свой, JSON; кукa `SID`)

```
GET/POST /torrents, POST /torrents/file, DELETE /torrents/{hash}?delete_files=
POST /torrents/{hash}/pause|resume|category|tags|limits|speed|priority
GET  /torrents/{hash}            общие (+ /peers /trackers [POST/DELETE] /files [POST] /torrent)
GET/POST /categories, DELETE /categories/{name}, POST /categories/{name}/limits
GET/POST /tags, DELETE /tags/{name}, GET /trackers
GET /transfer, POST /transfer/alt, POST /transfer/limits
GET/POST /settings (POST — админ), GET /log?last_id=, GET /stats, POST /torrents/create
GET/DELETE /files?path=, GET /file?path= (Range), GET /me, /users…, /health, /login, /logout
GET  /torrents/{hash}/stream/{file} (Range) — файл из торрента для <video>/<audio>
POST /import/qbittorrent {url, user, pass, map_from, map_to, …} → {started} (импорт идёт в фоне; повторный — 409)
GET  /import/qbittorrent → {running, total, done, current, result?, error?} — ход и итог последнего импорта
GET  /api/version (без входа), GET /api/update/check, POST /api/update/apply (админ)
```

## Сторонний код во фронте

`static/js/lib/djvu.js` — [DjVu.js Library](https://github.com/RussCoder/djvujs) v0.5.4, GNU GPL v2.
Грузится отдельным скриптом только при открытии .djvu; остальной код проекта его не включает.
EPUB/MOBI — не открываются (нужна распаковка zip в браузере или epub.js — скажите, если надо).

## Тесты

```sh
cargo test
```
