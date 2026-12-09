# Проверка интеграции сетевого среза

Дата: 3 ноября 2026 года.

Проверен общий срез после подключения загрузки через IPC, UI, живого прогресса,
partial update, pkarr/SeedOffer и обратного `iroh-blobs` Get. Внешние проверки
LAN, NAT, AppContainer и relay не подменялись локальными тестами.

## Что вошло в проверку

- `dodged-ipc` передаёт ограниченный `DownloadSpec`, `CancelDownload` и события прогресса, завершения и ошибки.
- роль `net` создаёт `PackSwarmDownloader`, проверяет манифест и публикует прогресс через типизированные IPC-события;
- `src-tauri` хранит список сетевых загрузок в состоянии launcher и предоставляет команды `start_network_download` и `cancel_network_download`;
- экран «Загрузки» показывает проверенные байты, общий размер, число пиров, состояние и отмену;
- `ReverseGetProvider` и `ReverseGetOffer` обслуживают сценарий, в котором автор первым открывает исходящее соединение, а получатель выполняет `execute_get`;
- `PackSwarmProgress` передаёт промежуточные verified-byte события после каждого проверенного куска через ограниченный канал;
- Tolk reward-controller остаётся disabled-by-default и не выполняет mint, payout или funding.
- `ActivityReceipt` builder использует unsigned preimage и отдельный signer trait;
  Tolk-контроллер принимает unsigned receipt cell и внешнюю подпись.
- `DeliveryCtlSession` задаёт Hello → Open → Accept → Checkpoint → Close; observation до Accept отклоняется, а состояние разных QUIC-соединений не смешивается.
- Роль `net` сохраняет транспортный `SecretKey` в `DODGED/state/node.key`; UI запускает её в `Invisible` для скачивания и переводит в `Public` только после явного согласия на раздачу.
- Для общего PLAY-пула есть локальная bounded accounting-граница `ActivityFunding`/`ActivityPoolLedger` и disabled-by-default `FundRewardPool`; реальный jetton adapter остаётся выключенным до TL-B/cell parity.

## Результаты

| Проверка | Результат |
| --- | ---: |
| `cargo fmt --all -- --check` | зелёный |
| `cargo test --workspace --quiet` | зелёный: 61 net, 31 core, 8 IPC, 3 roles, 12 ton unit, parity/reads, 13 launcher (1 ignored) |
| `npm test` в `contracts` | 36/36 |
| `npm run build` в `launcher` | зелёный, 2092 модуля Vite |
| `python -I tools/check_docs.py` | 117 документов, 1027 ссылок, UTF-8 OK |

Первый запуск полного workspace-теста обнаружил ошибку в loopback reverse Get: тестовый endpoint не объявлял ALPN `iroh-blobs`. В тестовый helper добавлен тот же ALPN, после чего оба reverse Get теста проходят.

## Границы

Тесты подтверждают wire-контракт, состояние UI, локальную проверку диапазонов и направление исходящего соединения. Они не доказывают физическую передачу в LAN, пробивку закрытых NAT, работу упакованной AppContainer роли или нулевой payload через relay. Эти проверки остаются acceptance-задачами N0/N2/N6.
