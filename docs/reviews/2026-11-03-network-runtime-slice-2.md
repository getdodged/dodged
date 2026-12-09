# Срез network runtime — 2

Дата: 3 ноября 2026 г.

В `dodged-net` закрыты runtime-связки, которые оставались между уже готовыми bounded-модулями:

- `DirectBlobsProtocol::with_controller` строит `iroh-blobs` provider с тем же `ServeController`, что и `pack-range`. Контроллер событий живёт вместе с Router и останавливается при shutdown, поэтому SetMode/SetLimits не оставляют старый слотный/токеновый обработчик.
- `Discovery` получил смену режима, refresh content, кэширование подписанного whoami, pkarr cache-hit и bounded PEX encode/decode. `--role=net` теперь поддерживает этот policy state: public Validate публикует только завершённые объекты, invisible не публикует записи; `ImportPartial` проверяет существующий PackStore state и отдаёт Progress/ObjectComplete вместо безусловной регистрации.
- `DeliveryCtlSession::observations_from_report` связывает `PackSwarmReport` с существующим delivery-control session: verified groups разбиваются на bounded batches и отправляются после Accept; подпись и settlement остаются в main.

Reverse Get и direct-only path policy сохранены: автор открывает исходящее соединение и запускает provider на своей стороне, получатель выполняет Get по принятому соединению; payload не отправляется через relay. PackStore resume/partial update остаются WAL- и hash-проверяемыми.

## Проверки

- `cargo test -p dodged-net --lib` — 85 passed, 0 failed.
- `cargo test -p dodged-net --lib pack_blobs::tests::remote_fetch_reads_from_packstore_actor` — 1 passed, 0 failed; проверены direct blobs provider, ServeController slot release и payload accounting.
- `cargo check -p dodged-net --lib` — passed.
- `cargo fmt --all` — passed.

Это bounded loopback/unit evidence. Внешние LAN/NAT/IPv6/DHT/throughput и AppContainer acceptance-стенды в этот срез не входят и не выдаются за доказанные.
