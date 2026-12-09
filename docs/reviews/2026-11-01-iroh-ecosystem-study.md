# Экосистема iroh для DODGED: что брать, что писать самим

Отчёт независимого агента, 1 ноября 2026; рекомендации, владелец их ещё не утвердил. Ядро iroh (endpoint, NAT traversal, hooks, congestion control) разбирает другой агент и здесь не повторяется. Опора: [транспорт](../transport-architecture.md), [доставка](2026-11-01-deep-delivery-design.md). Исходники crates скачаны с static.crates.io (tarball версии = опубликованный релиз) и прочитаны 2026-11-01; пути ниже даны относительно корня crate.

## 1. Краткий вывод

1. **Брать:** `iroh` 1.4.1, `iroh-gossip` 0.101.0 (только подсказки и присутствие), `n0-mainline` 0.7.1 (DHT с перехватом и отправкой своих UDP-пакетов на сокете DHT), `udp-addr-index`/`-proto` 0.1.x (индекс «host:port → подписанная запись», готовый анти-усилитель 1200 B), `iroh-mdns-address-lookup` 0.6.1, `iroh-tickets` 1.0.
2. **Писать самим:** `dodged/range/1` (диапазоны прямо из установленного PCK), `dodged/swarm/1` (have/PEX/знакомство/отражение адреса), формат нашей подписанной адресной записи и резолвер, слой DHT-объявлений, социальный store подписанных записей, IPC controller↔worker.
3. **Не брать в v1:** `iroh-blobs` (README: «not yet considered production quality», канарейка с ломкой API перед 1.0), `iroh-docs` (привязан к blobs ^0.103), `irpc` для IPC (транспорт только noq-потоки), `p2panda-net` (сам предупреждает о нестабильном API, MSRV 1.96), `iroh-mdns-peer-lookup` (лицензия «TBD»), pubky `mainline` (нет datagram hook).
4. Ключевая находка: экспериментальный набор n0 уже реализует почти всю цепочку «хеш → DHT → host:port → EndpointId», и это совпадает с нашей схемой. Его можно встроить в каждый открытый узел вместо выделенного сервиса. Но зрелость низкая (crates 0.1.1, десятки скачиваний, CI только Linux), поэтому закрепить версию и провести свой аудит ~3 тыс. строк.
5. Mainline в n0-mainline только IPv4. DHT-порт и QUIC-порт iroh — разные сокеты, поэтому запись «кто ты» обязана нести QUIC-адреса.
6. Главные риски: доля открытых узлов; eclipse ключа рандеву; HyParView с большинством закрытых узлов (нагрузка на открытые); ломка API blobs/gossip до 1.0; доступность bootstrap-узлов DHT (2 из 5 не ответили на наш пробный ping).
7. Уверенность: API и константы — высокая (исходники); поведение сети — средняя, нужен стенд (§10).

## 2. Таблица crates

| Crate | Версия (дата) | Лицензия | Решение | Причина |
| --- | --- | --- | --- | --- |
| iroh / iroh-base / iroh-relay | 1.4.1 (2026-10-21) | MIT OR Apache-2.0 | брать | 1.x, совместимость wire внутри мажорной; noq 1.4.0 |
| iroh-gossip | 0.101.0 (2026-06-15) | MIT/Apache-2.0 | брать для подсказок | `iroh ^1`, но 0.x; нет подписей и квот — наши поверх |
| n0-mainline | 0.7.1 (2026-09-30) | MIT OR Apache-2.0 | брать | BEP 5/42/43/44, `set_datagram_hook`, `send_datagram`, `to_bootstrap` |
| udp-addr-index + -proto | 0.1.1 (2026-09-30) | MIT OR Apache-2.0 | брать, вендорить | сервер индекса встраивается в сокет DHT; токены, лимиты, padding 1200 |
| iroh-mainline-endpoint-discovery | 0.1.1 (2026-09-30) | MIT OR Apache-2.0 | позже, как образец | Publisher/Resolver под свою запись iroh; нам нужна своя запись с QUIC-портами |
| iroh-mainline-address-lookup | 0.6.1 (2026-10-20) | MIT OR Apache-2.0 | позже (друзья) | BEP 44 pkarr по EndpointId; по умолчанию `relay_only`, создаёт свой узел DHT |
| iroh-mdns-address-lookup | 0.6.1 (2026-10-20) | MIT OR Apache-2.0 | брать (явный режим LAN) | swarm-discovery 0.6, ограниченный multicast |
| iroh-mdns-peer-lookup | 0.1.2 (2026-08-13) | «TBD (open to suggestions)» | не брать | нет лицензии, один автор, 714 скачиваний |
| iroh-blobs | 0.104.0 (2026-10-28) | MIT OR Apache-2.0 | не в v1, позже | не production по README; канарейка до 1.0; store-центричная модель |
| iroh-docs | 0.101.0 (2026-06-15) | MIT/Apache-2.0 | не брать | `iroh-blobs ^0.103` — несовместим с 0.104; модель namespace не про TON-права |
| irpc | 0.17.0 (2026-06-15) | Apache-2.0/MIT | не для IPC | только noq-потоки; придёт транзитивно через gossip `net` |
| p2panda-net | 0.7.1 (2026-08-21) | MIT OR Apache-2.0 | позже, наблюдать | «APIs are not yet considered stable»; MSRV 1.96 против 1.91 у n0 |
| mainline (pubky) | 8.0.1 (2026-09-30) | MIT | не брать | нет перехвата UDP; n0-mainline — форк той же линии с нужными hooks |
| iroh-content-discovery (crate) | 0.3.0 (2025-10-17) | MIT OR Apache-2.0 | не брать | старый эксперимент, repo не указан; новый репозиторий публикует crates выше |

Источник версий/лицензий/зависимостей: crates.io API `/api/v1/crates/<name>` и `/<ver>/dependencies`, 2026-11-01.

## 3. Gossip

**API (проверено, `iroh-gossip-0.101.0`).** ALPN `/iroh-gossip/1` (`src/net.rs:45`). `Gossip::builder().max_message_size(..)`, `subscribe(topic, bootstrap: Vec<EndpointId>)`, `subscribe_and_join`, `GossipSender::broadcast` / `broadcast_neighbors` / `join_peers`; события `Received{content, scope, delivered_from}`, `NeighborUp/Down`, `Lagged` (`src/api.rs:123–238,342–371`). TopicId — 32 байта, выбираем сами.

**Параметры (проверено).** HyParView: active view 5, passive 30, random walk 6/3, shuffle 3+4 каждые 60 с, neighbor timeout 500 мс (`src/proto/hyparview.rs:195–221`, значения «from the paper», shuffle — «wild guess»). PlumTree: graft 80/40 мс, кэш сообщений 30 с, id 90 с (`src/proto/plumtree.rs:306–327`). Сообщение по умолчанию ≤4096 B, минимум настройки 512 (`src/proto.rs:69–72`). Документация: одна тема «scales to a few thousand peers», дальше — отдельные темы ([Gossip](https://docs.iroh.computer/connecting/gossip), 2026-11-01).

**Bootstrap.** Нужен хотя бы один EndpointId участника темы. В PeerData gossip передаёт relay и прямые адреса (`src/net.rs:905–913`) и добавляет их в address lookup endpoint (`src/net/address_lookup.rs`). Значит, без relay gossip работает на прямых адресах, а «rendezvous servers» из документации — сервис n0, для нас неприемлем. Bootstrap — из нашего DHT-слоя/кэша пиров.

**Без relay (вывод).** Закрытый узел не принимает входящие, поэтому его записи в passive view чужих узлов бесполезны и дают таймауты 500 мс при shuffle. Active view строится в основном исходящими соединениями закрытых к открытым. В итоге на каждый открытый узел приходится примерно `5 × закрытые/открытые` соседей. HyParView принимает forced join и вытесняет соседей, отсюда churn. Нужно: свой фильтр — в gossip передаём только узлы с флагом open; проверить на стенде active view 5–8 при доле открытых 10–30%.

**Спам и Sybil (проверено отсутствие).** В crate нет подписей контента, квот и rate limit (поиск по `src/` 2026-11-01). Тему знает каждый, кто знает строку. Значит, каждое сообщение — наш подписанный envelope с TTL. При получении проверяем размер, подпись, домен, дедуп, а дорогую проверку TON ограничиваем по частоте. Но хука проверки перед пересылкой в API нет (поиск по `src/`), PlumTree пересылает сообщение соседям сам — значит, мусор пройдёт через нас дальше (вывод). Отсюда правило: gossip только для коротких **подсказок**, ценность которых подтверждается вне gossip (TON, have по прямому соединению); нарушителя — отключить и временно блокировать EndpointId/IP.

**Стабильность.** 0.101.0 зависит от `iroh ^1`, но сам 0.x, последний релиз 2026-06-15. API может сломаться при переходе к 1.0; wire ALPN `/iroh-gossip/1` пока стабилен (вывод). Закрепить `=0.101.0`.

**Рекомендация.** Темы: `dodged/release/v1` (лаунчер), по одной на `gameId/platform` для подсказок релиза и счётчика «есть открытые раздающие». Присутствие друзей — не через публичную тему (утечка графа), а прямыми соединениями (§6). `max_message_size` 1024.

## 4. Blobs против своего протокола

**Что есть (проверено, `iroh-blobs-0.104.0`).** Verified streaming BLAKE3 с группами 16 KiB (`IROH_BLOCK_SIZE`, `src/store/mod.rs:18`); запросы Get/GetMany/Observe/Push (`src/protocol.rs:410–430`); `EventMask` с `Intercept` для connect/get и `ThrottleMode` — можно отклонять неизвестные hash. Downloader: `ContentDiscovery::find_providers` → поток EndpointId. `SplitStrategy::Split` делит **HashSeq по дочерним blobs** (до 32 параллельно), каждый — перебором провайдеров по очереди (`src/api/downloader.rs:158–196,560–606`). Это failover, не планировщик по скорости. `ImportMode::TryReference`: «Stores are allowed to ignore this mode and always copy» (`src/api/proto.rs:632–647`).

**Канарейка и DoS (проверено).** Блог 2026-10-28 ([canary series](https://www.iroh.computer/blog/iroh-blobs-canary-series)): 0.104 — последний релиз до «larger API changes» к 1.0, irpc тоже получит 1.0. Исправлено: #275 — запрос детей большой hash seq загружал весь blob в память (OOM удалённо); #309 — неканонический RangeSpecSeq переполнялся (panic/wrap); #293 — deadlock при drop FsStore с tokio ≥1.53; #317 — GC удалял живые данные. 2026-10-06 вышли 0.97.1…0.103.1 с исправлением «Respect the per-request-type modes in EventMask» ([CHANGELOG](https://github.com/n0-computer/iroh-blobs/blob/main/CHANGELOG.md)). Бэкпорт во все линии в один день — признак проблемы безопасности, но это вывод.

**Варианты для игровых chunks.**
- *Blob = весь PCK.* Хеш blob совпадает с `packHash`, диапазоны проверяются по 16 KiB — красиво. Но FsStore владеет путями (worker нужен доступ к ФС, а это конфликт с read-only handle и AppContainer). Импорт перечитывает 50 GiB ради outboard (≈200 MiB на 50 GiB, оценка: 64 B на 16 KiB). Downloader пишет в свой store, а у нас установку пишет controller. Абстракция своих store обещана, но «may or may not make it into 1.0».
- *Blob = chunk.* Копия каждого chunk в store — двойной диск, против D2 доставки.
- *Свой `dodged/range/1`.* Чтение по handle, проверка на уровне chunk ≤8 MiB по манифесту. Цена: злонамеренный пир тратит до 8 MiB на запрос до бана, против 16 KiB у blobs. Это приемлемо при лимитах и бане после первой ошибки хеша.

**Ответ.** (a) Игровые chunks — свой протокол. (b) Манифесты и мелкие объекты (аватар, профиль, лента) — тоже через `range/1` с типом `ObjectGet` по BLAKE3 ≤32 MiB: один стек, одни лимиты. (c) Вернуться к iroh-blobs 1.0 после стабилизации, если понадобятся инкрементальная проверка или общий store социальных объектов.

## 5. DHT и сопоставление адресов

**n0-mainline 0.7.1 (проверено).** Bootstrap по умолчанию: `router.bittorrent.com:6881`, `dht.transmissionbt.com:6881`, `dht.libtorrent.org:25401`, `relay.pkarr.org:6881` (`src/actor/config.rs:3–8`). API (`src/dht.rs:58–559`): `bootstrap/extra_bootstrap/no_bootstrap`, `port`, `server_mode`, `public_ip`, `get_peers`, `announce_peer(info_hash, None)` с implied port, `get/put_mutable`, `to_bootstrap`, `set_datagram_hook` (синхронный фильтр **до** разбора KRPC; `true` поглощает пакет), `send_datagram`. Ограничения: только IPv4 (`socket.rs:197` — `unimplemented!` для v6). Хранилище announce — LRU 2000 infohash × 500 пиров, **без срока по времени**; `get_peers` отдаёт случайные ≤20 (`src/core/server.rs:30–34`, `server/peers.rs`). Токен — CRC32C(секрет, IP:port), 4 байта; секрет меняется каждые 5 мин, принимается и предыдущий (`server/tokens.rs`, `common/node.rs:15`). Обновление таблицы — 15 мин, ping — 5 мин, K=20. BEP 44 value >1000 B отклоняется (`server.rs:350,399`). README: «The server implementation has no rate-limiting», есть `RequestFilter`. Adaptive mode: клиент → сервер через 15 мин с публичным адресом. CI только `ubuntu-latest`; Windows через `noq-udp`, как у iroh (вывод: работает, проверить).

**Вопросы (a)–(d).**
- (a) Да. `infohash_from_blake3` = SHA-1(blake3) уже есть (`iroh-mainline-endpoint-discovery/src/lib.rs`), `announce_peer` / `get_peers` — штатные.
- (b) Да. `udp-addr-index::Server::attach(dht)` / `attach_with_rendezvous` / `put_local` работают на чужом узле DHT. Индекс «SocketAddrV4 → opaque ≤1024 B». Лимиты по умолчанию: TTL 1 ч, ≤16 записей на IP, 50 запросов/с на IP, burst 100, токен 30 с (`udp-addr-index/src/lib.rs:36–74`). Запросы короче 1200 B отбрасываются, ответ не больше запроса (README). Магия `\0addridx` не пересекается с KRPC `d…`.
- (c) Да, через `set_datagram_hook` + `send_datagram`. Это механизм, на котором стоит udp-addr-index (блог n0 2026-09-30: «n0_mainline has a mechanism to publish arbitrary UDP packets on its socket and to intercept incoming UDP packets»).
- (d) Да: `to_bootstrap()` → `Vec<String>`; сохраняем, при старте отдаём в `bootstrap()` плюс `extra_bootstrap()`.

**Как сложить «кто ты».** Каждый открытый узел запускает `udp-addr-index::Server` на своём сокете DHT и кладёт `put_local(свой_публичный_сокет, DodgedAddrRecord)`. Запрос get к `host:port` с ключом `host:port` и есть наш «одним пакетом, подписанный, ответ ≤ запроса». Закрытые узлы регистрируют свою запись у 2 открытых (token → put с того же сокета, обновление 30 мин). Резолвер iroh-mainline-endpoint-discovery ждёт **свою** запись `{endpoint_id, addr, ts}` без QUIC-портов (`src/record.rs`), поэтому резолвер пишем свой. Привязку записи к наблюдаемому сокету против переноса чужой записи берём из их схемы.

**Безопасность (проверено/вывод).**
- Токен привязан к IP:port, поэтому объявить чужой IP нельзя. Злонамеренный узел DHT может вернуть в `get_peers` адрес жертвы; наша проба 1200 B без усиления, лимит проб на /24 (вывод).
- Sybil и eclipse: BEP 42 плюс «vertical Sybil» в n0-mainline усложняют выбор ID рядом с ключом, но при достатке IP ключ можно окружить (вывод). Поэтому ключей несколько (§5.1) и кандидаты берутся из разных источников.
- Узлы DHT видят и могут журналировать `get_peers` (интерес + IP). Блог n0: «mainline does not provide any privacy». Мера — поиск по поручению через подключённые открытые узлы.
- Срок записи: у n0-mainline LRU, у других реализаций — собственные таймауты (вывод: обычно десятки минут). Переобъявление каждые 10 мин с джиттером, как `Publisher::REFRESH` (`publisher.rs:26`).

### 5.1 Первый запуск: цепочка начальных адресов

Порядок попыток параллельный, результат — первые 3–8 проверенных открытых пиров DODGED.
1. **Сохранённое состояние (5).** `to_bootstrap()` (≤200 узлов DHT) и кэш пиров DODGED (≤200, `open/closed`, lastGood) пишутся каждые 10 мин и при выходе. Повторный запуск обходится без bootstrap; после недель офлайна большая часть устаревает (вывод) и включаются пункты ниже.
2. **Публичные узлы DHT (1).** Умолчание n0-mainline: 4 хоста выше, `router.utorrent.com` в списке нет. Наш UDP-ping KRPC с этого ПК 2026-11-01: ответили `dht.transmissionbt.com` (239 мс), `dht.libtorrent.org` (266 мс), `relay.pkarr.org` (242 мс); `router.bittorrent.com` и `router.utorrent.com` не ответили ни на ping, ни на find_node (один замер, причина неизвестна). Все пять имён резолвятся в DNS. Риск: 4–5 имён, DNS-зависимость, KRPC — открытый bencode, легко распознаётся DPI. Поэтому дополнительно вшиваем IP-литералы и узлы DODGED через `extra_bootstrap`. Блокировки по странам не проверены — стенд B9.
3. **Ключ рандеву (2).** Открытые пиры объявляют `SHA-1("dodged/network/v1/" ‖ i)` для i∈0..3 и суточный `SHA-1("dodged/network/v1/" ‖ день ‖ i)`. Новый лаунчер вызывает `get_peers` по 2–3 ключам и пробует «кто ты». Реализуемо штатным API. Ограничения: ≤20 адресов с узла DHT, LRU 500 на ключ у n0-mainline, переобъявление каждые 10 мин. Отравление: мусорные адреса стоят одной пробы 1200 B, Sybil-узлы рядом с ключом могут скрыть честных. Меры: несколько и ротируемые ключи, лимит проб, ≤8 кандидатов с одного /16, обязательная проверка подписи и первого have.
4. **Вшитый список (3).** 4–8 долгоживущих открытых пиров `{EndpointId, IPv4:port DHT, QUIC-адреса}` в утверждённом релизе лаунчера (подпись релиза). Устаревает со сменой IP — обновляется только выпуском, поэтому как последний автоматический резерв.
5. **BEP 44 список (4).** Mutable item, подписанный ключом сопровождающего: ≤1000 B, то есть ≈20 записей по 38 B (EndpointId+IPv4+порт) без IPv6. Обновление по `seq` раз в сутки-неделю. Переразмещать подписанный item может **любой** клиент (подпись не нужна для re-put), поэтому список живёт без онлайна автора; republish каждый час, как `REPUBLISH_DELAY` в iroh-mainline-address-lookup. Готовая основа: `AddrIndexBuilder::list_key` / `fallback_list` (`addr_index.rs:78–97`). Политически это курируемый список: ключ — в многоподписном управлении, клиент не доверяет ему больше, чем подсказке.
6. **LAN и коды друзей (6).** mDNS (явный режим) и `EndpointTicket` (iroh-tickets 1.0) QR/строкой с прямыми адресами.

Отказы: UDP закрыт — нет ничего (без relay); DNS заблокирован — IP-литералы и сохранённая таблица; холодная сеть без объявлений — пункты 4–5; eclipse ключа — пункты 1, 4, 5; все пути пусты — честное «нет источников», импорт кода друга.

## 6. Локальная сеть и социальный слой

**mDNS.** `iroh-mdns-address-lookup` 0.6.1 — swarm-discovery: ответы распределены так, чтобы трафик не рос с размером роя; cadence 700 мс; `advertise(false)` для режима «только искать»; `addr_filter` (`src/lib.rs:83–222`). По умолчанию публикует все прямые адреса и relay. Документация: оба mDNS-crate выключены по умолчанию в 1.x ([mDNS](https://docs.iroh.computer/connecting/local-address-lookup), 2026-11-01). `iroh-mdns-peer-lookup` быстрее, но без лицензии, поэтому не брать.

Приватность: в LAN объявляется EndpointId, то есть присутствие лаунчера видно соседям (кафе, общежитие). Значит, mDNS включается явно; EndpointId раздачи по LAN не объявлять, лучше сессионный. Windows (вывод): входящий UDP 5353 multicast требует правила брандмауэра для `dodged-net.exe` (профиль Private). На Public-профиле по умолчанию блок — показать подсказку, а не просить отключить защиту.

**Социальный слой v1.**
- `iroh-docs` — нет: зависимость `iroh-blobs ^0.103` (crates.io, проверено) расщепляет граф (две копии blobs), последний релиз 2026-06-15. Права — namespace-ключи, а не TON-лицензии; реплики неограниченные.
- `p2panda-net` — интересен (gossip+sync+PSI-discovery на iroh), но нестабилен и тянет MSRV 1.96. Пересмотреть к v2.
- Рекомендация: **свой store подписанных записей** (профиль, оценка, tombstone) в БД controller, ключ = (тип, автор, gameId); правило конфликта — из [транспорта](../transport-architecture.md). Распространение: gossip-подсказка `{тип, автор, ревизия, hash}` → получение записи прямым запросом `dodged/social/1` у отправителя подсказки. Досинхронизация — обмен сводками (ревизии по автору) с пирами темы игры при подключении.
- Друзья и чат: прямое iroh-соединение по EndpointId друга (ALPN `dodged/chat/1`), адрес — из последнего известного, кэша и знакомства через общий открытый узел. Глобальный поиск друга по EndpointId через BEP 44 pkarr (`iroh-mainline-address-lookup` с прямыми адресами) — только opt-in: запись публична. Присутствие — ping друзьям по прямым соединениям, без публичной темы.

## 7. Наши протоколы: wire-набросок и объём работ

Общее: postcard, кадры с varint-длиной (как в «Using QUIC», `LengthDelimitedCodec`), версия в ALPN, неизвестный тип → закрытие с кодом. Лимиты применяются до разбора. Паттерны документации ([Using QUIC](https://docs.iroh.computer/protocols/using-quic), 2026-11-01): один bi-поток на запрос («Multiple Requests & Responses»), отмена — `RecvStream::stop` / `SendStream::reset` с кодом, «streams are cheap», приоритеты потоков.

**`dodged/range/1`** (готового crate нет; ≈1–1,5 тыс. строк + fuzz, 2–3 недели).
- Поток на запрос: `RangeReq{v:1, packHash[32], ranges:[(off u64, len u32)] ≤4, Σ≤8 MiB}` или `ObjectGet{blake3[32], size ≤32 MiB}`; ≤256 B.
- Ответ: `Hdr{Ok{len}|Busy{retry_ms}|NotFound|BadRange|Limit}`, затем сырые байты и `finish`. Без пер-ответного хеша: проверка chunk в controller.
- Провайдер обслуживает только packHash из своего seed-set (O(1), без путей) и читает по handle блоками 256 KiB. Upload-семафор (4 слота у пользователя), round-robin; ≤8 потоков в полёте на соединение (лишние → `Busy`). Медленный получатель <64 KiB/s за 20 с → `reset(SLOW)`.
- Клиент: окно потока ≈ BDP (4–8 MiB), 2–4 chunk в полёте на пира по EWMA, endgame-дубли с `stop(CANCELLED)` у проигравшего. Приоритет потоков: каталог PCK и пакеты лаунчера выше.

**`dodged/swarm/1`** (готового нет; gossip покрывает только широковещание; ≈2–2,5 тыс. строк, 3–4 недели со стендом).
- Один управляющий bi-поток на соединение, кадры ≤64 KiB.
- `Hello{v, games ≤16, flags{open, seeding}, listen ≤4 публичных, your_addr}`. `your_addr` — наблюдаемый адрес собеседника (отражение, роль STUN).
- `Have{game, [(packHash, Complete|RleBitmap ≤32 KiB)] ≤4}` и дельты `HaveAdd/HaveLost`, ≤1 раз в 30 с.
- `PexReq{game}` → `PexResp ≤32 [{endpointId, addrs ≤2, open, age_s, via?}]`: для закрытых вместо адреса `via` = EndpointId знакомящего; ≤8 от одного источника.
- Знакомство: `IntroReq{target}` → знакомящий шлёт `IntroOffer{peer, peer_addr, at_ms}` обоим. Одновременный dial по прямым адресам, как BEP 55; ≤4/мин на запросившего, ≤16/мин на цель.
- `ConnectBack{addr}`: закрытый раздающий подключается к открытому скачивающему.
- `DialBack{nonce}`: проверка «Доступен всем»; открытый узел пробует наш адрес, ≤1/10 мин.
- Регистрация закрытого в индексе — не здесь, а через udp-addr-index на сокете DHT: там же, где идёт поиск.

**DHT-слой** (n0-mainline + udp-addr-index; наш код ≈0,8–1 тыс. строк, 1,5–2 недели).
- Один `Dht` в worker на фиксированном UDP-порту; server mode только у открытых, с `RequestFilter` (rate limit на /24).
- Ключи: SHA-1(manifestHash), SHA-1(`dodged/game/v1`‖gameId‖platform), рандеву §5.1.
- Announce с implied port каждые 10 мин ± 60 с; lookup — поток `get_peers` → проба → dial; сохранение `to_bootstrap()`.

**Ответчик «кто ты»** (udp-addr-index Server + наш формат; ≈0,4–0,6 тыс. строк, 1 неделя).
- `DodgedAddrRecord{v:1, endpointId, dht_sock (наблюдаемый), quic ≤4 (v4/v6), flags{open}, introducers ≤2, ts, ttl}` + Ed25519 подпись ключом endpoint с доменом `dodged/addr/v1`; ≤400 B < 1024.
- Читатель отбрасывает запись под чужим сокетом и с устаревшим ts.

**IPC controller↔worker** — свой (анонимные pipes, postcard-кадры, типы из [доставки](2026-11-01-deep-delivery-design.md) §3.9). irpc не подходит: «These must always be noq streams» (`irpc-0.17.0/src/lib.rs`, модульная документация). Pipe как транспорт не поддерживается, а loopback-QUIC добавил бы доступный другим процессам сокет. ≈0,5 тыс. строк.

## 8. Закреплённый набор зависимостей

```toml
iroh = "=1.4.1"                      # тянет iroh-base/iroh-relay 1.4.1, noq 1.4.0
iroh-gossip = { version = "=0.101.0", default-features = false, features = ["net"] }  # irpc 0.17 транзитивно
n0-mainline = "=0.7.1"               # ed25519-dalek >=3.0.0-rc.0,<4 — как у iroh
udp-addr-index = { version = "=0.1.1", default-features = false }
udp-addr-index-proto = "=0.1.1"
iroh-mdns-address-lookup = "=0.6.1"  # swarm-discovery 0.6
iroh-tickets = "=1.0.0"
# позже: iroh-blobs 0.104.x/1.0 (без iroh-docs); iroh-mainline-address-lookup 0.6.1 (n0-mainline ^0.7 — совпадает)
```

- MSRV у всех n0-crates — 1.91; p2panda-net — 1.96.
- Несовместимо: `iroh-docs 0.101` + `iroh-blobs 0.104` (docs требует ^0.103, получим две копии и несовместимые типы store); `iroh-mainline-address-lookup` создаёт свой `Dht` из `DhtBuilder` (`src/lib.rs:226–231`) — второй сокет DHT. Для общего узла нужна своя реализация `AddressLookup` (~150 строк).
- Лицензии всех выбранных — MIT OR Apache-2.0. `iroh-mdns-peer-lookup` — нестандартная «TBD».
- Политика выпусков: wire внутри 1.x совместим, minor ≥4 недели, полная поддержка minor — 3 месяца ([release policy](https://docs.iroh.computer/about/release-policy)). Обновлять iroh минорно раз в квартал вместе с gossip.
- Advisories iroh 2026-10-05: GHSA-7cq4-mhxw-xw78 (high, relay frame), GHSA-jx4g-cg2x-jc35 (medium, panic CustomAddr), GHSA-vwh7-9883-83xj (low, ULA). Все исправлены в 1.1.0, 1.4.1 не затронут (GitHub API). Для iroh-blobs и iroh-gossip опубликованных advisories API не вернул.

## 9. Проверено и выводы

**Проверено (исходники crates 2026-11-01, crates.io API, docs.iroh.computer, блог n0):**
- версии, даты, лицензии, требования зависимостей (§2, §8);
- параметры HyParView/PlumTree, размер сообщения, ALPN, PeerData с прямыми адресами, отсутствие подписей и квот в gossip;
- DHT: умолчания bootstrap, API hook/send/to_bootstrap, IPv4-only, LRU 2000×500 без срока, ≤20 пиров на ответ, токен CRC32C с ротацией 5 мин, лимит BEP 44 1000 B, отсутствие rate limit;
- лимиты udp-addr-index (TTL 1 ч, 16 на IP, 50 rps, 1200 B, value ≤1024), API `attach/put_local/list_key/fallback_list/rendezvous_hash`, интервалы Publisher 10/30 мин;
- в blobs: TryReference может копировать, Split — по детям HashSeq, исправления 0.104/0.103.1, заявление о канарейке;
- irpc — только noq-потоки, сообщение ≤16 MiB;
- iroh-docs → blobs ^0.103; лицензия mdns-peer-lookup «TBD»; CI n0-mainline только Linux;
- пробный KRPC ping/find_node к 5 bootstrap-узлам с этого ПК (один замер).

**Выводы (не проверены):**
- перегрузка открытых узлов в HyParView при малой доле открытых;
- работа n0-mainline/udp-addr-index на Windows;
- реальные сроки хранения announce в чужих реализациях;
- устойчивость рандеву-ключей к eclipse;
- что бэкпорт EventMask — исправление безопасности;
- оценка outboard ≈200 MiB на 50 GiB;
- поведение брандмауэра Windows для mDNS и DHT-порта;
- объёмы работ (§7) — оценка опытного инженера, не измерение.

## 10. Вопросы для стенда

1. Доля «кто ты»-ответов от `get_peers` по нашему ключу: сколько адресов мёртвы или чужие; время до первого проверенного открытого пира с пустым кэшем, только с сохранённой таблицей, только с вшитым списком.
2. Почему не отвечают `router.bittorrent.com` / `router.utorrent.com` из разных сетей и стран (B9); работают ли IP-литералы при блокировке DNS.
3. HyParView: active view 5 против 8, доля открытых 10/20/30%, 200–1000 узлов — входящие соединения на открытый узел, churn, доставка подсказок за 5 с.
4. Время жизни NAT-отображения сокета DHT закрытого узла против интервала регистрации в индексе 30 мин; нужен ли keepalive.
5. Знакомство закрытый↔закрытый через `IntroOffer` в iroh 1.4 без relay: успех по типам NAT.
6. n0-mainline + udp-addr-index на Windows 11: брандмауэр (Private/Public), adaptive → server mode, нагрузка CPU в server mode с `RequestFilter`.
7. `range/1` против iroh-blobs (whole-PCK blob) на 50 GiB: пропускная способность с 4–16 пирами, CPU, RAM; при каком числе ошибок хеша пира банить.
8. mDNS в LAN с 2–3 ПК: время обнаружения, поведение на профиле Public, отключаемость.
9. Отравление: 10 Sybil-узлов DHT рядом с рандеву-ключом в тестнете n0-mainline (`dht/testnet.rs`) — помогают ли ротация и несколько ключей.
