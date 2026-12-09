# Аудит discovery и relay

Дата: 03.11.2026  
Область: `dodged-net`, N2 и relay boundary

## Исправления

- `MainlineUdpClient` теперь принимает ответ только от того `SocketAddr`, куда был отправлен запрос. Одного совпадения transaction id недостаточно: пакет с другого источника игнорируется до таймаута.
- `net_role` использует только явно заданный `DODGED_RELAY_URLS`; пустая переменная оставляет `RelayMode::Disabled`. Public iroh relay defaults не включаются автоматически.
- Добавлен `DirectBlobsProtocol`. Совместимый iroh-blobs ALPN проверяет выбранный IP-путь до обработки и наблюдает `path_events`; миграция на relay закрывает соединение. Это закрывает payload boundary для стандартного blobs-пути, который раньше обходил `PackRangeProtocol`.
- Для relay-assisted setup добавлен общий `wait_for_direct_path` с окном 10 секунд. Range и blobs сначала ждут hole-punch, затем начинают payload; если IP-путь не появился, соединение закрывается.
- Typed `BootstrapNode` по-прежнему ограничен 64 записями, проверяет endpoint id, порт, IP и удаляет старый снимок до установки нового. Mainline backend требует IPv4 и IPv6 одновременно, а wire-запросы запрашивают `values` и `values6`.

## Проверки

- `cargo test -p dodged-net --lib discovery --quiet` — 12/12.
- `cargo test -p dodged-net --lib --quiet` — 69/69 после изменений.
- Добавлен тест `mainline_udp_rejects_matching_transaction_from_wrong_source`.

Реальный внешний relay и NAT-переход не имитируются unit-тестом. Для них остаётся acceptance gate N0/N6; кодовая граница теперь закрыта для direct-only payload на обоих поддерживаемых ALPN.
