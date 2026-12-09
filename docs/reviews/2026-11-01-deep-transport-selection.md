# DODGED: выбор сетевой технологии доставки игр, обновлений и социального слоя

Независимый отчёт агента, 2026-11-01; решение владельцем ещё не утверждено.

Область: только выбор транспортного стека (технология/библиотеки/инфраструктура). Протокол доставки поверх транспорта (chunking, планировщик, обновления), экономика наград, контракты и TON-клиент разбираются другими проверками и здесь затронуты только как пересечения. Сетевой код в проекте отсутствует ([аудит сети](2026-11-01-network-audit.md):20); стенды не запускались, сторонние бинарники не скачивались. Все сведения об upstream получены 2026-11-01 из crates.io API, GitHub API/README и официальных страниц, если не указано иное.

## 1. Краткий вывод

1. **Рекомендация: гибрид «iroh + iroh-blobs + iroh-gossip» для P2P/управления/социального слоя плюс HTTPS-источник тех же content-addressed объектов** на двух seed-серверах (и, по желанию, на хранилище с нулевым egress). HTTPS — ещё один неавторитетный `SourceHint`, bytes проверяются тем же BLAKE3; он закрывает cold start, UDP-блок, корпоративные сети и пики релиза без расхода relay.
2. **Второе место: BitTorrent v2 через libtorrent-rasterbar 2.1 (bulk) + iroh (social/control)**. Зрелее всего по bulk, LEDBAT/uTP, DHT, web seeds (BEP 19) и holepunch (BEP 55), но два стека, C++/Boost FFI без поддерживаемого Rust-биндинга, SHA-256 вместо BLAKE3, публичная видимость «IP ↔ игра» в DHT.
3. librqbit как основной транспорт не подходит: нет BitTorrent v2, web seeds, BEP 55, MSE; один основной автор. rust-libp2p, хранилище TON, Hypercore — хуже по объёму своей разработки или интеграции.
4. Главные риски выбранного варианта: iroh-blobs ещё до 1.0 (README прямо не считает main production-качеством, 28.10.2026 объявлена серия «canary» с ломающими API-изменениями), в iroh/QUIC нет LEDBAT-подобного фонового CC, глобальный discovery iroh экспериментален и требует сервиса «адрес → EndpointId», что конфликтует с запретом операторского каталога.
5. Матрица (взвешенно, из 5): HTTPS+iroh **4,06**; iroh 3,65; HTTPS-только 3,65 (но не решает децентрализацию); HTTPS+libtorrent v2+iroh 3,45; libtorrent 3,39; libp2p 3,26; librqbit 2,81; Hypercore 2,65; хранилище TON 1,90.
6. Решение условно: оно подтверждается или переворачивается стендом §5 (30 GiB с 2 seeds + peers, kill -9, CGNAT, UDP-блок, задержка игры при раздаче). Уверенность в рекомендации — средняя-высокая; в фактах — высокая.

## 2. Матрица и находки

### 2.1. Матрица решений

Шкала 0–5 (5 — лучше). Вес — в скобках, сумма весов 31. Оценки — суждение автора по фактам §2.2/§4, не измерения.

| Критерий (вес) | iroh | librqbit | libtorrent | libp2p | Хранилище TON | Hypercore | HTTPS | **HTTPS+iroh** | HTTPS+lt v2+iroh |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Зрелость/безопасность (3) | 3 | 2 | 5 | 4 | 2 | 3 | 5 | **4** | 4 |
| Rust/Tauri/Windows (3) | 5 | 5 | 2 | 4 | 1 | 1 | 5 | **5** | 2 |
| NAT/CGNAT/UDP-блок (3) | 4 | 2 | 3 | 3 | 1 | 4 | 5 | **5** | 4 |
| Скорость/докачка 30–50 GB (3) | 3 | 4 | 5 | 2 | 2 | 2 | 5 | **4** | 5 |
| BLAKE3/8 MiB/дедуп релизов (2) | 5 | 1 | 2 | 4 | 1 | 1 | 4 | **5** | 2 |
| Фоновая CC при игре (2) | 2 | 3 | 5 | 2 | 2 | 2 | 3 | **3** | 5 |
| Discovery без оператора (2) | 2 | 5 | 5 | 4 | 4 | 4 | 0 | **3** | 5 |
| Приватность (2) | 4 | 1 | 1 | 2 | 2 | 2 | 3 | **4** | 2 |
| Расширяемость, учёт байт (2) | 5 | 2 | 4 | 5 | 2 | 3 | 2 | **5** | 4 |
| Социальный слой (2) | 4 | 0 | 1 | 5 | 1 | 4 | 0 | **4** | 4 |
| Затраты оператора (2) | 3 | 4 | 4 | 3 | 3 | 4 | 2 | **4** | 4 |
| ISP/репутация (1) | 4 | 2 | 2 | 4 | 3 | 4 | 5 | **4** | 2 |
| Стабильность API/апгрейд (2) | 3 | 3 | 4 | 3 | 2 | 2 | 5 | **3** | 3 |
| Объём своей разработки (2) | 4 | 4 | 3 | 1 | 2 | 2 | 5 | **3** | 1 |
| **Итог /5** | 3,65 | 2,81 | 3,39 | 3,26 | 1,90 | 2,65 | 3,65 | **4,06** | 3,45 |

HTTPS-только набирает много за счёт простоты, но имеет 0 по discovery без оператора и не даёт P2P/социального слоя; это базовая линия, а не кандидат на «децентрализованный магазин».

### 2.2. Находки

| ID | Сер. | Источник (URL, дата просмотра 2026-11-01, если не указано) | Суть | Рекомендация | Увер. |
| --- | --- | --- | --- | --- | --- |
| T1 | P1 | [iroh-blobs README](https://github.com/n0-computer/iroh-blobs); [блог canary, 28.10.2026](https://www.iroh.computer/blog/iroh-blobs-canary-series); [CHANGELOG](https://raw.githubusercontent.com/n0-computer/iroh-blobs/main/CHANGELOG.md) | README: «not yet considered production quality… use 0.35». 0.104.0 (28.10.2026) — «последний релиз перед крупными API-изменениями к 1.0». В 0.104 исправлены DoS через чтение HashSeq целиком в память (#275), «poisoned entries» FsStore, незамеченные усечённые потоки, неблокирующий shutdown store | Закрепить 0.104.x на стенд, скрыть за собственным `ObjectSource`-адаптером; не принимать от недоверенных пиров запросы HashSeq/коллекций без лимитов; заложить миграцию на blobs 1.0 и проверку формата FsStore | Высокая |
| T2 | P1 | [iroh security advisories](https://github.com/n0-computer/iroh/security/advisories) (опубл. 05.10.2026); [iroh v1.4.0](https://github.com/n0-computer/iroh/releases/tag/v1.4.0) | High: «crafted relay batch frame permanently blocks a client's relay-inbound traffic»; medium: panic на CustomAddr; low: ULA-адреса как внутренние. 1.4.0 обновляет rustls (RUSTSEC-2026-0346…0349), 1.4.1 — rustls-webpki | Минимум iroh/iroh-relay **1.4.1**; relay собирать из исходников закреплённого тега; cargo-audit/deny в CI; подписка на advisories | Высокая |
| T3 | P1 | crates.io API: iroh-docs 0.101.0 (15.06.2026) → `iroh-blobs ^0.103`; репозиторий 76 звёзд, push 19.08.2026 | iroh-docs несовместим по версии с blobs 0.104 (две копии blobs в графе) и развивается медленнее остальных крейтов | Не строить соцслой v1 на iroh-docs (в [transport](../transport-architecture.md):102 он «кандидат»): gossip + собственное хранилище подписанных записей; вернуться к docs после blobs 1.0 | Высокая |
| T4 | P1 | [Iroh global content discovery, 30.09.2026](https://www.iroh.computer/blog/iroh-global-content-discovery); [iroh-content-discovery](https://github.com/n0-computer/iroh-content-discovery) | Поиск владельцев blob через mainline DHT экспериментален; `announce_peer` хранит только host:port, поэтому нужен **address index service** «host:port → EndpointId», найденный по rendezvous-хешу или BEP 44-списку | Свой индекс = каталог IP↔EndpointId, что запрещено [AGENTS.md](../../AGENTS.md):15. Для v1 — подсказки релиза, seeds, peer exchange в рое и постоянный кэш пиров; глобальный DHT отложить и вынести на решение владельца (§6) | Высокая (факт), средняя (вывод) |
| T5 | P1 | [noq congestion](https://docs.rs/noq-proto/latest/noq_proto/congestion/index.html) 1.4.0; [BEP 29](https://www.bittorrent.org/beps/bep_0029.html); [MS Delivery Optimization FAQ](https://learn.microsoft.com/en-us/windows/deployment/do/waas-delivery-optimization-faq) | QUIC-стек iroh (noq) даёт Cubic, NewReno и Bbr3 («Experimental! Use at your own risk») и подключаемый `ControllerFactory`; LEDBAT нет. BitTorrent uTP — delay-based. Windows DO с 22H2 использует LEDBAT для P2P | По умолчанию: пауза/жёсткий лимит раздачи, пока запущена игра (лаунчер это знает); token bucket на provider; измерение §5 B6. LEDBAT-подобный контроллер — только после измерений | Высокая |
| T6 | P1 | [iroh-relay README](https://raw.githubusercontent.com/n0-computer/iroh/main/iroh-relay/README.md); [relays](https://docs.iroh.computer/concepts/relays) | Relay работает по HTTP(S) и переживает блок UDP, но пересылает весь поток: при seed+relay на одной машине непрямая передача тратит канал дважды (вход+выход). Публичные relay n0 «для разработки и тестов», с rate-limit | Bulk при UDP-блоке отдавать **HTTPS-range с seed** (1× канал), relay — для управления, чата, gossip и ограниченной bulk-доли. Access control relay: `everyone` + лимиты на endpoint; shared token в массовом лаунчере не секрет | Средняя-высокая |
| T7 | P2 | [Wolchok et al., WOOT 2010](https://usenix.org/legacy/event/woot10/tech/full_papers/Wolchok.pdf); [arXiv 1109.4039](https://arxiv.org/pdf/1109.4039); [BEP 27](https://www.bittorrent.org/beps/bep_0027.html) | Публичный mainline DHT позволяет краулерам связывать IP с infohash (за 16 дней — 7,9 млн IP). Private-флаг отключает DHT/PEX и требует трекеров, то есть операторского списка IP | Для BitTorrent-варианта владелец должен принять раскрытие «кто держит какую игру» либо отказаться от DHT. Это противоречит ограничениям [privacy](../privacy-and-identity.md):62 и AGENTS.md:15 | Высокая |
| T8 | P2 | [rqbit README](https://raw.githubusercontent.com/ikatson/rqbit/main/README.md); [v9.1.0, 29.10.2026](https://github.com/ikatson/rqbit/releases/tag/v9.1.0); issues [#70](https://github.com/ikatson/rqbit/issues/70), [#546](https://github.com/ikatson/rqbit/issues/546), [#500](https://github.com/ikatson/rqbit/issues/500), [#463](https://github.com/ikatson/rqbit/issues/463), [#633](https://github.com/ikatson/rqbit/issues/633) | Библиотека с DHT, PEX, multi-tracker, uTP, UPnP, fastresume и Tauri-приложением. Нет BitTorrent v2 (только исправлен приём hybrid), web seeds, BEP 55, MSE. 9.1.0 закрыл удалённые падения (вложенный bencode, ut_metadata, listener). Автор ikatson — ~1900 коммитов, следующий — 38 | Не брать основой продукта 30–50 GB без форка; можно использовать как эталон/прототип BitTorrent-v1 | Высокая |
| T9 | P2 | [libtorrent releases](https://github.com/arvidn/libtorrent/releases) (2.1.2 и 2.0.15 от 25.09.2026); [features 2.1.0](https://www.libtorrent.org/features-ref.html); `src/bt_peer_connection.cpp` (RC_2_1, `on_holepunch`); crates.io `libtorrent-sys` 1.0.0 (2022) | Зрелый эталон: v2 (BEP 52), uTP, UPnP/NAT-PMP/PCP, BEP 55, BEP 17/19 web seeds, plugin API расширений. В 2.1 webtorrent включён по умолчанию — автор сам советует отключать ради поверхности атаки. Поддерживаемого Rust-биндинга нет | Второе место. При переключении: собственный `cxx`-мост, сборка с Boost/OpenSSL в Windows-pipeline, `webtorrent=off`, только v2 | Высокая |
| T10 | P2 | [Cloudflare о троттлинге в РФ (06.2025)](https://blog.cloudflare.com/ja-jp/russian-internet-users-are-unable-to-access-the-open-internet); [FOCI 2026, Heitmann et al.](https://corpus.lantern.io/papers/2026-heitmann-russia-s-early-introduction/) | С 09.06.2025 российские ISP ограничивают соединения к Cloudflare (~16 KB); ТСПУ фильтруют QUIC по SNI (замеры 03–04.2026). Текущего статуса на ноябрь 2026 не найдено | Если аудитория включает РФ/СНГ: не делать R2/Cloudflare единственным HTTPS-источником; проверить QUIC iroh и HTTPS seeds с российских точек (§5 B9) | Средняя |
| T11 | P2 | rust-libp2p `protocols/relay/src/behaviour.rs` (master): `max_circuit_bytes: 1 << 17`, `max_circuit_duration: 2 min`; [DCUtR, IMC 2026](https://arxiv.org/abs/2604.12484) | Relay v2 по умолчанию задуман только для координации пробития (128 KiB/2 мин). DCUtR даёт ~70% ± 7,1% **условного** успеха hole punching (при успешных relay reservation и обнаружении адреса), одинаково для TCP и QUIC. Готового bulk-обмена нет (beetswap 0.5.0, 09.2025) | libp2p для bulk не выбирать: придётся писать обмен блоками и relay-инфраструктуру. Цифру 70% использовать как ориентир доли прямых соединений для любого стека | Высокая |
| T12 | P2 | [tonutils-storage README](https://raw.githubusercontent.com/xssnick/tonutils-storage/master/README.md) v1.5.5 (14.10.2026, 85 звёзд); [TON: storage provider](https://docs.ton.org/v3/guidelines/web3/ton-storage/storage-provider) | Для раздачи нужен доступный из интернета UDP-порт (проброс на роутере); есть отдельный платный tunnel mode. Части по 128 KiB, SHA-256 Merkle. Rust-библиотеки нет (Go или C++ daemon). Provider-контракты платят за доказательства **хранения**, а не за доставку | Не основной транспорт. Возможна поздняя опция «архивная оплачиваемая копия редкой игры». С [network-payments](../network-payments.md) не смешивать | Средняя |
| T13 | P3 | GitHub: hypercore v11.39.6, hyperdht v6.35.0 (10.2026); crates.io `hyperswarm` 0.1.0 (6 загрузок), `hypercore` 0.16.0 | Holepunch-стек зрелый в JS/Bare, Rust-порт без hyperswarm/hyperdht. Потребовался бы второй runtime рядом с Rust worker | Не рассматривать | Высокая |
| T14 | P2 | §3.2 | Два unmetered-сервера держат 1k × 30 GB/мес с запасом. Пик 10k × 30 GB (50% за 72 ч ≈ 4,6 Gbit/s) упирается в 2 × 1 Gbit; нужны 3 Gbit-тарифы, P2P-разгрузка или хранилище с нулевым egress | HTTPS-источник + P2P; бюджет считать по пику релиза, не по среднему | Средняя |
| T15 | P2 | Предположение (не проверено в этом проходе); [launcher](../launcher-architecture.md):35 | Входящие UDP/TCP на Windows вызывают запрос Defender Firewall. Установщик perMachine уже требует UAC | Правило брандмауэра для exe сетевого worker — в установщике; без него outbound-only (качает, но хуже раздаёт). Проверить §5 B10 | Средняя |
| T16 | P3 | [network-payments](../network-payments.md):64,210; [iroh-blobs 0.103.1: EventMask](https://raw.githubusercontent.com/n0-computer/iroh-blobs/main/CHANGELOG.md) | iroh даёт аутентифицированный EndpointId на соединение; downloader знает, какой provider отдал каждый проверенный blob — это совпадает с профилем «целый 8 MiB chunk у одного provider». Provider-хуки `EventMask` есть, но их режимы исправлены только 06.10.2026 | Учёт строить на стороне скачивающего по проверенным blob, не на хуках provider. В BitTorrent peer ID не аутентифицирован: нужно BEP 10-расширение с подписью | Средняя-высокая |
| T17 | P2 | crates.io: iroh 1.4.1 (21.10.2026, 1.0.0 — 15.06.2026), iroh-gossip 0.101.0 (15.06.2026), iroh-blobs 0.104.0 (28.10.2026), librqbit 9.1.0 (29.10.2026), libp2p 0.57.1 (15.10.2026) | Темп iroh — минорный релиз примерно раз в 2–4 недели; gossip не выпускался 4,5 месяца при iroh 1.4 | Закрепить комплект `iroh 1.4.x + blobs 0.104.x + gossip 0.101.x` одним lockfile; обновлять осознанно, со стендом миграции store | Высокая |

Пересечения с другими направлениями: D — дедуп между релизами естественен при «8 MiB chunk = blob» (iroh) и требует «chunk = отдельный файл v2-торрента» в BitTorrent; B — учёт вклада опирается на EndpointId (T16); E — не затронуто.

## 3. Обоснование и модель затрат

### 3.1. Почему HTTPS + iroh, а не чистый P2P или BitTorrent

- **Соответствие модели данных.** Наш `wireHash` — BLAKE3, а iroh-blobs передаёт объекты по BLAKE3 с проверкой диапазонов. Chunk = blob, манифест = blob, неизменённые chunks разных релизов — один объект без отдельного «роя на релиз». В BitTorrent v1 хеш SHA-1 и границы pieces не совпадают с chunks; в v2 нужны SHA-256-корни каждого chunk как отдельного файла и двойной хеш (BLAKE3 для установщика).
- **Один endpoint для файлов, управления и социального слоя.** Отдельные ALPN для availability/peer exchange, offer/payment-control, gossip-тем и прямого чата; аутентифицированный EndpointId; один набор NAT/relay, один порт, одно правило брандмауэра. BitTorrent-вариант всё равно требует второго стека для gossip/чата: BEP 44 даёт только подписанные записи до ~1000 bytes.
- **NAT.** iroh: hole punching на QUIC (noq реализует черновики QUIC multipath, QAD и QUIC NAT traversal) с откатом на relay по HTTP(S). libtorrent: UPnP/NAT-PMP/PCP и BEP 55 через uTP, но без relay. librqbit: только UPnP.
- **Чего iroh не даёт, и чем это закрывается.** (а) LEDBAT — политика «не раздавать во время игры» и лимиты; (б) глобальный discovery — релизные подсказки, seeds, peer exchange и кэш пиров; (в) зрелость blobs — HTTPS-путь как независимый рабочий маршрут доставки, если P2P-часть даст сбой. HTTPS-сервер на тех же seeds отдаёт `GET /blake3/<hex>` неизменяемых объектов (при желании с bao-outboard для проверенных range). Это не центр доверия и не каталог IP: адреса — те же `SourceHint` в утверждённом релизе.
- **Прецеденты гибридов (ориентиры, не доказательство).** Windows Delivery Optimization — HTTP-источник + peers + LEDBAT ([MS FAQ](https://learn.microsoft.com/en-us/windows/deployment/do/waas-delivery-optimization-faq)). Wargaming Game Center раздаёт обновления по torrent-протоколу и отмечает, что некоторые провайдеры блокируют BitTorrent или загрузку `.torrent` ([WGC support](https://wargaming.net/support/en/products/wgc/article/15745/), [обзор платформы](https://tech-en.netlify.app/articles/en525210); видел только в поисковой выдаче). Blizzard Downloader был BitTorrent/HTTP-гибридом с отключаемым P2P и заменён в 2013 ([wiki](https://warcraft.wiki.gg/wiki/Blizzard_Downloader); причина не подтверждена).

Предлагаемая граница: `ObjectSource` с реализациями `iroh-blobs` (`transportId=2`), `https-range` (новый номер, например 3) и зарезервированным `bittorrent-v2`. Код установки, учёта и планировщика не зависит от конкретного транспорта ([network-payments](../network-payments.md):206 это уже требует). Переключение на второе место тогда не меняет манифест, кроме дополнительных SHA-256-корней.

### 3.2. Модель затрат (порядки величин)

Допущения: игра 30 GB (10⁹), каталог 1,5 TB (50 × 30 GB), 50% месячного объёма скачивается за 72 ч после релиза, P2P-разгрузка в начале ≈ 0% (добровольная раздача, без наград).

| Сценарий | Объём/мес | Средняя полоса | Пик 72 ч |
| --- | ---: | ---: | ---: |
| 1k загрузок | 30 TB | ≈ 93 Mbit/s | ≈ 0,46 Gbit/s |
| 10k загрузок | 300 TB | ≈ 926 Mbit/s | ≈ 4,63 Gbit/s |

| Источник bytes | 1k (30 TB) | 10k (300 TB) | Замечания |
| --- | --- | --- | --- |
| 2 × Hetzner root, 1 Gbit unlimited ([Hetzner traffic](https://docs.hetzner.com/robot/general/traffic/)) | Хватает | Пик ≈ 4,6 Gbit/s > 2 Gbit/s: нужна разгрузка ≥ 57% или больше серверов | 1 Gbit/s ≈ 324 TB/мес теоретически. Цены AX в этом проходе не проверены |
| 2 × OVH Advance-1, 3 Gbps unmetered guaranteed, от £98.99/мес каждый без VAT ([OVH Advance](https://www.ovhcloud.com/en-gb/bare-metal/advance/), просмотр 29.10.2026 в предыдущем сеансе) | Хватает | ≈ 6 Gbit/s ≥ пика | Диски 2 × 960 GB NVMe: для каталога 1,5 TB нужна storage-конфигурация. Плюс плата за установку |
| Cloudflare R2 ([pricing](https://developers.cloudflare.com/r2/pricing/), обновлено 30.10.2026) | ≈ $22,5 хранение, GET в free tier | ≈ $22,5 + ≈ $10 (38,4 млн Class B) | Egress бесплатен, но T10 (РФ) и зависимость от одного провайдера |
| Backblaze B2 ([pricing](https://www.backblaze.com/cloud-storage/pricing)) | ≈ $255 egress сверх 3× | ≈ $2 955 | Бесплатно до 3× хранимого, далее $0,01/GB. Хранение не учтено |
| Метрированный CDN ~$0,085–0,09/GB (по стороннему обзору, не проверено) | ≈ $2 550 | ≈ $25 500 | Ориентир, почему метрированный egress не подходит |
| iroh relay на тех же машинах | Доля relay × объём × 2 канала машины | То же | Поэтому bulk при UDP-блоке — через HTTPS (T6) |

Вывод: стоимость доставки определяет пик релиза, а не технология P2P. Добровольная P2P-разгрузка снижает пиковую нагрузку на 2 сервера, но в начале она непредсказуема. Поэтому «2 unmetered seeds с HTTPS + iroh» — минимальная надёжная конфигурация; R2/B2 — дешёвый резерв, где он доступен в целевых странах.

## 4. Что проверено по первоисточникам и что выведено

**Четыре утверждения предыдущего ассистента:**

| # | Утверждение | Статус |
| --- | --- | --- |
| 1 | librqbit встраивается; DHT, PEX, несколько трекеров, resume; у rqbit есть Tauri-приложение | **Подтверждено.** README: «can be used as a library», BEP 5/11/12/14/15/29, fastresume, rate limiting, Tauri desktop. **Уточнение:** нет v2, web seeds, BEP 55, MSE (T8); на crates.io лицензия Apache-2.0 |
| 2 | В сентябре 2026 iroh показала экспериментальный content discovery через mainline DHT; нужен дополнительный сервис соответствия адреса и iroh ID | **Подтверждено.** Пост от 30.09.2026 (дата на странице): «address index service» переводит host:port → EndpointId, находится по rendezvous-хешу или BEP 44-списку; «endpoint discovery mechanism is experimental» (T4) |
| 3 | Публичный DHT + PEX позволяют пирам находить друг друга без наших трекеров; свои трекеры необязательны | **Подтверждено с оговорками.** Trackerless по BEP 5 и PEX по BEP 11 поддержаны в libtorrent и librqbit. Нужны bootstrap-узлы DHT (сторонние или наши seeds как DHT-узлы) либо кэш узлов; PEX работает только внутри уже найденного роя; private-торренты DHT/PEX отключают; IP публично связываются с infohash (T7) |
| 4 | README iroh-blobs предупреждает о production-готовности main; blobs 0.104.0 зависит от iroh 1.0.0; iroh-gossip 0.101.0 | **Подтверждено.** README: «not yet considered production quality… use 0.35»; 0.104.0 → `iroh ^1.0.0`; gossip 0.101.0 (15.06.2026) → `iroh ^1`. **Уточнение:** актуальный iroh 1.4.1; iroh-docs 0.101.0 требует blobs ^0.103 (T3) |

**Проверено по первоисточникам (2026-11-01):**
- Версии, даты и зависимости — crates.io API. Релизы и advisories iroh, коммиты iroh-blobs v0.103.0…v0.103.1 — GitHub API. CHANGELOG iroh-blobs. Блоги iroh: content discovery, canary.
- Документация iroh: relays, NAT traversal, address lookup; README iroh-relay с режимами доступа; список congestion controllers noq (docs.rs).
- rqbit README, релиз 9.1.0 и issues; libtorrent releases, features 2.1.0 и наличие `on_holepunch` в исходнике RC_2_1. BEP 52 и BEP 55. Дефолты relay v2 в исходнике rust-libp2p. README tonutils-storage.
- Цены R2, B2, Hetzner traffic; MS DO FAQ о LEDBAT.

**Только по поисковой выдаче:** IMC 2026 DCUtR (abstract), FOCI 2026 и Cloudflare о РФ, WGC и Blizzard, официальная модель хранилище TON provider.

**Выводы и предположения (не проверены):** оценки матрицы; производительность QUIC в user space на seed при 1–3 Gbit/s; доля прямых соединений iroh в нашей аудитории; поведение Defender Firewall и AV (T15); BSD-3-Clause у libtorrent (GitHub API показывает NOASSERTION); цены Hetzner AX и метрированного CDN; профиль P2P-разгрузки.

## 5. План прототипа (2–3 недели, до выбора production-стека)

Общие условия: синтетический PCK 30 GiB (половина — несжимаемые данные, половина сжимается zstd), около 3 840 chunks по 8 MiB. Два seed (VPS/dedicated 1 Gbit, разные площадки) с iroh-blobs + iroh-relay + HTTPS-сервером объектов. Клиенты Windows 11 x64 на реальных домашних сетях. Отдельный профиль `-invfresh`-типа, без пользовательского state и кошелька. Контроль диска перед каждым прогоном (≥ 120 GiB свободно), тестовые процессы закрываются после прогона. Для сравнения — та же нагрузка на эталонном C++-стенде libtorrent 2.1.x (v2-only, webtorrent off), без интеграции в лаунчер.

| ID | Сценарий | Порог pass/fail |
| --- | --- | --- |
| B1 | 30 GiB с 2 seeds на клиент 1 Gbit; затем 2 seeds + 4 и 8 peers | ≥ 80% пропускной способности узкого места (≥ 800 Mbit/s на 1 Gbit). CPU seed ≤ 50% от 6 ядер при 1 Gbit/s. RSS worker ≤ 400 MiB. 0 принятых объектов с неверным хешем |
| B2 | 20 × `kill -9` worker в случайные моменты, затем перезапуск | Ни один проверенный chunk не теряется. Повторно скачано ≤ (параллелизм × 8 MiB) на сбой. Store открывается ≤ 10 s. Нет «ready» без проверки |
| B3 | Отключение одного seed посреди загрузки, затем второго при наличии peer | Через ≤ 10 s скорость ≥ 80% остаточной ёмкости; при отсутствии источников — честное «ожидание» |
| B4 | ≥ 20 пар реальных домашних/мобильных сетей, включая CGNAT | Доля direct измерена; цель ≥ 60% пар (ориентир T11). При неудаче relay или HTTPS завершает загрузку. Relay-доля bulk ≤ 20% объёма |
| B5 | Блок всего UDP, кроме DNS (брандмауэр клиента) | Загрузка завершается через HTTPS ≥ 80% канала. Время до первого байта ≤ 5 s. Gossip и чат работают через relay |
| B6 | Раздача во время игры на канале ~100/20 Mbit/s: ping к игровому серверу | p95 RTT вырастает ≤ +15 ms, потери ≤ 0,5% при дефолтной политике. Сравнить iroh (Cubic/Bbr3 + лимит) и libtorrent uTP. Если iroh проходит только с паузой раздачи, а uTP — с раздачей, это фактор переключения |
| B7 | Сервер: 2 000 одновременных соединений на seed, 1 000 клиентов на relay | Нет OOM и паники; память seed ≤ 4 GiB; fuzz/лимиты HashSeq (T1) |
| B8 | Обновление: re-export с одним изменённым asset | Данные для направления D (байты, дедуп); для транспорта — только «chunk = blob» без повторной загрузки неизменённых |
| B9 | Если аудитория включает РФ/СНГ: 3 российских провайдера | ≥ 95% успешных сессий QUIC к seed/relay и HTTPS к seed. Иначе HTTPS-путь обязателен для этих сетей, Cloudflare не единственный источник |
| B10 | Установка с правилом брандмауэра и без него; Defender-скан сборки | Без лишних запросов брандмауэра после установки, без детекта AV. Outbound-only режим работает |
| B11 | Обновление стека: blobs 0.104 → следующий canary на копии store | Миграция или очистка store без потери установленных игр (хранение установки отдельно от store) |

**Что перевернёт решение:**
- В пользу libtorrent (второе место): провал B1, B2 или B6 у iroh-blobs после разумной настройки при прохождении у libtorrent. Срыв blobs 1.0 и постоянные ломающие изменения. Требование владельца иметь глобальный discovery среди незнакомых пиров в v1 вместе с принятием публичного DHT (T7). Фильтрация QUIC в целевых странах без обхода через HTTPS.
- В пользу «HTTPS-first, P2P опционально»: P2P-разгрузка в бете < 20%, а стоимость seeds/R2 приемлема.
- В пользу сохранения рекомендации: B1–B6 пройдены, B4 ≥ 60% direct, а HTTPS закрывает B5 и B9.

## 6. Вопросы владельцу

1. Целевые страны первого релиза, особенно РФ/СНГ? От этого зависят Cloudflare/R2 и риск фильтрации QUIC (T10).
2. Допустим ли HTTPS-источник объектов на seed-серверах (и, возможно, R2/B2) как неавторитетный `SourceHint`? Он не каталог IP и не центр доверия, но это централизованная дешёвая полоса.
3. Нужен ли в v1 поиск копий среди незнакомых пиров вне роя релиза? Если да, допустимо ли раскрытие «IP ↔ игра» в публичном DHT (T4/T7)?
4. Политика по умолчанию: раздача на паузе, пока запущена игра (рекомендуется), или с лимитом?
5. Месячный бюджет на два сервера и ожидаемые загрузки в первый год (для выбора 1 Gbit или 3 Gbit, §3.2).
6. Приемлем ли C++-компонент (libtorrent, Boost) в сборке, если стенд переключит выбор на второе место?

Связанные документы: [транспорт](../transport-architecture.md), [аудит сети](2026-11-01-network-audit.md), [оплата сети](../network-payments.md), [приватность](../privacy-and-identity.md), [лаунчер](../launcher-architecture.md), [мультиплеер](../multiplayer-architecture.md), [спецификация iroh + TON](../../Децентрализованный%20магазин%20игр%20—%20iroh.md).
