# P0/P1: роли и граница доверия UI

Дата: 03.11.2026. Выполнены пакеты P0 и P1 из [задания перепроверки](2026-11-03-network-recheck-brief.md). Закрыты дефекты D1, D16, D17. Архив до правок: `.archive/2026-11-03-before-p0p1.zip`. `Compress-Archive` сложил `launcher/src` и `launcher/src-tauri/src` в одну папку `src/` архива; имена файлов не пересекаются.

## Что сделано

### P0. Роли

- **Корень данных.** Его возвращает одна функция `dodged_ipc::managed_data_root()` (`crates/dodged-ipc/src/data_root.rs`). Внутри используется уже подключённый в проекте `dirs::data_local_dir()`: на Windows это Known Folders `FOLDERID_LocalAppData` через windows-sys, на остальных ОС — `XDG_DATA_HOME`, иначе `$HOME/.local/share`. Функцию вызывают роль (`resolve_pack_root`, `load_or_create_node_key`), основной процесс (`delivery_journal_path`) и `dodged-core::Paths::discover`.
- **Окружение роли** (`ROLE_ENVIRONMENT` в `dodged-roles`). На Windows остаются `SystemRoot`, `WINDIR` и `SystemDrive`, на остальных ОС — `XDG_DATA_HOME` и `HOME`. `LOCALAPPDATA` из списка убран.
- **Relay и portmapper.** Настройки передаются типизированным полем `Request::Start.network: NetworkOptions { relays: Vec<RelayServer { host, port }>, portmapper: bool }`. По умолчанию relay выключен, portmapper тоже. Проверяется строгое DNS-имя в нижнем регистре, порт больше 0, до 8 серверов без повторов. Функции `relay_mode_from_env`, `relay_mode_from_urls`, `portmapper_config_from_env*` и `MAX_CONFIGURED_RELAYS` удалены. Вместо них — `relay_mode(&[RelayServer])` и `portmapper_config(bool)`.
- **Endpoint роли** теперь создаётся по `Start`, а не до чтения IPC. Повторный `Start` закрывает старый endpoint и создаёт новый с новыми настройками.
- **`RoleSupervisor::shutdown`** отправляет `Shutdown`, закрывает stdin, ждёт выхода до `SHUTDOWN_GRACE = 5 с` и только потом вызывает kill. Возвращает `ShutdownOutcome { NotRunning | Exited(status) | Killed }`.
- Удалены `unsafe impl Sync for WindowsJob` и двойной `return` в `read_events`.

### P1. Граница доверия UI (D1)

- `start_network_download(encoded: Vec<u8>, request_id: u64)` заново декодирует и проверяет подписанные байты: `verified_download_spec`. `DownloadSpec` от WebView больше не принимается.
- `validate_network_download_plan` возвращает только `NetworkDownloadPlanSummary { releaseVersion, objectHash, sizeBytes, peerCount, expiresAt }`. Групповые хеши, адреса пиров и контекст доказательства в JS не уходят. `objectHash` уже есть в `SharingStatus.downloads`: по нему UI связывает очередь загрузок с карточкой игры.
- `SignedNetworkDownloadPlan::into_download_spec(request_id)` подставляет локальный `request_id` очереди вместо записанного в плане. `decode_signed_network_download_plan` удалена.
- UI: из `api.ts` удалены типы `NetworkDownloadPeer`, `NetworkDownloadProof`, `NetworkDownloadPlan` и `NetworkDownloadSpec`; из `catalog.ts` — поле `plan`. `App.tsx` передаёт в Rust подписанные байты и `requestId`.

## Принятые решения

- **Корень данных через `dirs`, без своего FFI.** `dirs` 6 уже используется в `dodged-core` и внутри вызывает `SHGetKnownFolderPath(FOLDERID_LocalAppData)` через windows-sys. Отдельный вызов WinAPI был бы второй реализацией того же самого.
- **Пустое окружение на Windows невозможно.** Без `SystemRoot` Winsock не инициализируется: harness получил `os error 10106` при bind. Корень данных при этом разрешился и без переменных, потому что ключ узла читается до bind. Поэтому проверка «роль стартует с пустым окружением» запускает роль после `env_clear` с единственной переменной `SystemRoot`: без `LOCALAPPDATA`, `USERPROFILE`, `APPDATA` и `PATH`.
- **Relay передаётся как DNS-имя и порт, а не URL.** §7.1 запрещает URL в IPC, поэтому URL `https://host:port` строит роль. Основной процесс пока передаёт пустой список: источника relay ещё нет (§4.3, §10).
- **Portmapper по умолчанию выключен.** Раньше по умолчанию было `Enabled` через переменную окружения. Новое значение соответствует §4.1 («Проброс портов — выключен» в невидимом режиме).
- **Headless peer** (`dodged_net_peer`) работает только напрямую: `RelayMode::Disabled` и `PortmapperConfig::Disabled` без настроек. Переменные `DODGED_NET_BIND` и `DODGED_NET_STATE` у отдельного Linux-сервиса оставлены: это не роль и не D17.
- **`request_id` в подписи не участвует.** Это локальный счётчик очереди, а повторы отклоняет сама роль. Подпись плана остаётся самоподписанной (D2) до P6.

## Проверки

| Проверка | Результат |
| --- | --- |
| `cargo fmt --all -- --check` | зелёная |
| `cargo test --workspace` | 180 passed, 0 failed, 2 ignored (до P0 было 175): dodged 11 (+1 ignored), core 37, ipc 10, net 85, roles 6, ton 14+3+1+1, wallet 13 (+1 ignored) |
| `cargo build -p dodged --bin dodged` | зелёная, без предупреждений |
| `cargo run -p dodged-roles --example net_role_harness` | `PASS`: старт без пользовательского окружения, IPC, перезапуск и `ShutdownOutcome::Exited(success)` |
| `npm run test:ui` | 31/31 (добавлен тест «в Rust уходят только подписанные байты и requestId») |
| `npx tsc --noEmit` | зелёная |
| `python -I tools/check_docs.py` | 146 документов, 1031 локальная ссылка, UTF-8 OK |
| Проверка кодировки §3 | одно совпадение — сама строка с шаблоном в брифе (`2026-11-03-network-recheck-brief.md:52`), настоящих искажений нет. Искажённые стрелки `в†’` в §7.1 спецификации исправлены (шаблон их не ловил) |

Новые тесты:
- `graceful_shutdown_waits_for_exit_without_kill` и `shutdown_kills_role_that_ignores_shutdown_after_grace` (roles);
- `network_options_default_off_and_reject_untyped_hosts` (ipc);
- `relay_endpoint_configuration_is_opt_in_and_bounded` и `portmapper_policy_is_typed_and_off_by_default` (relay, переписаны);
- `plan_modified_after_signing_is_rejected` и `plan_summary_hides_group_hashes_and_peer_addresses` (sharing_commands);
- проверка старта с пустым окружением в harness.

В `plan_modified_after_signing_is_rejected` проверяется подмена порта пира, группового хеша, хеша объекта, срока действия и одного байта подписи.

## Баланс строк

+644 / −234 по 17 файлам кода. Из добавленного около 310 строк — тесты и harness. Около 330 строк — рабочий код: `NetworkOptions` с проверкой, сводка плана, ожидание при shutdown, привязка endpoint к `Start`. Около 10 строк в `launcher.spec.ts` — переформатирование Prettier. Документация в баланс не входит.

## Что удалено

- `relay_mode_from_env`, `relay_mode_from_urls`, `portmapper_config_from_env`, `portmapper_config_from_env_value`, `MAX_CONFIGURED_RELAYS`;
- чтение `DODGED_RELAY_URLS` и `DODGED_PORTMAPPER` в роли и в peer;
- три копии кода `LOCALAPPDATA`/`XDG_DATA_HOME` (`net_role.rs` ×2, `sharing_commands.rs`) и вызов `dirs` в `Paths::discover`;
- `decode_signed_network_download_plan` и `DownloadSpec` в Tauri-командах;
- TS-типы `NetworkDownloadPeer`, `NetworkDownloadProof`, `NetworkDownloadPlan`, `NetworkDownloadSpec` и поле `plan` каталога;
- `unsafe impl Sync for WindowsJob` и двойной `return`.

## Что осталось

- Источника relay-серверов для `Start.network` нет. Основной процесс шлёт значения по умолчанию.
- D2: план самоподписан, привязки к TON нет (P6).
- P2–P7 не выполнялись.
- Внешние проверки LAN/NAT/IPv6, AppContainer и Mainline не проводились.
- `cargo clean` не выполнялся: по брифу он нужен в конце последнего пакета.
