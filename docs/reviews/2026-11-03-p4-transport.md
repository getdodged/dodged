# P4. Один протокол данных — iroh-blobs (D9, D10, D18, D19) — отчёт

Дата: 03.11.2026. Задание — [бриф перепроверки сети](2026-11-03-network-recheck-brief.md), пакет P4. Нормативная часть — [спецификация сети](../network-iroh-spec.md), §4.4, §4.5, §5, §8, §12. Работа велась в изолированной копии `store/.lanes/p4/launcher`, база для diff — `store/.lanes/p4.base/launcher`. В `store/launcher` ничего не менялось, спецификация и бриф не правились. Коммитов нет.

## Что сделано

### Мост `PackBlobStore` (`pack_blobs.rs`)

Актор `Store::from_sender` реализует только команды §5:

- **`ImportBao`** принимает элементы, уже проверенные декодером bao iroh-blobs по корню `ObjectId`.
  - Пишет только в объект, заранее созданный локальным загрузчиком; размер должен совпасть. Пир объект создать не может.
  - Листья склеиваются в записи до 1 MiB и уходят в новый `PackStore::write_bao` через `spawn_blocking`.
  - Родительские узлы пишутся в pre-order outboard `.obao` по `BaoTree::pre_order_offset` (так же, как в `MemStore`).
- **`ExportBao`** работает и для частичных объектов: запрошенные диапазоны пересекаются с проверенными по карте в памяти. Открытие файлов, чтение и проверка (`traverse_ranges_validated`) идут в `spawn_blocking`; асинхронная часть только пересылает элементы.
- **`ExportRanges`** отдаёт данные потоком, кусками по 256 KiB, каждый кусок читается в `spawn_blocking`. Частичные объекты разрешены; непроверенный байт — ошибка `NotFound`.
- **`Observe`** сначала отправляет текущий bitfield из карты в памяти. Дальше раз в 200 мс сравнивает статус в памяти и при изменении шлёт новый bitfield; дельту для провода считает сам iroh-blobs. Без этой подписки раздача частичного не работала бы.
- **`BlobStatus`** — как в P3.
- **Остальные команды** отвечают понятной ошибкой `not supported by the DODGED PackStore bridge`. Исключение — команды без канала ошибки (`Batch`, временные теги): они получают закрытый канал ответа.

### Прямой путь (D18)

- Одна функция `wait_for_direct_path` (≤ 10 с, `DIRECT_PATH_TIMEOUT`) перенесена в `pack_blobs.rs`. Исправлена гонка: подписка на `path_events` создаётся до первой проверки.
- **Клиент.** `connect_direct` = connect + `wait_for_direct_path`. На каждого пира одно соединение, общее для Observe (метаданные) и Get (данные). Проверки сразу после connect без ожидания больше нет.
- **Провайдер.** `DirectBlobsProtocol::accept` ждёт ту же функцию до первого запроса.
- **Переход на relay.** `path_left_direct` обрывает соединение у провайдера и передачу куска у клиента; кусок переназначается.

### Планировщик `PackSwarmDownloader` (`pack_swarm.rs`)

- Данные качаются iroh-blobs Get по диапазону куска: `execute_get(...).stream()` на `PackBlobStore` получателя. Каждая группа проверяется по корню `ObjectId` до записи. Плоского списка групповых хешей нет.
- Доступность берётся из подписки Observe каждого пира. **Rarest-first** строится по первым bitfield (`rarest_first_plan`); каждый свободный пир берёт самый редкий из имеющихся у него кусков.
- На пира не больше одного запроса в работе: это соответствует лимиту `max_slots_per_peer` раздающей роли. Всего — не больше `max_parallel` (по умолчанию 16, §8).
- **Endgame** (`endgame_extra_copies`). Свободный пир берёт копию куска, который уже запрошен у другого пира, если копий меньше 1 + extra. Первый успешный ответ снимает остальные копии через abort; поток сбрасывается.
- **Таймаут без прогресса 15 с.** Таймер перезапускается на каждом принятом элементе Get. Прежнее ограничение «wall-clock на весь `execute_get`» из §8 снято.
- **`PeerHealth`.**
  - Несовпадение bao (`ParentHashMismatch`/`LeafHashMismatch`) — бан на 24 ч. Забаненные пиры попадают в новое поле `PackSwarmReport.banned`.
  - Прочие ошибки — сбой; три сбоя — отсрочка на 5 мин.
  - Ошибка подключения обнуляет доступность пира.
- **Докачка.** Загрузка продолжается с карты проверенных групп в памяти, как в P3.
- `rarest_first_plan`, `endgame_extra_copies`, `PeerHealth`, `PeerPenalty`, `DirectPeer` перенесены из `swarm.rs`. `swarm.rs` удалён целиком.

### PackStore (`packstore.rs`, +51 строка)

- `write_bao(id, parents, offset, bytes)` — общий путь записи. `write_range` теперь его обёртка. Запись в уже завершённый объект (поздняя копия endgame) пропускается.
- `seal` строит полный outboard тем же проходом, которым проверяет корень (`build_outboard` вместо `hash_file`). Поэтому после докачки `ExportBao` не перехеширует пак.
- `ensure_bao_outboard` использует тот же `build_outboard`. Новый `open_bao(id)` открывает данные и outboard для отдачи, в том числе частичного объекта.
- Контрольная точка синхронизирует и `.obao`: родители проверенных групп переживают сбой вместе с картой.
- `validate` при ремонте завершённого пака больше не удаляет `.obao`: outboard построен из данных с верным корнем и остаётся верным.

### Удалено (D9, D10, D19)

- `pack_transport.rs` целиком (522 строки): `PACK_RANGE_ALPN` (`dodged/pack-range/1`), `PackRangeProtocol`, `RangeRequest`, `fetch_range*`, `MAX_RANGE_BYTES`, `RANGE_PROGRESS_TIMEOUT`, `router_with_delivery*` и их тесты.
- `swarm.rs` целиком (907 строк): `SwarmDownloader`, `SwarmDownloadReport`, `VerifiedPieceReport`, `chunk_ranges_bytes`, `has_direct_selected_path`, `watch_direct_path`, `execute_direct_piece` и тесты на `MemStore`/`FsStore`.
- `group_hashes` из `DownloadSpec`, проверка их числа в `DownloadSpec::validate` и `MAX_DOWNLOAD_GROUP_HASHES` (`dodged-ipc`).
- `with_group_hashes`, `verify_groups`, `discover_availability`/`observe_peer_availability` (одноразовый Observe) и `acquire_connection` с проверкой пути без ожидания (`pack_swarm.rs`).
- `hash_file` (`packstore.rs`), регистрация `pack-range` в `serving_router` и в `dodged_net_peer`.

## Решения

1. **Одно дерево хешей — `.obao`; `.groups` оставлен.**
   - `.groups` из P3 — плоские BLAKE3 каждой группы как отдельного сообщения, а не узлы дерева bao. Заменить outboard для Get он не может.
   - Обратная замена (`.obao` вместо `.groups`) потребовала бы, чтобы все пути записи несли доказательства bao. Сейчас их не несут `import_partial` (групповые хеши) и `apply_partial_update`/`update.rs` (`PartialUpdate` с групповыми хешами).
   - Перевод `import_partial(file, outboard)` на `valid_ranges`, как описано в §5, — отдельная задача. Тогда `.groups` можно удалить.
   - Дерево на объект одно: `.obao` заполняется при приёме и достраивается при печати. Второго «частичного» outboard нет.
2. **Один запрос на пира.** Раздающая роль держит `max_slots_per_peer = 1` (`net_role::serve_config`). Прежние 6 параллельных кусков к одному пиру упирались бы в отказ слота и отсрочку пира. Параллелизм даёт число источников (≤ 16). Окно по BDP (§8, 1–16 MiB на пира) пока заменено куском 1 MiB.
3. **Observe у провайдера — опрос карты раз в 200 мс.** Это проще, чем рассылать события из `PackStore`. Чтение — статус в памяти, без диска.
4. **`toggle_10x_during_download`: отдача 512 → 256 KiB/s.** На новом пути тест был нестабилен: 1 провал из 4 прогонов. Десять переключений режима иногда занимали больше 4 с и заканчивались позже загрузки 2 MiB. При 256 KiB/s загрузка идёт около 8 с.

## Проверки (из `store/.lanes/p4/launcher`, последовательно)

| Проверка | Результат |
| --- | --- |
| `cargo fmt --all -- --check` | зелёный (exit 0) |
| `cargo test --workspace` | **176 passed, 0 failed, 3 ignored** (база 185/0/2). `dodged-net` 81 + 1 ignored (было 90): удалено 22 теста старого пути, добавлено 13 на новом, один из них `#[ignore]` |
| `cargo build -p dodged --bin dodged` | собрано, без предупреждений |
| `cargo run -p dodged-roles --example net_role_harness` | `net role IPC/restart harness: PASS` |
| `npm run test:ui` (через junction `node_modules`, затем `cmd /c rmdir`) | **31/31**; junction удалён, исходная `node_modules` цела |
| Кодировка `grep -rn -P "(Р[\x{0400}-\x{045F}]){3,}\|Р В\|РЎР\|вЂ" crates src src-tauri/src tests` | пустой вывод |
| `cargo clean` в копии | удалено 14 766 файлов, 14,0 GiB; свободно на C: 77 GB |

Тесты приёмки (все на `PackSwarmDownloader` + `PackBlobStore` + `DirectBlobsProtocol`, loopback):

- `swarm_sim_5_peers` — пять частичных провайдеров. Каждый держит свою полосу кусков, полученную только через `ImportBao`. Объект собран, `providers_used = 5`.
- `peer_leaves` — один из двух провайдеров выключается после первого куска; загрузка завершается.
- `corrupt_peer_banned` — лживый провайдер (Observe «есть всё», Get — мусор). `report.banned = [лжец]`, он получил ровно 1 запрос, все куски от честного.
- `endgame_no_tail_stall` — провайдер, который не отвечает на Get. Загрузка завершается быстрее 7,5 с (половина таймаута 15 с) за счёт копий endgame.
- `partial_peer_serves_while_downloading` — раздача частичного: третий пир получает куски у второго, пока второй ещё качает у троттлингового сида.
- `resumes_only_missing_pieces_after_interruption` — докачка после обрыва (abort задачи загрузки): повторно скачано меньше размера, данные совпадают.
- `no_data_over_relay_direct_only_boundary` — действующий аналог: соединение проходит `connect_direct`, выбранный путь — прямой IP, загрузка через барьер. Настоящий relay в тестах не поднимается.
- `partial_object_imports_observes_and_exports_verified_ranges` (мост):
  - `ImportBao` пишет группу с родителями;
  - Observe сообщает её и затем дельту;
  - Get проверенной группы проходит, непроверенной — ошибка.
- `remote_fetch_reads_from_packstore_actor` — дополнительно проверяет понятную ошибку на неподдерживаемую команду (`add_slice`).
- `bounded_download_plan_roundtrips_and_validates` (ipc) — кадр `Download` для объекта 64 GiB и 32 пиров меньше 4 KiB. Размер кадра не зависит от размера объекта.

### Замер: синтетика 2 GiB с двух источников

`cargo test --release -p dodged-net --lib two_gib -- --ignored --nocapture` (тест `two_gib_from_two_sources`, `#[ignore]`):

- один `PackStore` провайдера раздают два endpoint, loopback;
- приём кусками по 1 MiB с проверкой bao, запись в `PackStore`, печать с построением outboard.

**2 147 483 648 байт за 15,09 с = 135,7 MiB/s**, оба источника использованы. Файлы во временном каталоге (`tempfile`), каталог удалён после теста. Прежний предел 512 MiB (32 768 групповых хешей в кадре IPC) снят.

## Баланс строк

`git diff --no-index --numstat` против `p4.base`, только исходники:

| Файл | + | − |
| --- | --- | --- |
| `crates/dodged-net/src/pack_swarm.rs` | 996 | 460 |
| `crates/dodged-net/src/pack_blobs.rs` | 416 | 253 |
| `crates/dodged-net/src/packstore.rs` | 92 | 41 |
| `crates/dodged-net/src/pack_transport.rs` (удалён) | 0 | 522 |
| `crates/dodged-net/src/swarm.rs` (удалён) | 0 | 907 |
| `crates/dodged-net/src/net_role.rs` | 23 | 24 |
| `crates/dodged-net/src/lib.rs` | 8 | 11 |
| `crates/dodged-net/src/manifest.rs` | 3 | 4 |
| `crates/dodged-net/src/bin/dodged_net_peer.rs` | 12 | 13 |
| `crates/dodged-ipc/src/lib.rs` | 19 | 24 |
| `src-tauri/src/sharing_commands.rs` | 2 | 3 |
| `src/api.ts` | 1 | 1 |
| **Всего** | **1572** | **2263** (−691) |

- Рабочий код (без `mod tests`) в `pack_swarm` + `pack_blobs` + `swarm` + `pack_transport`: было 1934 строки, стало 1320 (−614). `packstore.rs`: +51 строка кода.
- Тесты этих модулей: было 833 строки, стало 717.
- Histogram показывает `pack_swarm.rs` как почти полную замену: в него перенесены планировщик и `PeerHealth` из `swarm.rs`.
- Документация вне баланса: `crates/dodged-net/README.md` (абзац про загрузчик) и `vendor/PATCHES.md` (абзац о мосте `from_sender`).

## Правки в `net_role.rs`, `sharing_commands.rs`, IPC и UI (для трёхстороннего слияния)

- `net_role.rs`:
  - импорт без `PackRangeProtocol`;
  - `serving_router` регистрирует только `DELIVERY_CTL_ALPN` и `iroh_blobs::ALPN` (через `Router::builder`);
  - `Request::Validate` — `active.store.validate` внутри `tokio::task::spawn_blocking(...).await`;
  - `Request::Download` — убран `.with_group_hashes(...)`;
  - тесты: из `invisible_endpoint_refuses_incoming_before_alpn` убран `PACK_RANGE_ALPN`;
  - `toggle_10x_during_download`: провайдер — `DirectBlobsProtocol::with_controller(&PackBlobStore::new(..), throttle)`, без групповых хешей, 256 KiB/s.
- `sharing_commands.rs` (только тесты):
  - убрано поле `group_hashes`;
  - подмена `group_hashes[0]` заменена подменой `spec.size`;
  - тест переименован в `plan_summary_hides_peer_addresses`.
- `dodged-ipc/src/lib.rs`:
  - удалены `MAX_DOWNLOAD_GROUP_HASHES`, поле `DownloadSpec.group_hashes` и две проверки в `validate`;
  - комментарий `DownloadSpec` обновлён;
  - тесты: план 64 GiB × 32 пира с проверкой кадра < 4 KiB, без групповых хешей.
- `manifest.rs`: комментарий модуля, поле убрано из тестового плана.
- `src/api.ts`: в комментарии к `NetworkDownloadPlanSummary` убраны слова «Group hashes» (CRLF сохранён). В `catalog.ts` и `tests/ui/launcher.spec.ts` групповых хешей уже не было — без изменений.
- `bin/dodged_net_peer.rs`: роутер на `DirectBlobsProtocol::with_controller` + delivery-ctl.

## Предлагаемые строки §14

| Дата | Решение | Проверка |
| --- | --- | --- |
| 03.11.2026 | P4/D9, D10, D18, D19: единственный протокол данных — `/iroh-bytes/4`. Удалены `dodged/pack-range/1`, `SwarmDownloader` и групповые хеши в IPC и манифесте. `PackBlobStore` (`Store::from_sender`) реализует `ImportBao` (запись групп и родителей bao в PackStore по мере прихода), `ExportBao`/`ExportRanges` для проверенных диапазонов, в том числе частичных объектов, `Observe` с обновлениями и `BlobStatus`; остальные команды — явная ошибка. Одно дерево на объект — `.obao`: заполняется при приёме, достраивается при печати тем же проходом, что проверяет корень. `.groups` остаётся для восстановления и `validate`, пока `import_partial`/`PartialUpdate` не переведены на bao | workspace 176/0/3, `dodged-net` 81 + 1 ignored, harness PASS, UI 31/31; `swarm_sim_5_peers`, `peer_leaves`, `corrupt_peer_banned`, `endgame_no_tail_stall`, раздача частичного, докачка, direct-only — зелёные; кадр `Download` для 64 GiB < 4 KiB |
| 03.11.2026 | Прямой путь — одна функция `wait_for_direct_path` (≤ 10 с) перед первым запросом на соединении: клиент (общее соединение Observe + Get на пира) и провайдер (`DirectBlobsProtocol`). Уход пути с прямого IP обрывает передачу и у клиента, и у провайдера | `no_data_over_relay_direct_only_boundary` (loopback); настоящий relay — внешняя проверка |
| 03.11.2026 | Рой §8 на iroh-blobs: доступность — из подписки Observe каждого пира (провайдер опрашивает карту раз в 200 мс). Rarest-first; на пира один запрос, всего ≤ 16. Endgame — копии по `endgame_extra_copies`, лишние снимаются. Таймаут без прогресса 15 с перезапускается на каждом элементе Get (прежнее ограничение wall-clock снято). Несовпадение bao — бан 24 ч | синтетика 2 GiB с двух источников по loopback: 15,09 с, 135,7 MiB/s (release) |

## Что осталось

- **`.groups` и `.obao`.** Удаление `.groups` возможно после перевода `import_partial` (по §5 — `file + outboard → valid_ranges`) и `PartialUpdate` на доказательства bao. Сейчас группы из `import_partial` объявляются в Observe, но частичный пак с ними не отдаётся до печати: у них нет родителей в `.obao`, и `ExportBao` вернёт ошибку.
- **Окно по BDP** (§8) не сделано: один запрос на пира, кусок 1 MiB. На WAN с большим RTT один источник даст меньше полосы; нужно окно 1–16 MiB или несколько диапазонов в одном Get. Порядок «первые 4 куска случайно» и приоритеты кусков тоже не подключены.
- **Слот на пира.** Слот раздающей роли (`max_slots_per_peer = 1`) освобождается событием завершения провайдера. Если следующий Get от того же пира придёт раньше освобождения, он получит отказ, и это засчитается как сбой. На loopback такого не видно; при проверке на WAN стоит поднять лимит до 2.
- **`net_role` Validate.** `validate` больше не занимает рабочий поток tokio (загрузки и отдача идут), но цикл IPC роли ждёт его результат.
- **`reverse_get.rs`** по-прежнему проверяет прямой путь сразу (`connection_is_direct`) без ожидания. Это не данные роя, но то же правило §4.5. Не трогал, чтобы не расширять пакет.
- **Повторные попытки** подключения к пиру через 1/5/15 мин (§4.5 п. 2) не сделаны: пир с ошибкой подключения выпадает до конца загрузки.
- **Ограничение загрузки 50 % во время игры** (остаток D13 из P2) не сделано.
- **Внешние проверки:** LAN/NAT/IPv6, настоящий relay (`no_data_over_relay`, `relay_no_pack_data`), AppContainer, Mainline, синтетика 64 ГБ.
