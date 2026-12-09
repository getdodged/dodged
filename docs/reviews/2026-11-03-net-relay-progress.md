# Промежуточный срез R: relay policy

Дата: 03.11.2026

Это не закрывающий отчёт R. Добавлена чистая policy-модель; запуск `iroh_relay::server::Server`, TLS verifier и acceptance через реальный relay требуют отдельного окружения.

## Реализовано

- `RelayPinSet` проверяет relay ID, точный URL, срок действия и BLAKE3 pin от SPKI DER.
- `PowTicket` использует домен `dodged/v1/relay-pow`, relay ID, UTC day и nonce; есть детерминированные `mine_pow`/`verify_pow`.
- `RelayPolicy` ограничивает relay долей общей отдачи узла, скоростью клиента, суточной квотой клиента и квотой IPv4 `/24` или IPv6 `/56`.
- `TrafficClass::Pack` всегда отклоняется, поэтому файловый payload не проходит через relay policy.
- Состояние `Active`/`Draining`/`Stopped` разделяет новые подключения и уже принятые игровые сессии; draining допускает существующий поток до deadline.

## Проверки

- Проверка pin URL/сертификата/expiry.
- Детерминированный PoW difficulty 8 и привязка к дню.
- Запрет pack-data, client rate/quota и subnet accounting.
- Draining deadline и переход в stopped.
- Общий `cargo test -p dodged-net --lib`: 35 тестов в текущем дереве; relay tests проходят.

## Остаётся

- Подключить policy к `iroh_relay::server::Server` и `CaTlsConfig::custom_server_cert_verifier`.
- Проверить `relay_tls_pinned_by_node_key`, `pow_ticket_required`, `relay_limits`, `relay_draining`, `relay_no_pack_data` на реальном соединении.
- Снять latency при потерях 0/1/3% и проверить, что квоты переживают перезапуск роли.
