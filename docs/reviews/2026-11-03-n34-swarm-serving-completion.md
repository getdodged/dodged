# N3/N4: поведенческий срез swarm и serving

Дата: 03.11.2026  
Область: `launcher/crates/dodged-net`, только планировщик роя, здоровье пиров и контроль отдачи.

В swarm добавлены отдельные проверки `swarm_sim_5_peers`, `peer_leaves`, `corrupt_peer_banned` и `endgame_no_tail_stall`. Планировщик проверяется на пяти наборах availability с приоритетом, пропуском уже принятого куска и детерминированным rarest-first порядком. `peer_leaves` использует два direct-only провайдера: первый выключается до запроса, второй завершает загрузку. `corrupt_peer_banned` фиксирует 24-часовой бан после ошибки целостности, а `endgame_no_tail_stall` фиксирует окно дополнительных копий для короткого хвоста.

В serving добавлены `greedy_peer_limited`, `new_peer_gets_data_30s`, `rate_limit_accuracy` и `byte_accounting_sum`. Они проверяют per-peer slot cap, отсутствие голодания нового пира при свободном слоте, token-bucket с точностью на коротком измерении и сумму payload-байт только по завершённым запросам.

Проверки:

- `cargo fmt --manifest-path crates/dodged-net/Cargo.toml -- --check` — зелёный;
- `cargo test -p dodged-net --lib swarm::tests` — 14/14 (11 swarm-тестов и 3 уже существующих `pack_swarm`, совпавших с фильтром);
- `cargo test -p dodged-net --lib serve::tests` — 7/7;
- отдельный `cargo test -p dodged-net --lib serve` — 13/13, включая связанные transport/packstore проверки.

Срез не объявляет внешние ворота N3/N4 закрытыми. В нём нет LAN/NAT/relay-стенда, а `swarm_sim_5_peers` остаётся детерминированной planner-проверкой; реальная пятиузловая loopback-передача с искусственными ограничителями скорости и relay zero-payload acceptance требуют отдельного стенда. Эти ограничения явно оставлены в §14.
