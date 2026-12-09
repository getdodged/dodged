# Итоговая интеграционная проверка DODGED Network

Дата: 03.11.2026  
Область: сетевой слой, launcher UI, TON activity accounting, AppContainer boundary

## Что вошло

- lifecycle роли `net`: запуск, невидимый режим для скачивания, public mode с реальным endpoint identity, отмена и остановка загрузок, bounded bootstrap IPv4/IPv6;
- PackStore/PackSwarm, live progress, delivery observations и `DeliveryCtlSession`;
- opt-in relay-пул через `DODGED_RELAY_URLS`; iroh public defaults не используются;
- hard direct-IP barrier для pack-range и iroh-blobs, включая ожидание прямого пути до 10 секунд и закрытие при миграции на relay;
- signed network manifest в native boundary и UI-поток каталог → проверка → загрузка → прогресс/отмена/готовая библиотека;
- typed activity funding/reserve/commit/release и digest-bound replay в Rust/Tolk accounting boundary;
- dedicated `dodged_net_role.exe`, AppX staging, managed roots и ACL-план.

## Проверки

| Проверка | Результат |
|---|---:|
| `cargo test --workspace --quiet` | зелёный: dodged 7 (+1 ignored), core 31, IPC 8, net 69, roles 3, TON 14 (+1 ignored), остальные targets без падений |
| `cargo fmt --all -- --check` | зелёный |
| `cargo build -p dodged --bin dodged_net_role --release` | зелёный |
| `cargo run -p dodged-roles --example net_role_harness --quiet` | `net role IPC/restart harness: PASS` |
| `npm test --silent` в `contracts` | 36/36 |
| `npm run build` в launcher | зелёный, 2092 модуля |
| `npm run test:ui` | 27/27 |
| `python -I tools/check_docs.py` | 124 документов, 1027 локальных ссылок, UTF-8 OK, `original_spec` unchanged |
| AppX dry-run + ACL-план | зелёный; реальный ACL без Package SID корректно отклонён |
| межмашинный Netcup PackSwarm smoke | `remote_fetch=ok`, 2 097 883 байта, 1 direct provider, полное совпадение fixture |

## Оставшиеся внешние gate

Они не подменяются unit-тестами: LAN throughput со вторым Windows-ПК, NAT-матрица и IPv6-only acceptance, фактический Windows AppContainer после подписанной установки, внешний DHT/bootstrap snapshot и relay-path packet capture. TON reward controller и payout остаются disabled-by-default до отдельного TL-B/cell parity и on-chain adapter аудита; wallet/RPC не добавлены в сетевую роль.
