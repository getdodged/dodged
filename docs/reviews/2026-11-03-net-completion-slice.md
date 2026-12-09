# Сетевой срез: verified Observe в rarest-first

Дата: 03.11.2026  
Область: `dodged-net`, N3 swarm поверх direct-only PackRange.

`PackSwarmDownloader` больше не передаёт планировщику пустую availability-матрицу. Перед выбором pieces он параллельно запрашивает у каждого кандидата `iroh-blobs::Observe` по отдельному metadata-соединению, ждёт тот же direct-IP barrier с окном hole-punch и принимает только bitfield, который вернул peer через verified `PackBlobStore`. Диапазоны Observe (канонические чанки 1 KiB) переводятся в логические pieces scheduler; payload по-прежнему передаётся одним переиспользуемым direct-only соединением PackRange на peer.

Узлы без совместимого blobs ALPN не блокируют загрузку: их availability остаётся пустой, а deterministic rarest-first fallback продолжает использовать такой peer для payload. Relay не может добавить availability или передать pack-data: metadata-query закрывается при отсутствии direct path, а range protocol применяет собственную проверку пути.

Добавлен тест `observe_availability_uses_verified_blob_ranges` с реальным Router, `DirectBlobsProtocol` и полным PackStore: обе 64-KiB pieces отмечаются за конкретным EndpointId. Существующие тесты двух providers и resume также проходят.

Проверки:

- `cargo test -p dodged-net --lib pack_swarm --quiet` — 3/3;
- `cargo test -p dodged-net --lib --quiet` — 72/72;
- `cargo fmt --all -- --check` — зелёный.

Стенды LAN/NAT/IPv6/AppContainer не запускались и не входят в это утверждение. Они остаются внешними воротами N0/N6.
