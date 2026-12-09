# Срез delivery control transport — 3 ноября 2026

## Что добавлено

- В `dodged-net` добавлен отдельный ALPN `dodged/delivery-ctl/1`.
- Кадр имеет длину `u32 LE` и bounded `postcard` payload до 64 KiB.
- Поддержаны `Hello`, `Open`, `Accept`, `Checkpoint`, `Close`,
  `ObservationBatch`, `Ack` и `Reject`.
- `ObservationBatch` ограничен 256 наблюдениями; каждое наблюдение проверяет
  scope и длину группы (1…16 KiB).
- Серверный `DeliveryCtlProtocol` держит монотонный cursor для checkpoint и
  отдельный digest cursor для observation batch. Повтор того же sequence с тем
  же содержимым идемпотентен, изменение содержимого отвергается.
- Протокол подключён к одному iroh `Router` вместе с read-only pack range.
  Принятые batches проходят через bounded `tokio::mpsc` и net-role отправляет
  их дальше как типизированный `Event::DeliveryObservationBatch` в IPC.
- Добавлен чистый адаптер `observation_event`, который преобразует отчёт
  `PackSwarmReport` в IPC-событие без передачи wallet key или TON-подписи.

## Проверки

- `cargo test -p dodged-net --lib delivery_ctl` — 2/2.
- Loopback проверяет Hello/Open, доставку batch и повторную отправку того же
  sequence без второй записи в sink.
- Проверка wire bounds и монотонного cursor проходит в unit-тесте.

## Границы

Этот transport передаёт подписываемые в будущем метаданные и локальные
наблюдения, но не доказывает независимому контракту физический факт передачи
байтов. Источником verified ranges остаётся direct-only `PackRangeProtocol` и
проверка BLAKE3 в `PackSwarmDownloader`; activity signature, durable journal,
TON ABI и независимый traffic verifier остаются открытыми.

