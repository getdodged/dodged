# N1: vendor-форк iroh-blobs и граница PackStore

Дата: 2026-11-03

## Сделано

В `launcher/vendor/iroh-blobs/` закреплена копия исходников `iroh-blobs 0.104.0`. В форке изменены только две точки в `src/api.rs`:

- `api::ApiClient` открыт как публичный тип;
- `api::Store::from_sender` открыт для подключения собственного store-актора.

Зависимость `dodged-net` переключена на этот путь. Результат проверки:

- `cargo check --manifest-path launcher/vendor/iroh-blobs/Cargo.toml` — успешно;
- `cargo check -p dodged-net --lib` — успешно с vendor-форком.

## Реализованный bridge

`dodged-net/src/pack_blobs.rs` добавляет read-only `PackBlobStore`, совместимый с `BlobsProtocol`. Актор обслуживает `ExportBao`, `Observe`, `BlobStatus` и `ExportRanges`; команды записи намеренно не проходят в PackStore. Данные читаются из sealed `.pack` без второй копии в `FsStore`.

Для `ExportBao` `PackStore::ensure_bao_outboard` лениво строит полный pre-order Bao sidecar `.obao` во временном файле и атомарно переименовывает его. При повреждении или повторной герметизации старый sidecar удаляется. Прямой `dodged/pack-range/1` остаётся рабочей transport boundary и продолжает читать только verified-группы.

Проверки среза:

- `sealed_pack_gets_a_bao_sidecar_without_copying_data` — зелёный;
- `remote_fetch_reads_from_packstore_actor` — зелёный, loopback через `BlobsProtocol` и `remote.fetch`;
- `cargo test -p dodged-net --lib` — **51/51**.

## Открытая интеграция

`PackBlobStore` пока не подключён к production `--role=net`: роль использует прямой range Router, поэтому stage bridge нельзя считать полностью закрытым до wiring и проверки переключения режима. Контроль relay/direct-only и IPC proof остаются отдельными слоями.
