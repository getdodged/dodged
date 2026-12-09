# Повторная проверка iroh API и сетевого среза

Дата: 03.11.2026  
Область: `iroh 1.4.1`, vendored `iroh-blobs 0.104.0`, сетевой worker и совместимостный blobs bridge.

После ревизии API добавлены два небольших среза без изменения формата манифеста, ActivityReceipt или onchain ABI:

- `PortmapperConfig` задаётся явно в Windows `net` и headless Linux peer. По умолчанию сохранено поведение iroh `Enabled`; `DODGED_PORTMAPPER=disabled|off|0` отключает UPnP/PCP/NAT-PMP gateway probing для приватных сетей. Результат port mapping не считается proof и не попадает в reward accounting.
- `iroh-blobs::Observe` подключён к `PackBlobStore`. Bitfield строится из verified ranges, канонический размер чанка Observe — 1 KiB; transport/outboard DODGED остаётся на группах 16 KiB. Интеграционный тест подтверждает, что неподтверждённая группа не объявляется доступной.

Upstream `api::downloader::Downloader` с `ConnectionPool`, `SplitStrategy` и progress оставлен кандидатом для отдельного адаптера. Его нельзя подставить вместо `PackSwarmDownloader` до появления hooks для direct-only payload, quota и activity attribution. `unstable-net-report` также оставлен диагностическим флагом, чтобы не добавлять relay probes в production worker без отдельной privacy-политики.

Проверки:

- `cargo test --workspace --quiet` — зелёный: `dodged-net` 71 тест, остальные workspace targets также зелёные;
- `cargo fmt --all -- --check` — зелёный;
- `cargo build -p dodged --bin dodged_net_role --release --quiet` — зелёный;
- `cargo run -p dodged-roles --example net_role_harness --quiet` — `PASS`;
- `npm test --silent` в `contracts` — 36/36;
- `npm run build` в `launcher` — 2092 Vite modules;
- `npm run test:ui` — 27/27;
- AppX dry-run с ACL-планом — зелёный;
- `python -I tools/check_docs.py` — 129 документов, 1027 локальных ссылок, `original_spec=unchanged`.
- после проверок выполнен `cargo clean`: удалено 87 264 файла и 90,97 GiB из `launcher/target`; исходники не затронуты, свободное место на `C:` выросло до 171,25 GiB.

N0 по-прежнему не закрыт: нужны независимые LAN/NAT/IPv6 и Windows AppContainer прогоны, а также throughput/CPU/RSS измерения на большом объёме. Netcup подтверждает межмашинный direct smoke, но не заменяет эту матрицу.
