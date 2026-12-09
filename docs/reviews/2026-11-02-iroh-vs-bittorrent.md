# iroh вместо BitTorrent или рядом с ним: что заложить сейчас ради будущего relay

Отчёт агента, 2 ноября 2026. Это исследование: решения в нём не принимаются. Активная спецификация ([транспорт](../transport-architecture.md), [план MVP](../mvp-plan.md), [AGENTS](../../AGENTS.md)) и код не менялись.

Вопрос владельца: «Может, мы можем поменять BitTorrent на сеть iroh? И сделать BitTorrent в ней? Потому что мне нужен аналог Steam relay в будущем — лучше сразу заложить архитектуру».

Метки в тексте:
- **[факт]** — документация, исходники или реестр crates; источник и дата указаны;
- **[прежний отчёт]** — проверено другим агентом 1 ноября по исходникам, сегодня повторно не открывалось;
- **[предложение]** — наш вывод или проект;
- **[не проверено]** — нужен стенд или чтение исходников.

## 1. Краткий ответ

1. **Заменять BitTorrent на iroh в MVP не стоит** [предложение]. Готового «роя» в iroh нет:
   - iroh-blobs 0.104.0 сам себя называет не production-версией;
   - при нескольких провайдерах он лишь переключается между ними по очереди, а не качает параллельно, как рой;
   - его хранилище плохо сочетается с AppContainer и нашей раскладкой паков.

   Рой, обнаружение по хешу и планировщик кусков пришлось бы писать самим. По грубой оценке это 10–14 недель вместо 4–5 недель на прототип librqbit.
2. **«BitTorrent внутри iroh» (провод BitTorrent поверх QUIC-потоков iroh) технически возможен, но для MVP невыгоден** [предложение]:
   - в librqbit нужен ещё один патч форка;
   - libtorrent подменять транспорт не позволяет, поэтому путь к кандидату на выпуск закрывается;
   - пересылать 30–50 ГБ через relay дорого, так что relay для объёмной раздачи всё равно остаётся запасным путём.
3. **Рекомендация — гибрид (в) с общим слоем, заложенным уже сейчас** [предложение]:
   - BitTorrent — для объёмной раздачи;
   - iroh — позже, для relay, игрового трафика, друзей и сигналинга;
   - сейчас — четыре недорогих решения из §6: идентичность узла, транспортно-нейтральный IPC, BLAKE3 как главный адрес содержимого, отдельная роль `--role=relay`. Это примерно 1–1,5 недели.

   Тогда relay появится позже без переделки доставки и контрактов.
4. **relay iroh — не готовый аналог Steam Datagram Relay** [факт + предложение]:
   - Есть: пересылка, сквозное шифрование, допуск по ключу и токену, лимит скорости на клиента. Можно запретить прямые пути и тем скрыть IP от собеседника.
   - Нет: магистральной сети и выбора маршрута по пингу, защиты от DDoS (relay со своим IP сам становится целью), учёта байт для оплаты, а также билетов, привязанных к лицензии TON.
   - Relay в iroh идёт по HTTP(S), то есть по TCP. Для игрового трафика это хуже UDP-маршрутов SDR: задержка и блокировка очереди при потерях [не проверено замером].

## 2. Состояние iroh на 2 ноября 2026

### 2.1 Версии и лицензии

Источник: crates.io API `/api/v1/crates/<name>`, GitHub Releases API, запрос 2026-11-02 [факт].

| Crate | Последняя версия (дата) | Лицензия | Зрелость |
| --- | --- | --- | --- |
| `iroh`, `iroh-relay`, `iroh-dns-server` | 1.4.1 (21.10.2026; тег GitHub v1.4.1 — 22.10) | MIT OR Apache-2.0 | 1.x: wire совместим внутри мажорной версии ([политика выпусков](https://docs.iroh.computer/about/release-policy)) |
| `noq` (QUIC под iroh) | 1.4.0 (20.10.2026) | MIT OR Apache-2.0 | 1.x |
| `iroh-blobs` | 0.104.0 (28.10.2026) | MIT OR Apache-2.0 | README: «not yet considered production quality… use iroh-blobs 0.35» ([README](https://github.com/n0-computer/iroh-blobs), прочитан 2026-11-02); 0.104 — последний релиз перед ломкой API к 1.0 ([блог](https://www.iroh.computer/blog/iroh-blobs-canary-series), [прежний отчёт](2026-11-01-iroh-ecosystem-study.md)) |
| `iroh-gossip` | 0.101.0 (15.06.2026) | MIT/Apache-2.0 | 0.x, без подписей и квот ([прежний отчёт](2026-11-01-iroh-ecosystem-study.md), §3) |
| `iroh-mainline-address-lookup` (pkarr в Mainline DHT) | 0.6.1 (20.10.2026) | MIT OR Apache-2.0 | 0.x |
| `n0-mainline` | 0.7.1 (30.09.2026) | MIT OR Apache-2.0 | 0.x, только IPv4 ([прежний отчёт](2026-11-01-iroh-ecosystem-study.md), §5) |
| `iroh-mainline-endpoint-discovery` | 0.1.1 (30.09.2026) | MIT OR Apache-2.0 | эксперимент, 95 скачиваний |
| `iroh-mdns-address-lookup` | 0.6.1 (20.10.2026) | MIT OR Apache-2.0 | 0.x |
| `pkarr` | 8.1.0 (02.10.2026) | MIT | — |
| `iroh-tickets` | 1.0.0 (15.06.2026) | MIT OR Apache-2.0 | 1.x |
| `librqbit` (для сравнения) | 9.1.0 (29.10.2026) | Apache-2.0 | наш закреплённый форк ([vendor/PATCHES.md](../../launcher/vendor/PATCHES.md)) |

Сторонние лицензии для сравнения [факт]: GameNetworkingSockets — BSD-3-Clause ([GitHub](https://github.com/ValveSoftware/GameNetworkingSockets)). Лицензия libtorrent (BSD-3-Clause) сегодня повторно не открывалась.

### 2.2 Работа без инфраструктуры n0

- **Свой relay** [факт]. Сервер `iroh-relay` — библиотека с модулем `server` (`Server`, `ServerConfig`, `AccessControl`, `ClientRateLimit`, `Metrics`, `OnDisconnectGuard`). Её можно встроить в свой процесс, не только запустить отдельным бинарником ([docs.rs iroh-relay 1.4.1, server](https://docs.rs/iroh-relay/1.4.1/iroh_relay/server/index.html), 2026-11-02).
  - Для HTTPS и QUIC address discovery нужен TLS-сертификат: ACME или свой ([iroh-relay README](https://github.com/n0-computer/iroh/tree/main/iroh-relay), 2026-11-02).
  - Доступ задаётся режимами allowlist/denylist по EndpointId и Bearer-токеном. Есть hook `on_connect`/`on_disconnect`, проверенный на docs.rs ([перепроверка](2026-11-01-transport-recheck.md), §4.1).
  - Счётчика байт на клиента в публичном API нет [прежний отчёт].
  - Документация по self-hosting поддерживается сообществом и прямо предупреждает, что может отставать ([self-hosted](https://docs.iroh.computer/iroh-services/relays/self-hosted)).
- **Обнаружение без DNS n0** [факт]. `presets::Minimal` не добавляет ни relay, ни поиска адресов: «the endpoint is not published anywhere» ([docs](https://docs.iroh.computer/llms-full.txt), 2026-11-01).
  - Поиск без серверов n0 даёт `iroh-mainline-address-lookup`: подписанная запись pkarr (BEP 44) в публичном Mainline DHT. По умолчанию публикуется только relay URL, прямые адреса — через `addr_filter`.
  - Bootstrap `n0-mainline` по умолчанию включает `relay.pkarr.org` (узел Pubky), его можно заменить ([прежний отчёт](2026-11-01-iroh-ecosystem-study.md), §5).
  - Без relay свой внешний адрес iroh не узнаёт, а штатная пробивка NAT работает только внутри уже открытого соединения ([прежний отчёт](2026-11-01-iroh-core-study.md), §1).
- **Зрелость на Windows** [факт].
  - В CI iroh есть отдельный job `build_and_test_windows` (`x86_64-pc-windows-msvc`, runner `windows-2025`) и тесты под Wine. Релизные бинарники собираются и для `windows-latest` (`.github/workflows/tests.yaml`, `wine.yaml`, `release.yml` в `n0-computer/iroh`, ветка main, 2026-11-02).
  - Сетевые симуляции NAT (`netsim.yml`, `patchbay.yml`) упоминаний Windows не содержат.
  - Поведение пробивки NAT на Windows за домашними роутерами [не проверено].
- **NAT** [факт].
  - FAQ: «roughly 9 out of 10 connections go direct; the relay is only a stepping stone» ([FAQ](https://docs.iroh.computer/about/faq), 2026-11-02).
  - Это цифра n0 для режима с relay: он помогает узнать свой адрес и согласовать пробивку.
  - Без relay FAQ называет `RelayMode::Disabled` «обычно неверным выбором» ([транспорт](../transport-architecture.md), «Что говорит документация iroh»).
  - Своих измерений доли прямых соединений в нашей аудитории нет [не проверено, стенд B4].
- **Несколько провайдеров одного блоба** [прежний отчёт, iroh-blobs 0.104.0].
  - `Downloader` получает поток провайдеров от `ContentDiscovery::find_providers`.
  - `SplitStrategy::Split` делит HashSeq по дочерним блобам — до 32 параллельно. Каждый дочерний блоб качается у провайдеров по очереди.
  - Это переключение при сбое, а не планировщик роя по скорости. Обнаружения провайдеров по хешу в сети iroh-blobs не даёт: `ContentDiscovery` реализуем сами.
- **Проверяемая докачка диапазонов** [факт].
  - iroh-blobs: «request-response protocol based on BLAKE3 verified streaming… in terms of BLAKE3 hashes and byte ranges» ([README](https://github.com/n0-computer/iroh-blobs)). Группы по 16 KiB, outboard около 64 B на 16 KiB [прежний отчёт].
  - Хеш блоба iroh-blobs — обычный корень BLAKE3 содержимого. Поэтому он совпадает с `blake3` пака в нашем манифесте [предложение: проверить тестовым вектором].
  - Для сравнения: BitTorrent v1 проверяет кусок 1 MiB по SHA-1, v2 — блоки 16 KiB по SHA-256 ([интеграция BitTorrent](2026-11-01-bittorrent-integration.md), §1.5).

### 2.3 Что есть в API endpoint для будущего relay

[факт, docs.rs `iroh::endpoint::Builder` 1.4.1, 2026-11-02]:
- `clear_ip_transports()` — «Removes all IP based transports». Остаются только пути через relay: узел не отправляет пакеты собеседнику напрямую. На этом строится режим «скрыть IP от собеседника».
- `clear_relay_transports()` — обратный режим, только прямые пути. Совпадает с нынешним решением «без relay».
- `add_custom_transport()` и `path_selector()` — свой транспорт и своя политика выбора пути. По умолчанию relay — «backup». Оба метода за фичей `unstable-custom-transports`, вне semver.
- `secret_key()` — постоянный ключ узла, EndpointId = открытый ключ.
- `hooks()`, `addr_filter()`, `portmapper_config()`.

Утечку адресов в режиме `clear_ip_transports()` (кандидаты QNT, `addr_filter`, отражённый адрес) надо проверить на стенде [не проверено].

## 3. Что даёт Steam Datagram Relay и что из этого даст iroh

Источники Valve [факт, прочитаны 2026-11-02]: [Steam Datagram Relay](https://partner.steamgames.com/doc/features/multiplayer/steamdatagramrelay), [ISteamNetworkingSockets](https://partner.steamgames.com/doc/api/ISteamNetworkingSockets), [ISteamNetworkingUtils](https://partner.steamgames.com/doc/api/ISteamNetworkingUtils), [GameNetworkingSockets](https://github.com/ValveSoftware/GameNetworkingSockets). Цитаты:
- SDR — «virtual private gaming network… Relaying the traffic protects your servers and players from DoS attack, because IP addresses are never revealed. All traffic you receive is authenticated, encrypted, and rate-limited… we can also find a faster route through our network».
- P2P требует сигналинга: «initial exchange 4-10 messages is typical».
- Для выделенных серверов — «Hosted server tickets… authorize a specific client to talk to a specific dedicated server for a period of time» и сертификаты игроков на короткий срок от PKI Valve.
- `EstimatePingTimeBetweenTwoLocations`, `GetPingToDataCenter` — оценка пинга по «ping location» через точки присутствия (POP).
- Открытая GameNetworkingSockets: «some features are only available on Steam, such as Steam's authentication service, signaling service, and the SDR relay service».

| Свойство SDR | relay iroh 1.4.1 | Что дописывать нам [предложение] |
| --- | --- | --- |
| Пересылка игрового трафика | Есть: relay пересылает зашифрованные пакеты, если прямой путь не удался [факт]. Транспорт relay — HTTP(S), то есть TCP 443 ([транспорт](../transport-architecture.md)) | Замер задержки и потерь игрового трафика через TCP-relay. При плохом результате — свой UDP-relay как custom transport (нестабильный API) |
| Скрытие IP от соперника | Возможно: `clear_ip_transports()` у обеих сторон [факт; утечки не проверены]. Relay видит IP обеих сторон, время и объём ([n0 public relays](https://docs.iroh.computer/llms-full.txt), «Privacy and security») | Режим «скрыть IP» в настройках игры. Честно предупреждать, что relay — чужой узел-игрок, который видит оба IP. Многохоповой схемы нет |
| Защита от DDoS | Нет: у relay публичный IP, магистрали и фильтрации нет. Есть лимит скорости на клиента `ClientRateLimit` [факт] | Несколько relay и переключение между ними, смена relay при атаке, лимиты на входе. Аналога защиты Valve у добровольного узла не будет |
| Выбор маршрута по пингу | Частично: iroh выбирает «домашний» relay по замерам net report среди известных [факт, [документация relays](https://docs.iroh.computer/concepts/relays)]. Нет межрелейной магистрали и оценки пинга между двумя игроками | Каталог relay-узлов из DHT (подписанные записи, без операторского списка), замер RTT, выбор общего relay для пары игроков |
| Билеты доступа | Есть механизм: `AccessControl::on_connect` по EndpointId и Bearer-токен [факт] | Формат билета: подпись плательщика + проверка лицензии/оплаты TON без онлайна, срок, отзыв |
| Аутентификация и шифрование | TLS 1.3 по ключу узла, сквозное [факт] | Связь EndpointId с аккаунтом без передачи ключа кошелька ([глубокая проверка](2026-11-01-deep-architecture-review.md), §13.1) |
| Сигналинг для P2P | В iroh его роль выполняет relay [факт] | Без relay — свой: знакомство через открытый узел ([транспорт](../transport-architecture.md), «Как соединяются узлы») |
| Учёт для оплаты | Счётчика байт на клиента в API нет [прежний отчёт] | Поклиентский учёт байт; обязательства по [network-payments](../network-payments.md) (reserved cumulative obligations) |
| API для игры | Сообщения reliable/unreliable, lanes, фрагментация — в GNS [факт]. В iroh — QUIC-потоки и datagrams ([Connection](https://docs.rs/iroh/1.4.1/iroh/endpoint/struct.Connection.html)) | Адаптер для Godot (`MultiplayerPeer`), см. [мультиплеер](../multiplayer-architecture.md), «Что оставляем для игрового P2P» |

Вывод [предложение]: iroh закрывает транспортную основу — ключи, шифрование, пробивку, relay-протокол и допуск. «Магистраль и защиту», которые Valve продаёт в SDR, у сети добровольных узлов получить нельзя. Можно получить «relay как у Tailscale DERP»: скрытие IP от собеседника, связь при любом NAT и платный допуск.

## 4. Три варианта «BitTorrent внутри iroh»

### (а) iroh-blobs + свой рой и обнаружение по хешу

- Протокол передачи — iroh-blobs. Свои части:
  - `ContentDiscovery`: BLAKE3 → DHT → EndpointId;
  - планировщик кусков по нескольким провайдерам;
  - аналог choke/unchoke, бан за плохие данные, PEX/have-сообщения.
- Ловушки хранилища [прежний отчёт]:
  - FsStore владеет путями;
  - импорт перечитывает весь пак ради outboard;
  - `ImportMode::TryReference` может молча скопировать данные: «Stores are allowed to ignore this mode and always copy»;
  - в AppContainer роль пишет только в папку загрузки, установленные паки только читает.
- Альтернатива — свой `dodged/range/1` поверх iroh, как в прежнем плане ([экосистема iroh](2026-11-01-iroh-ecosystem-study.md), §4, §7).

### (б) Провод BitTorrent через QUIC-потоки iroh, поиск по Mainline DHT

[факт, код форка]:
- В librqbit соединение с пиром адресуется по `SocketAddr` (`vendor/librqbit/src/peer_connection.rs:90`).
- Виды соединений перечислены в `ConnectionKind` (`stream_connect.rs:16`). Исходящие соединения собирает `StreamConnector` (TCP/uTP/SOCKS5), входящие — внутренний `trait Accept` (`listen.rs:167`).

[предложение]: Новый вид «iroh» — патч форка:
- исходящие соединения — `connect(EndpointId, ALPN "dodged/bt/1")` и bi-stream как `AsyncRead/AsyncWrite`;
- входящие — `Accept` поверх `Router`;
- отображение EndpointId → псевдо-адрес для учёта пиров.

Mainline DHT хранит только IP:порт, поэтому нужна вторая запись «IP:порт → EndpointId» (BEP 44 или наш формат).

У libtorrent своего транспорта нет [не проверено по исходникам]. Возможный обход — локальный SOCKS5-мост в iroh: исходящие соединения libtorrent и librqbit через SOCKS5 поддерживают ([интеграция BitTorrent](2026-11-01-bittorrent-integration.md), §1). Но входящие так не принять.

### (в) Гибрид с общим слоем

- BitTorrent (librqbit → libtorrent) раздаёт паки, как решено 1 ноября.
- iroh появляется вместе с relay. Endpoint — в отдельной роли: игровой трафик, сигналинг и друзья, позже relay-роль.
- Общий слой:
  - идентичность узла;
  - IPC «объект по BLAKE3», не зависящий от транспорта;
  - один набор правил брандмауэра и портов;
  - общие лимиты отдачи «не мешать игре».

### Сравнение

| Критерий | (а) iroh-blobs + свой рой | (б) BitTorrent поверх iroh | (в) гибрид |
| --- | --- | --- | --- |
| Без серверов оператора | Да, если DHT-слой свой (Mainline + pkarr). Без relay пробивка только у открытых узлов, как у нас сейчас | Да: Mainline DHT + запись EndpointId | Да: BitTorrent уже работает через публичный DHT; relay — добровольная роль узла |
| Раздача больших игр | Рой и планировщик пишем сами, зрелость скорости неизвестна; blobs не production | Скорость BitTorrent, но QUIC-поток вместо uTP/TCP: без LEDBAT, контроль перегрузки другой [не проверено] | Проверенные механизмы BitTorrent: рой, rarest-first, fast resume; у libtorrent есть LEDBAT |
| Диск и докачка | Проверка по 16 KiB — плюс. FsStore/outboard — лишний диск или своё хранилище | Как сейчас: пак в папке загрузки, докачка недостающих кусков | Как сейчас ([план MVP](../mvp-plan.md)) |
| Приватность IP | Как BitTorrent; через relay — скрытие, но объём игр через relay дорог | То же | Раздача — IP видны (решение 1 ноября). Игра — режим «скрыть IP» через relay |
| Путь к платному relay | Прямой: один стек | Прямой для пиров, но 30–50 ГБ через relay дорого | Прямой для игрового трафика и сигналинга; для доставки relay — только запасной путь, если владелец решит |
| Работа и риск для MVP | 10–14 недель, высокий риск (ломка blobs к 1.0, свой рой) | 5–8 недель поверх прототипа librqbit, закрывает путь к libtorrent, патч форка растёт | Сейчас ≈1–1,5 недели на основу (§6). После MVP — 6–10 недель на relay и игровой транспорт |
| Роли в AppContainer | Конфликт FsStore с правами на файлы | Одна роль `net` с двумя стеками | `net` (BitTorrent), `p2p` (iroh, игры), `relay` (iroh-relay) — разные права и лимиты |
| Контракты | `infohash` лишний, хватает BLAKE3 | Без изменений | Без изменений; `infohash` формально — указатель, а не источник истины (§6.3) |

Оценки трудоёмкости — грубые, на одного инженера, без стенда [предложение].

## 5. Почему нельзя «просто сделать BitTorrent в iroh» ради relay

[предложение]:
- **Деньги.** Relay пересылает каждый байт дважды: от раздающего и к скачивающему. Для релиза на 30 ГБ и тысячи загрузок это порядок 30 ТБ ([модель затрат](2026-11-01-deep-transport-selection.md), §3.2). Платный relay для доставки целых игр дороже любого игрового трафика, поэтому SDR этим и не занимается: Steam раздаёт игры через CDN, а SDR возит только игровой трафик.
- **Пробивка.** Главная польза iroh для доставки — пробивка NAT. Она требует relay или нашего знакомства. Для закрытых узлов в BitTorrent есть BEP 55 (у libtorrent), без relay ([интеграция BitTorrent](2026-11-01-bittorrent-integration.md), §6).
- **Зрелость.** iroh-blobs перед 1.0 обещает ломку API. Ядро iroh 1.x стабильно, но готового роя нет.

## 6. Что заложить сейчас, чтобы relay появился без переделки

Всё ниже — [предложение]. Оценка — грубая, на одного инженера.

### 6.1 Идентичность узла (≈1–2 дня)

- В сетевой роли создаётся Ed25519-ключ узла, совместимый с iroh `SecretKey`. Хранится отдельно от кошелька, в защищённом хранилище, с правилом ротации, как в [транспорте](../transport-architecture.md) («Настройка endpoint»).
- BitTorrent этот ключ не использует, но он сразу годится для EndpointId, записи pkarr, билетов relay и друзей.
- Ключ кошелька в сетевые роли не передаётся. Связь «аккаунт ↔ ключ узла» — открытый вопрос §13.1 глубокой проверки (friend code или запись в TON).

### 6.2 IPC, не зависящий от транспорта (≈2–3 дня)

- Интерфейс между основным процессом и ролью `net` описывать как «получить объект по BLAKE3 (+ диапазоны), раздавать объект, состояние, лимиты», а не как «торрент по infohash».
- `infohash` остаётся внутренней деталью драйвера BitTorrent. Тогда второй драйвер (iroh) добавляется рядом без смены IPC и интерфейса.

### 6.3 Адресация содержимого (≈0,5 дня документации)

- Главный адрес содержимого — BLAKE3: `manifestHash` и `blake3` каждого пака. Так уже записано в [плане MVP](../mvp-plan.md).
- `infohash` в `Publish { manifestHash, infohash }` ([контракты MVP](../mvp-contracts.md)) — только указатель для поиска в DHT, не источник истины.
- Хеш iroh-blobs совпадает с BLAKE3 пака [проверить вектором]. Поэтому будущий драйвер iroh найдёт объекты по уже опубликованным хешам, без новой транзакции.
- Решение владельца: оставить поле `infohash` до mainnet (дешевле для MVP) или вычислять указатель из `manifestHash`.

### 6.4 Место relay-роли (≈1–2 дня проектирования, код позже)

- Отдельная роль-процесс `dodged.exe --role=relay` в AppContainer:
  - без файлов игр и ключей кошелька;
  - со своими лимитами канала;
  - включается только у узла с публичным адресом;
  - внутри — встроенный `iroh_relay::server::Server`.
- Игровой трафик — отдельная роль `--role=p2p` с iroh endpoint, не роль `net`: разные приоритеты, задержка против объёма.
- Открытая задача — TLS для relay без домена. Варианты: ACME для IP-сертификатов, своя проверка сертификата по ключу узла через `ca_tls_config` [не проверено] или домен у добровольца.

### 6.5 Порты и брандмауэр (≈0,5 дня документации)

Сразу заложить в установщик правило входящих UDP для `dodged.exe`. Тогда и порт BitTorrent (uTP), и будущий порт QUIC iroh закрываются одним правилом на программу. Номера портов — разные.

### После MVP (грубо 6–10 недель)

- Роль `relay`: каталог relay в DHT, выбор по RTT, `AccessControl` с билетами, поклиентский учёт байт — 3–5 недель.
- Роль `p2p`: iroh endpoint, режим «скрыть IP», стенд задержек через TCP-relay — 2–3 недели.
- Адаптер `MultiplayerPeer` для Godot — 4–6 недель (отдельно, по [мультиплееру](../multiplayer-architecture.md)).
- Оплата relay — по [network-payments](../network-payments.md) и [proof-of-delivery](../proof-of-delivery.md), уже отдельной задачей.

## 7. Риски

- Добровольный relay видит IP обеих сторон и сам открыт для DDoS. Обещать «как SDR» нельзя.
- Relay iroh работает по TCP. Для шутеров это может оказаться неприемлемо, и тогда понадобится свой UDP-путь через `unstable-custom-transports` (API вне semver) [не проверено].
- Без домена у relay-узлов неясен TLS [не проверено].
- `iroh-gossip` и `iroh-mainline-address-lookup` — версии 0.x.
- `iroh-blobs` до 1.0 нестабилен — это ещё одна причина не брать его в MVP.
- Активный документ [transport-architecture.md](../transport-architecture.md) назван «P2P-сеть на iroh», а в его разделах описана доставка через iroh, хотя действующее решение — BitTorrent. Это несоответствие стоит устранить отдельной задачей с согласия владельца. Здесь не исправлялось.

## 8. Вопросы владельцу

1. Принять вариант (в): BitTorrent для объёмной раздачи надолго, iroh — для relay, игр и друзей?
2. Должен ли будущий платный relay возить скачивание игр (дорого), или только игровой трафик, сигналинг и мелкие объекты?
3. Режим «скрыть IP»: допустимо ли, что IP обеих сторон видит relay — другой игрок или узел-доброволец? Или нужна схема из двух хопов (дороже, дольше)?
4. Кто может быть relay: любой узел с публичным IP? Тогда как решать TLS: IP-сертификат, проверка по ключу узла или домен?
5. Создавать ли постоянный ключ узла уже в MVP (§6.1)? Связываемость: ключ живёт дольше IP, нужна ротация.
6. Поле `infohash` в контракте: оставить как указатель или до mainnet оставить только BLAKE3?
7. Соглашаетесь ли с тем, что выбор маршрута по пингу и защита от DDoS будут слабее Steam, потому что магистрали нет?

## 9. Что проверено и что нет

Проверено сегодня (2026-11-02):
- версии, даты и лицензии crates (crates.io API);
- теги iroh и iroh-blobs (GitHub API);
- README iroh-blobs и iroh-relay;
- FAQ iroh («9 out of 10»);
- методы `iroh::endpoint::Builder` 1.4.1 и модуль `iroh_relay::server` 1.4.1 на docs.rs;
- CI iroh для Windows;
- страницы Steamworks SDR, ISteamNetworkingSockets и ISteamNetworkingUtils, README GameNetworkingSockets;
- точки подмены транспорта в форке librqbit (`stream_connect.rs`, `listen.rs`, `peer_connection.rs`).

Взято из отчётов 1 ноября без повторного чтения исходников:
- поведение downloader iroh-blobs и FsStore;
- `AccessControl`, отсутствие счётчика байт;
- QNT без relay;
- параметры n0-mainline.

Не проверено, нужен стенд или чтение исходников:
- утечки адресов при `clear_ip_transports()`;
- задержки игрового трафика через TCP-relay;
- TLS relay без домена;
- совпадение хеша iroh-blobs с BLAKE3 пака на векторе;
- подмена транспорта в libtorrent;
- доля прямых соединений у нашей аудитории;
- поведение пробивки на Windows.
