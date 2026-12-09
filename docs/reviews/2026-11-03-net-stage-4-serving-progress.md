# Промежуточный срез N4: контроль отдачи

Дата: 03.11.2026

Это не закрывающий отчёт N4. Добавлены контроллер политики отдачи и read-only range boundary для роли `net`; собственный provider теперь применяет slot cap, pause и token-bucket, а acceptance-тесты на полном сценарии остаются открытыми.

## Реализовано

- `ServeController` ограничивает общее число одновременных запросов и число слотов одного `EndpointId`.
- Пауза раздачи отклоняет новые запросы, не прерывая уже принятые permits.
- Token-bucket ограничивает суммарную полезную отдачу в KiB/s; ноль означает отсутствие искусственного лимита.
- `ServePermit` освобождает слот при успешном завершении или аварийном закрытии и учитывает payload bytes.
- `provider_events` и `run_provider_events` дают адаптеру iroh-blobs готовый канал `EventMask::ALL_READONLY`: Push запрещён, Get/GetMany проходят через слот-контроль, `Throttle` получает общий bucket.
- Счётчики разделяют активные слоты, завершённые и оборванные запросы, отклонения и payload bytes.

## Проверки

- `enforces_global_and_per_peer_slots` — 1 слот на peer и общий cap.
- `pause_rejects_new_requests_but_keeps_accounting` — пауза и учёт завершённого запроса.
- `token_bucket_waits_for_sustained_rate` — token-bucket на длительной отдаче.
- Общий `cargo test -p dodged-net --lib`: 39 тестов, 39 зелёных.

## Что остаётся

- Подключить controller к реальному `BlobsProtocol` в `--role=net` и проверять direct-only путь на стороне отдающего узла до начала payload.
- Добавить `greedy_peer_limited`, `new_peer_gets_data_30s`, `rate_limit_accuracy`, `byte_accounting_sum` как end-to-end тесты.
- Перед закрытием N4 проверить pause во время игры и передачу накопленного transport evidence в main IPC.

## Дополнительный transport slice

Добавлен `pack_transport.rs`: собственный read-only range ALPN `dodged/pack-range/1` поверх iroh. Провайдер принимает bounded-запрос `{ObjectId, offset, length}`, ограничивает диапазон 4 MiB, читает байты только через `PackStore::read_verified_range` и проверяет direct IP path перед чтением и перед payload. Ответ содержит версию, статус и ограниченный размер; relay и неизвестные статусы не принимаются.

Проверки:

- `request_wire_is_bounded` — отвергаются нулевой и слишком большой диапазоны.
- `packstore_range_roundtrip_over_iroh` — 32 KiB диапазон проходит по loopback через iroh Router из PackStore, без FsStore-копии.
- `unverified_partial_range_is_not_served` — диапазон без подтверждённых групп не отдаётся.
- `serve_controller_pause_applies_to_range_provider` — пауза контроллера реально блокирует range provider.
- `cargo test -p dodged-net --lib pack_transport` — 4/4 зелёных.
- `cargo fmt --package dodged-net -- --check` — зелёный.

Это transport boundary для текущего собственного PackStore; `--role=net` уже поднимает этот Router после `Start` и закрывает его при `Invisible`/`Shutdown`. Нормативный `iroh-blobs api::proto` bridge через vendored `Store::from_sender` и end-to-end acceptance остаются открытыми; slice не объявляет N4 закрытым.
