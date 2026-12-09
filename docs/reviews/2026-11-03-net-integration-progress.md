# Интеграционный срез DODGED net — 3 ноября 2026

Это промежуточный отчёт кодовой реализации. N0 формально не закрыт: внешние замеры LAN/NAT, запуск упакованного AppContainer и проверка Windows-диска ещё не выполнены.

## Что вошло

- `PackBlobStore` подключает `PackStore` к vendored `iroh-blobs 0.104.0` в режиме только чтения. Для полного `ExportBao` создаётся атомарный `.obao` sidecar; исходный `.pack` не дублируется.
- Один production Router роли `net` принимает `dodged/pack-range/1`, `dodged/delivery-ctl/1` и `iroh-blobs` ALPN. Relay-транспорт и address lookup у файловой роли выключены.
- Delivery-ctl имеет bounded postcard frames, монотонный cursor, идемпотентный replay и передаёт `DeliveryObservationBatch` в typed IPC.
- `DeliveryLedgerJournal` записывает принятые пачки с `sync_all` и при восстановлении отбрасывает только оборванный хвост журнала.
- Discovery получил bounded UDP Mainline BEP5/BEP32 adapter с `values`/`values6`, таймаутом и dual-stack gate.
- Для Windows добавлены явный `AppContainerRequired` режим supervisor и AppX manifest. Распакованный NSIS-режим остаётся Job Object-режимом и не выдаётся за AppContainer.
- В `dodged-ton` закреплён ABI-кандидат `ActivityReceipt`, `RevenueShare` и bounded `ActivityClaimBatch`; Tolk-контроллер получил bounded replay по `(receiptAddress, queryId)` и типизированный envelope claims. On-chain выплаты пока выключены.
- IPC-загрузка подключена к роли `net` и launcher UI: bounded `DownloadSpec`/`CancelDownload`, события состояния и экран «Загрузки» используют тот же `PackSwarmDownloader`.
- Добавлен reusable reverse Get: автор открывает исходящее соединение, получатель выполняет `execute_get`, provider прекращается при потере direct IP path.

## Числа

| Область | Результат |
| --- | ---: |
| `cargo test -p dodged-net --lib` | 64/64 |
| `cargo test -p dodged-core` | 31/31 |
| `cargo test -p dodged-ipc` | 8/8 |
| `cargo test -p dodged-roles` | 3/3 |
| `cargo test -p dodged-ton` | 12 unit + parity/reads |
| launcher (`dodged`) | 13 passed, 1 ignored |
| `npm test` в `contracts` | 36/36 |
| `npm run build` в `launcher` | зелёный |
| `python -I tools/check_docs.py` | 117 документов, 1027 локальных ссылок |

## Границы

Unit и loopback тесты доказывают формат, границы и локальное поведение. Они не доказывают независимость участников, физический путь payload через NAT/relay или корректность будущего TON-контракта. Для этого нужны второй ПК, packaged Windows acceptance и отдельный контрактный этап.

