# Срез сетевой загрузки и UI

Дата: 3 ноября 2026 года.

Добавлен цельный путь от плана загрузки до интерфейса лаунчера. Основной процесс
передаёт сетевой роли bounded `DownloadSpec`: хэш объекта, размер, групповые
BLAKE3-хэши по 16 KiB, до 32 прямых источников и необязательный контекст
delivery-proof. Роль строит `EndpointAddr` только из типизированных IPv4/IPv6
адресов, запускает существующий `PackSwarmDownloader` и сохраняет байты через
`PackStore`.

Для UI добавлены события progress/complete/failed и очередь сетевых загрузок в
`SharingStatus`. Страница «Загрузки» показывает проверенный объём, общий размер,
число пиров и ошибку; активную загрузку можно отменить. Tauri-команды
`start_network_download` и `cancel_network_download` используют тот же IPC и не
принимают путь к файлу или ключ кошелька.

Proof-контекст остаётся отдельным слоем. После успешной докачки роль может
передать локально проверенные группы в `DeliveryObservationBatch`, разбивая их
на не более чем 256 записей. Это не подпись TON и не утверждение независимого
физического трафика: ledger main принимает наблюдения и сохраняет журнал по
своим правилам.

## Проверка

- `cargo test --manifest-path launcher/Cargo.toml -p dodged-ipc -p dodged-net -p dodged-roles --quiet` — зелёный: 8 + 55 + 3 теста;
- `cargo check --manifest-path launcher/Cargo.toml -p dodged --quiet` — зелёный;
- `npm run build` в `launcher/` — зелёный (`tsc --noEmit`, Vite, 2092 модуля);
- `cargo fmt --manifest-path launcher/Cargo.toml --all` — применён.

Стенд второго ПК, NAT, AppContainer и onchain reward execution этим срезом не
заменяются и требуют отдельных acceptance-прогонов.
