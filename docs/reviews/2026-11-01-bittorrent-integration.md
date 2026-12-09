# Встроенный BitTorrent в DODGED: librqbit против libtorrent 2.1

Отчёт независимого агента, 2026-11-01. Исходники прочитаны локально по тегам: rqbit `v9.1.0` (commit 4309d38, 29.10.2026), librqbit-utp `main` 06e1c53 (0.7.0, 29.09.2026), libtorrent `RC_2_1` 0e416eb (01.11.2026); релизы — GitHub API, версии — crates.io API, всё 01.11.2026. Ссылки на доказательства — коды `B*` (librqbit) и `L*` (libtorrent) в §10. Код репозитория не менялся. Прежние выводы ([выбор транспорта](2026-11-01-deep-transport-selection.md) T8/T9, [перепроверка](2026-11-01-transport-recheck.md), [доставка](2026-11-01-deep-delivery-design.md)) не повторяю, только уточняю.

## 1. Краткий вывод

1. **Прототип — librqbit 9.1.0, но как закреплённый форк с 4–5 патчами.** Без патчей он нарушает два решения владельца: (а) каждый запущенный торрент объявляет себя в DHT и LSD, включая скачивающих (B3); (б) своё BEP 10-сообщение добавить нельзя — в рукопожатии объявляются только `ut_metadata`/`ut_pex` (B7). Кроме того, uTP в librqbit — **Cubic, LEDBAT не реализован** (`// TODO: LEDBAT`, B6), по умолчанию только TCP. Нет выбора unchoke: каждому пиру сразу шлётся `Unchoke` (B9). Нет MSE, NAT-PMP/PCP и BEP 55; SOCKS5 только для исходящего TCP.
2. **Первый публичный выпуск — libtorrent 2.1.x (≥ 2.1.3) со своим C++-слоем и `cxx`-мостом.** Всё нужное уже есть в API: флаги торрента `disable_dht/lsd/pex` + `session::dht_get_peers()` (поиск без объявления), LEDBAT-uTP, лимиты на сессию и торрент во время работы, UPnP/NAT-PMP/PCP, BEP 55, SOCKS5 с UDP ASSOCIATE, plugin API (`add_handshake`, `on_extended`, `on_piece_pass`), `add_piece()`, `have_pieces` в параметрах. Поддерживаемого Rust-биндинга нет (C1).
3. **Раскладка: однофайловый гибридный (v1+v2) торрент на весь `base.pck`, piece 1 MiB, детерминированный, собирает наш упаковщик.** Смещение в торренте = смещение в PCK, поэтому своё хранилище не нужно ни в одной библиотеке, а гибрид даёт один рой прототипу (v1) и выпуску (v2). Многофайловый торрент из chunk-файлов отклонён для v1: метаданные ~13 MB, у librqbit при перезапуске проверяется по куску на каждый из 35 тыс. файлов (B10), в libtorrent нужен свой `disk_interface`.
4. **Дешёвое обновление:** controller собирает новый PCK в staging из неизменённых chunks старой установки (по BLAKE3, как в проекте доставки), по пути считает SHA-1/SHA-256 полностью покрытых pieces и передаёт worker'у битовую карту (`add_torrent_params::have_pieces`). Сеть докачивает лишь pieces, задевающие изменённые chunks: перерасход ≤ 2 MiB на каждый изменённый непрерывный участок.
5. **Хеши.** Авторитетны BLAKE3 манифеста. SHA-1 v1 для нас безопасен: нужна вторая прообразная атака, а коллизии полезны только автору торрента, против которого и так стоит BLAKE3. v2 даёт проверку блоков по 16 KiB (точнее бан и атрибуция) и 32-байтный infohash для контракта.
6. **Риски libtorrent 2.1:** `pread_disk_io` — бэкенд по умолчанию на Windows, но в `session_params.hpp` он помечен «(experimental)», а в невыпущенном 2.1.3 — около десяти его исправлений (L1, L2). WebTorrent включён в сборке по умолчанию: собирать с `-Dwebtorrent=OFF` (L13).
7. **Оценка:** прототип ≈ 4–5 недель одного инженера, выпуск на libtorrent ≈ 7–9 недель (+3–4, если запись только через controller по IPC). Уверенность: API — высокая (исходники), трудоёмкость и влияние на пинг — средняя/низкая до стенда.

## 2. Раскладка данных и хеши (общая с хранилищем TON)

Единое описание релиза — манифест из [проекта доставки](2026-11-01-deep-delivery-design.md) §3.2: chunks `{size, blake3}`, offset = сумма предыдущих. Каждый транспорт — лишь отображение своей адресации на диапазоны **одного** staging-файла PCK; второй копии нет:

| Источник | Адресация | Отображение на PCK |
|---|---|---|
| Хранилище TON (bag `chunk-files-v1`, [разбор](2026-11-01-ton-storage-fit.md)) | файл `c/<blake3>` внутри bag | chunk → `[offset, offset+size)` по манифесту (своя FS tonutils) |
| BitTorrent, однофайловый | байт торрента | тождественно |
| BitTorrent, chunk-файлы + BEP 47 | файл `c/<blake3>` + pad | chunk → диапазон, pad не пишется |

Сравнение раскладок BitTorrent для 50 GiB (~35 тыс. chunks по `pck-entry-v1`):

| | Однофайловый гибрид | Chunk-файлы v1 + BEP 47 | Chunk-файлы v2/гибрид (BEP 52) |
|---|---|---|---|
| Info-dict | ~1 MB (`pieces` 51 200×20 B); piece layers 1,6 MB вне info | ~8 MB (70 тыс. записей с pad) | ~13 MB гибрид — выше `load_torrent_limits::max_buffer_size` = 10 000 000 (L15), надо поднимать |
| Своё хранилище | не нужно | librqbit: да; libtorrent: свой `disk_interface` | то же |
| Переиспользование при обновлении | всё, кроме pieces на стыке изменений (≤ 2 piece на участок) | точное: хеши pieces неизменённых файлов совпадают (выравнивание) | точное, и `pieces root` файла совпадает между торрентами |
| Перезапуск в librqbit | выборочная проверка (B10) | минимум 1 piece на файл → до ~35 тыс. pieces | v2 не поддержан |
| Совместимость прототип↔выпуск | да (librqbit берёт v1-часть гибрида, 9.1.0 исправил добавление гибридов, B12) | да | только libtorrent |

**Рекомендация v1.** Однофайловый гибрид, `name = <packHash hex>.pck`, piece 1 MiB для всех размеров 1–50 GiB (1 024–51 200 pieces). Без `private`, трекеров, `creation date`, mtime и атрибутов. Создаёт **наш** Rust-упаковщик (~400 строк: bencode, SHA-1 pieces, деревья SHA-256 по 16 KiB, piece layers). Создатель torrent в librqbit для этого не годится: только v1, фиксированно 2 MiB (B13). Сверять побайтно с `lt::create_torrent` в CI. В манифест — `bittorrent: {v2InfoHash, pieceLength}`. Файл `.torrent` (с piece layers) кладётся в bag релиза: метаданные есть даже при пустом рое. В контракте — 32-байтный v2 infohash, его проверяет BEP 9-загрузка info-dict; v1 infohash вычисляется из того же info-dict.

**Почему 1 MiB.** Эвристика libtorrent дала бы 512 KiB для 1 GiB и 4 MiB для 50 GiB (L9). Но крупный piece увеличивает стыковой перерасход при обновлениях (4 MiB → ≤ 8 MiB на участок) и грубее атрибуцию наград. 256 KiB раздувает метаданные до 4 MB `pieces` + 6,5 MB layers. Для >64 GiB допустимо 2 MiB. Порог проверить на реальных патчах (наш FPS PCK): если перерасход > 10% размера патча, перейти на chunk-файлы v2 во второй версии формата.

**Дешёвое обновление по шагам.** 1) Controller копирует совпадающие по `blake3` chunks старого PCK в staging по новым offsets и проверяет BLAKE3. 2) В том же проходе считает SHA-1 (и корни v2) для pieces, целиком покрытых локальными chunks, и сравнивает с новым торрентом. 3) Worker добавляет торрент с `have_pieces` (libtorrent доверяет resume-битовой карте; `verified_pieces` — для seed-режима, L10). В librqbit карту так не передать, нужен патч или полная перепроверка, ~18 с на NVMe и ~6 мин на HDD для 50 GiB. 4) Скачиваются только остальные pieces. Байты из хранилища TON во время раздачи libtorrent принимает через `torrent_handle::add_piece()` (L10): писатель один, piece сразу раздаётся.

**Безопасность хешей.** Атаки на SHA-1 (SHAttered, Shambles) — коллизии с выбранным префиксом. Ими можно сделать два разных торрента или piece, но не подделать piece чужого торрента. Злонамеренный разработчик ничего не выигрывает: BLAKE3 chunks и `packHash` из манифеста в контракте всё равно проверяет controller. Несогласованный гибрид (v1 ≠ v2) libtorrent ловит, если не ставить `disable_v1_hashes` (L4). BEP 52 по индексу bittorrent.org всё ещё Draft.

## 3. Своё хранилище и запись без второй копии

**librqbit.** `StorageFactory::create` и трейт `TorrentStorage`: `init`, `pread_exact(file_id, offset, buf)`, `pwrite_all`, `pwrite_all_vectored`, `remove_file`, `ensure_file_length`, `take`, хук `on_piece_completed(piece)` после проверки хеша (B1). Подключается через `AddTorrentOptions::storage_factory` или `SessionOptions::default_storage_factory` (B2). Хранилище «запись в staging через IPC к controller» и «чтение установленного PCK по read-only handle» — ~300–500 строк Rust, 3–5 дней. Встроенная FS на Windows помечает файлы sparse (B12), поэтому zero-fill NTFS (D7) не возникает.

**libtorrent 2.1.** Своё хранилище — реализация `disk_interface`: `new_torrent`, `async_read/write/hash/hash2`, `async_check_files`, `async_move_storage`, `async_release_files`, `async_set_file_priority`, `async_clear_piece`, `submit_jobs`, `abort` и ещё 8 методов (L1). Обработчики отправляются в `io_context`, хеширование SHA-1/SHA-256 — своим пулом потоков. Пример `examples/custom_storage.cpp` (313 строк) — только в памяти. Оценка: 3–4 недели C++ с тестами. **Для однофайлового торрента он не нужен:** `save_path` = staging, имя файла задаём сами. Бэкенд по умолчанию на Windows — `pread_disk_io` (`default_disk_io_constructor`, L1), файлы — sparse (`FSCTL_SET_SPARSE` в `src/file.cpp`), `enable_set_file_valid_data` = false (L3).

**Две модели записи:**
- **A. Пишет только controller.** Worker отдаёт полученные блоки по IPC (общая память), а controller пишет staging. В librqbit дёшево (трейт выше), в libtorrent — свой `disk_interface`.
- **B. Worker пишет staging сам.** У процесса worker ограниченный токен/AppContainer: запись разрешена только в каталог staging, установленные PCK для него read-only. Controller по событию `piece_finished` читает диапазон, проверяет BLAKE3 chunks, покрытых готовыми pieces, и после полного `packHash` атомарно переименовывает файл в установку (тот же том). Раздача идёт из установленного PCK по read-only handle; Godot открывает PCK с `_SH_DENYNO`, совместимость подтверждена в проекте доставки.

Рекомендация: прототип — A (дёшево в Rust), выпуск — B на libtorrent без своего `disk_interface`. A для libtorrent — позже, если аудит потребует, чтобы worker вообще не писал на диск. Несовпадение BLAKE3 при верных SHA-1/SHA-256 означает, что торрент не соответствует манифесту. Тогда отменяется весь торрент, а не бан пира.

## 4. DHT, приватность, шифрование, прокси

| Возможность | librqbit 9.1.0 | libtorrent 2.1 |
|---|---|---|
| Bootstrap по умолчанию | `dht.transmissionbt.com:6881`, `dht.libtorrent.org:25401` (B11); свой список — `DhtSessionConfig::bootstrap_addrs` | `dht.libtorrent.org:25401` (L3); `dht_bootstrap_nodes` |
| Сохранение таблицы DHT | `DhtSessionConfig::persistence`, порт сохраняется (B2) | `session_params::dht_state` + `write_session_params` |
| Объявлять только при раздаче | **нет**: `make_peer_rx(announce)` — `true` при старте и `unpause` (B3), LSD объявляет тоже; патч ~50 строк | флаг `torrent_flags::disable_dht` у скачивающего, снять после завершения, или `dht_announce()` вручную (L4, L5) |
| Поиск без объявления | только внутренний `dht.get_peers(hash, None)`; торрент сам всё равно объявится | `session::dht_get_peers()` → `dht_get_peers_reply_alert` → `torrent_handle::connect_peer()`; `dht_privacy_lookups` (L3, L5) |
| BEP 44 (подписанные записи) | нет в `crates/dht` | `dht_put_item` / `dht_get_item` |
| PEX / LSD | PEX всегда; `disable_local_service_discovery` | флаги `disable_pex`, `disable_lsd` у торрента, `enable_lsd` |
| Трекеры | `disable_trackers` | не добавлять; `proxy_tracker_connections` |
| Peer ID | `peer_id` (по умолчанию `-rQ…`), имя клиента в ext-handshake | `peer_fingerprint` (`-LT2120-`), `handshake_client_version`, `anonymous_mode` |
| MSE/PE | нет | есть, `out_enc_policy=pe_enabled` по умолчанию (L3) |
| SOCKS5 | исходящий TCP к пирам, HTTP; DHT, uTP и входящие — **мимо прокси** (B5) | пиры (входящие и исходящие), трекеры, `proxy_hostnames`; UDP (DHT/uTP) через UDP ASSOCIATE (L12) |
| IPv6 | двойной стек `[::]`, BEP 32 | да, BEP 32 |

Политика DODGED:
- **Скачивающий.** `disable_dht|disable_lsd` у торрента; адреса — из `dht_get_peers`, сохранённых пиров и стартовых узлов. После `torrent_finished` и согласия «Раздавать» флаг DHT снимается.
- **Раздающий** объявляет хеш как обычно. LSD выключен везде: широковещание раскрывает игры всей ЛВС.
- **PEX.** Стандартный `ut_pex` рассылает всех подключённых, то есть и скачивающих. Чтобы скачивающие не попадали в списки, заменить его своей копией `ut_pex` (≈400 строк C++), которая отдаёт только пиров с `upload_only`/seed. Для BEP 55 этого достаточно: закрытого раздающего (seed) знакомят. Факт, который не обойти: каждый раздающий, у которого качают, видит IP скачивающего. Краулер, вошедший в рой как раздающий, тоже.
- **Peer ID.** Наш префикс `-GP0100-` + случайный хвост на сессию. Маскироваться под libtorrent бессмысленно: наше BEP 10-расширение всё равно видно в `m`.
- **MSE.** `pe_enabled` + `pe_both` против DPI-троттлинга торрентов. Это обфускация, не защита. Пиры librqbit-прототипа MSE не умеют, поэтому `pe_forced` в выпуске не ставить, пока они есть в рое.
- **VPN/SOCKS5.** В libtorrent `proxy_type=socks5`, `proxy_peer_connections`, `proxy_hostnames`. DHT и uTP идут через UDP ASSOCIATE, если прокси его поддерживает; многие SOCKS-сервисы VPN UDP не дают, тогда uTP/DHT отключать (вывод). Входящих через SOCKS5 практически нет, раздача за прокси неэффективна. В librqbit в режиме прокси надо выключать DHT, uTP и раздачу, иначе IP утекает.

## 5. Скорость и игра

| | librqbit | libtorrent |
|---|---|---|
| uTP | свой crate librqbit-utp 0.7, контроль перегрузки **Cubic**, `TODO: LEDBAT` (B6); `ListenerMode::TcpOnly` по умолчанию «пока uTP не стабилен» (B4) | LEDBAT (`utp_socket_impl::do_ledbat`, L11), `utp_target_delay` = 100 ms, `mixed_mode_algorithm=peer_proportional` (L3) |
| Глобальные лимиты на ходу | `session.ratelimits.set_upload_bps/download_bps` (B2) | `upload_rate_limit`/`download_rate_limit` через `apply_settings` (0 = без лимита) |
| На торрент | `AddTorrentOptions::ratelimits` только при добавлении | `torrent_handle::set_upload_limit/set_download_limit`, классы пиров |
| Слоты/чокинг | нет: `Unchoke` всем сразу после рукопожатия (B9); есть `peer_limit` | `unchoke_slots_limit` = 8, `seed_choking_algorithm=round_robin`, `set_max_uploads`, `connections_limit` = 200 (L3, L10) |
| Пауза раздачи | `pause` торрента (рвёт соединения); `disable_upload` — только при создании сессии | `torrent_handle::pause(graceful)`, `session::pause()`, или `unchoke_slots_limit=0` (вывод: соединения и объявление остаются) |

Политика «игра запущена» (controller сообщает worker'у): по умолчанию upload = 0 — раздающие торренты на паузе, DHT-объявления продолжаются, если владелец разрешит. Режим «раздавать во время игры» ограничивает upload до ~20% измеренного uplink и снижает `utp_target_delay` до 25–50 ms. LEDBAT уступает полосу, но сам держит очередь до целевой задержки: при 100 ms это до +100 ms пинга в игре (вывод из RFC 6817, проверить на стенде B6). Скачивание во время игры — по умолчанию лимит ~50% downlink. Для librqbit в прототипе только TCP и жёсткий лимит: показательным по пингу прототип не будет.

## 6. NAT

- **librqbit:** только UPnP IGD (`ListenerOptions::enable_upnp_port_forwarding`, по умолчанию false, B4). NAT-PMP/PCP и BEP 55 в исходниках нет (поиск `natpmp|pcp|holepunch` — 0 файлов). Закрытый с закрытым не соединятся.
- **libtorrent:** `enable_upnp` и `enable_natpmp` (= true по умолчанию; в `src/natpmp.cpp` есть PCP). BEP 55 работает автоматически, если исходящее uTP-соединение к пиру с флагом `pex_holepunch` не удалось. Тогда libtorrent находит общего пира (`find_introducer`) и шлёт `rendezvous`, тот рассылает обоим `connect`; локальные и внешние адреса не связываются (L6). Значит, holepunch возможен только для пиров, известных по PEX, и при общем открытом пире — ими станут стартовые узлы.
- **Брандмауэр Windows** (вывод): входящие правила TCP+UDP на порт worker'а ставит установщик (он и так требует повышения прав для Program Files). Без правила Windows покажет запрос при первом `listen`. Для AppContainer нужна capability `internetClientServer` и правило на пакет.

## 7. Расширения для наград

**Сообщение `gp_payout` (BEP 10).** Раздающий добавляет в ext-handshake `m: {gp_payout: id}`; по запросу скачивающего отвечает `{beneficiary (TON-адрес), seedKey (ed25519 worker'а), att, sig}`:
- `att` — подпись wallet-ключа над `{beneficiary, seedKey, expiry}`, делается один раз в controller при включении Earn; у worker'а ключей кошелька нет;
- `sig` — подпись seedKey над `{infohash, nonce скачивающего, peer_id обеих сторон}`.

Скачивающий в конце отправляет в отчёт ([оплата сети](../network-payments.md), [доказательство доставки](../proof-of-delivery.md)) пары `(beneficiary, seedKey, verifiedBytes)`. Ретрансляция чужих данных под своим адресом не исключается, но стоит ретранслятору полосы; сговор владелец уже допустил.

| | librqbit | libtorrent |
|---|---|---|
| Своё ext-сообщение | парсер принимает неизвестный id как `ExtendedMessage::Dyn`, но `PeerExtendedMessageIds` объявляет только `ut_metadata`/`ut_pex`, обработчика нет (B7) → патч реестра расширений ~300 строк | `plugin`/`torrent_plugin`/`peer_plugin`: `add_handshake(entry&)`, `on_extension_handshake`, `on_extended`, отправка через `peer_connection_handle::send_buffer` (L7) |
| Счётчики на пира | `PeerCounters`: `fetched_bytes`, `downloaded_and_checked_pieces`, `times_stolen_from_me`, `times_i_stole`; ключ — `SocketAddr` (B8) | `peer_info::total_download` (непроверенные); точно — `peer_plugin::on_piece` (каждый блок) + `on_piece_pass/failed` у участвовавших пиров, или `block_finished_alert` (endpoint, piece, block; категория `block_progress`) + `piece_finished_alert`/`hash_failed_alert` (L7, L8) |
| Атрибуция piece от нескольких пиров | piece «принадлежит» одному пиру; при краже (steal) запросы прежнего отменяются, а весь `piece_len` засчитывается пиру, записавшему последний блок (`write_to_disk` → `counters.on_piece_completed`, B8) — частичный вклад прежнего теряется; патч ~100 строк | вес по блокам: 1 MiB = 64 блока по 16 KiB; дубли endgame не учитывать — засчитывать блок по `block_finished_alert` (он один на записанный блок, вывод) |
| Плохие данные | при несовпадении хеша отключается пир последнего блока («i am probably a bogus peer»), бан-листа нет (B8) | `create_smart_ban_plugin` (v1), `peer_ban_alert`, `ip_ban_alert` (2.1.1), `set_ip_filter`; в v2 блок проверяется по Merkle-листу (вывод: точный виновник) |

Единица награды для BitTorrent — проверенный piece (уточнение D19): засчитываются байты блоков, записанных до `piece_finished`. Отчёт собирает controller по событиям worker'а после своей проверки BLAKE3 chunk.

## 8. Надёжность, безопасность, сборка под Windows

- **Возобновление.** librqbit: `SessionOptions::fastresume` + `persistence`; при загрузке битовой карты проверяет минимум по piece на файл и случайную выборку (`validate_fastresume`, B10). libtorrent: `save_resume_data` → `write_resume_data_buf` и `read_resume_data`; `have_pieces`/`verified_pieces` (L10). Kill -9 обеим проверить на стенде B2 (сценарий из выбора транспорта).
- **50 GiB / память.** 51 200 pieces — тривиальные битовые карты. В libtorrent ограничить `max_queued_disk_bytes` (= 100 MiB), `hashing_threads` (= 1), `aio_threads` (= 10) (L3). `close_file_interval` на Windows сдерживает рост файлового кэша. Нагрузку CPU от SHA-1+SHA-256 (гибрид) и BLAKE3 измерить.
- **Безопасность librqbit.** 9.1.0 закрыл удалённые падения: глубина bencode, off-by-one в `ut_metadata`, panic в listener, а также запись после 2 GiB при 32-битном `off_t` (B12). Каталога фаззеров в дереве v9.1.0 нет. Автор ikatson — 1 903 коммита, следующий — 38.
- **Безопасность libtorrent.**
  - 2.1.1 — SSRF: адреса от пиров проверяются против локальных (PR 8530), IP-фильтр применяется к DHT.
  - В 2.1.3 (не выпущен) — signed overflow при запросе длиной INT_MAX, переполнение в `merkle_get_layer()`, flood хранилища пиров DHT из одного IPv6-префикса, SSRF web seed по IPv6, ряд гонок `pread_disk_io` (L2).
  - 62 fuzz-цели (`fuzzers/src`, включая `pe_conn`, `ut_metadata`, `utp_stream`, `socks5_udp`, `rtc_*`) (L14).
  - arvidn — 13 061 коммит, следующий — 607: фактически тоже один ведущий, но 20 лет истории.
  - Идентификаторы CVE в NVD не проверял.
- **WebTorrent.** Только сборочный флаг: `webtorrent` DEFAULT ON в CMake, тянет libdatachannel и boost-json. Релиз 2.1.0 прямо пишет, что он «significantly widens the attack surface» (L13) → `-Dwebtorrent=OFF`. Заодно выключить `i2p` и web seeds не добавлять.
- **Лицензии.** librqbit — Apache-2.0 (`Cargo.toml`); libtorrent — BSD-3-Clause, плюс Boost Software License и zlib-уведомления в `LICENSE` (L14). Оба совместимы с закрытым лаунчером при сохранении уведомлений.
- **Сборка libtorrent под Windows.** CMake, C++17, Boost (заголовки asio/system), MSVC, статический `BUILD_SHARED_LIBS=OFF`. OpenSSL помечен RECOMMENDED: без него хеши идут через Windows CNG (`TORRENT_USE_CNG` в `config.hpp`), HTTPS-трекеры и SSL-торренты не нужны (L13). В репозитории есть C-биндинг `bindings/c` (~1 400 строк, varargs): без plugin API, peer_info и своих расширений, нам не подходит.
- **Rust-биндинги на 01.11.2026 (C1):** `libtorrent-sys` 1.0.0 и `libtorrent` 0.1.1 — 2022, заброшены; `lt-rs` 0.1.4 (16.02.2026, 548 загрузок, 6 звёзд, один автор, сборка через b2). Поддерживаемого нет → свой C++-шим + `cxx` и `cmake`-crate в `build.rs` (зависимости через vcpkg с закреплённым baseline).

## 9. Рекомендация и архитектура в worker

**Прототип: librqbit 9.1.0 (форк с тегом, без обновлений вслепую).**
1. Флаг `announce: bool` в `AddTorrentOptions`, передаваемый в `make_peer_rx` и LSD.
2. Реестр BEP 10-расширений с обработчиком `Dyn` и полем в `PeerExtendedMessageIds`.
3. Поблочная атрибуция при краже pieces.
4. Бан-лист адресов после плохого piece.
5. Загрузка начальной битовой карты (через `BitVFactory`).

Транспорт только TCP; UPnP включён; режим прокси = только скачивание без DHT. Upstream-PR по 1 и 5 предложить, но не ждать.

**Первый публичный выпуск: libtorrent 2.1.3+** (до выхода 2.1.3 — 2.1.2 с закреплённым commit RC_2_1 и стендом на `pread_disk_io`; запасной вариант — `posix_disk_io_constructor`). Причины: LEDBAT, BEP 55 + NAT-PMP/PCP для закрытых узлов без relay, поиск без объявления штатными флагами, SOCKS5 UDP, MSE, plugin API для `gp_payout`, атрибуции и seed-only PEX, smart-ban и проверка v2-блоков, fuzzing. Цена — C++/Boost в сборке и свой мост. Гибридный торрент делает переход бесшовным: прототипные v1-клиенты остаются в том же рое.

**Архитектура в сетевом worker (оба варианта за одним IPC-контрактом).** Worker — отдельный процесс без ключей, с ограниченным токеном; единственный писатель torrent-данных в staging (модель B) либо клиент IPC-хранилища (модель A). Команды controller → worker:
- `addRelease{packHash, v2InfoHash, torrentBytes, stagingPath|seedPath(ro), mode: download|seed, havePieces?, announce: bool}`;
- `setAnnounce`, `pause|resume|remove`, `feedPiece{piece, bytes}` (= `add_piece`, байты из хранилища TON/локальные);
- `setPolicy{upBps, downBps, gameRunning, maxConns, uploadSlots, utpTargetDelayMs}`;
- `setNetwork{port, upnp, natpmp, proxy, ipv6, dhtBootstrap[]}`;
- `setPayout{beneficiary, att}` (подписано в controller), `getPeerReport{infohash}`.

События worker → controller: `progress{haveDelta, rates, peers}`, `pieceVerified{piece, contrib:[{peerKey, bytes}]}`, `hashFailed{piece, peers}`, `peerIdentity{peerKey, beneficiary, seedKey, att, sig}`, `metadataReady`, `error`, `listenState{port, mapped, natType}`. Controller на каждый `pieceVerified` проверяет BLAKE3 полностью готовых chunks. При несовпадении — `remove` торрента и пометка релиза. Коммит — после `packHash`.

| Работа | librqbit-прототип | libtorrent-выпуск |
|---|---|---|
| Упаковщик гибридного торрента (Rust) + сверка | 3–4 дня | — (общий) |
| Сессия, IPC-контракт, события | 1–1,5 нед | 2–3 нед (C++-шим + `cxx`) |
| Хранилище (модель A) / staging (B) | 3–5 дней (A) | 3–5 дней (B); A: +3–4 нед |
| Патчи / plugins (`gp_payout`, атрибуция, бан, seed-only PEX) | 1,5–2 нед | 1,5–2 нед |
| Сборка Windows, CI, vcpkg | — | 1–1,5 нед |
| Стенд (2 ПК, kill -9, обновление, игра+раздача, прокси) | 1 нед | 1,5–2 нед |
| **Итого** | **≈ 4–5 нед** | **≈ 7–9 нед** |

## 10. Проверено vs выводы

### Проверено по исходникам и первоисточникам (01.11.2026)

| Код | Источник | Факт |
|---|---|---|
| B1 | [storage/mod.rs](https://github.com/ikatson/rqbit/blob/v9.1.0/crates/librqbit/src/storage/mod.rs) `StorageFactory`, `TorrentStorage` | методы pread/pwrite по `file_id`, `on_piece_completed` |
| B2 | [session.rs](https://github.com/ikatson/rqbit/blob/v9.1.0/crates/librqbit/src/session.rs) `SessionOptions`, `AddTorrentOptions`, `DhtSessionConfig`; [configure.rs](https://github.com/ikatson/rqbit/blob/v9.1.0/crates/librqbit/src/http_api/handlers/configure.rs) | fastresume, persistence, peer_id, ratelimits, disable_upload, LSD, storage_factory, initial_peers |
| B3 | session.rs `make_peer_rx`, `unpause`, `add_torrent` | `announce = !paused && !list_only`; `unpause` → `true`; DHT и LSD с `announce_port` |
| B4 | [listen.rs](https://github.com/ikatson/rqbit/blob/v9.1.0/crates/librqbit/src/listen.rs) `ListenerOptions::default` | `TcpOnly` («once uTP is stable»), `enable_upnp_port_forwarding: false` |
| B5 | [stream_connect.rs](https://github.com/ikatson/rqbit/blob/v9.1.0/crates/librqbit/src/stream_connect.rs) `ConnectionOptions`, `connect` | SOCKS5 только для исходящих TCP-соединений |
| B6 | [librqbit-utp lib.rs](https://github.com/ikatson/librqbit-utp/blob/main/src/lib.rs), `src/congestion/cubic.rs` (06e1c53) | `// TODO: LEDBAT congestion control`, есть только Cubic |
| B7 | [extended/mod.rs](https://github.com/ikatson/rqbit/blob/v9.1.0/crates/peer_binary_protocol/src/extended/mod.rs) | `PeerExtendedMessageIds{ut_metadata, ut_pex}`, `ExtendedMessage::Dyn` |
| B8 | [live/mod.rs](https://github.com/ikatson/rqbit/blob/v9.1.0/crates/librqbit/src/torrent_state/live/mod.rs) `write_to_disk`; `live/STATE.md`; `peers/mod.rs::on_steal`; `peer/stats/snapshot.rs` | один владелец piece, кража, засчёт всего piece последнему, отключение при плохом хеше |
| B9 | [peer_connection.rs](https://github.com/ikatson/rqbit/blob/v9.1.0/crates/librqbit/src/peer_connection.rs) | `Message::Unchoke` безусловно после bitfield |
| B10 | [initializing.rs](https://github.com/ikatson/rqbit/blob/v9.1.0/crates/librqbit/src/torrent_state/initializing.rs) `validate_fastresume` | ≥ 1 piece на файл + выборка |
| B11 | [dht/src/lib.rs](https://github.com/ikatson/rqbit/blob/v9.1.0/crates/dht/src/lib.rs) `DHT_BOOTSTRAP` | два bootstrap; BEP 44 в crate нет |
| B12 | [релиз v9.1.0](https://github.com/ikatson/rqbit/releases/tag/v9.1.0); README; `storage/filesystem/fs.rs` `try_mark_sparse`; GitHub contributors API | исправления падений, гибриды BEP 52, sparse на Windows; BEP-список без 52/55/MSE |
| B13 | [create_torrent_file.rs](https://github.com/ikatson/rqbit/blob/v9.1.0/crates/librqbit/src/create_torrent_file.rs) `choose_piece_length` | v1, 2 MiB |
| L1 | [disk_interface.hpp](https://github.com/arvidn/libtorrent/blob/RC_2_1/include/libtorrent/disk_interface.hpp); [session.cpp](https://github.com/arvidn/libtorrent/blob/RC_2_1/src/session.cpp) `default_disk_io_constructor`; `session_params.hpp` | интерфейс; pread по умолчанию на Windows; «(experimental)» |
| L2 | [ChangeLog](https://github.com/arvidn/libtorrent/blob/RC_2_1/ChangeLog) 2.1.3 «not released», 2.1.0–2.1.2 | исправления pread, overflow, DHT flood, SSRF IPv6 |
| L3 | [settings_pack.cpp](https://github.com/arvidn/libtorrent/blob/RC_2_1/src/settings_pack.cpp), `settings_pack.hpp` | значения по умолчанию из §4–5 и §8 |
| L4 | [torrent_flags.hpp](https://github.com/arvidn/libtorrent/blob/RC_2_1/include/libtorrent/torrent_flags.hpp) | `disable_dht/lsd/pex`, `disable_v1_hashes`, `seed_mode` |
| L5 | [session_handle.hpp](https://github.com/arvidn/libtorrent/blob/RC_2_1/include/libtorrent/session_handle.hpp) | `dht_get_peers`, `dht_announce`, `dht_put_item`, `add_extension`, `set_ip_filter` |
| L6 | [peer_connection.cpp](https://github.com/arvidn/libtorrent/blob/RC_2_1/src/peer_connection.cpp) (rendezvous при неудачном uTP), `bt_peer_connection.cpp::on_holepunch`, `peer_list.cpp` (`pex_holepunch`) | автоматический BEP 55 через introducer |
| L7 | [extensions.hpp](https://github.com/arvidn/libtorrent/blob/RC_2_1/include/libtorrent/extensions.hpp), `peer_connection_handle.hpp` | хуки handshake/extended/piece/piece_pass, `send_buffer` |
| L8 | [alert_types.hpp](https://github.com/arvidn/libtorrent/blob/RC_2_1/include/libtorrent/alert_types.hpp), `extensions/smart_ban.hpp` | `block_finished_alert` (block_progress), `hash_failed_alert`, `peer_ban_alert`, `ip_ban_alert` |
| L9 | [create_torrent.cpp](https://github.com/arvidn/libtorrent/blob/RC_2_1/src/create_torrent.cpp), `create_torrent.hpp` | таблица piece size; гибрид по умолчанию, `v1_only` «mainly for tests» |
| L10 | [torrent_handle.hpp](https://github.com/arvidn/libtorrent/blob/RC_2_1/include/libtorrent/torrent_handle.hpp), `add_torrent_params.hpp` | `add_piece`, лимиты, `connect_peer`, `set_max_uploads`, `have_pieces`, `verified_pieces` |
| L11 | [utp_stream.cpp](https://github.com/arvidn/libtorrent/blob/RC_2_1/src/utp_stream.cpp) `do_ledbat` | LEDBAT по RFC 6817 |
| L12 | [udp_socket.cpp](https://github.com/arvidn/libtorrent/blob/RC_2_1/src/udp_socket.cpp); `session_impl.cpp` `set_proxy_settings` | SOCKS5 UDP ASSOCIATE для UDP-сокета |
| L13 | [CMakeLists.txt](https://github.com/arvidn/libtorrent/blob/RC_2_1/CMakeLists.txt); `config.hpp`; релизы [2.1.0](https://github.com/arvidn/libtorrent/releases/tag/v2.1.0), [2.1.1](https://github.com/arvidn/libtorrent/releases/tag/v2.1.1) | webtorrent ON, OpenSSL RECOMMENDED, CNG; предупреждение о WebTorrent; pread по умолчанию; SSRF PR 8530 |
| L14 | `fuzzers/src` (62 файла), `LICENSE`, `bindings/c` | фаззинг, BSD-3 + Boost + zlib, минимальный C API |
| L15 | [torrent_info.hpp](https://github.com/arvidn/libtorrent/blob/RC_2_1/include/libtorrent/torrent_info.hpp) `load_torrent_limits` | 10 000 000 B, 0x200000 pieces, 3 млн токенов |
| C1 | crates.io API: `libtorrent-sys`, `libtorrent`, `lt-rs`, `librqbit`; GitHub API `zko-jin/lt-rs` | версии и даты из §8 |

Спецификации: [BEP 10](https://www.bittorrent.org/beps/bep_0010.html), [BEP 47](https://www.bittorrent.org/beps/bep_0047.html), [BEP 52](https://www.bittorrent.org/beps/bep_0052.html), [BEP 55](https://www.bittorrent.org/beps/bep_0055.html).

### Выводы и оценки (не проверены)

- Размеры info-dict для раскладки chunk-файлов (~8/13 MB) — оценка ~110–150 B на запись.
- Что libtorrent доверяет `have_pieces` из resume без перехеширования — по документации, на стенде не проверено.
- Блок v2 с плохими данными банится точно; `block_finished_alert` выдаётся ровно один раз на записанный блок.
- `unchoke_slots_limit=0` останавливает upload без разрыва соединений.
- +пинг от LEDBAT при `utp_target_delay` 100 ms; доля SOCKS-сервисов VPN без UDP.
- Поведение брандмауэра Windows/AppContainer; безопасность SHA-1 для нашей модели угроз (аргумент, не аудит).
- Все сроки работ.

## 11. Вопросы владельцу

1. Принимаете однофайловый гибридный торрент на PCK, piece 1 MiB, с v2 infohash (32 B) в контракте и `.torrent` внутри bag хранилища TON?
2. Модель записи для выпуска: B (worker пишет только в staging под ограниченным токеном, controller проверяет и коммитит) или строго A (worker не пишет на диск, +3–4 недели C++)?
3. Во время игры по умолчанию раздача на паузе (upload = 0) или ограничена? Скачивание во время игры — с лимитом или на паузе?
4. Согласны на свою версию PEX, которая не рассылает скачивающих? Тогда они не попадут в чужие списки, но и сами не будут введены (holepunch к ним возможен, только когда они раздают).
5. Прототип на форке librqbit (TCP-only, без MSE/NAT-PMP/BEP 55) — допустимо, что поведение по пингу и NAT на нём не показательно и меряется только на libtorrent?
6. В режиме VPN/SOCKS5 без UDP: только скачивание без DHT (поиск через стартовые узлы и сохранённых пиров) — приемлемо?
7. Свой префикс peer ID `-GP0100-` (рой виден как DODGED) или нейтральный?
