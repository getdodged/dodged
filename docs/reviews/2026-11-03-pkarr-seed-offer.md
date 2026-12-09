# Bounded pkarr и SeedOffer — 3 ноября 2026 года

В `dodged-net::discovery` добавлен переиспользуемый wire-срез для двух
N2-сценариев.

- `SignedNodeRecord::encode_pkarr`/`decode_pkarr` кодируют подписанную запись
  EndpointId с пределом 1200 байт, проверкой подписи и срока `valid_until`.
- `SeedOffer` теперь подписывает хеш объекта, размер, publisher, время выдачи,
  срок действия и видимость (`Public` или `DirectOnly`). TTL ограничен 15
  минутами, encoded offer — 768 байт.
- `SeedOffer::encode_for_request` сохраняет правило отсутствия amplification:
  ответ не может быть длиннее ограниченного запроса.
- `SeedOfferGate::decide_at` проверяет локальное одобрение main, publisher,
  подпись и срок. DirectOnly offer не предназначен для DHT/PEX.

Срез остаётся backend-agnostic: он не запускает DHT и не открывает relay.
Реальный pkarr/Mainline wire и closed↔closed NAT acceptance остаются задачами
стенда.

После подключения N6 update wiring общий крейт проходит `cargo test
-p dodged-net --lib` — **58/58**; discovery-тесты включают pkarr
round-trip, TTL/подпись SeedOffer, anti-amplification и порядок local approval.
