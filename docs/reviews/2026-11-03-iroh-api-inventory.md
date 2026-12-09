# Ревизия API iroh и iroh-blobs

Дата: 03.11.2026  
Закреплённые версии: `iroh 1.4.1`, vendored `iroh-blobs 0.104.0`  
Источники: [iroh 1.4.1 на docs.rs](https://docs.rs/iroh/1.4.1/), [Builder](https://docs.rs/iroh/1.4.1/iroh/endpoint/struct.Builder.html), [NetReportConfig](https://docs.rs/iroh/1.4.1/iroh/struct.NetReportConfig.html), [iroh-blobs API](https://docs.rs/iroh-blobs/0.104.0/iroh_blobs/api/blobs/), [FsStore](https://docs.rs/iroh-blobs/0.104.0/iroh_blobs/store/fs/)

## Вывод

Основной транспорт собран на правильных primitives iroh: один `Endpoint`, `Router`, `MemoryLookup`, `RelayMode::Custom`, `Connection::paths()` и `path_events()`. Замена этих частей собственными протоколами не нужна. Собственные `PackStore`, range wire и scheduler остаются оправданными границами DODGED: они связывают verified-only запись, WAL, квоты раздачи и будущую атрибуцию с игровым паком.

## Что уже используется правильно

| API iroh | Состояние DODGED | Решение |
|---|---|---|
| `Endpoint::builder(presets::Minimal)` + постоянный `SecretKey` | используется в `net_role` и headless peer | оставить; identity принадлежит net-роле и не смешивается с wallet |
| `RelayMode::Custom(RelayMap)` | добавлен через явный `DODGED_RELAY_URLS` | оставить; `RelayMode::Default` не включать, чтобы не получить неявную зависимость от публичных relay |
| `MemoryLookup` | typed bootstrap IPv4/IPv6 до 64 записей | оставить для локального снимка; внешний DHT остаётся отдельным backend |
| `Router::builder(endpoint)` | один router dispatches range, delivery-ctl и blobs | оставить; несколько endpoint на роль не нужны |
| `Connection::paths()` + `path_events()` | direct barrier для range/blobs и 10-секундное ожидание IP-пути | оставить; именно этот слой закрывает payload через relay |
| `Endpoint::bound_sockets()`, `addr()`, `remote_info()` | используются частично или доступны для будущего статуса | добавить в диагностику роли, но не включать в proof |
| iroh metrics | включены default feature `metrics` | использовать только для локальных bounded counters/UI, не для onchain доказательства |
| `EndpointHooks::after_handshake` + `Connection::alpn()` | в текущем коде не используется | подходит для раннего ALPN/path admission, но не заменяет `path_events()` watcher: путь может измениться после handshake |

## Возможности, которые нужно использовать осознанно

### Portmapper

`Builder::portmapper_config` поддерживает UPnP, NAT-PMP и PCP и по документации имеет значение `Enabled` по умолчанию. Текущий код получает это поведение косвенно через `Minimal`. Для аудита и приватности следует задать политику явно в builder: `Enabled` для public-режима и отдельный `Disabled` для режима, где пользователь запретил проброс. Результат portmapper нельзя считать доказательством фактического payload.

### Net report

`Builder::net_report_config` и `Endpoint::net_report()` доступны только через feature `unstable-net-report`. Они дают NAT-поведение, relay latency, captive portal и результат сетевых probes. В текущем `Cargo.toml` feature не включён, поэтому API не используется. Добавлять его в сетевой worker без согласованной privacy-политики не следует: отчёт может обращаться к relay probes. После появления собственного relay pool разумный вариант — включить feature только для локальной диагностики, отправляя в UI агрегированные `Reachability` и latency без публикации сырых адресов.

### Address lookup и pkarr

iroh предоставляет `PkarrPublisher`/`PkarrResolver` с generic builder для собственного HTTP relay, `DnsAddressLookup`, `MemoryLookup` и `user_data_for_address_lookup`. `N0` preset включает DNS/pkarr инфраструктуру n0, что не соответствует принятой модели без обязательного централизованного seed. Поэтому DODGED сохраняет свой signed whoami/pkarr codec и Mainline BEP5/BEP32 backend. Generic pkarr API можно рассмотреть для собственного operator pool только после отдельного решения о доверии, TTL и приватности; сейчас подключать его не нужно.

### iroh-blobs downloader

В vendored `iroh-blobs 0.104.0` уже есть `api::downloader::Downloader`: `ContentDiscovery`, `ConnectionPool`, `SplitStrategy::None/Split`, `GetMany`, `DownloadProgressItem` и повторное использование соединений. Это полезный кандидат для следующего рефакторинга scheduler. Он принимает `api::Store`, а `PackBlobStore` уже предоставляет read-only actor bridge. Однако upstream downloader сам по себе не выражает DODGED-политику direct-only payload, PackStore WAL, group-level activity observations и serving quotas. Поэтому нужно переиспользовать его connection/progress abstractions после добавления direct-path hook, а не заменять PackStore целиком.

`iroh-blobs` также уже предоставляет `Observe`/bitfield, `ExportBao`, `ExportRanges`, `GetMany` и `IROH_BLOCK_SIZE = 16 KiB`. Actor `PackBlobStore` эти операции обслуживает. В `PackSwarmDownloader` availability пока остаётся нулевой заглушкой до интеграции реального `Observe`/PEX bitfield; это отдельный следующий сетевой срез.

`FsStore` является готовым persistent store и корректно закрывается через `Store::shutdown` или `Router::shutdown`, но upstream документация предупреждает о больших задержках восстановления частично записанных blobs и возможной потере последних секунд writes. Это подтверждает решение оставить PackStore основным хранилищем игр и использовать iroh-blobs как read-only compatibility bridge.

### Relay server и services

Для отдельного этапа R существует готовый `iroh-relay` server crate. Текущий `relay.rs` DODGED должен оставаться policy layer: PoW, quotas, draining и запрет pack-data. Реализацию QUIC relay-сервера следует брать из `iroh-relay`, а policy подключать через admission/traffic hooks; самостоятельный relay wire не нужен.

`iroh-gossip` подходит для control-plane membership/PEX, но не нужен для verified pack payload и не заменяет signed manifest. `iroh-services::net_diagnostics` — отдельный crate для диагностики UDP/relay/port mapping; он не закреплён в нашем lockfile, поэтому пока оставлен как инструмент R/N6, без добавления в launcher.

## План действий

1. В следующем сетевом срезе добавить реальный `Observe`/bitfield в `PackSwarmDownloader` и передать его в `rarest_first_plan`.
2. Явно задавать `PortmapperConfig` по режиму роли и отражать только агрегированный результат в `Reachability`.
3. Оценить адаптер upstream `api::downloader::Downloader` после того, как для него появится direct-path hook; до этого custom scheduler сохраняется.
4. Включать `unstable-net-report` только отдельным флагом диагностики, не передавая сырые сетевые данные в activity proof.
5. Для этапа R использовать `iroh-relay` server и оставить DODGED policy отдельным bounded слоем.

Эти решения не меняют текущий API манифеста, ActivityReceipt или TON accounting.
