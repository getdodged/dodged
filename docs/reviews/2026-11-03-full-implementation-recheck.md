# Полная повторная проверка реализации

Дата: 03.11.2026

После N1 recovery, N3/N4 swarm/serve, N5 UI/runtime, TON, launcher и simplification-срезов выполнен последовательный прогон без параллельных cargo-задач.

Проверки:

- `cargo fmt --all -- --check` — зелёный;
- `cargo test --workspace --quiet` — зелёный: **163 passed, 0 failed, 2 ignored**; после N1/N3/N4 добавлений `dodged-net` содержит 83 теста, `dodged-core` 31, IPC 8, роли 3, `dodged-ton` 13 passed + 1 ignored, остальные crates без тестов;
- `cargo build -p dodged --bin dodged_net_role --release --quiet` — зелёный;
- `cargo run -p dodged-roles --example net_role_harness --quiet` — `PASS`;
- `npm test --silent` в `contracts` — 37/37;
- `npm run build` в `launcher` — зелёный, 2092 Vite-модуля;
- `npm run test:ui` — **28/28**;
- targeted N1 PackStore — 8/8;
- targeted N3/N4: swarm-фильтр 14/14 (11 swarm + 3 совпадения `pack_swarm`), точные serve-тесты 7/7, расширенный serve-фильтр 13/13;
- targeted N5 `sharing_commands` — 4/4;
- AppX dry-run с ACL-планом — зелёный, подпись намеренно не выполнялась;
- `python -I tools/check_docs.py` — **140 документов, 1027 локальных ссылок**, UTF-8 headings/fences OK;
- После проверок `cargo clean` в `store/launcher` удалил **19 121 файл / 16,2 GiB**; `launcher/target` отсутствует, свободно на C: **184 140 890 112 байт**.

В коде подтверждены signed-manifest boundary launcher, verified `iroh-blobs::Observe` для rarest-first, direct-only barrier для metadata и payload, policyHash binding в ActivityClaim и упрощение без изменения wire bytes. Срезы простоты удалили механические копирования, однофункциональные обёртки и недостижимую ветку, но не меняли публичные протоколы.

Открытыми остаются внешние проверки: LAN/IPv6/NAT и throughput N0/N6, реальный Windows AppContainer с Package SID, внешний DHT snapshot, Rust↔TON cell parity и включение mint/transfer reward adapter. Эти ограничения не маскируются unit-тестами.
