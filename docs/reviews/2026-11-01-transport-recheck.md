# Перепроверка выбора транспорта DODGED

Отчёт независимого состязательного агента, 2026-11-01. Проверялись рекомендации [архитектурного обзора](2026-11-01-deep-architecture-review.md) §4, [выбора транспорта](2026-11-01-deep-transport-selection.md) и [проекта доставки](2026-11-01-deep-delivery-design.md). Факты сверены по первоисточникам 2026-11-01. Код не менялся.

## 1. Вердикт

**Основную рекомендацию подтверждаю, но с поправками.** Сценарий: два seed-сервера и наши relay. Решение: iroh 1.4.1, свой ALPN `dodged/range/1`, HTTPS Range с seeds, iroh-gossip и подписанные записи. Ни один новый кандидат не лучше. BitTorrent v2 через libtorrent остаётся вторым местом.

В прежних отчётах пропущено четыре вещи:
1. **Поиск друга по аккаунту.** Не решено, как по адресу TON найти сетевой ключ друга, не давая сетевому worker ключ кошелька (§4.2). Без этого требование (3) не закрыто ни у iroh, ни у BitTorrent.
2. **Платный relay.** В iroh-relay 1.4.1 уже есть нужные hooks: допуск по проверенному EndpointId и Bearer-токену, учёт сессий, лимит скорости на клиента. Поштучного учёта байт в публичном API нет (§4.1).
3. **Сценарий без серверов.** Тезис «единственный вариант — BitTorrent + DHT» верен только для массовой раздачи незнакомым. Для друзей и чата BitTorrent ничего не даёт. А iroh без relay теряет hole punching (§5).
4. **IPFS выбывает окончательно.** Shipyard прекратила работу над Kubo 30.09.2026.

## 2. Новые кандидаты

Оценка 0–5 — суждение по фактам из колонки «Причина», без замеров. «Отклонён» — нарушает требования владельца.

| Кандидат (версия, дата) | Оценка | Причина |
| --- | ---: | --- |
| Veilid (veilid-core 0.5.7, 19.07.2026) | 1 | Хорош для приватности (private routes) и маленьких DHT-записей. Не рассчитан на 30–50 GB: маршруты многохоповые. Версия 0.x, в журнале UNRELEASED много breaking-изменений. Около 2,9 тыс. загрузок за 90 дней. Bootstrap по умолчанию — узлы проекта (детали не проверены). |
| WebRTC: str0m 0.24.1 (03.10.2026), webrtc-rs 0.21.1 (11.10.2026) | 2 | Нужен внешний канал сигналинга, STUN, а для строгих NAT — TURN, то есть тот же relay. str0m — sans-IO: ICE и сокеты пишем сами. Поток данных идёт по SCTP/DTLS; скорость для 50 GB не измерена. Нет ничего, чего не дал бы iroh. |
| Syncthing (2.1.7, 21.10.2026) | отклонён | Протокол синхронизирует доверенные устройства, а не публичные рои. Discovery и relay работают на серверах проекта для пользователей Syncthing. По документации relay знает IP и device ID. Библиотеки для встраивания нет. |
| Willow / Earthstar (willow25 0.7.9; iroh-willow 0.0.1, 07.02.2025) | 1 | Спецификация интересная, но реализация на Rust ранняя (720 загрузок за 90 дней), iroh-willow заброшен. Доставку файлов не решает. |
| Nostr (nostr-sdk 0.45.4, 19.09.2026) | 2 (только рандеву) | Для файлов не подходит. Публичные relay — сторонние серверы, как публичные liteservers TON. Ephemeral-события kind 20000–29999 relay хранить не обязан (NIP-01), так что годятся для presence и сигналинга. Минусы: ключ secp256k1 отдельный, политики relay чужие (лимиты, платные relay), граф общения виден без gift-wrap. Вариант только для сценария без серверов (§5). |
| Tailscale-подобные сети: DERP, tsnet, headscale (tailscale 1.104.4, 28.10.2026) | отклонён | Сервер координации хранит ключи и endpoints всех узлов, то есть это операторский каталог — нарушение требования (5). tsnet написан на Go. DERP — тот же relay, что у iroh. |
| WireGuard (boringtun 0.7.1) | отклонён | Это туннель, а не P2P-сеть: нет discovery, NAT traversal и доставки. |
| Reticulum (1.5.5, 29.09.2026) | отклонён | Python, рассчитан на низкоскоростные каналы. Rust-порт `reticulum` 0.1.0 (10.2025). |
| Yggdrasil (0.5.15, 24.10.2026) | отклонён | Нужен TUN-адаптер, а значит драйвер и права администратора на Windows. Транзит идёт через чужих публичных peers. Версия alpha 0.5. |
| IPFS: Kubo 0.43.1, Helia, rust-ipfs 0.16.0 | отклонён | Kubo 0.43 — последний релиз от Shipyard: «Our IPFS work ends on September 30, 2026». У rust-ipfs около 2,7 тыс. загрузок. Bitswap и DHT-providing для 50 GB уже отклонялись. Затронута ли Helia, не проверено. |
| p2panda (p2panda-net 0.7.1, 21.08.2026) | 3 (для социального слоя) | Новый для обзора стек поверх iroh ^1.0.3 и iroh-gossip ^0.101: discovery, gossip, local-first sync. Не замена iroh, а возможная готовая основа для социальных записей. Версия 0.x и лишний слой зависимостей — проверить на стенде, а не брать по умолчанию. |
| Freenet (freenet 0.2.153, 31.10.2026) | 0 | Релизы почти ежедневно, WASM-контракты, проект на ранней стадии. Bulk не решает. |
| Hyperswarm на Rust (0.1.0, 19.06.2026) | 0 | Шесть загрузок. Вывод прежнего обзора о Hypercore в силе. |

## 3. BitTorrent в 2026 году

- **libtorrent.** 2.1.0 вышел 09.07.2026, 2.1.1 — 10.08.2026 (исправлена SSRF: адреса от peers проверяются против локальных), 2.1.2 — 25.09.2026; ветка 2.0 жива (2.0.15). В 2.1.0 появился новый backend `pread_disk_io` (по умолчанию). WebTorrent там же **включён по умолчанию**, а release notes прямо пишут, что он «significantly widens the attack surface». Если брать libtorrent, собирать с `webtorrent=off`; в прежних отчётах этого нет. Ветка 2.1 актуальна, поддержка активная.
- **BEP 52 и BEP 55.** В индексе bittorrent.org BEP 55 (Holepunch) относится к Accepted, а BEP 52 (v2) всё ещё к Draft. Обработчик holepunch-сообщений есть в исходнике RC_2_1 (`bt_peer_connection::on_holepunch`). Статистику внедрения v2 среди клиентов и трекеров найти не удалось.
- **BitTorrent поверх QUIC.** Ни BEP, ни работы в libtorrent не найдено (поиск по индексу BEP и issues). Есть черновик «BitTorrent v3» от 04.01.2026 без поддержки мейнтейнеров; источник — форум, достоверность низкая. Транспорт по-прежнему TCP и uTP с LEDBAT.
- **Блокировки и троттлинг провайдерами.** Свежих систематических данных за 2025–2026 нет. Последние измерения старые: Glasnost 2008, M-Lab 2012, TorrentFreak о ЕС 2019. Значит, риск не измерен, а не отсутствует. Для РФ важнее QUIC, и это касается iroh: доклад FOCI 2026 (Heitmann и др.) подтверждает фильтрацию QUIC по SNI. Вторичные пересказы добавляют, что фильтр работает на всех UDP-портах и не трогает QUIC v2 (март–апрель 2026); по самой аннотации это не подтверждено. Вывод: в стенд B9 добавить прямой QUIC iroh, relay iroh по HTTPS/TCP и uTP.
- **Relay и друзья через BitTorrent — уточнение.** Своих relay у BitTorrent нет. BEP 55 лишь передаёт рандеву через peer, связанного с обоими, и трафик не ретранслирует. Чата и presence нет. Но поиск по ключу возможен: BEP 44 (mutable items до 1000 байт, `dht_put_item` в libtorrent) — это ровно тот механизм, на котором стоит pkarr. Поэтому «BitTorrent не умеет поиск друзей» неверно. Верно другое: «не умеет relay, presence в реальном времени и чат».

## 4. iroh для relay и друзей

### 4.1 Платный relay

Факты по docs.rs iroh-relay 1.4.1 (21.10.2026) и README в main:
- Trait `AccessControl`. Метод `on_connect(&ClientRequest) -> Access` вызывается до регистрации соединения. `ClientRequest::endpoint_id()` relay уже проверил: клиент доказал владение ключом. `auth_token()` берётся из `Authorization: Bearer` или из `?token=`.
- `on_disconnect(endpoint_id, connection_id)` вызывается для каждой допущенной сессии, `OnDisconnectGuard` гарантирует вызов. На этом строится учёт времени.
- `ClientRateLimit { bytes_per_second, max_burst_bytes }` задаёт лимит на клиента, `Limits` — общие лимиты. Метрики (`Metrics`, `RelayMetrics`) агрегированы по серверу. **Счётчика байт на клиента в публичном API не нашёл**: тарификация по объёму потребует обёртки или патча (не проверено в исходнике).
- Режимы конфигурации готового бинарника: `everyone`, allowlist или denylist, `shared_token` (отзыв только через перезапуск) и HTTP callout. Callout передаёт **только** `X-Iroh-Endpoint-Id`, без токена клиента. Значит, для токенов-ваучеров нужен свой бинарник на `AccessControl`. Либо внешний сервис сверяет EndpointId с оплаченным списком, например по записи в TON.
- Клиент передаёт токен через `RelayConfig::with_auth_token`. Режим только через relay — `Builder::clear_ip_transports` (IP peers не видят), обратный — `clear_relay_transports`. `add_custom_transport` позволяет добавить свой транспорт.

Вывод: отдельная разработка relay не нужна, требование (2) закрывается hooks iroh. Остаются вопросы: оплата за время или за объём, и что видит relay — IP, EndpointId и объём трафика. Учтите экономику: по документации iroh прямой путь удаётся «roughly 9 out of 10». Платный relay продаёт доступность за строгим NAT, а не основной объём трафика.

### 4.2 Как друг находит текущий адрес

- **По умолчанию (`presets::N0`)** запись pkarr публикуется на DNS-серверы n0 (`dns.iroh.link`). `PkarrPublisher` по умолчанию публикует **только URL home relay, без IP**. Документация DNS допускает production на публичных серверах, «if you find performance acceptable». Это сторонний сервер, но каталог собираем не мы.
- **pkarr через публичный mainline DHT** — отдельный crate `iroh-mainline-address-lookup` 0.6.1 (20.10.2026, opt-in). Документация всё ещё показывает `"0.4"`, то есть отстаёт. Bootstrap по умолчанию в mainline-реализациях — сторонние узлы (`router.bittorrent.com:6881`, `dht.transmissionbt.com:6881` в pubky/mainline). По блогу n0 от 30.09.2026, поиск обычно укладывается в секунду; на нашей сети не измерено. Ограничения: BEP 44 до 1000 байт, запись нужно регулярно перепубликовывать, а её содержимое видят узлы DHT, которые её хранят.
- **Обмен URL relay или адресов напрямую** (friend code, QR) работает без всяких серверов поиска, но адрес устаревает.
- **Пропуск в прежних отчётах.** Всё перечисленное ищет по EndpointId, а не по адресу TON. Владелец хочет «найти друга по аккаунту», и нужна привязка «адрес TON → публичный социальный ключ». Подписывать pkarr ключом кошелька нельзя: AGENTS запрещает передавать ключи сетевому worker. Варианты: (а) один раз записать социальный ключ в TON (AccountLibrary или профиль) — платим газ, связь публичная и навсегда; (б) friend code или QR, где лежат адрес и социальный ключ с делегированием, подписанным кошельком, — бесплатно, но без поиска по одному адресу; (в) gossip-каталог профилей — это уже каталог, который видят все.
- **Presence.** Через DHT presence грубая: перепубликация примерно раз в час, на узлах запись живёт часы (по BEP 44; для n0-mainline не проверено). Presence в реальном времени — только через установленное соединение или gossip-тему друзей. Если в DHT лежат прямые IP, любой, кто знает социальный ключ, видит IP. Без relay их не публиковать не получится.
- **Multipath и NAT.** iroh 1.0 вышел 15.06.2026, multipath на noq встроен до 1.0, в 1.4.0 добавлено обновление адресов при смене сети. Hole punching координируется через relay. iroh-gossip до сих пор 0.101.0 (15.06.2026, `iroh ^1`) — это 0.x, а не 1.0. Риск API для социального слоя выше, чем для iroh.

## 5. Сценарий без серверов оператора

| Задача | Лучшее достижимое | Честные пределы |
| --- | --- | --- |
| Первая раздача | ПК разработчика — первый сидер. Затем игроки. HTTPS Range недоступен. | Игра доступна, только пока онлайн хотя бы одна полная копия. Редкие игры исчезают. Канал разработчика — узкое место первых часов. |
| Доставка незнакомым | (а) BitTorrent v2 + публичный DHT + BEP 55 + UPnP; (б) iroh + pkarr в DHT + portmapper (UPnP, NAT-PMP, PCP) + публичные relay n0 только для координации. | (а) Связь «IP ↔ infohash игры» публична для краулеров. Bootstrap DHT держат третьи стороны. Два peers за NAT без общего peer не соединятся. (б) Документация n0 о relay: «suitable for development and testing», с лимитами, без SLA; bulk через них не пойдёт. Без relay iroh не пробивает NAT. Content discovery iroh экспериментальный. |
| Друзья, чат, presence | iroh + pkarr в mainline DHT + публичные relay n0. Запасной вариант — ephemeral-события Nostr на сторонних relay как сигналинг. | Поиск только по социальному ключу (§4.2). Нужно публиковать IP или зависеть от relay n0. Метаданные видят DHT, n0 и Nostr-relay. Строгий NAT у обоих без relay даёт отказ. |
| Оповещения о релизах | Источник истины — опрос публичных liteservers TON. Gossip только ускоряет. | Задержка равна периоду опроса. Это требование выполнимо и без серверов. |
| Платный relay | Возможен только как relay третьих лиц или добровольцев с публичным IP: iroh-relay как библиотека, с 1.0 есть свой `ServerCertVerifier`. | Нужны TLS и имя (или pinning), защита от злоупотреблений, а «без серверов» перестаёт быть правдой. |

Итог: «ноль серверов» на деле означает «ноль *наших* серверов при сторонних»: bootstrap DHT, relay n0, иногда Nostr. Это та же логика, по которой владелец уже принял публичные liteservers. При строгом запрете любых сторонних серверов работают только peers с публичным IP или UPnP. Друзья за двойным NAT друг друга не увидят. Гибрид «iroh + libtorrent» эту дыру не закрывает: bulk получает DHT и BEP 55, а у друзей и чата relay так и не появляется.

**Гибрид против одного iroh (задача 3):**
- Два UDP-сокета и два механизма NAT: UPnP-маппинги libtorrent и portmapper iroh. Уже два компонента, которые пишут файлы.
- Правило Windows Firewall одно на exe, если оба стека в одном сетевом worker. Иначе два запроса.
- Добавляется C++/Boost без поддерживаемого Rust-биндинга. Хеши SHA-256 в торренте живут рядом с BLAKE3/SHA-256 манифеста.
- Публичный DHT раскрывает «IP ↔ игра». Если его выключить и подавать peers из iroh (`add_peer`), libtorrent остаётся без NAT traversal, кроме BEP 55.
- Гибрид оправдан, только если стенд B1/B2/B6 провалит iroh или владелец выберет «ноль серверов» с массовой раздачей незнакомым.

## 6. Проверено по первоисточникам и выводы

**Проверено 2026-11-01:**
- crates.io API: iroh и iroh-relay 1.4.1 (21.10), iroh 1.0.0 (15.06), iroh-gossip 0.101.0, iroh-blobs 0.104.0 (28.10), iroh-mainline-address-lookup 0.6.1, pkarr 8.1.0, veilid-core 0.5.7, str0m 0.24.1, webrtc 0.21.1, librqbit 9.1.0, libp2p 0.57.1, rust-ipfs 0.16.0, nostr-sdk 0.45.4, willow25 0.7.9, p2panda-net 0.7.1 и его зависимости, freenet 0.2.153.
- Релизы GitHub (`gh api`): libtorrent v2.1.2 и v2.0.15 (25.09), тексты 2.1.0 и 2.1.1, Kubo 0.43.1, Syncthing 2.1.7, Yggdrasil 0.5.15, Reticulum 1.5.5, Tailscale 1.104.4. Veilid — GitLab API, 0.5.7 и README/CHANGELOG.
- docs.rs iroh-relay 1.4.1: [`AccessControl`](https://docs.rs/iroh-relay/1.4.1/iroh_relay/server/trait.AccessControl.html), [`ClientRequest`](https://docs.rs/iroh-relay/1.4.1/iroh_relay/server/struct.ClientRequest.html), [`ClientRateLimit`](https://docs.rs/iroh-relay/1.4.1/iroh_relay/server/struct.ClientRateLimit.html). Методы [`Builder`](https://docs.rs/iroh/1.4.1/iroh/endpoint/struct.Builder.html) iroh 1.4.1. [README iroh-relay](https://raw.githubusercontent.com/n0-computer/iroh/main/iroh-relay/README.md), [CHANGELOG iroh](https://raw.githubusercontent.com/n0-computer/iroh/main/CHANGELOG.md).
- docs.iroh.computer: [relays](https://docs.iroh.computer/concepts/relays), [DNS lookup](https://docs.iroh.computer/connecting/dns-address-lookup), [DHT lookup](https://docs.iroh.computer/connecting/dht-address-lookup). Блог: [iroh-blobs canary, 28.10.2026](https://www.iroh.computer/blog/iroh-blobs-canary-series).
- [Индекс BEP](https://www.bittorrent.org/beps/bep_0000.html). Исходник libtorrent RC_2_1 (`on_holepunch`, `webtorrent_*` в settings_pack). Константы bootstrap в [pubky/mainline](https://github.com/pubky/mainline).
- [Kubo v0.43 changelog](https://raw.githubusercontent.com/ipfs/kubo/master/docs/changelogs/v0.43.md), [Syncthing relaying](https://docs.syncthing.net/users/relaying.html), [NIP-01](https://raw.githubusercontent.com/nostr-protocol/nips/master/01.md), [Tailscale DERP](https://tailscale.com/kb/1232/derp-servers), [README str0m](https://raw.githubusercontent.com/algesten/str0m/main/README.md), [README p2panda](https://raw.githubusercontent.com/p2panda/p2panda/main/README.md).
- Аннотация [FOCI 2026, QUIC SNI в РФ](https://www.petsymposium.org/foci/2026/foci-2026-0010.php).

**Только по поисковой выдаче:** QUIC на всех портах и QUIC v2 в РФ (пересказ corpus.lantern.io), черновик «BitTorrent v3», отсутствие свежих данных о троттлинге BitTorrent.

**Выводы и предположения (не проверены):**
- Оценки в таблице §2.
- Скорость WebRTC и Veilid на больших объёмах.
- Отсутствие поштучного счётчика байт в iroh-relay (смотрел только публичный API).
- Срок жизни записей в n0-mainline.
- Bootstrap Veilid.
- Как именно iroh формирует SNI и попадает ли он под фильтр.

## 7. Вопросы владельцу

1. «Сервера нет вообще» — это запрет и на сторонние публичные серверы (relay n0, bootstrap DHT, Nostr-relay)? Или они допустимы по той же логике, что публичные liteservers TON? От ответа зависит, хватит ли iroh или нужен libtorrent + DHT.
2. Остаются ли два арендованных seed-сервера? Без них нет HTTPS-источника и наших relay, а первым сидером становится ПК разработчика. Сколько часов в сутки он готов быть онлайн?
3. Как искать друга «по аккаунту»: разовая запись социального ключа в TON (газ, публичная связь) или friend code / QR?
4. Можно ли публиковать IP игрока в DHT для друзей? Или presence только через relay (тогда relay обязателен)?
5. Будущий платный relay: оператор мы или третьи лица; тариф за время, подписку или объём? Тариф по объёму требует доработки iroh-relay.
6. Какие страны в приоритете (РФ, КНР)? От этого зависит обязательность стенда B9 с QUIC, HTTPS-relay и uTP.
