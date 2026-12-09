# Порядок привязки DeliveryCtl

Дата: 3 ноября 2026 года

`DeliveryCtlProtocol` теперь отклоняет `ObservationBatch`, если сессия прошла только `Hello → Open`, но ещё не получила `Accept`. Это связывает каждое наблюдение с approved `binding_id` и не позволяет отправить локальное evidence до согласования контекста доставки.

`DeliveryObservationBatch` также требует ненулевой sequence. Replay с тем же sequence и тем же содержимым остаётся идемпотентным, а изменённое содержимое с повторным sequence отклоняется существующим cursor.

Проверка: `cargo test -p dodged-net --lib delivery_ctl --quiet` — **3/3**. Это протокольная гарантия порядка сообщений; она не превращает observation в независимое доказательство физического трафика и не включает onchain payout.

