# BitTorrent внутри iroh: модуль на общем endpoint, свой аналог или доработанный iroh-blobs

Отчёт агента, 2 ноября 2026. Это исследование, код и контракты не менялись. Решения владельца в [AGENTS](../../AGENTS.md) этот документ не меняет — их записывает координатор. Проект сети обновлён отдельно: [сеть на iroh](../network-iroh-design.md).

## 0. Вопрос и рамка

Владелец: «Изучи iroh — что пишут вообще. Может, всё-таки можно реализовать битторент-протокол в сети: модифицировать существующий на работу с iroh… мы же можем свой софт сделать, модифицировать iroh». Уточнения того же дня:
- «не поверх iroh, а типа внутри iroh — мод на iroh, bittorrent in iroh… модификация bittorent или сделать аналог битторент свой»;
- «или мы можем iroh blobs доделать — переделать».

Значит, раздача — **модуль на общем endpoint iroh**, как iroh-blobs или iroh-gossip: свой ALPN и `ProtocolHandler` в `Router`. Модуль пользуется ключом узла, поиском адресов, пробивкой NAT и relay самого iroh. Пиры адресуются по EndpointId, а не по IP:port.

Решения владельца от 2 ноября, принятые как условия:
- сеть — iroh, сразу; MVP на librqbit поверх обычной сети не выпускается;
- одна кнопка «Раздавать и зарабатывать $PLAY»; по умолчанию узел невидим (только исходящие, ничего не публикует), по кнопке — публичный: раздаёт и работает relay;
- **скачивание игр — только напрямую, без relay**; relay — для игровых серверов (аналог Steam Datagram Relay); невидимый клиент может воспользоваться чужим relay, чтобы установить соединение, тогда его IP видит relay;
- proof-of-work для бесплатного доступа к relay — да; ротация ключа узла — позже.

Сравниваются три варианта в этой рамке:
1. **Модифицированный BitTorrent как модуль iroh** — движок librqbit (провод BEP 3/10, выбор кусков, fastresume, хеши) с пирами-EndpointId.
2. **Свой аналог BitTorrent как модуль iroh** с нуля на `bao-tree` — проект прежнего агента ([сеть на iroh](../network-iroh-design.md), §5–6 в прежней редакции).
3. **Доработанный iroh-blobs** — его провод, отдача и хранилище, а рой и всё недостающее — рядом или в тонком форке.

Метки: **[факт]** — исходник с file:line, документация или реестр, версия указана; **[веб]** — публикация в сети, ссылка и дата; **[вывод]** — наше предложение или оценка; **[не проверено]** — нужен стенд.

## 1. Краткий ответ

- **Вердикт — вариант 3: iroh-blobs 0.104 как основа модуля.** Его провод, отдача и получатель берутся как есть, рой — наш крейт рядом.
  - Хранилище — по итогам стенда (этап 0). Основной кандидат — **своё хранилище паков** за интерфейсом хранилища iroh: для него в форке открывается одна функция, `Store::from_sender` (`src/api.rs:304`, сейчас `pub(crate)`).
  - Запасной — FsStore с правками. Причина — известные дефекты FsStore: сбой теряет докачку (#254), медленная отдача на Windows (#253), рост памяти (#266) (§4.3).
  - Форк iroh-blobs — тонкий: `from_sender`, запрос дерева хешей для обновлений.
  - Форк самого iroh не нужен: всё, что требуется для режимов, прямого скачивания и поиска, есть в публичном API iroh 1.4.1.
- Причина: в проводе iroh-blobs уже есть почти всё, что в BitTorrent делает провод [факт, §4.1]:
  - запрос диапазонов с проверкой каждых 16 KiB по корню BLAKE3;
  - `Observe` — карта «что у меня есть» с живыми обновлениями (аналог bitfield/have);
  - отдача частично скачанного;
  - хуки отдачи: допуск соединения, допуск запроса, ограничение скорости по каждым 16 KiB, счётчик отданных байт.

  Не хватает планировщика роя: штатный загрузчик качает один блоб у провайдеров **строго по очереди** (`src/api/downloader.rs:534-545`). Его и пишем сами.
- **Срок до паритета:** ≈13–17 недель одного инженера, включая стенд. Вариант 2 с нуля — ≈15–19 недель. Вариант 1 на librqbit — ≈11–15 недель, но без проверки по 16 KiB, с вечным глубоким форком трёх крейтов и с SHA-1 в контракте (§6). Разница сроков между 2 и 3 невелика. Главный выигрыш варианта 3 — меньше нового кода в проводе и отдаче, и формат, совпадающий с экосистемой iroh.
- **Почему не librqbit внутри iroh**, хотя технически это возможно:
  - пир в librqbit — это `SocketAddr` (`type_aliases.rs:13`), EndpointId пришлось бы прятать в поддельный адрес;
  - нет rarest-first: куски берутся по порядку файлов (`piece_tracker.rs:118-160`);
  - нет choking: `Unchoke` уходит всем сразу (`peer_connection.rs:342`);
  - нет v2: SHA-256 не встречается ни в librqbit, ни в librqbit-core 9.1.0, проверка только SHA-1 по 1 MiB;
  - совместимости с обычными торрент-клиентами всё равно нет: свой ALPN, пиры-EndpointId.

  От BitTorrent остаётся только зрелый движок, а его сильнейшие части (choking, rarest-first, v2) как раз отсутствуют.
- **Довод прошлого агента** «BitTorrent поверх iroh не даст паритета» в целом верен для librqbit; главные причины — немного другие, чем он писал (§3.5). Его вывод «свой рой на `bao-tree`» сохраняется. Уточнение: провод, отдачу и получателя не пишем, а берём из iroh-blobs. Хранилище пишем своё, но за его интерфейсом. Это экономит ≈2 недели и снимает риск своего формата.
- **Прототип librqbit:** `vendor/librqbit`, `librqbit.diff` и `dodged-net` в выбранном пути не нужны. Удалять после этапа 0 (стенд iroh-blobs на Windows) с архивом вне проекта. `vendor/librqbit-dht` с правкой BEP 43 сохранить до этапа 2: это кандидат на слой DHT наравне с `n0-mainline` (§7).
- **Контракт:** остаётся только `manifestHash` (BLAKE3), `infohash` не нужен. Хеш блоба iroh-blobs — обычный корень BLAKE3 [проверить вектором].

## 2. Что пишут об iroh (ноябрь 2026)

Источники собраны 2 ноября 2026 по блогу и документации n0, docs.rs, crates.io и GitHub API. Независимых замеров почти нет: большинство цифр — от самого вендора.

### 2.1 Скорость

- [веб] perf.iroh.computer (сетевая симуляция netsim, коммит `5b98ddb` от 29.10.2026; это не реальный WAN):
  - 1 → 1 — 2,41 Гбит/с, при задержке 200 мс — 2,36 Гбит/с;
  - 1 → 10 — 25,75 Гбит/с суммарно;
  - только через relay (локальный, без лимита) — 0,81 Гбит/с.

  Источник: [perf.iroh.computer/metrics?bucket=netsim](https://perf.iroh.computer/metrics?bucket=netsim).
- [веб] Замер пользователя на macOS в LAN: iroh-blobs 42–50 МБ/с с BBR против 110 МБ/с у iperf3; с CUBIC — 1,29 МБ/с. Мейнтейнер: «GRO/GSO perf is really not that great on the mac… Linux is consistently much faster». Issue открыт ([iroh#4286](https://github.com/n0-computer/iroh/issues/4286), 24.05.2026, iroh 0.98).
- [веб] GSO (сегментация UDP на стороне ОС) — главный источник проблем:
  - на Android/4G прямой путь умирает под нагрузкой; с `enable_segmentation_offload(false)` — 25–45 Мбит/с ([iroh#4647](https://github.com/n0-computer/iroh/issues/4647), 27.10.2026, открыт);
  - уже открытые соединения продолжают слать GSO-пачки после отключения GSO ([iroh#4555](https://github.com/n0-computer/iroh/issues/4555), исправление PR #4645 не влито).
- [веб] **Windows:** блоб 5 МиБ отдаётся Windows-узлом за ≈93 с против 0,2 с на Linux. Узким местом названо чтение файла в FsStore («should use positioned-io's `RandomAccessFile`»); позже автор связал это и с GSO. Issue открыт ([iroh-blobs#253](https://github.com/n0-computer/iroh-blobs/issues/253), 14.08.2026, 0.103.0, `x86_64-pc-windows-gnu`).
- Замеров n0 на Windows и в реальном WAN не нашлось.

### 2.2 Пробивка NAT

- [веб] n0:
  - FAQ: «roughly 9 out of 10 connections go direct» ([FAQ](https://www.iroh.computer/docs/faq));
  - блог v1: «normal to see 95% of data transferred… directly» — это доля трафика, не соединений ([v1](https://www.iroh.computer/blog/v1), 15.06.2026);
  - блог о биндингах: «Expect a 95–99% direct connection rate» ([language support](https://www.iroh.computer/blog/iroh-language-support), 18.06.2026).
- [веб] Для симметричного NAT (Endpoint-Dependent Mapping): «iroh does not yet support this» ([блог QAD](https://www.iroh.computer/blog/qad), 2025).
- [веб] Открытые issues:
  - CGNAT T-Mobile — откат на relay каждые 50–75 с ([#4424](https://github.com/n0-computer/iroh/issues/4424));
  - IPv6-only + NAT64 — прямого пути нет ([#4576](https://github.com/n0-computer/iroh/issues/4576)).
- [вывод] При правиле «скачивание только напрямую» 5–10 % пар «невидимый ↔ закрытый раздающий» не соединятся. Им нужны открытые публичные узлы: с пробросом порта или узлы-раздатчики.

### 2.3 Windows

- [веб] Закрыты к 1.0.x–1.3:
  - работа под Wine/Proton ([#3901](https://github.com/n0-computer/iroh/issues/3901), 16.04.2026, игра на Godot);
  - 100 % CPU на WSAECONNRESET ([noq#737](https://github.com/n0-computer/noq/issues/737), исправлено noq PR #707);
  - WSAENETRESET ([#4297](https://github.com/n0-computer/iroh/issues/4297));
  - проверка сертификатов relay на Windows ([#4448](https://github.com/n0-computer/iroh/issues/4448));
  - зависание `default_route()` через WMI (net-tools#124).
- [веб] Зависание `Endpoint::builder()` у части игроков из-за флагов CPU в `ring` ([#3968](https://github.com/n0-computer/iroh/issues/3968)). Собирать с базовым `target-cpu`.
- [веб] Открыты: iroh-blobs#253 (§2.1), noq PR #209 «disable GSO on windows if failures happen».
- [факт] В CI iroh есть сборка и тесты `x86_64-pc-windows-msvc` ([прежний отчёт](2026-11-02-iroh-vs-bittorrent.md), §2.2).

### 2.4 Стабильность API

- [веб] Политика: мажорная версия — не чаще раза в 6 месяцев, минорная — раз в 4 недели; wire 2.x совместим с 1.x; фичи `unstable-*` — вне semver ([release policy](https://docs.iroh.computer/about/release-policy)). Факт: 1.0 — 15.06, 1.1 — 25.08, 1.2 — 09.09, 1.3 — 28.09, 1.4 — 20.10.2026.
- [веб] iroh-blobs: от 0.90 (27.06.2025) до 0.104 (28.10.2026) — 15 несовместимых версий за 16 месяцев. 06.10.2026 вышло исправление безопасности 0.103.1: любой пир мог писать в хранилище провайдера (push) ([блог](https://www.iroh.computer/blog/iroh-blobs-push-fix)). Прежние версии отозваны.
- [веб] Блог о canary-серии iroh-blobs (28.10.2026): 0.104 — последний релиз перед крупной ломкой API ради 1.0. Абстракция своих хранилищ «may or may not make it into 1.0». Даты 1.0 нет ([canary series](https://www.iroh.computer/blog/iroh-blobs-canary-series)).

### 2.5 Датаграммы и relay для игр

- [веб] В 1.4.1 есть `send_datagram`, `send_many_datagrams`, `read_many_datagrams`, `max_datagram_size` ([docs.rs Connection](https://docs.rs/iroh/1.4.1/iroh/endpoint/struct.Connection.html)). n0 советует для реального времени скорее потоки с reset и приоритетами, чем датаграммы ([using QUIC](https://docs.iroh.computer/protocols/using-quic)).
- [веб] Паузы 100–800 мс у аудио по датаграммам после ≈30 соединений на одном endpoint; n0: «unlikely to get to this soon» ([#4309](https://github.com/n0-computer/iroh/issues/4309)).
- [веб] Relay: «HTTP1.1 inside a TLS stream… upgrade it to a WebSocket» ([multipath](https://www.iroh.computer/blog/iroh-on-QUIC-multipath), 05.08.2025). Нужен исходящий TCP 443; UDP 7842 — только для QAD (узнать свой адрес). Пути данных через relay по UDP в 1.x нет.
- [веб] Документация: relay «adds latency, limits throughput»; Nagle на relay отключили в марте 2026 ([#3995](https://github.com/n0-computer/iroh/issues/3995)).
- [вывод] Датаграммы через relay формально проходят, но внутри TCP: потеря одного пакета задерживает все следующие. Для шутеров через relay это заметно хуже SDR. Нужен замер; запасной путь — свой UDP-relay как custom transport.

### 2.6 Запрет данных через relay

- [веб] Сотрудник n0 в [#4623](https://github.com/n0-computer/iroh/issues/4623) (27.10.2026): «We **always** want to have a relay path available as backup… There is currently no way to perform the holepunching in iroh without having a relay transport». Запрос «relay только для пробивки, без байтов файлов» закрыт 29.10.2026.
- [веб] Блог 1.4 (19.10.2026): в следующем выпуске — «stream affinity», поток можно будет привязать только к прямому пути ([iroh 1.4](https://www.iroh.computer/blog/iroh-1-4-0)).
- [факт] Уже сейчас видно, какой путь выбран: `Connection::paths()` и `path_events()` (§5.1).
- [вывод] Значит:
  - relay оставляем включённым;
  - данные запрашиваем и отдаём только при выбранном IP-пути (§5.3);
  - когда выйдет stream affinity — переносим проверку на неё;
  - на своих relay — жёсткий лимит `Limits::client_rx` ([rate limiting](https://docs.iroh.computer/relays/rate-limiting)) как страховка.

### 2.7 Кто использует

- [веб] Delta Chat — iroh и gossip 0.35. Nous — gossip + blobs для данных обучения ([distributed AI](https://www.iroh.computer/solutions/distributed-ai)). Rave — «600k concurrent connections per relay» ([video](https://www.iroh.computer/solutions/video)). Paycode — Windows 7, gossip ([paycode](https://www.iroh.computer/blog/paycode)).
- [веб] Большие файлы: sendme 0.37.1, iroh-share; миграция ≈959 тыс. объектов с Kubo ([iroh-blobs#262](https://github.com/n0-computer/iroh-blobs/issues/262)).
- [веб] [Chorrent](https://github.com/mrsarthi/Chorrent): iroh 1.0.3 + gossip + свой рой (rarest-first, несколько источников) без iroh-blobs. Это ближайший открытый аналог нашей задачи; код не читали [не проверено].
- [вывод] Публичного случая «десятки ГБ через iroh-blobs на 1.x» не нашлось.

### 2.8 BitTorrent и QUIC

- [веб] В bittorrent.org по QUIC нет ни issue, ни PR. В libtorrent issue о QUIC-транспорте нет; об идее libp2p arvidn: «I don't think it's viable» ([libtorrent#7395](https://github.com/arvidn/libtorrent/issues/7395)).
- [веб] Автор rqbit: «BitTorrent doesn't work over QUIC» ([rqbit#277](https://github.com/ikatson/rqbit/issues/277), 14.11.2024).
- [веб] Проектов «iroh-bittorrent» или «rqbit + iroh» не найдено.
- [веб] n0 в [блоге о глобальном поиске контента](https://www.iroh.computer/blog/iroh-global-content-discovery) (30.09.2026):
  - называет проверяемую передачу BLAKE3 «superior» передаче BitTorrent;
  - признаёт: «still have some work to do to make multiprovider downloads of single blobs efficient».

### 2.9 Поиск провайдеров по хешу

- [веб] У n0 — эксперимент: announce/get_peers в Mainline по хешу + сервис `udp-addr-index` (host:port → EndpointId). В демо поиск и загрузка 35 байт заняли 8,24 с. Планы — «possibly by extending mainline, possibly by writing our own DHT» (тот же блог).
- [веб] Версии крейтов:
  - `n0-mainline` 0.1 → 0.7.1 (апрель–сентябрь 2026);
  - `iroh-mainline-address-lookup` 0.2 → 0.6.1;
  - `udp-addr-index` 0.1.1 — экспериментальный.
- [веб] Сменный поиск контента в iroh-blobs — [#134](https://github.com/n0-computer/iroh-blobs/issues/134), открыт с 08.2025.
- [вывод] Слой поиска пишем сами. Взять можно идею «кто ты» и, после аудита, `n0-mainline` или наш `librqbit-dht`.

## 3. Вариант 1: BitTorrent (librqbit) как модуль iroh — разбор кода

### 3.1 Вендор против upstream

[факт] Архивы `librqbit-9.1.0.crate` (sha256 `4e35a06e…5d13`) и `librqbit-dht-9.1.0.crate` (sha256 `558e74c5…93a3`) скачаны со static.crates.io 2026-11-02 и сравнены `diff -rq` с `launcher/vendor/`. Отличаются ровно файлы из [PATCHES.md](../../launcher/vendor/PATCHES.md):

| Крейт | Изменённые файлы | Суть |
| --- | --- | --- |
| librqbit | `src/session.rs`, `src/torrent_state/live/mod.rs` | `DhtSessionConfig.read_only` → DHT; `DODGED_SEND_PEX = false` (`live/mod.rs:3`, условие на `:1196`) |
| librqbit-dht | `src/bprotocol.rs`, `src/dht.rs`, `src/persistence.rs` | BEP 43: `ro=1` в запросах, без ответов на входящие |

Остальное совпадает побайтно, кроме служебного `.cargo-ok`. `librqbit.diff` (64 строки) и `librqbit-dht.diff` (198 строк) соответствуют этим файлам. Обёртка `launcher/crates/dodged-net/src/lib.rs` (142 строки) — только TCP (`ListenerMode::TcpOnly`, `:91`), трекеры и LSD выключены, `fastresume: false` (`:117`). Транспорта iroh в прототипе нет.

### 3.2 Где рождаются соединения и как ходит `SocketAddr`

[факт, librqbit 9.1.0]:

| Место | file:line | Что делает |
| --- | --- | --- |
| Идентичность пира | `src/type_aliases.rs:13-14` | `PeerHandle = SocketAddr`, `PeerStream = BoxStream<SocketAddr>` |
| Таблица пиров | `torrent_state/live/peers/mod.rs:23-25,41` | `DashMap<PeerHandle, Peer>`, `add_if_not_seen(SocketAddr)` |
| Очередь новых пиров | `torrent_state/live/mod.rs:201,611-640,733-745` | `peer_queue_tx: UnboundedSender<SocketAddr>`; `task_peer_adder` фильтрует IPv6, порт 0, blocklist по IP |
| Исходящее соединение | `peer_connection.rs:90,230`; `stream_connect.rs:212-330` | `connector.connect(self.addr)` → TCP, через 1 с uTP, либо SOCKS5; результат — `(ConnectionKind, BoxAsyncReadVectored, BoxAsyncWrite)` |
| Вид соединения | `stream_connect.rs:16-23` | `enum ConnectionKind { Tcp, Utp, Socks }` |
| Входящие | `listen.rs:167` (`trait Accept`), `:181`, `:198`; `session.rs:840,855,983-1030` | `task_listener<A: Accept>` → `check_incoming_connection` (blocklist/allowlist по IP, `:917-944`) → `add_incoming_peer` (`live/mod.rs:373`) |
| DHT | `session.rs:1548-1561` | `dht.get_peers(info_hash, announce_port)` даёт поток `SocketAddr` |
| Трекеры | `session.rs:1591` | `TrackerComms::start` — тоже `SocketAddr` |
| PEX приём | `live/mod.rs:1115-1124,2042-2054` | `UtPex` → `add_peer_if_not_seen(peer.addr)`; формат BEP 11 — только IP:port |
| Кража куска (endgame) | `live/mod.rs:1438`; `piece_tracker.rs:30,180-226` | владелец куска — `PeerHandle` |
| Учёт байт | `peer/stats` и `live/mod.rs` | счётчики на `PeerHandle` |

Удачная деталь: транспорт уже спрятан за упакованными потоками. Для SOCKS5 есть адаптер `into_vectored_compat()` (`vectored_traits.rs:101-105`). Потоки QUIC в `noq` 1.4.0 реализуют `tokio::io::AsyncRead/AsyncWrite` (`noq-1.4.0/src/recv_stream.rs:602`, `send_stream.rs:333`) [факт, архив crate].

### 3.3 Что нужно, чтобы librqbit стал модулем iroh

[вывод] Минимальный патч:
1. **Входящие.** Свой `ProtocolHandler` на ALPN `dodged/bt/1`: `accept_bi()` → пара потоков в канал; `impl Accept` для приёмника канала; `task_listener` работает без изменений. ≈100 строк.
2. **Исходящие.** Новый `ConnectionKind::Iroh`; в `StreamConnector::connect` — ветка `endpoint.connect(id, ALPN)` + `open_bi()`. ≈150 строк.
3. **Идентичность.** Два пути:
   - быстрый: отобразить EndpointId в синтетический адрес (например, IPv6 `fd00::/8` + хеш ключа) и вести таблицу «адрес → EndpointId»;
   - честный: заменить `PeerHandle` на перечисление. Это ≈60 мест по крейту плюс HTTP API.

   Синтетический адрес ломает blocklist по IP и учёт по /24: их надо перевести на EndpointId. ≈300–500 строк.
4. **Поиск.** DHT, трекеры и LSD librqbit выключить; адреса пиров подавать снаружи (`initial_peers`, `add_peer_if_not_seen`) из нашего слоя поиска (§7).
5. **PEX с EndpointId.** BEP 11 несёт только IP:port, а реестр расширений BEP 10 закрыт: объявляются только `ut_metadata`/`ut_pex` (`librqbit-peer-protocol` `extended/mod.rs`, B7 [прежний отчёт](2026-11-01-bittorrent-integration.md)). Нужен ещё один форкнутый крейт и ≈500 строк.

Сверх этого — то, чего в librqbit нет вовсе [факт]:
- **rarest-first:** в `piece_tracker.rs:118-160` порядок такой — кража у медленного пира (×10), куски приоритетных файлов, очередь в естественном порядке, кража (×3). Слова `rarest` в крейте нет;
- **choking/слоты:** `Message::Unchoke` безусловно после bitfield (`peer_connection.rs:342`);
- **v2 (BEP 52) и проверка 16 KiB:** `sha2`/`Sha256` не встречаются ни в `librqbit-9.1.0`, ни в `librqbit-core-9.1.0`. В core есть только разбор гибридов и магнитов `btmh` (`hash_id.rs:181`, `magnet.rs:18`);
- **бан-лист** и **поблочная атрибуция при краже** — B8 [прежний отчёт].

Что есть: fastresume с выборочной проверкой (`torrent_state/initializing.rs`), разреженные файлы на Windows (`storage/filesystem/sparse.rs`), лимиты скорости на ходу (`limits.rs:77-81`), выбор файлов (`only_files`), endgame через кражу кусков (`piece_tracker.rs:180-226`).

### 3.4 Цена варианта 1

| Работа | Оценка [вывод] |
| --- | --- |
| Транспорт iroh, Accept/connect, идентичность EndpointId | 1,5–2 нед |
| PEX с EndpointId + реестр BEP 10 (третий форк) | 1 нед |
| Choking и слоты, справедливость | 1–1,5 нед |
| Rarest-first | 0,5–1 нед |
| Бан по EndpointId, поблочная атрибуция | 1 нед |
| Запрет данных через relay (проверка пути, §5.3) | 0,5 нед |
| Поиск (общий со всеми вариантами) | 2–3 нед |
| Режимы, кнопка, переходы | 1–1,5 нед |
| Стенд Windows 30–50 ГБ | 2 нед |
| **Итого** | **≈11–15 нед**; проверка по 16 KiB и v2 — ещё 3–4 нед (SHA-256 Merkle в core) |

Поддержка: правки ложатся в самые горячие файлы (`session.rs` 1873 строки, `live/mod.rs` 2112, `peer_connection.rs`, `piece_tracker.rs`) и в два соседних крейта. Upstream зависимость от iroh вряд ли примет [вывод]. Значит, это постоянный форк. В нём ≈2,5–4 тыс. строк своих правок поверх ≈17 тыс. строк основного крейта (без HTTP API и тестов; подсчёт `wc -l`).

### 3.5 Проверка довода прошлого агента

Прошлый агент ([сеть на iroh](../network-iroh-design.md), прежний §5.1, п. 2) отклонил «провод BitTorrent поверх iroh» по пяти доводам:

| Довод | Проверка |
| --- | --- |
| librqbit привязан к `SocketAddr` и TCP/uTP | Верно по идентичности (`type_aliases.rs:13`). По транспорту — частично: потоки уже абстрагированы (§3.2), патч транспорта невелик |
| Двойное хеширование SHA-1/BLAKE3 | Верно, но цена мала: SHA-1 и BLAKE3 — гигабайты в секунду на ядро [не проверено на наших ПК] |
| Совместимость с обычными клиентами теряется | Верно: свой ALPN и пиры-EndpointId. Это главный довод: «BitTorrent» здесь — только движок, не сеть |
| До паритета не хватает choking, LEDBAT, учёта | Верно и даже сильнее: нет rarest-first и v2 (§3.3) |
| В libtorrent своего транспорта нет | Здесь не перепроверялось (libtorrent не клонировали). Для рамки «модуль iroh» на Rust это и не нужно |

Вывод: паритета вариант 1 не даёт без большого форка. Довод верен.

## 4. Вариант 3: iroh-blobs — карта модулей и пробелы

Источник: `git clone --depth 1` [n0-computer/iroh-blobs](https://github.com/n0-computer/iroh-blobs), commit `6545864a6af6`, 28.10.2026, версия 0.104.0, ≈25 тыс. строк в `src/`. Код только читали.

### 4.1 Карта модулей

| Модуль | file:line | Что важно для нас |
| --- | --- | --- |
| Провод | `src/protocol.rs:406` (`ALPN = b"/iroh-bytes/4"`), `:410-419` (`enum Request`: `Get`, `GetMany`, `Observe`, `Push`, **`Slot2…Slot7` в резерве**), `:498` `GetRequest`, `:580` `GetManyRequest`, `:618` `ObserveRequest` | Запрос — хеш + наборы диапазонов chunk; ответ — поток bao. `Observe` шлёт карту имеющегося и её дельты |
| Диапазоны | `src/protocol/range_spec.rs` (818 строк) | Компактные наборы диапазонов по блобам последовательности |
| Отдача | `src/provider.rs:286` `handle_connection`, `:372` `handle_stream`, `:480-505` `handle_get_impl`, `:675` `send_blob` (через `export_bao`), `:716-750` `handle_observe_impl` | Отдаёт и неполные блобы: нехватка данных считается нормой (`:455-476`) |
| Хуки отдачи | `src/provider/events.rs:23-80` (`ConnectMode`, `RequestMode`, `ThrottleMode` с `Intercept`), `:316-330` `transfer_progress` → `Throttle{size}` на каждые ≈16 KiB (`:646-653`), `src/provider.rs:44-56` `TransferStats{payload_bytes_sent, …}` | Допуск соединения и запроса, торможение, счётчик отданного — без форка |
| Получение | `src/get.rs` (992 строки, конечный автомат), `src/api/remote.rs:337` `missing()`, `:431` `local_for_request`, `:538-552` `observe`, `:635` `execute_get` | Скачать заданные диапазоны по одному соединению и записать в хранилище; спросить карту у пира |
| Загрузчик | `src/api/downloader.rs:36` `Downloader`, `:318` `SplitStrategy{None, Split}`, `:172-230` split (до 32 дочерних блобов параллельно), `:489-532` `split_request`, **`:534-545` «This is fully sequential, so there will only be one request in flight at a time»**, `:608` `trait ContentDiscovery` | Одиночный блоб — один провайдер за раз; рой отсутствует |
| Хранилище API | `src/api/proto.rs:91-137` (`ImportBao`, `ExportBao`, `ExportRanges`, `Observe`, `ImportPath`, `ExportPath`…), `src/api/blobs.rs:230-466` | Хранилище — актор с irpc-протоколом; своё хранилище = свой актор на ≈25 сообщений |
| FsStore | `src/store/fs.rs` (2532), `store/fs/bao_file.rs`, `store/fs/meta.rs` (redb), `store/fs/options.rs:28-32` | Данные `<hash>.data`, дерево `.obao4`, размеры, битовая карта в своём каталоге; метаданные в redb |
| Внешние файлы | `store/fs/entry_state.rs:22`, `store/fs/import.rs:469-474` (`ImportMode::TryReference`), `store/fs.rs:1308-1345` (`ExportMode::TryReference`) | Готовый блоб может жить во внешнем файле. Экспорт `TryReference` переносит файл и дальше раздаёт из нового места |
| Партиал и сбой | `store/fs/bao_file.rs:174-185` `sync_all` (битовая карта пишется только после fsync данных), `:187-225` `load` (карта читается и **обнуляется**; при сбое пересчёт `valid_ranges` по всему файлу); `store/util.rs:238-250` | Докачка после kill -9 корректна, но после сбоя — полный перехеш частичного файла |
| Блок проверки | `store/mod.rs:18` `IROH_BLOCK_SIZE = BlockSize::from_chunk_log(4)` | 16 KiB |
| HashSeq/коллекции | `src/hashseq.rs` (239), `src/format/collection.rs` (364) | Последовательность хешей; коллекция = HashSeq + имена |
| Протокол в Router | `src/net_protocol.rs:86-90` `impl ProtocolHandler for BlobsProtocol` → `provider::handle_connection` | Обёртку со своими проверками ставим вместо него |

Зависимости ядра [факт, `Cargo.toml`]: `bao-tree 0.17`, `iroh 1.0`, `irpc 0.17`, `redb 4.1` (необязательная, для FsStore), `noq 1.0`.

### 4.2 Пробелы до паритета с BitTorrent

«Рядом» — в нашем крейте через публичный API, без форка. «Форк» — правка в iroh-blobs. «Upstream» — кандидат на PR.

| # | Пробел | Что есть [факт] | Решение | Где | Оценка |
| --- | --- | --- | --- | --- | --- |
| 1 | Рой с многих источников, rarest-first, endgame | Только поочерёдный перебор (`downloader.rs:534-545`) | Свой планировщик: `Observe` у каждого пира → карта редкости по кускам 1 MiB (64 блока); запросы `execute_get` с диапазонами по многим соединениям; окно запросов по RTT×скорость; endgame — дубли последних кусков и сброс потока QUIC вместо `Cancel` | Рядом. Upstream — позже как `SplitStrategy::Swarm`, если n0 согласится | 3–4 нед |
| 2 | Справедливость отдачи | `RequestMode::Intercept`, `ThrottleMode::Intercept` (`events.rs:49-80`) | Слоты отдачи (например, 6 + 1 оптимистичный): обработчик событий держит или отклоняет запросы сверх слотов; доля на EndpointId, /24 и /56 | Рядом | 1 нед |
| 3 | Раздача частично скачанного | Есть: `export_bao` отдаёт имеющееся (`provider.rs:455-476`), `Observe` сообщает карту | Только объявлять в рое | — | 0 |
| 0 | Своё хранилище вместо FsStore | Хранилище — актор с протоколом `api::proto::Request` (`api/proto.rs:91-137`); `MemStore` (`store/mem.rs`, 1129 строк) — образец. Но `Store::from_sender` закрыт: `pub(crate)` (`api.rs:304`) | Открыть `from_sender` (форк, 1 строка; upstream — #84/PR #86). `PackStore`: данные — сразу итоговый файл пака в папке загрузки; дерево и карта — рядом; только нужные сообщения (`ImportBao`, `ExportBao`, `ExportRanges`, `Observe`, `BlobStatus`, `ImportPath`), остальное — ошибка | Форк + рядом | 2,5–3,5 нед вместе с п. 4, 5, 7, 8 |
| 4 | Докачка после обрыва | FsStore: карта пишется после fsync (`bao_file.rs:174-185`), после сбоя — пересчёт (`:187-225`). Но запись о частичном блобе появляется только по окончании загрузки, поэтому **kill -9 теряет всю докачку** ([#254](https://github.com/n0-computer/iroh-blobs/issues/254)) | В `PackStore`: запись о загрузке — сразу; карта — периодически после `FlushFileBuffers` данных и дерева; после сбоя — `valid_ranges` только по «неподтверждённому хвосту» | Рядом (или форк FsStore) | входит в п. 0 |
| 5 | Перепроверка на диске и ремонт | Публичного API проверки нет (в `api/blobs.rs` его нет) | `validate(hash)`: `valid_ranges` по данным и дереву → уменьшить карту → докачать | Рядом в `PackStore` (или форк FsStore) | входит в п. 0 |
| 6 | Файлы 50+ ГБ | Размеры u64 в bao-tree; дерево 64 B на 16 KiB ≈ 0,39 % (50 ГБ → ≈195 МБ) | Стенд на синтетике 64 ГБ | — | входит в стенд |
| 7 | Паки в своих папках, AppContainer | FsStore: частичные файлы — только в каталоге хранилища; готовый можно перенести `ExportMode::TryReference` (`fs.rs:1308-1345`). **Ошибка на Windows:** переход на копирование при переносе между томами проверяет `raw_os_error() == 18` (`fs.rs:1329-1330`). Это `EXDEV` Linux, а на Windows `ERROR_NOT_SAME_DEVICE` = 17, так что перенос на другой диск падает | `PackStore` пишет сразу в папку загрузки на томе библиотеки и раздаёт установленный пак по пути из манифеста; переноса между томами нет. Если остаёмся на FsStore — правка 1 строки + upstream | Рядом | входит в п. 0 |
| 7а | Чтение с диска на Windows | Отдача 5 МиБ ≈93 с на Windows против 0,2 с на Linux ([#253](https://github.com/n0-computer/iroh-blobs/issues/253)) | В `PackStore` — позиционное чтение (`FileExt::seek_read`) и стенд скорости отдачи на этапе 0 | Рядом | входит в п. 0 |
| 8 | Обновление: новый пак из имеющихся кусков + докачка | Импорта «частично верного файла с известным корнем» нет; запроса «только дерево хешей» в проводе нет | (а) запрос `Outboard(hash, ranges)` в свободном `Slot2` (`protocol.rs:414`) или на нашем ALPN; (б) в `PackStore` — `import_partial(hash, file, outboard)` → `valid_ranges` → карта; докачка только недостающих 16 KiB | (а) форк или свой ALPN; (б) рядом | 1 нед |
| 9 | Лимиты скорости | Отдача — хук `Throttle` на каждые 16 KiB; на приём ничего | Общий token bucket: отдача — через `Throttle`, приём — темпом запросов планировщика; пауза во время игры | Рядом | 1 нед |
| 10 | Учёт байт для $PLAY | Отдача: `TransferStats.payload_bytes_sent` (`provider.rs:44-56`). Приём: прогресс `execute_get` по соединению | Качающий считает проверенные байты по EndpointId раздающего с точностью 16 KiB; адрес выплат — в нашем управляющем ALPN | Рядом | 3–4 дня |
| 11 | Запрет данных через relay | В iroh-blobs нет; в iroh есть пути соединения (§5.3) | Планировщик шлёт запросы только по соединению с выбранным IP-путём; отдача — обёртка над `provider::handle_stream` (`provider.rs:372`) с той же проверкой и сбросом потоков при переходе на relay | Рядом | 0,5–1 нед |
| 12 | PEX, «кто ты», адрес выплат, choke-подсказки | В проводе нет | Свой управляющий ALPN `dodged/swarm-ctl/1` на том же endpoint | Рядом | входит в §7 |
| 13 | Бан за плохие данные | Ошибка импорта bao на соединении | Бан EndpointId и IP после первого неверного блока | Рядом | 2 дня |
| 14 | Поиск провайдеров по хешу | `ContentDiscovery` — только интерфейс (`downloader.rs:608`) | Mainline DHT + запись «кто ты» (§7) | Рядом | 2–3 нед |

### 4.3 Почему README называет iroh-blobs «not yet considered production quality»

Отдельного issue с объяснением нет: README просто отсылает к 0.35. Конкретные причины по issues [веб, GitHub API, 2 ноября 2026]:
- **Сбой теряет докачку.** «A partial is only recorded when the fetch ends: SIGKILL during remote().fetch loses all progress». Файлы `.data/.obao4/.sizes4` остаются на диске, а открытый заново FsStore отвечает `NotFound` ([#254](https://github.com/n0-computer/iroh-blobs/issues/254), 18.08.2026, 0.103.0, открыт). Это сходится с кодом: восстановление карты по дереву (`bao_file.rs:187-225`) работает, только если запись о частичном блобе уже есть в базе метаданных. DESIGN.md (строки 86–88) прямо пишет, что в начале загрузки состояние держится в памяти.
- **Медленная отдача на Windows** — [#253](https://github.com/n0-computer/iroh-blobs/issues/253) (§2.1).
- **Память:** RSS растёт без предела при повторном импорте уже имеющихся блобов ([#266](https://github.com/n0-computer/iroh-blobs/issues/266), 24.09.2026, открыт; на сервере пользователя — до 12,8 ГБ).
- **Серия исправлений FsStore** в октябре 2026: «poisoned entries», завершение runtime, внешние файлы (#291–#296, #301–#303, #326; `CHANGELOG.md:5-51`).
- **Гонки сборки мусора** — #247, PR #240.
- **Безопасность:** push-запись чужим пиром, исправлена в 0.103.1 (§2.4).
- **Рой:**
  - [#4](https://github.com/n0-computer/iroh-blobs/issues/4) «multi-provider fan-in» открыт с 24.10.2024;
  - `SplitStrategy` работает только для HashSeq; ошибка в `Split` — #106;
  - пример такого загрузчика (PR #62) заброшен.
- **Раздача частично скачанного** как запрос доступности — #159, открыт с 2023. Сам провод частичное отдаёт (§4.1); не хватает логики «у кого что есть» в загрузчике.
- **Своё хранилище:** абстракция — #84, PR #86 открыт с 04.2025.
- **Внешние PR:** за всё время влито ≈8, все мелкие; крупные (#86, #257, #259) висят.

[вывод] Протокол и отдача — зрелая часть. Неготово хранилище и загрузчик, а это ровно то, что мы правим или пишем. Пункты #254 и #253 — обязательные правки форка, если они не исправятся в upstream до этапа 1.

### 4.4 Форк или upstream

- [факт] Правила n0 для PR: каждый PR должен ссылаться на issue с обсуждением между людьми; PR открывать после метки `ready-for-pr`. Длинный ИИ-текст запрещён, автор обязан объяснить каждую правку ([AI_POLICY.md](https://github.com/n0-computer/iroh/blob/main/AI_POLICY.md), [CONTRIBUTING.md](https://github.com/n0-computer/iroh/blob/main/CONTRIBUTING.md), commit `5b98ddbaeb5f` от 29.10.2026). Значит, путь в upstream требует живого человека со стороны DODGED и недель на обсуждение. Строить план на нём нельзя.
- [факт] Темп iroh-blobs: 0.101.0 (08.05.2026), 0.102.0 (27.05), 0.103.0 (15.06), 0.103.1 (06.10), 0.104.0 (28.10); в 0.104 есть **[breaking]** изменения API (`CHANGELOG.md:5-51`). До этого — 0.35.0 (12.05.2025), рекомендуемая README как production.
- [вывод] Поэтому:
  - **форк тонкий**: открыть `Store::from_sender` и, если не делаем свой ALPN, запрос `Outboard` в `Slot2` — ≈100–300 строк в `api.rs`, `protocol.rs`, `provider.rs`, `get.rs`. Если по стенду останемся на FsStore — добавятся исправления #254, #253 и переноса между томами, ≈400–700 строк в `store/fs.rs` и `store/fs/bao_file.rs`. Каждую правку параллельно оформлять issue в upstream;
  - **рой, `PackStore` и всё остальное — в своих крейтах**: они зависят от узкой поверхности: `Remote::observe`, `Remote::execute_get`, протокол хранилища `api::proto`, `provider::handle_stream`, `EventSender`;
  - **цена поддержки**: перенос правок на новый выпуск — 1–3 дня примерно раз в 1–2 месяца. Один крупный переезд на iroh-blobs 1.0 — 1–2 недели. Версию закрепить, обновлять только после стенда.

### 4.5 Риски варианта 3

- FsStore — самый новый код (redb, акторы, irpc), именно он «не production» (§4.3). Поэтому основной кандидат — `PackStore`. Протокол хранилища `api::proto` тоже ломается между версиями 0.x, и `PackStore` придётся переносить вместе с форком.
- Если n0 закроет протокол хранилища в 1.0 («may or may not make it into 1.0», §2.4), остаётся форк. Крайний запасной путь — вариант 2: свой провод на `bao-tree`. Планировщик роя переходит туда без изменений: он работает с диапазонами и картами.
- Перехеш «неподтверждённого хвоста» после сбоя — секунды; полный перехеш 50 ГБ — до минут на HDD [не проверено].
- AppContainer: роль `net` пишет только в папку загрузки на томе библиотеки. Перенос пака в библиотеку — переименование на том же томе. Кто его делает — вопрос владельцу (§9).
- Провод `/iroh-bytes/4` меняется только с мажорной версией протокола [не проверено по политике iroh-blobs]. Нашим узлам всё равно нужна одна версия: свой лаунчер у всех.

## 5. Сам iroh: что менять и что не менять

### 5.1 Нужен ли форк iroh

[факт, iroh `5b98ddbaeb5f`, 29.10.2026, крейт 1.4.1] Нет. Всё нужное — публичное API:

| Задача | API | file:line |
| --- | --- | --- |
| Свой протокол на общем endpoint | `ProtocolHandler`, `Router` | `iroh/src/protocol.rs` |
| Свой поиск адресов через Mainline DHT | `trait AddressLookup { publish, resolve }` | `iroh/src/address_lookup.rs:335-359` |
| Только прямые пути | `Builder::clear_relay_transports()` | `iroh/src/endpoint.rs:515` |
| Скрыть IP (только relay) | `Builder::clear_ip_transports()` | `iroh/src/endpoint.rs:508` |
| Какой путь у соединения | `Connection::paths()`, `paths_stream()`, `path_events()`; у пути `is_selected()`, `is_ip()`, `is_relay()` | `endpoint/connection.rs:1184-1205`; `socket/remote_map/remote_state/path_watcher.rs:470-480` |
| Входящие до TLS, исходящие | `Builder::hooks(EndpointHooks)` | `endpoint.rs:785`, `endpoint/hooks.rs:68` |
| Датаграммы для игр | `Connection::send_datagram`, `max_datagram_size` | `endpoint/connection.rs:995-1038` |
| Свой транспорт и выбор пути | `add_custom_transport`, `path_selector` — только с фичей `unstable-custom-transports`, вне semver | `endpoint.rs:821-849`; `remote_state.rs:1466` |
| Встроенный relay | `iroh_relay::server` + `AccessControl::on_connect/on_disconnect` | `iroh-relay/src/server.rs:171-386` |

### 5.2 Discovery через Mainline DHT

Своя реализация `AddressLookup` (EndpointId → адреса) и отдельный поиск «хеш → раздающие» — оба в нашем крейте (§7). Форк не нужен.

### 5.3 Скачивание только напрямую

- [факт] Relay в iroh — WebSocket поверх HTTPS/TCP: `iroh-relay/src/client.rs:273-305` («Dialing relay by websocket»).
- [вывод] Схема без форка:
  - endpoint один, relay включён: он нужен для пробивки и для игровых серверов;
  - соединение для раздачи открывается как обычно, может начаться через relay;
  - планировщик не шлёт запросы данных, пока `paths()` не покажет выбранный IP-путь (`is_selected && is_ip`). Ждёт пробивки до таймаута и закрывает соединение, если её нет;
  - при переходе выбранного пути на relay (`path_events`) запросы на этом соединении приостанавливаются, потоки в полёте сбрасываются и перезапрашиваются у других;
  - раздающий делает то же со своей стороны (обёртка §4.2, п. 11), так что чужой клиент без этой логики данные через relay не получит.
- [не проверено] Сколько байт успевает уйти через relay в момент переключения пути — стенд.
- Альтернатива: отдельный endpoint с `clear_relay_transports()` для раздачи. Отклонена: тогда к закрытым раздающим нельзя пробиться через relay, а второй ключ узла усложняет режимы.
- Своя `PathSelector`, запрещающая relay, — только через нестабильную фичу и не нужна.

### 5.4 Relay для игровых серверов

- Встраиваемый `iroh_relay::server` с допуском по билету и PoW (решение владельца) — без форка.
- Пересылка идёт по TCP: потеря пакета задерживает все следующие (head-of-line). Для шутеров это хуже UDP-маршрутов SDR [вывод, замер на стенде]. Если окажется неприемлемо — свой UDP-relay как custom transport (нестабильный API) или форк `iroh-relay`. Это отдельная задача после раздачи.
- Счётчика байт на клиента в relay нет [факт: в `server.rs` только `on_connect/on_disconnect` и метрики]. Для платного relay понадобится обёртка или небольшой форк `iroh-relay`.

### 5.5 Лицензии

[факт] iroh и iroh-blobs — MIT OR Apache-2.0 (`LICENSE-MIT` и `LICENSE-APACHE` в обоих клонах); `noq` 1.4.0 — `license = "MIT OR Apache-2.0"` в `Cargo.toml` архива; `bao-tree` 0.17.0 — MIT OR Apache-2.0 ([сеть на iroh](../network-iroh-design.md), §2). librqbit и librqbit-dht — Apache-2.0 (`Cargo.toml` вендора). Форк любого из них допустим при сохранении уведомлений и пометок изменённых файлов, как уже сделано в [PATCHES.md](../../launcher/vendor/PATCHES.md).

## 6. Сравнение вариантов

| Критерий | 1. librqbit как модуль iroh | 2. Свой аналог на `bao-tree` с нуля | 3. iroh-blobs + свой рой + `PackStore` + тонкий форк |
| --- | --- | --- | --- |
| Берём готовым | Движок ≈17 тыс. строк: провод BEP 3/10, fastresume, хранилище, лимиты, endgame-кража | `bao-tree` (проверка, кодирование, `valid_ranges`) | Провод с диапазонами и `Observe`, отдача с хуками, получатель (`get.rs`), протокол хранилища; FsStore — как запасной путь |
| Пишем сами | Транспорт, идентичность, PEX, choking, rarest-first, бан, атрибуция; v2 — отдельно | Провод, отдачу, получателя, хранилище, рой, поиск, лимиты | `PackStore`, рой, справедливость, лимиты, учёт, проверку пути, поиск; 1–2 правки форка |
| Проверка данных | SHA-1 по 1 MiB (v1); итоговый BLAKE3 отдельно | BLAKE3 по 16 KiB | BLAKE3 по 16 KiB |
| Срок до паритета | 11–15 нед (+3–4 на v2) | 15–19 нед | **13–17 нед** |
| Надёжность на 30–50 ГБ, Windows | Движок зрелый, но TCP-код; QUIC-путь новый | Всё новое | Провод и отдача проверены пользователями iroh-blobs; хранилище — наше, под наш сценарий; ломкость API 0.x |
| Только прямое скачивание | Проверка пути в коннекторе | Проверка пути в своём коде | Проверка пути в планировщике и обёртке отдачи |
| Невидимый режим | Без `Accept`, DHT выключен | Без ALPN-обработчиков | Без `BlobsProtocol` в Router, FsStore только для приёма |
| Публичный режим | `Accept` + объявления | ALPN + объявления | `BlobsProtocol` + `swarm-ctl` + объявления |
| Учёт байт для $PLAY | Патч атрибуции, точность 1 MiB | Точно, 16 KiB | Точно, 16 KiB; хуки уже есть |
| Поддержка | Постоянный глубокий форк 3 крейтов; upstream не примет | Весь код наш | Тонкий форк + переезд на 1.0 (с `PackStore`); рой — наш |
| Хеш в контракте | `manifestHash` + `infohash` (SHA-1) | Только `manifestHash` | Только `manifestHash` |
| Форк iroh | Не нужен | Не нужен | Не нужен |

**Вердикт [вывод]: вариант 3.**
- Он ближе всего к желанию владельца: «доделать iroh-blobs», и раздача — модуль iroh.
- По сравнению с вариантом 2 он экономит провод, отдачу и получателя, а формат тот же. Хранилище пишется в обоих вариантах.
- По сравнению с вариантом 1 даёт проверку 16 KiB, один хеш в контракте и отсутствие вечного форка движка.

Запасной путь, если n0 закроет протокол хранилища или провод не пройдёт стенд, — вариант 2. В него переходят планировщик, `PackStore`, слой поиска и вся логика режимов.

## 7. Обнаружение: как IP:port из DHT превращается в EndpointId

Варианты из постановки и их судьба [вывод]:

| Вариант | Суть | Выбор |
| --- | --- | --- |
| BEP 5 с портом UDP iroh + EndpointId в рукопожатии BEP 10 | Только для варианта 1; рукопожатие уже внутри соединения, а для соединения EndpointId нужен заранее | Нет |
| Запрос «кто ты» на порту DHT | Публичный узел объявляет `contentKey(h)` и отвечает подписанной записью `{EndpointId, адреса, флаги, срок, подпись}`, как в [проекте сети](../network-iroh-design.md), §4.3 | **Да** |
| BEP 44 / pkarr | Запись EndpointId → адреса для известных ключей (`iroh-mainline-address-lookup`) | Да, для relay и друзей |
| PEX с EndpointId | В `dodged/swarm-ctl/1`, только публичные узлы | Да |
| Magnet | `dodged://object/<blake3>?size=` для отладки | Да |

Слой DHT: `n0-mainline` 0.7.1 или наш `vendor/librqbit-dht` с правкой BEP 43. Выбор — на этапе 2 по стенду: IPv6, срок хранения объявлений, режим «только чтение». `librqbit-dht` зависит лишь от `librqbit-core` и мелких крейтов, не от основного `librqbit` [факт: `Cargo.toml` крейта]. Поэтому он может пережить удаление движка.

## 8. План по этапам

Оценки — на одного инженера [вывод].

| Этап | Содержание | Недели | Критерий выхода |
| --- | --- | --- | --- |
| 0. Стенд | iroh 1.4.1 + iroh-blobs 0.104 на двух ПК Windows:<br>• один провайдер, 50 ГБ, MemStore и FsStore;<br>• скорость отдачи с диска (#253) и с GSO вкл./выкл.;<br>• kill -9 и докачка (#254);<br>• права AppContainer на каталоги;<br>• корень BLAKE3 = `blake3` манифеста;<br>• `paths()` и `is_relay` на relay-соединении;<br>• CPU на 1 Гбит/с | 1,5–2 | ≥600 Мбит/с в LAN; подтверждено, что `PackStore` нужен; провод и отдача годны |
| 1. Форк и `PackStore` | `Store::from_sender`; `PackStore` с картой на диске, `validate`, `import_partial`, позиционным чтением, предвыделением места; запрос `Outboard`; issues в upstream | 3–4 | Файл цел после 5 убийств, повторно скачано ≤1 %; испорченные 10 мест находятся и чинятся |
| 2. Поиск | `contentKey`, «кто ты», `AddressLookup`, PEX публичных; выбор `n0-mainline` или `librqbit-dht` | 2–3 | Поиск ≤10 с; невидимый узел не находится обходом DHT |
| 3. Рой | Планировщик: `Observe`, rarest-first по 1 MiB, окно запросов, endgame, бан, проверка IP-пути | 3–4 | 5 пиров: ≥90 % суммарной отдачи; уход пира не останавливает; через relay данных нет |
| 4. Отдача | Слоты, token bucket, пауза во время игры, низкий приоритет фоновой раздачи, учёт байт и адрес выплат | 1,5–2 | Лимит ±10 %; сумма байт по пирам = скачанному |
| 5. Режимы | Невидимый/публичный, кнопка, переходы, UI (`sharing_commands.rs`) | 1–1,5 | 10 переключений за загрузку — файл верный |
| 6. Обновления и итоговый стенд | Сборка пака из имеющихся ресурсов + `Outboard` + докачка; матрица NAT; синтетика 64 ГБ; fuzz управляющих сообщений | 1,5–2 | Изменили текстуру в паке 4 ГБ — докачано ≈ размер текстуры + дерево |
| **Итого** | | **≈13–17** (этапы 1–2 частично параллельны) | |

Relay-роль для игровых серверов (TLS по ключу узла, PoW-билет, лимиты) — отдельно, 3–5 недель, не блокирует раздачу.

### 8.1 Что сделать с прототипом

| Что | Решение |
| --- | --- |
| `launcher/vendor/librqbit/`, `librqbit.diff`, `LICENSE-rqbit.txt` | Не нужны в варианте 3. Перед удалением упаковать архивом вне проекта (папка не под git, удаление необратимо). Удалить после этапа 0, когда провод и отдача iroh-blobs пройдут стенд на Windows |
| `launcher/vendor/librqbit-dht/`, `librqbit-dht.diff` | Сохранить до этапа 2: кандидат на слой DHT |
| `launcher/crates/dodged-net` | Код торрента удаляется вместе с движком. Тест `dht_roles` переносится в новый крейт, если выбран `librqbit-dht` |
| `[patch.crates-io]` в `launcher/Cargo.toml`, `PATCHES.md` | Обновить при удалении; добавить запись о форке iroh-blobs по тому же образцу |

## 9. Вопросы владельцу

1. Принять вариант 3 — провод и отдача iroh-blobs, своё хранилище `PackStore`, свой рой, тонкий форк — с запасным переходом на вариант 2?
2. Кто ведёт обсуждения с n0 для upstream: их правила требуют человека и issue до PR. Или живём на форке, пока iroh-blobs 1.0 не выйдет?
3. Перенос готового пака из папки загрузки в библиотеку (тот же том): переименовывает основной процесс после своей проверки BLAKE3, как в плане MVP, — подтверждаете?
4. Удалять `vendor/librqbit` и движок в `dodged-net` после этапа 0 (с архивом), а `librqbit-dht` — по итогам этапа 2?
5. Сколько ждать пробивки до отказа от раздающего, если доступен только relay: 10 с, 30 с?

## 10. Что проверено и что нет

Проверено 2 ноября 2026:
- побайтное совпадение вендора с crates.io, кроме пяти пропатченных файлов;
- точки соединения, идентичности, PEX, выбора кусков и choking в librqbit 9.1.0;
- отсутствие SHA-256 в librqbit и librqbit-core 9.1.0;
- iroh-blobs 0.104.0 (commit `6545864a6af6`): провод, загрузчик, отдача и хуки, FsStore, внешние файлы, восстановление после сбоя, код ошибки переноса, закрытость `Store::from_sender`;
- issues iroh-blobs #4, #253, #254, #266 и iroh #4623 — через GitHub API;
- iroh 1.4.1 (commit `5b98ddbaeb5f`): API путей, поиска, хуков, датаграмм, кастомных транспортов; WebSocket-транспорт relay; правила PR n0;
- трейты потоков `noq` 1.4.0.

Не проверено, нужен стенд:
- скорость, CPU и устойчивость FsStore на 50 ГБ под Windows;
- одновременная запись одного блоба из нескольких соединений. По коду запись идёт пакетами под общим `watch` (`store/fs.rs:335-356`), явного запрета нет, теста в репозитории нет;
- утечка данных через relay при переключении пути;
- время перехеша частичного файла после сбоя;
- совпадение хеша iroh-blobs с `blake3` манифеста на векторе;
- задержка игрового трафика через TCP-relay;
- libtorrent в этот раз не клонировался.
