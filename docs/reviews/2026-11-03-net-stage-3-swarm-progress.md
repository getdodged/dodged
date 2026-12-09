# Промежуточный срез N3: рой

Дата: 03.11.2026

Это не закрывающий отчёт N3. Транспортный baseline и политика планировщика добавлены, но acceptance на пяти разнобыстрых пирах, принудительном relay-пути и реальном повреждённом источнике ещё нужно провести отдельно.

## Реализовано

- `rarest_first_plan` строит детерминированный план по доступности куска, приоритету и пропуску уже завершённых частей.
- `endgame_extra_copies` задаёт дополнительные копии для последних восьми кусков или окна меньше `active_sources × 2`.
- `PeerHealth` после трёх обычных срывов откладывает peer на 5 минут, после ошибки целостности ставит бан на 24 часа, успешная передача сбрасывает обычные ошибки.
- `SwarmDownloader` применяет shared peer health при выборе источника и переназначает диапазон после ошибки.
- Direct-only guard остаётся обязательным перед `execute_get`; `no_data_over_relay_direct_only_boundary` фиксирует baseline без relay и проверяет завершённый payload только по выбранному IP-пути.

## Проверки

- `rarest_first_and_priority_plan_is_deterministic`.
- `endgame_and_peer_penalty_policy_match_spec`.
- `no_data_over_relay_direct_only_boundary`.
- Общий `cargo test -p dodged-net --lib`: 31 тест, 31 зелёный.

## Что остаётся

- Реальный `Observe`-bitfield от каждого peer и endgame duplicate cancellation через QUIC reset.
- `swarm_sim_5_peers` с искусственными скоростями, `peer_leaves` и `corrupt_peer_banned` на end-to-end provider.
- Acceptance с локальным iroh-relay, который доказывает ноль payload bytes через relay при смене пути.
- Настоящий no-progress timer после появления progress-aware адаптера iroh-blobs.
