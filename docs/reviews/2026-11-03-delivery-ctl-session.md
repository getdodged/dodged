# Сессионная оркестрация delivery control — 3 ноября 2026

## Что изменено

В `dodged-net` добавлен `DeliveryCtlSession` как явная граница управления одной доставкой. Сессия выполняет `Hello → Open`, затем позволяет отправить `Accept`, bounded `ObservationBatch`, монотонный `Checkpoint` и `Close`. Каждый ответ проверяется по типу и sequence; после `Close` дальнейшие операции отклоняются до отправки в сеть.

Состояние `DeliveryCtlProtocol` теперь создаётся отдельно для каждого QUIC-соединения. Ранее cursor `delivery_id`, binding, checkpoint и replay-наблюдения жили в общем объекте протокола и могли смешивать две независимые доставки от разных пиров. Теперь `Hello`, Open/Accept-переходы, checkpoint cursor, observation cursor и закрытие принадлежат одной сессии соединения.

Срез не передаёт wallet key, grant, подпись, сумму выплаты или команду mint/payout. `Close` и checkpoint остаются metadata и не являются платёжным ваучером. Независимое доказательство того, что байты физически прошли по сети, по-прежнему не появляется из этого протокола.

## Проверки

- `cargo fmt --all -- --check` — зелёный.
- `cargo test -p dodged-net --lib delivery_ctl --quiet` — **3/3**.
- Новый loopback-тест открывает две независимые сессии на двух QUIC-соединениях, подтверждает `Accept → Checkpoint → Close` и проверяет отказ после закрытия.
- Тест также ловит регрессию общей state: вторая доставка использует другой `delivery_id` и обязана пройти независимо от первой.

## Границы

`DeliveryCtlSession` пока не вызывается автоматически из каждого `PackSwarmDownloader`: net-role продолжает отправлять локальные observations в IPC, а конкретный peer ctl-сеанс должен быть связан с approved delivery context в main. Это следующий интеграционный шаг. Rust↔TON TL-B/cell parity, funding, onchain claim и LAN/NAT acceptance остаются открытыми.
