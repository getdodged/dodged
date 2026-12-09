# P5b. Подключение DHT к роли, 03.11.2026

Продолжение [P5](2026-11-03-p5-dht.md) по [заданию перепроверки](2026-11-03-network-recheck-brief.md). Работа велась в основном дереве `store/launcher`. Параллельный пакет P4 меняет протокол данных, поэтому `pack_swarm.rs`, `pack_blobs.rs`, `pack_transport.rs`, `swarm.rs`, `manifest.rs`, `src/api.ts` и `src/catalog.ts` не трогались. Единственная правка в зоне P4 — одна строка `DownloadSpec::validate` (см. «Точки слияния с P4»). Архив до правок: `.archive/2026-11-03-before-p5b.tar.gz`. Коммитов нет.

## Что сделано

### Роль на настоящем DHT (`net_role.rs`)

- `MemoryDht` в роли больше не используется. `Discovery<MainlineBackend>` хранится в `Session` (поле `discovery`) и пересоздаётся при каждой смене режима (`Session::set_mode` → `bind_discovery`), потому что `read_only` задаётся при запуске библиотеки (§4.3):
  - невидимый узел — read-only (`ro=1`), на KRPC и «кто ты» не отвечает;
  - публичный узел отвечает на «кто ты» на своём сокете DHT.
- Объявляются только завершённые объекты (`Session::announce`):
  - все зарегистрированные — при включении публичного режима;
  - каждый успешно завершённый `Download`;
  - объект после успешного `Validate`, как и раньше.
  
  Свободная функция `announce_local_object` удалена: её заменил метод `announce`.
- Стартовые узлы:
  - приходят в `Start.network.dht_bootstrap` строками «хост:порт»;
  - роль разрешает их при старте сеанса через `tokio::net::lookup_host`, с общим таймаутом 5 с (`resolve_dht_bootstrap`);
  - пустой список или ни одного разрешённого имени — DHT в сеансе выключен.
- Сокет DHT слушает `[::]:0`. Если стартовые узлы на loopback, сокет слушает loopback того же семейства, а запись «кто ты» содержит loopback-адреса сокетов endpoint (`signed_record`). Поэтому тесты и harness не выходят в сеть.

### Поиск пиров для загрузки

- Если в `Request::Download` меньше 8 пиров (`DHT_WANTED_PEERS`), роль не строит загрузчик сразу. Она запускает задачу поиска:
  1. `find_peers` по `contentKey`, до 5 с и до недостающего числа пиров;
  2. whoami каждому кандидату, по 2 с;
  3. результат приходит в цикл через канал `lookup_rx`, и тот же `Download` выполняется снова, уже с найденными пирами.
- Задача поиска записывается как задача запроса (`download_tasks`). Поэтому `CancelDownload`, повторный `Start` и `Shutdown` останавливают её так же, как загрузку, а повторный `request_id` получает 409. Построение загрузчика не дублируется.
- Пиры из подписанного плана сохраняются (их уберёт P6). Найденные в DHT добавляются к ним без повторов EndpointId.
- `DownloadSpec::validate` больше не требует хотя бы одного пира. Без DHT и без пиров ответ прежний: 422 (ошибку теперь даёт `PackSwarmDownloader::new`).

### whoami на сокете DHT (`discovery.rs` + vendor)

- **Правка vendor `DhtConfig.raw_handler`.** Датаграмму, первый байт которой не `d`, библиотека отдаёт обработчику; ответ `Some(..)` уходит с того же сокета.
- **`whoami_responder(sign)`.** Проверяет магию `GPWHO1` и лимит 10 запросов в минуту с одного IP, на каждый запрос подписывает запись заново. Ответ кодирует уже существующая `encode_whoami_response`: правило «не длиннее запроса» сохраняется. Записи и подпись — прежние `NodeRecord`/`SignedNodeRecord`.
- **`query_whoami(target, timeout, now)`.** Отправляет запрос `GPWHO1 ‖ postcard(WhoAmIRequest::padded)` с отдельного исходящего сокета и принимает только публичную запись с действительной подписью и сроком.
- **`MainlineBackend::find_providers`** = `find_peers` + `query_whoami` для каждого кандидата, по одной записи на EndpointId. `find_peers` теперь возвращает `'static`-future: так поиск идёт в задаче, а не в цикле роли.
- Публичный узел объявляет **порт DHT**, а не QUIC: на этом порту он отвечает на «кто ты».
- `MainlineBackend::bind(listen, bootstrap, whoami)`: `None` — невидимый узел только для чтения, `Some(обработчик)` — публичный. Параметр `mode` удалён, потому что режим однозначно задаётся наличием обработчика.
- `Discovery::backend()` (3 строки) — доступ к `find_providers`.
- **Снято требование двух стеков** в записи провайдера и в pkarr у `MainlineBackend`. Иначе узел, у которого есть только IPv4, не смог бы раздавать. Запись содержит те стеки, что есть у узла (§4.1).

### Интервал объявлений (vendor)

- Правка vendor `DhtConfig.announce_interval` → `DhtState.announce_interval`. Цикл `get_peers` с портом объявления ждёт этот интервал между кругами; поиск без объявления по-прежнему повторяется раз в 60 с.
- DODGED ставит `ANNOUNCE_INTERVAL` = 15 мин.

### Перезапуск роли (`sharing_commands.rs`)

- **Найден и исправлен дефект монитора.** `restart_if_due` у работающей роли возвращает `RoleError::AlreadyRunning`, а `monitor_role` считал это ошибкой: показывал «net role restart failed» и **выходил из цикла после первого опроса**. После этого события роли не доходили до UI, а перезапуск не выполнялся. Теперь `AlreadyRunning` и `RestartNotDue` — штатные исходы.
- Если супервизор перезапустил роль и пользователь включал «Раздавать» (`requested`), монитор сразу отправляет `SetMode(Public)`.
- Продакшен передаёт `MAINLINE_BOOTSTRAP` — четыре стартовых узла из §4.3 (`router.bittorrent.com:6881`, `router.utorrent.com:6881`, `dht.transmissionbt.com:6881`, `dht.libtorrent.org:25401`). Это единственное место с адресами.

### IPC (`dodged-ipc`)

- В `NetworkOptions` добавлено поле `dht_bootstrap: Vec<String>`, не больше 64 записей. Каждая запись — «DNS-имя:порт» (проверка `is_dns_name`, как у relay) или IP-литерал `SocketAddr`; URL и запись без порта отклоняются.

## Решения

- **Повторный вход `Download` вместо отдельного пути.** Найденные пиры кладутся в `dht_peers[request_id]`, и запрос возвращается в обычный обработчик. Так не дублируются проверка спецификации, построение загрузчика и события прогресса, а изменения в зоне P4 минимальны.
- **Поиск не блокирует цикл роли.** Поиск в DHT занимает секунды. Если бы цикл ждал его, `Shutdown` (5 с на аккуратное завершение) и `SetMode` стояли бы в очереди.
- **Запись «кто ты» подписывается на каждый запрос.** Адреса endpoint могут появиться позже (portmapper), а запись не устаревает за время сеанса. Подпись ed25519 дешёвая, частота ограничена 10 запросами в минуту с IP.
- **Nonce не связан с ответом.** Подпись уже привязывает адреса QUIC к EndpointId, а iroh проверяет ключ при подключении. Повтор чужой записи только указывает на настоящий узел.
- **Запрос около 1 КБ, а не «≥1200 B».** Действующий код (`MAX_WHOAMI_REQUEST_BYTES` = 1200 как верхний предел, паддинг 1024 B) оставлен без изменений, нормативный §4.3 исправлен под него.
- **Loopback-режим определяется по стартовым узлам.** Отдельного флага нет: сеть DHT из loopback-узлов может достучаться только до loopback-адресов.

## Приёмка (только loopback)

| Требование | Тест | Результат |
| --- | --- | --- |
| Публичная роль объявляет, невидимая находит через DHT, получает подписанный whoami и скачивает без пиров в запросе | `net_role::tests::invisible_role_downloads_from_dht_without_request_peers`: два `Session` на сети из 16 узлов (`discovery::tests::mainline::network`), объект 256 KiB, `Session::find_providers` (тот же путь, что и в `Download`) → EndpointId провайдера → загрузка байт в байт | зелёный |
| whoami на сокете DHT, KRPC продолжает работать | `discovery::tests::mainline::whoami_on_dht_socket_keeps_krpc_working`: `ping` до и после каждого из 10 whoami, 11-й запрос за минуту отброшен | зелёный |
| Интервал объявлений берётся из конфигурации | `discovery::tests::mainline::announce_interval_comes_from_config`: KRPC-узел на простом сокете считает `announce_peer`. За 4 с при `announce_interval` = 800 мс приходит ≥ 8 объявлений, при значении по умолчанию — ≤ 2. `ANNOUNCE_INTERVAL` = 15 мин | зелёный |
| После перезапуска роли режим Public восстанавливается | `net_role_harness`: после аварийного выхода и перезапуска harness, как монитор, сразу отправляет `SetMode(Public)` и получает `Status(Invisible)` от `Start`, затем `Status(Public)` | PASS |
| Невидимый узел не отвечает на whoami | добавлено в `mainline::invisible_not_discoverable` | зелёный |

Сетевые тесты `mainline::*` и тест роли прогнаны ещё 3 раза подряд: зелёные, по 6,6–6,8 с.

## Проверки (из `store/launcher`, последовательно)

1. `cargo fmt --all -- --check` — зелёный.
2. `cargo test --workspace` — **188 passed / 0 failed / 2 ignored** (база 185/2): +3 новых теста; `dodged-net` — 93.
3. `cargo build -p dodged --bin dodged` — зелёный, без предупреждений. `cargo run -p dodged-roles --example net_role_harness` — `net role IPC/restart harness: PASS`.
4. `npm run test:ui` — **31/31**.
5. `python -I tools/check_docs.py` (из `store/`) — 150 документов, 1041 локальная ссылка, UTF-8 OK.
6. Проверка кодировки §3 брифа (плюс `vendor/PATCHES.md` и `vendor/librqbit-dht.diff`). Совпадения есть только в строках, где цитируется сам шаблон: `network-recheck-brief.md:55`, `2026-11-03-p3-packstore.md:56` и `2026-11-03-p5-dht.md:50`. Настоящих искажений нет.

Свободно на C: около 60 ГБ.

## Баланс строк

По `git diff --no-index --numstat --diff-algorithm=histogram` с архивом до пакета.

| Файл | Добавлено | Удалено | Из них тесты (+) |
| --- | --- | --- | --- |
| `crates/dodged-net/src/net_role.rs` | 299 | 72 | ≈ 95 |
| `crates/dodged-net/src/discovery.rs` | 248 | 56 | ≈ 115 |
| `crates/dodged-ipc/src/lib.rs` | 33 | 4 | 10 |
| `src-tauri/src/sharing_commands.rs` | 27 | 5 | — |
| `crates/dodged-roles/examples/net_role_harness.rs` | 6 | 0 | 6 |
| `crates/dodged-net/{Cargo.toml, src/relay.rs}` | 2 | 2 | — |
| `vendor/librqbit-dht/src/{dht,lib}.rs` | 44 | 5 | — |
| **Код итого** | **659** | **144** | ≈ 226 |
| `vendor/librqbit-dht.diff` (пересоздан, 262 → 360 строк), `vendor/PATCHES.md` | 98 + 19 | 0 | — |

Без тестов рабочий код вырос примерно на 290 строк. Из них:
- 44 — правки vendor;
- ≈ 130 — `Session` (`bind_discovery`, `announce`, `find_providers`, `dht_loopback`), `signed_record`, `resolve_dht_bootstrap` и `unix_now`;
- ≈ 45 — путь поиска в цикле роли;
- ≈ 70 — `whoami_responder`, `query_whoami` и `find_providers` в `discovery.rs`.

Удалено:
- `announce_local_object` (её заменил метод `Session::announce`);
- `MemoryDht` в роли и `discovery.set_mode(..)` в цикле;
- параметр `mode` у `MainlineBackend::bind`;
- выбор порта QUIC для объявления;
- требование двух стеков у `MainlineBackend` (объявления и pkarr);
- запрет пустого списка пиров в `DownloadSpec::validate`;
- ветка «любая ошибка `restart_if_due`, кроме `RestartNotDue`, — авария» в мониторе.

## Точки слияния с P4

- `dodged-ipc/src/lib.rs`, `DownloadSpec::validate`: изменено только условие числа пиров (`self.peers.is_empty() ||` удалено, добавлен комментарий). Удаление `group_hashes` P4 затрагивает соседние строки ниже.
- `net_role.rs`, `Request::Download`:
  - добавлены `let found = dht_peers.remove(..)` и `let mut peers`;
  - добавлены блок поиска и `peer_count` перед `PackSwarmDownloader::new`; цепочка `with_group_hashes`/`with_progress_*` не менялась;
  - поле `peers` в первом `DownloadProgress` берётся из `peer_count`.
- `net_role.rs`, импорт `use crate::{..}` переформатирован rustfmt: `MemoryDht` заменён на `MainlineBackend`, добавлен `whoami_responder`.
- Тест роли использует `PackSwarmDownloader::with_group_hashes`, как и `toggle_10x_during_download`. Это место P4 переводит на новый путь вместе с остальными тестами.

## Что осталось

- **Внешние проверки:** настоящий Mainline (вход через имена из `MAINLINE_BOOTSTRAP`), единый сокет `[::]` с IPv4-mapped отправителями, LAN/NAT, AppContainer.
- **Снимок давно живущих узлов при сборке** (§4.3) не сделан: без доступа к сети его не снять, а выдумывать адреса нельзя. Кэша узлов DHT в `state/` нет: `MainlineBootstrap` по-прежнему не подключён.
- Если при старте сеанса ни одно имя не разрешилось (нет сети), DHT остаётся выключенным до следующего `Start`.
- Частичные объекты не объявляются: отдачу частичных делает P4.
- Совет §4.3 «невидимый, уже подключённый к публичному узлу, ищет через него» не реализован.
- `peers` в UI во время поиска (до 7 с) остаётся прежним: `DownloadProgress` приходит после поиска.
- pkarr/BEP 44 по-прежнему хранится локально (`MemoryDht` внутри backend).
- `cargo clean` не выполнялся: по брифу он нужен в конце последнего пакета.
