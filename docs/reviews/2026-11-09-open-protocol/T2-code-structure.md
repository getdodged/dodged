# T2. Структура кода под открытый протокол v1

9 ноября 2026 · архитектор структуры кода · **только чтение**: изменён только этот файл, ничего не собиралось. Использованы чтение файлов, `wc -l`, `grep`, `cargo metadata --no-deps`. Вход — [спецификация открытого протокола v1, ред. 2](../../open-protocol-v1.md) (решения владельца 09.11 приняты, §13), правила [`store/AGENTS.md`](../../../AGENTS.md), [`store/README.md`](../../../README.md), [`launcher/README.md`](../../../launcher/README.md), прежние правила структуры — [`docs/mvp-code-structure.md`](../../mvp-code-structure.md). Строки считаются `wc -l` вместе со встроенными тестами, если не сказано иначе.

## Итог

1. Сейчас в лаунчере ≈ 54 100 строк Rust (без `vendor/`) в 8 крейтах и приложении, ≈ 5 700 строк TS/TSX и 1 477 строк Tolk. Примерно пятую часть Rust-кода (≈ 11 000 строк) спецификация делает мёртвой или заменяет: подписка и награды, Godot-bootstrap, `swarm-ctl` с профилями и наградами, индекс каталога модератора, UpdateRegistry, манифест v1/v2 и всё семейство контрактов 4.1.
2. Мешает не столько размер, сколько то, что одно правило живёт в нескольких местах: очистка текста — в 5 местах, «сеть» — в 5 представлениях, «игра» — в трёх (`gameId`, `GameIdentity`, адрес GameSale), коды операций — в 4 копиях, CBOR и маяк серверов — в Rust и C#, контекст запуска пишется через `json!`, а в C# читается поиском подстрок.
3. Целевая структура — «один документ GPP — один модуль»: деньги и права — `contracts/` с зеркалом в `dodged-ton`; байтовые форматы вне цепи (идентификаторы, тексты, CBOR, DHT-ключи, `GPWHO2`, SDK, контекст, права, билет, маяк) — один лёгкий крейт `dodged-proto` (переименованный `dodged-sdk-proto`); JSON-объекты (манифест v3, `content`, страница, список куратора) — `dodged-package`; транспорт — `dodged-net`; политика эталона (выдержка, каталог, окно оплаты, обновление) — отдельные модули приложения.
4. Источник истины: у каждого формата один эталон, из которого выгружаются JSON-векторы в `store/spec/vectors/`; остальные реализации — зеркала, проверяемые этими векторами. Коды операций, раскладки сообщений и коды ошибок уже лежат в ABI компилятора Tolk (`contracts/build/*.json`, поле `abi.declarations[].prefix` и `fields`), поэтому JS и Rust должны сверяться с ним, а не вести свои таблицы.
5. Порядок: сначала три удаления без замены (подписка и награды → профиль и `swarm-ctl` → Godot), затем общий дом форматов и каталог `spec/`, затем параллельно контракты, пакет v3, сеть и запуск. Индекс модератора, манифест v1/v2, `GPWHO1`, `ticket/2` и `NetworkAccess::Game` удаляются в том же шаге, где появляется замена; `NATIVE_ALLOWLIST` — последним.
6. Попутная находка: удаление `ProfileRecord` закрывает живую утечку. Невидимый узел сам отправляет подписанную запись с открытым ключом кошелька каждому новому раздающему (`launcher/crates/dodged-net/src/net_role.rs:653-670`, `:842-856`), хотя по §7.2 раздающий кошелька качающего видеть не должен.

## 1. Инвентаризация

### 1.1 Крейты и каталоги

| Каталог | Назначение | Строк (всего; тесты) | Крупные файлы и что в них смешано |
| --- | --- | --- | --- |
| `launcher/crates/dodged-core` | библиотека релизов, установка, запуск native, BYOA, настройки, **Godot-bootstrap** | 11 274 (src 10 502 + tests/examples 772) | `game.rs` 2 359 (код 1 596): допуск по allowlist, подготовка, проверка дерева, запуск, контекст `json!`, канал SDK. `library.rs` 1 630 (955): журнал релизов. `originals.rs` 1 401: поиск оригиналов Steam. `bin/prepare.rs` 1 349: **конвертер Dzmp** (PBO, PAA, рельеф, `--dzmp-root`) — код одной игры, а не лаунчера. `lib.rs` 953: Godot-bootstrap, вшивает патч 23,9 МБ через `include_bytes!` (`lib.rs:31-42`) |
| `launcher/crates/dodged-ipc` | кадры main ↔ роль `net` | 745 | `lib.rs` 730: кадры + `Request`/`Event` + `ProfileRecord` + правило ника + `is_hidden_char` |
| `launcher/crates/dodged-net` | роль `net`: iroh, DHT, рой, PackStore, раздача | 12 047 | `pack_swarm.rs` 2 614 (код 1 044). `net_role.rs` 2 185 (1 514): `run()` — один цикл на 560 строк (`:565-1127`). `packstore.rs` 1 614. `bin/dodged_net_peer.rs` 1 392: узел-раздатчик + упаковщик native + staging Godot-релиза и каталога. `discovery.rs` 1 061. `swarm_ctl.rs` 975: outboard + награды + профили. `pack_blobs.rs` 946, `serve.rs` 749. `manifest.rs` 337: обёртка манифеста + индекс модератора |
| `launcher/crates/dodged-package` | форматы пакета v1/v2 и оригинальных ассетов | 1 638 (`tests.rs` 594) | `release.rs` 483: v1 + v2 + Godot + native в одном разборе |
| `launcher/crates/dodged-roles` | процессы ролей, AppContainer, Job | 4 298 (3 036 + 1 262) | `lib.rs` 1 284 (супервизор), `sandbox.rs` 969 |
| `launcher/crates/dodged-sdk-proto` | канал SDK, канонический CBOR, доверенность и билет | 1 328 | `ticket.rs` 663 со своей мини-ячейкой TON (`ticket.rs:405-505`) |
| `launcher/crates/dodged-ton` | адреса и тела семейства 4.1, разбор хранилищ, чтения L1 с доказательствами | 7 910 (5 479 + 2 431) | `lite/` 2 858 (L1). `bin/gp_distribute.rs` 939 — сервер закрытия месяцев. `reads.rs` 730, `lib.rs` 491: адреса, тела покупки, ключи устройств, `Played`/`Served`, внешние сообщения |
| `launcher/crates/dodged-wallet` | ключи, подпись транзакций, доверенность, брокер SDK | 3 136 | `lib.rs` 1 025: кошелёк + `SdkBroker` + `ProfileRecord` + подпись `Played`/`Served` |
| `launcher/src-tauri` | приложение `dodged.exe` | 11 730 | `sharing_commands.rs` 3 253 (код ≈ 1 820), `sharing_commands/games.rs` 1 479, `subscription.rs` 1 327, `wallet_commands.rs` 1 148 (кошелёк + браузер серверов + маяк `GPSRV1`), `sharing_commands/catalog.rs` 829, `ton_reads.rs` 769, `main.rs` 611 |
| `launcher/src` | интерфейс React | 5 721 TS/TSX + 2 746 CSS | `App.tsx` 1 584 — один компонент на все экраны |
| `launcher/tests/ui` | сценарии Playwright | 3 759 | — |
| `launcher/vendor` | форки iroh-blobs и librqbit-dht | 27 282 + 3 846 | не трогать |
| `contracts/src` | семейство 4.1 на Tolk | 1 477 | `model.tolk` 457 (константы, хранилища, сообщения, адреса, помощники вместе), `player-profile.tolk` 438, `game-sale.tolk` 233, `store-root.tolk` 155, `receipt.tolk` 113, `update-registry.tolk` 81 |
| `contracts/{lib,tests,scripts}` | обёртки, Sandbox, testnet | 280 + 1 480 (66 тестов) + 1 141 | `tests/platform.test.mjs` 777 (32 теста подписки и наград), `lib/mvp.mjs` 280 со своей таблицей кодов |

Самый большой тип приложения — `SharingState` (`src-tauri/src/sharing_commands.rs:228-253`, 12 полей). Его методы занимают ≈ 1 275 строк в `sharing_commands.rs:295-1570` и ≈ 990 строк в `games.rs:311-1303`: жизнь роли, очередь загрузок, переход на новый релиз, передача в библиотеку, поиск оригиналов, подготовка, запуск, брокер SDK, плюс крючки подписки.

Tauri-команд 43 (`src-tauri/src/main.rs:520-563`); 6 из них — Godot-bootstrap, 3 — подписка, 2 — каталог модератора.

### 1.2 Зависимости между крейтами (факт `cargo metadata`)

```text
src-tauri  ─► core, ipc, net, package, roles, sdk-proto, ton, wallet
core       ─► ipc, package, roles, sdk-proto           (dev: wallet)
net        ─► ipc, package, vendor/iroh-blobs, vendor/librqbit-dht
wallet     ─► ipc, sdk-proto
roles      ─► ipc                                       (dev: sdk-proto)
ipc, package, sdk-proto, ton ─► ни от кого из наших
```

Расхождения с [`mvp-code-structure.md`](../../mvp-code-structure.md): там `ton ─► ipc` (на деле `ton` ни от кого не зависит) и «wallet — ни от кого» (на деле `wallet` тянет `ipc` ради `ProfileRecord` и `is_hidden_char`, `dodged-wallet/src/lib.rs:12-13`, и `sdk-proto` ради билета). Документ нужно поправить вместе с первым шагом перехода.

### 1.3 Одно правило в нескольких местах

| Правило или формат | Где живёт сейчас | Чем плохо |
| --- | --- | --- |
| Очистка текста от управляющих и bidi-символов | `dodged-ipc/src/lib.rs:229` (широкий список Cc/Cf/Zl/Zp), `dodged-net/src/manifest.rs:189` (узкий список), `dodged-package/src/lib.rs:63` (пути), `dodged-package/src/attribution.rs:145`, `launcher/src/api.ts:407` | пять разных списков; по §3.5 и §5.1 одно правило очищает и `meta.title` в окне оплаты, и страницу |
| Ник | `dodged_ipc::validate_nickname` (1–32 символа), `dodged_wallet::sanitize_nickname` (`lib.rs:936`), `dodged_sdk_proto::ticket::ticket_nickname` (`ticket.rs:369`: 32 **байта**, bidi не убирает), `api.ts:403`, C# `DodgedSdk.cs:326` | 32 символа против 32 байтов |
| Сеть TON | строка `"ton-testnet"` (`dodged-core/src/game.rs:37`, `:65`; `src-tauri/src/ton_reads.rs:45`), `Network::Testnet` (`dodged-ton/src/lite/config.rs`), `TESTNET: bool` (`wallet_commands.rs:43`), `i32 −3/−239` (`ticket.rs:13-14`), `"network": "testnet"` в `src-tauri/ton/testnet.json` | спецификация вводит `network: int32` в данные StoreRoot (§2) — нужно одно представление |
| Идентичность игры | `game_id: u64` (≈ 100 сигнатур: `games.rs` 27, `sharing_commands.rs` 20, `library.rs` 18, `ton_reads.rs` 14), `GameIdentity { network, store_root, game_sale }` с ключом `blake3(JSON)` (`game.rs:29-61`), адрес GameSale | по §2 ключ всего — `GameKey`, а `gameId` только для людей |
| Коды операций | префиксы структур в `contracts/src/model.tolk:302-453`, таблица `OP` в `contracts/lib/mvp.mjs:13-25`, константы `dodged-ton/src/lib.rs:294`, `:376-383`, теги `dodged-wallet/src/device_key.rs:17-18` | четыре ручные копии; компилятор уже выдаёт их в ABI |
| Раскладки хранилищ и сообщений | структуры Tolk (`model.tolk:85-185`), построители Rust (`dodged-ton/src/lib.rs:152-374`), разборщики Rust (`reads.rs`), построители JS (`lib/mvp.mjs:56-63`, `:129-141`) | сверяются векторами `addresses.json`/`reads.json` — это правильно, но таблицы ведутся руками |
| Правило созревания релиза | `maturedCurrent` (`contracts/src/update-registry.tolk:15-18`), `matured` (`dodged-ton/src/reads.rs:513-524`) | спецификация переносит правило в GameSale и обязывает клиента применять его по `gen_utime` |
| Газовый бюджет покупки | `PURCHASE_GAS = 0.35` (`contracts/src/game-sale.tolk:21`), `REFERRAL_GAS` (`model.tolk:29`), `PURCHASE_GAS_MARGIN_NANOTON = 0.5` (`src-tauri/src/ton_reads.rs:384`) | при бюджетах в единицах газа (§3.8) сумма к отправке должна считаться в одном месте |
| Константы сплита | `model.tolk:14-18`, `lib/mvp.mjs:10-11`, тексты интерфейса | Rust понадобится расчёт для окна оплаты («20 %: раздающим (k узлов)») |
| Канонический CBOR | `dodged-sdk-proto/src/lib.rs:51-190`, C# `DodgedCbor` (`My project/Assets/Dzmp/Scripts/Net/DodgedSdk.cs:909`) | `GPWHO2` (§4.3) тоже CBOR — без общего кодека появится третья реализация |
| Билет и доверенность, хеш ячейки TON | `dodged-sdk-proto/src/ticket.rs` (общий с SERVER через `path`), C# `DodgedDelegation` (`DodgedSdk.cs:1026`, своя `Cell` на `:1235`), `tonlib_core` в `dodged-ton` и кошельке | сознательно лёгкая копия; держится на `ticket-vectors.json` |
| Маяк серверов | `wallet_commands.rs:723-772` (Rust), C# `DodgedSdk.cs:59-60`, SERVER `dzmp-net` (вне `store/`, в этой рабочей копии не найден) | §6.9 меняет на `GPSRV2` с обязательными полями; сейчас в разборе обязательны поля одной игры (`BeaconInfo`, `wallet_commands.rs:731-742`) |
| DHT-ключ серверов | `dodged-net/src/discovery.rs:84-89`, SERVER | новая формула `serverKey/2` от `GameKey` |
| Контекст запуска | писатель — `json!` в `game.rs:430`; читатели — поиск строк в C# (`DodgedSdk.cs:458`, `:588`) и `Dzmp/Scripts/Sim/Core/DodgedLaunch.cs` | нет типа; §6.5 добавляет `game` и `permissions` |
| Манифест | читатель — типы `dodged-package`; писатель — `json!` в `dodged_net_peer.rs:148-156`, `:464-470`; обёртка-двойник `dodged_net::ReleaseManifest` (`dodged-net/src/manifest.rs:24-91`) | схема описана дважды, а `dodged-net` повторно экспортирует типы пакета |
| ID игрока `gp_…` | `dodged_wallet::canonical_account` (`lib.rs:925-932`), C# `DodgedSdk.cs:56`, SERVER, `tools/simserver` | держится на векторах |
| Описание развёртывания | `contracts/.deploy/testnet.deployment.json`, `launcher/src-tauri/ton/testnet.json`, `launcher/crates/dodged-ton/tests/vectors/testnet/deployment.json` (старое семейство 4.1) | три файла; спецификация вводит один паспорт семейства (§2) |

## 2. Что спецификация делает мёртвым кодом

Колонка «кто вызывает» проверена `grep` по `crates/` и `src-tauri/`.

### 2.1 Удалить сразу, без замены

| Что | Где | Строк | Кто вызывает | Замечание |
| --- | --- | --- | --- | --- |
| Подписка, отметки `Played`, отчёты `Served`, закрытие месяца в приложении | `src-tauri/src/subscription.rs` | 1 327 | `main.rs:16-17`, `:346`; `sharing_commands.rs:439`, `:464`, `:1118`, `:1312`, `:1362`, `:1538`; `games.rs:770`, `:1161`, `:1187`, `:1417`; `wallet_commands.rs:333`; тесты `ton_reads.rs` | **`subscription::wallet()` (`:528-531`) — общий держатель кошелька для запуска игры и брокера SDK** (`games.rs:1161`, `:1417`); перенести в `wallet_commands.rs` до удаления |
| Сервер закрытия месяцев `gp_distribute` | `dodged-ton/src/bin/gp_distribute.rs` | 939 | отдельный бинарник | — |
| Тела ключей устройств, `Played`/`Served`, `Distribute`, внешние сообщения, `slot_key`, периоды, `PurchaseWhat::Period` | `dodged-ton/src/lib.rs:32-51`, `:281-292` (вариант `Period`), `:361-491` | ≈ 155 | `subscription.rs:24-26`, `gp_distribute.rs:26`, `tests/parity.rs` | `profile_address` остаётся (новая раскладка профиля) |
| Месяц, слоты, права наград, условия наград | `dodged-ton/src/reads.rs:214-247`, `:250-479` | ≈ 265 | `providers.rs:21`, `:160-200`; `subscription.rs:22`, `:167-275`; `gp_distribute.rs:417` | разбор профиля пишется заново под `{referrer, bound}` |
| Чтения профиля и условий наград | `dodged-ton/src/providers.rs:79-85`, `:159-200` | ≈ 50 | `ton_reads.rs:337`, `:654`; `gp_distribute.rs:158` | — |
| Подпись `Played`/`Served` ключом устройства | `dodged-wallet/src/lib.rs:668-697`, `device_key.rs:16-18`; тест `tests.rs:581-633` | ≈ 90 | `subscription.rs:313`, `:328`, `:563`, `:627` | ключ устройства остаётся: он подписывает билет |
| Крючки наград в приложении: учёт `Served`, кошелёк наград роли | `sharing_commands.rs:147-152`, `:185-225`, `:432-440`, `:464`, `:1311-1313`, `:1362-1405` (поле `reward_wallet`), `:1526-1560`, `:1654`, `:1677` | ≈ 110 + ≈ 200 тестов | — | вернётся в другом виде как журнал чаевых (§7.3), уже без денежного смысла «прав» |
| Награды в роли: `RewardTo`, `RewardWallets`, `learn_reward_wallets`, событие `Served` | `dodged-net/src/swarm_ctl.rs:440-468`, `:552-585`; `net_role.rs:597-598`, `:627`, `:1042`, `:1071`, `:1287-1342`; `dodged-ipc/src/lib.rs:154-159`, `:263-265`, `:290-292`, `:355-361` | ≈ 200 | живые вызовы `net_role.rs:1042`, `:1071` | кошелёк чаевых переезжает в запись `GPWHO2` (ключ 7) |
| Профиль игрока `ProfileRecord` и `PutProfile` | `dodged-ipc/src/lib.rs:161-213`, `:293-299`, `:308`; `dodged-wallet/src/lib.rs:12`, `:825-835`; `wallet_commands.rs:473-483`; `sharing_commands.rs:244-246`, `:1485-1525`; `net_role.rs:572`, `:653-670`, `:813-873` | ≈ 220 + тесты | **живой путь**: `set_profile` → `put_profile` → IPC → роль → `push_profile_to_peer` новым раздающим | закрывает утечку ключа кошелька раздающим; правило ника переезжает в `dodged-proto::text` |
| `swarm-ctl/1` кроме outboard (`Hello`/`Bye`, `Profile*`, кэш чужих профилей) | `dodged-net/src/swarm_ctl.rs` | 975 → остаётся ≈ 150 | `fetch_profile_from_peer` — вызовов нет; `profile_key` (`discovery.rs:73-82`) — вызовов нет | `fetch_outboard` (`:390-439`) и `import_from_base` (`:586-630`) нужны обновлению (`net_role.rs:1056`; тест `pack_swarm.rs:2254`) — переносятся в `outboard.rs` |
| Флаг `--reward-wallet` узла-раздатчика | `dodged_net_peer.rs:71`, `:91-132` | ≈ 45 | — | — |
| Godot-bootstrap: загрузка шаблона, патч `gpd1-zstd`, демо, учёт процесса плеера | `dodged-core/src/lib.rs` (≈ 880 из 953; остаются `atomic_json`, `write_new`), `manifest.rs` 193, `patch.rs` 287, `demo.rs` 238, `download.rs` 480, `process.rs` ≈ 500 из 512 (остаётся тип `Player`), `examples/bootstrap_probe.rs` 60 | ≈ 2 640 | `main.rs:19`, `:42`, `:80-296`, `:333`, `:422-444` | у `dodged-core` уходят зависимости `flate2`, `reqwest`, `sha2` (`Cargo.toml:15`, `:18`, `:21`); `zstd` остаётся для `bin/prepare.rs` |
| Вшитые ассеты Godot | `launcher/assets/bootstrap-demo.pck`, `bootstrap-manifest.json`, `godot-dev.gpd.zst` (23,9 МБ), лицензии Godot | — | `include_bytes!` в `lib.rs:31-42` | EXE лаунчера худеет примерно на 24 МБ |
| Команды и состояние bootstrap | `main.rs:27-86` (`ViewState`, `LauncherState` — сжать до ошибки запуска и версии), `:87-296`, `:422-444` (цикл `demo_running`), 6 команд в `:522-527` (`get_status`, `:521`, остаётся в сжатом виде) | ≈ 250 | `api.ts:46-66` | сигнал «игра запущена» для роли остаётся только у native (`games.rs:1157`) |
| Интерфейс подписки, наград PLAY, демо | `src/Subscription.tsx` 109; части `EarnPanel.tsx` (235; переключатель «Раздавать» остаётся); демо-карточки `catalog.ts`; `api.ts:200-225`; ветки `App.tsx` | ≈ 600 | — | вместе с тестами `tests/ui` |
| Читатель UpdateRegistry | `dodged-ton/src/reads.rs:481-547` | 67 | только `tests/reads.rs:77-95`; обновителя в лаунчере нет | — |
| Поиск «Мои игры» перебором GameSale | `dodged-ton/src/providers.rs:326-352` (`purchases`) | 27 | только тест `ton_reads.rs:624` | противоречит §5.2 «витрина не перебирает реестр» |

Вне `launcher/` и `contracts/`, но затронуто удалением Godot: `tools/package_preview.py:89-139`, `:178-190` проверяет ассеты bootstrap (меняется в том же шаге, иначе ломается упаковка); `runtime/` (рецепт, патч Godot, данные сборки), `tools/runtime/` (2 578 строк Python), `engine/`, Godot-фикстуры в `tests/fixtures/` — решение владельца (архив).

### 2.2 Удалить вместе с заменой

| Что | Где | Строк | Кто вызывает | Чем заменяется |
| --- | --- | --- | --- | --- |
| Индекс каталога модератора | `dodged-net/src/manifest.rs:17-22`, `:93-192` (+ тесты `:273-332`); `src-tauri/src/sharing_commands/catalog.rs` 829; `ton_reads.rs:288-300`, `:440-445` (`ton_catalog`); `dodged-ton/src/reads.rs:161-175` (`CatalogPtr`); `stage-catalog` в `dodged_net_peer.rs:157`; `src/TonTestnet.tsx` 182; `App.tsx:111-182` | ≈ 1 300 | команда `network_catalog` (`main.rs:551`), UI | страницы и списки кураторов (шаг K1). Очистку текстов `manifest.rs:188-192` перенести в `dodged-proto::text` |
| Экран модерации | **в интерфейсе нет** (`grep "модер\|moderat" src` — 0 совпадений) | — | роль модератора живёт в `store-root.tolk:47-83` (`Approve`, `Hide`, `SetCatalog`), `contracts/scripts/publish-testnet.mjs` (`approve`, `catalog`), `RootState.moderator` (`reads.rs:184`) | открытый `Register` и кураторы |
| Манифест v1, Godot-пакет, закрытый v2 (`deny_unknown_fields`) | `dodged-package/src/release.rs` 483 и `tests.rs` 594 — переписать; обёртка `dodged-net/src/manifest.rs:24-91`; `stage-release` (`dodged_net_peer.rs:138-156`); писатель `json!` (`:464-470`) | ≈ 1 200 | `games.rs`, `sharing_commands.rs`, `game.rs`, `library.rs` | манифест v3, `content`, `page` (шаг P1) |
| `GPWHO1` на postcard, ключи `dodged/v1/*`, объявление каждого объекта | `discovery.rs:21`, `:26`, `:55-92`, `:119-221`; `net_role.rs:288-303` и вызовы `:633`, `:809`, `:914` | ≈ 200 | роль `net`, SERVER (ключ серверов) | `GPWHO2`, `contentKey(R)`, `serverKey(G)` (шаги N2, N3) |
| ALPN `iroh_blobs::ALPN` | `net_role.rs:435`, `pack_blobs.rs:151`, `pack_swarm.rs:914`; псевдоним `dodged-net/src/lib.rs:42-43` | — | все соединения данных | одна константа `dodged/blobs/1` (шаг N1) |
| Билет v2 | `dodged-sdk-proto/src/ticket.rs:43-44`, `:289-303`; C# `DodgedSdk.cs:55` | ≈ 40 | кошелёк, SERVER, C# | `ticket/3` с `gameKey` (шаг L3) |
| `NetworkAccess::Game` (все три capability каждой игре) | `dodged-roles/src/sandbox.rs:47-57`, `:328-333`; `dodged-core/src/game.rs:1562-1563` | ≈ 20 | запуск игр | права манифеста → capabilities (шаг L1) |
| Семейство 4.1 целиком и его зеркало в Rust (`FAMILY`, админ, модератор, казна, `SetHidden`, `SetFees`, `Approve`, `first`) | `contracts/src/*` 1 477; `dodged-ton/src/lib.rs:24`, `:152-229`; `reads.rs:177-212`; `lib/mvp.mjs`; тесты и скрипты | — | вся работа с TON | семейство `dodged-open-1` (шаги C1–C3) |
| Ручной запас газа | `ton_reads.rs:378-384` | ≈ 7 | `purchase_intent` | расчёт из паспорта семейства в `dodged-ton::body` (шаг C2) |
| Закреплённое развёртывание | `src-tauri/ton/testnet.json`, `dodged-ton/tests/vectors/testnet/deployment.json` | — | `ton_reads.rs:34` | паспорт `spec/families/dodged-open-1/testnet.json` (шаг C3) |

### 2.3 Удалить последним

| Что | Где | Строк | Почему последним |
| --- | --- | --- | --- |
| `NATIVE_ALLOWLIST` и `NativePolicy` | `dodged-core/src/game.rs:63-92` | 30 | по §10 и §6.7: до прав манифеста, UI-ограничений Job, `ticket/3`, контекста `game` и выдержки он — единственная защита от входа одной игры на сервер другой |

### 2.4 Не мёртвое, но не на своём месте

- `dodged-core/src/bin/prepare.rs` (1 349) — конвертер одной игры (Dzmp). По правилу «упаковщик общий, без специализации под Dzmp» его место — в пакете игры (`payload.prepare`, §4.1), а не в крейте лаунчера. Перенести вместе с упаковщиком v3 (шаг P2); сам лаунчер от этого не зависит.
- Браузер серверов и проверка маяка (`wallet_commands.rs:594-772`) — не кошелёк; переезжают в `servers.rs` при переходе на `GPSRV2`.
- `SdkBroker` в кошельке (`dodged-wallet/src/lib.rs:993-1022`) — поведение брокера, а не подпись; переезжает в приложение перед `pay_invoice`.

## 3. Целевая структура

### 3.1 Принцип

Один документ GPP — один модуль; протокол (ОБЯЗАН) отдельно от политики эталона; формулы без ввода-вывода; ввод-вывод только там, где процесс владеет ресурсом. Новых слоёв нет: добавляется один крейт форматов (переименованием) и каталог `spec/` с файлами данных.

### 3.2 Дерево

```text
store/
  spec/                                   ← новое: GPP, паспорта семейств, векторы (CC0-1.0)
    registry.json                         GPP-0: коды, теги, магии, ALPN, биты прав, requires, kind, словарь меток, резерв 4.1
    families/dodged-open-1/            паспорт по сетям + ABI компилятора (выгружает contracts/scripts/export-family.mjs)
    vectors/{ton,package,net,sdk,identity,servers,wallet}/ + text.json
  contracts/                              семейство dodged-open-1 (раздел 7)
  launcher/
    crates/
      dodged-proto/        (было dodged-sdk-proto) байтовые форматы вне цепи, без I/O
        ids.rs                  Network (−239/−3), GameKey, ссылки dodged://          GPP-1
        text.rs                 очистка текстов, правило ника                             GPP-1
        cbor.rs                 канонический CBOR (один кодек для SDK и GPWHO2)           GPP-1
        dht.rs                  contentKey(R), serverKey(G)                               GPP-5
        whoami.rs               GPWHO2: запрос, ответ, запись, подпись                    GPP-5
        permissions.rs          права манифеста и правило «не больше объявленного»        GPP-7
        context.rs              LaunchContext schema 1, PrepareContext                     GPP-7
        sdk.rs                  кадры 1–5, Welcome 1–6, features, методы, ошибки, serve   GPP-7
        ticket.rs   (фича)      Delegation, ticket/3, биты прав, schema_hash              GPP-8
        gpsrv.rs    (фича)      маяк GPSRV2, обязательные поля info                       GPP-9
      dodged-package/        JSON-объекты пакета, без I/O в библиотеке
        manifest.rs             манифест v3 (format, kind, gameKey, requires, permissions, sdk, payload)
        content.rs              content.json, транспортные паки, пределы
        page.rs  list.rs        страница игры, список куратора, метки
        path.rs                 ключ путей NFC + casefold
        assets.rs attribution.rs  original-assets (byoa/1), как сейчас
        plan.rs                 план native-пакета (перенос из dodged_net_peer)
        bin/dodged_pack.rs   CLI упаковщика (файловый I/O только здесь)
      dodged-ton/            зеркало семейства + L1
        family.rs               паспорт семейства (коды, network, константы)
        address.rs body.rs      адреса с network; Register, TopUp, Publish, SetTerms, Guard, Purchase с TipList
        read.rs                 разбор хранилищ open-1
        release.rs              effective(t) (ОБЯЗАН), enable_at (эталон, выдержка), переезд S → S′
        split.rs invoice.rs     сплит для окна оплаты; Invoice с meta: разбор и проверка
        lite/  providers.rs     L1 без изменений по сути; режим «свежесть + сверка с 2 liteserver» для updater
      dodged-wallet/         ключи, подпись транзакций, доверенность, подпись билета; без брокера и профилей
      dodged-ipc/            main ↔ net: кадры postcard, Request/Event
      dodged-net/            роль net
        wire.rs                 ALPN dodged/blobs/1 и dodged/outboard/1 — одна константа на ALPN
        outboard.rs             outboard/1 (из swarm_ctl.rs)
        discovery.rs            DHT, ответчик GPWHO2, лимиты (форматы — из proto)
        candidates.rs           отбор кандидатов: поиск на каждую загрузку, ≤ 256, /24 и /48, «отдай или замени», кэш
        pack_swarm.rs pack_blobs.rs packstore.rs serve.rs net_role.rs
        bin/dodged_seed.rs   узел-раздатчик (из dodged_net_peer без упаковщика и staging)
      dodged-roles/          супервизор ролей и песочница; capabilities из proto::permissions
      dodged-core/           библиотека по GameKey, установка, запуск native, BYOA, согласия, журнал чаевых, настройки
      dodged-sdk-core/       новое, cdylib: C ABI над proto::sdk для любых движков (§6.6)
    src-tauri/src/
      main.rs                   только сборка состояния и команды
      wallet_commands.rs        кошелёк (+ общий держатель WalletStore вместо subscription::wallet)
      ton.rs                    (было ton_reads.rs) доступ к L1, закреплённое семейство
      sharing_commands.rs games.rs  роль, загрузки, установка, запуск — без крючков подписки
      sdk_host.rs               брокер: persona, ticket/3, pay_invoice, check_receipt, событие payment_window
      payment.rs                окно оплаты, пороги, выбор получателей чаевых
      releases.rs               выдержка, тревоги (frozen, pendingTerms, invoiceKey, malware)
      catalog/                  кураторы, метки, «Новинки», пометка копий
      servers.rs                браузер серверов, GPSRV2
      publish.rs                Register → Publish, журнал публикаций, «Это не вы? Заморозить»
      updater.rs                запись лаунчера, 48 ч, frozen, свежесть доказательства
    src/                        интерфейс: новые экраны отдельными компонентами, App.tsx не переписывается
  sdk/csharp/                   тонкая обёртка над dodged-sdk-core (сейчас DodgedSdk.cs в соседнем проекте; отдельной задачей)
```

### 3.3 Направление зависимостей

```text
dodged-proto    ─► ничего нашего            (ed25519, sha1, sha2 — по фичам)
dodged-package  ─► proto
dodged-ton      ─► proto                    (+ tonlib-core)
dodged-ipc      ─► ничего нашего
dodged-net      ─► ipc, package, proto      (+ vendor)
dodged-roles    ─► ipc, proto
dodged-wallet   ─► proto
dodged-core     ─► package, proto, roles
dodged-sdk-core ─► proto
src-tauri          ─► все
SERVER (вне store) ─► proto, vendor/librqbit-dht
```

Запреты: от `wallet` зависит только приложение (ключи только в main); `net` и `ton` не знают друг о друге, о `wallet` и `core`; `proto`, `package` и формулы `ton` — без ввода-вывода.

### 3.4 Границы процессов и узкие интерфейсы

| Процесс | Что в нём | Чего в нём нет | Интерфейс |
| --- | --- | --- | --- |
| main (`dodged.exe`) | интерфейс, ключи кошелька, чтения TON L1 с доказательствами, все решения: установка, согласие на права, запуск, выдержка, тревоги, оплата, обновление; брокер SDK; сборка каталога | iroh, DHT | — |
| роль `net` (`--role=net`, AppContainer) | iroh, DHT, ответ `GPWHO2`, `blobs/1` и `outboard/1`, PackStore, раздача | ключи, TON, решения об установке, тексты для окна | `dodged-ipc` (postcard, `u32 LE`, ≤ 1 MiB): только хеши, ID и адреса как байты |
| игра (AppContainer) | EXE по правам манифеста | ключи; сеть и буфер без права; дочерние процессы | `context.json` (`proto::context::LaunchContext`), канал SDK (`proto::sdk`, CBOR ≤ 64 KiB), дескрипторы BYOA |
| подготовка BYOA (AppContainer без сети) | конвертер из пакета игры | сеть | `proto::context::PrepareContext` (сейчас — свой `AbiContext`, `bin/prepare.rs:10-28`) |
| узел-раздатчик `dodged-seed` | профиль P2 без интерфейса | кошелёк | DHT, iroh |
| сервер игры (вне `store/`) | профиль P3 | — | `proto::{ticket, gpsrv, dht}` |

Изменения интерфейса main ↔ `net`:
- остаются `Start`, `SetMode`, `Download`, `AddObject`, `RemoveObject`, `InstallCommitted`, `Validate`, `CancelDownload`, `SetLimits`, `GameRunning`, `Shutdown`;
- `Start.reward_wallet` → `tip_wallet`, `SetRewardWallet` → `SetTipWallet` (кошелёк попадает только в запись `GPWHO2` публичного узла);
- новое `Announce { root, objects }` / `Unannounce { root }`: роль объявляет `contentKey(root)` с первой проверенной группы и отдаёт объекты этого релиза;
- `Download` получает список корней для поиска (текущий и прежние релизы игры из журнала);
- `FindServers { game_key }` вместо `game_id`;
- `Event::Served` → `Event::Delivered { request_id, providers: [EndpointId, IP, tip_wallet?, байты] }` — вход для выбора получателей чаевых в main;
- удаляются `PutProfile`, `ProfileRecord`, `MAX_AVATAR_BYTES`.

## 4. Карта «правило спецификации → один модуль»

| Правило (§) | Вид | Где живёт | Зеркала и как сверяются |
| --- | --- | --- | --- |
| Сплит: `N = ⌊P·2000/10000⌋`, `S = P − N`, пул — половина `N` при реферере, уровни 7500/8000, `MIN_PAYOUT`, ≤ 3 чаевых, равные доли, ненаправленное — продавцу (§3.4) | ОБЯЗАН | `contracts/src/split.tolk` | `dodged-ton::split` (только показ в окне оплаты) ← `spec/vectors/ton/split.json` из Sandbox |
| Константы §3.8 (`NETWORK_BPS`, `MAX_TIPS`, `MAX_RELEASE_DELAY`, `TERMS_DELAY`, `STORAGE_HORIZON`, `REGISTER_DEPOSIT`, единицы газа) | ОБЯЗАН | `contracts/src/constants.tolk` | паспорт семейства (выгружается из Sandbox); в Rust и JS своих копий нет, они читают паспорт |
| Адреса StoreRoot с `network`, GameSale, Receipt, профиля; `codesHash`; ключ квитанции (§2, §3.1, §3.2) | ОБЯЗАН | `contracts/src/address.tolk` + начальные данные в `storage.tolk` | `dodged-ton::address` ← `addresses.json` из геттеров Sandbox |
| 18 кодов, префиксы `what`, `Invoice#47504932`, `TipList`, `GrantRoute`, `SaleAuth` (§3.2, §3.10) | ОБЯЗАН | `contracts/src/messages.tolk` | ABI компилятора; `dodged-ton::body` ← тест `abi_parity` + `bodies.json`; JS берёт коды из ABI |
| Правило созревания `действующий(t)`, задержка, заморозка снимает `pending`/`pendingTerms`, `Publish` при заморозке, отложенное снижение цены (§3.6) | ОБЯЗАН (контракт и клиент) | `contracts/src/release.tolk` | `dodged-ton::release::effective(state, gen_utime)` — единственный путь клиента к «действующему релизу» ← `release.json` (Sandbox со сдвигом времени) |
| «Пока `frozen`, не включать новый релиз»; `releaseId` не убывает | ОБЯЗАН | `dodged-ton::release` | тот же вектор |
| Переезд `S → S′`: страж, `predecessor`, тот же `sellerPayout`, задержка не меньше, ожидание `max(24 ч, задержка)` (§3.9) | ОБЯЗАН (клиент) | `dodged-ton::release::successor` | вектор Sandbox с контрактом-заглушкой |
| Выдержка 24 ч, «Обновить сейчас», тревоги (`frozen`, `pendingTerms`, смена `invoiceKey`, `malware`) (§6.4) | эталон | расчёт — `dodged-ton::release::enable_at` рядом с `effective`; решения и уведомления — `src-tauri/src/releases.rs` | юнит-тесты на границах `activationAt` |
| Обновление лаунчера: запись с задержкой ≥ 48 ч, `frozen`, блок не старше 10 мин и сверка с двумя liteserver, `releaseId` не меньше установленного, откат (§8) | эталон | `src-tauri/src/updater.rs`; режим чтения — `dodged-ton::lite::pool` | шаг 10 плана спецификации |
| Квитанция разработчика: подпись по `invoiceKey`, `sale` канала, срок, плательщик, `meta.title` (§3.5, §6.8) | ОБЯЗАН | `dodged-ton::invoice` | `invoice.json` (Rust ↔ JS ↔ Tolk) |
| Манифест v3: `format: 3`, `kind`, сверка `gameKey`, `requires`, `permissions`, `sdk`, `payload`, корень ≤ 64 KiB; незнакомое необязательное — пропустить (§2, §4.1) | ОБЯЗАН | `dodged-package::manifest` | корпус `spec/vectors/package/manifest-{ok,bad}/` с GREASE-полями |
| `content.json`, транспортные паки, пределы 200 000 файлов, 240 байт пути, 16 GiB (§4.1) | ОБЯЗАН | `dodged-package::content` | генерируемый вектор на 200 000 путей |
| Ключ совпадения путей: NFC + простое свёртывание регистра Unicode 15.1 (§4.1) | ОБЯЗАН | `dodged-package::path` (вместо `path_key` → `to_uppercase`, `dodged-package/src/lib.rs:96-98`) | `paths.json`: `ß/SS`, `İ/i`, `ﬀ/ff` |
| Страница игры, список куратора, словарь меток (§5.1, §5.3) | ОБЯЗАН (формат) | `dodged-package::{page, list}` | корпус |
| Очистка текстов (управляющие, bidi) для страницы, списка, `meta.title`, ника (§3.5, §5.1) | ОБЯЗАН | `dodged-proto::text` | TS-копия в `src/api.ts` ← `spec/vectors/text.json` в UI-тесте |
| Слияние меток, «Новинки», фильтры, пометка копий, ≤ 20 подписок, «`malware` с `rel` запрещает релиз» (§5.3–5.5) | эталон | `src-tauri/src/catalog/` | юнит-тесты |
| DHT-ключи `contentKey(R)`, `serverKey(G)` (§4.3) | ОБЯЗАН | `dodged-proto::dht` | `dht-keys.json`; SERVER использует тот же крейт |
| `GPWHO2`: запрос ≤ 1200, ответ не длиннее запроса, запись в каноническом CBOR, домен подписи, адреса, `flags`, `caps`, `tipWallet` (§4.3) | ОБЯЗАН | формат — `dodged-proto::whoami`; ответчик и лимиты — `dodged-net::discovery` | `gpwho2.json` |
| Порт DHT общий: `d` — KRPC, `GP` — DODGED (§4.3) | ОБЯЗАН | `dodged-net::discovery` (обработчик `raw_handler` форка) | тест роли |
| Отбор кандидатов, «отдай или замени», кэш раздающих, таблица DHT, новый ID на сеанс у невидимого узла (§4.3) | эталон | `dodged-net::candidates` | тесты с 32 молчащими и отвечающими подставными кандидатами |
| ALPN `dodged/blobs/1`, `dodged/outboard/1`, «данные только напрямую» (§4.2) | ОБЯЗАН | константы — `dodged-net::wire`; outboard — `dodged-net::outboard`; прямой путь — `pack_blobs::connect_direct` (уже есть) | `outboard.json`, `blobs-wire.json` |
| Права игры → capabilities; незнакомое право не выдаётся; обязательное в `requires` — отказ; расширение прав — новое согласие (§6.2) | правило — ОБЯЗАН; SID — эталон | правило — `dodged-proto::permissions`; таблица SID — одна функция `dodged-roles::sandbox::capabilities`; выданные согласия — `dodged-core::library` | `sandbox_windows` для каждого уровня |
| Контекст запуска `schema: 1` с `game` и `permissions` (§6.5) | ОБЯЗАН | `dodged-proto::context::LaunchContext` | `context.json`; C# читает те же имена |
| SDK: виды кадров 1–5, `Welcome` 1–6 (`gameKey`), биты `features`, методы 1–4, коды ошибок 1–7 (§6.6) | ОБЯЗАН | `dodged-proto::sdk` | стенограмма `sdk/transcript.json` |
| Поведение методов SDK и событие `payment_window` | эталон | `src-tauri/src/sdk_host.rs` | тесты на анонимных каналах |
| `ticket/3`, `Delegation`, биты прав (проверяющий пропускает незнакомые), `schema_hash` (§6.7, §7.1) | ОБЯЗАН | `dodged-proto::ticket` | `identity/ticket.json` (Rust ↔ SERVER ↔ C#) |
| Окно оплаты и защита: пауза игры, порог ручного ввода, одно окно, лимиты (§6.8) | эталон | `src-tauri/src/payment.rs` | — |
| Получатели чаевых: ≤ 3, каждый отдал ≥ 64 MiB, ≤ 1 EndpointId на IP, свои кошельки исключены; список при каждом установленном релизе (§7.3) | эталон | выбор — `src-tauri/src/payment.rs`; журнал — `dodged-core::library` | юнит-тесты |
| `GameKey`, `Network`, ссылки `dodged://` (§2) | ОБЯЗАН | `dodged-proto::ids` | `ids.json` |
| `GPSRV2`, обязательные поля `info` (§6.9) | ОБЯЗАН | `dodged-proto::gpsrv` | `servers/gpsrv2.json` |
| Реестр кодов, тегов, магий, ALPN, битов, `requires`, `kind`; резерв `0x4750xxxx`, `GPIV`, `0x4750504C`, `0x47505356` (§2) | ОБЯЗАН | `spec/registry.json` | тест в каждом крейте и в `contracts/`: свои значения есть в реестре и не занимают резерв |

## 5. Один источник истины для форматов и констант

### 5.1 Правило

У каждого формата ровно один эталон. Из эталона выгружаются JSON-векторы «вход → ожидаемый результат». Все остальные реализации — зеркала, и каждое проверяется теми же векторами. Генерации кода нет: зеркала пишутся руками, но расходиться им не дают тесты.

| Слой | Эталон | Что выгружается | Зеркала |
| --- | --- | --- | --- |
| В цепи (GPP-2) | исходники Tolk, собранные и прогнанные в Sandbox | ABI компилятора (коды, раскладки, ошибки, геттеры), паспорт семейства, векторы поведения | `dodged-ton` (тест `abi_parity` + векторы); JS `lib/` берёт коды и раскладки из ABI вместо таблицы `OP` |
| Байтовые форматы вне цепи (GPP-1, 5, 7, 8, 9) | `dodged-proto` | векторы пишет тест с флагом перезаписи | C# (тесты Unity читают тот же JSON), TS (`text.json`); SERVER использует сам крейт |
| JSON-объекты (GPP-3, 6) | `dodged-package` | корпус «годен / не годен» (руками) + большой генерируемый вектор | сторонние клиенты |
| Реестр (GPP-0) | `spec/registry.json` | — | тест каждого крейта и `contracts/` |

ABI уже есть: `contracts/scripts/build.mjs` сохраняет `result.abiJson` в `build/*.json`, и там, например, у `Purchase` записаны `prefix_num` 1196425250 (`0x47500022`) и поля `queryId`, `what`, `expectedPrice`, `referrer`, у `Release` — поля и ширины, плюс `thrown_errors` и `get_methods` (проверено чтением `contracts/build/GameSale.json`). Это и есть машиночитаемый источник раскладок — переписывать его в JS и Rust руками не нужно.

### 5.2 Что уже есть

| Вектор | Где | Что проверяет |
| --- | --- | --- |
| Адреса и тела сообщений Rust ↔ геттеры Tolk | `dodged-ton/vectors/addresses.json` (из `contracts/scripts/export-vectors.mjs`), тест `dodged-ton/tests/parity.rs` | адреса, тела `Purchase`, ключ квитанции |
| Ячейки хранилищ | `dodged-ton/vectors/reads.json` (из `export-read-vectors.mjs`), `tests/reads.rs` | разбор хранилищ |
| Ответы liteserver | `dodged-ton/tests/vectors/{testnet,mainnet}/` (22 файла, `examples/record_lite_vectors.rs`) | доказательства L1 |
| Билет и доверенность Rust ↔ SERVER ↔ C# | `dodged-sdk-proto/tests/ticket-vectors.json` | подписи, отзыв, права |
| Канонический CBOR SDK | юнит-тесты `dodged-sdk-proto/src/lib.rs:488-665` | кодек (общего файла с C# нет) |
| Маяк `GPSRV1` | константа `BEACON_VECTOR` в тестах `wallet_commands.rs:1006` | подпись маяка |
| Ключи кошельков | `dodged-wallet/tests/public-vectors.json` | производные ключи против `@ton/crypto` |
| BLAKE3 ↔ iroh-blobs | тесты `dodged-net/src/lib.rs` (`blake3_parity_*`) | совпадение корня |

### 5.3 Раскладка `store/spec/`

```text
spec/
  registry.json
  families/dodged-open-1/
    testnet.json, mainnet.json      network, адрес StoreRoot, 4 кода (BoC + хеш), компилятор, sha256 исходников
                                    (уже пишутся build.mjs в build/*.json → sources), коммит, константы
    abi/*.json                      ABI четырёх контрактов
  vectors/
    ton/        addresses, bodies, reads, split, release, invoice, refunds, migration; liteserver/{testnet,mainnet}
    package/    manifest-ok/, manifest-bad/, paths.json, content-200k (генерируется)
    net/        dht-keys, gpwho2, outboard, blobs-wire, blake3-iroh
    sdk/        cbor, transcript, context
    identity/   ticket (перенос ticket-vectors.json), delegation, schema-hash, account-id
    servers/    gpsrv2
    wallet/     public-vectors (перенос)
    text.json
```

Паспорт заменяет три описания развёртывания (раздел 1.3): лаунчер подключает его через `include_str!` вместо `src-tauri/ton/testnet.json`. Проверка из §2 («пересобрать → хеши кодов → адрес StoreRoot») — режим `--check` того же скрипта выгрузки.

### 5.4 Как сверяет каждый язык

- **Tolk** — источник; тест `contracts/tests/registry.test.mjs` сверяет префиксы из ABI с `registry.json` и проверяет, что резерв 4.1 не занят.
- **JS** (`contracts/lib/`) — читает коды и раскладки из ABI, свои построители только для тестов; векторы тел строятся этими построителями и подтверждаются тем, что контракт их принимает.
- **Rust** — по одному тесту на файл векторов в крейте-зеркале (`include_str!("../../../spec/vectors/…")`) плюс `abi_parity` в `dodged-ton`.
- **C#** — тесты Unity читают `spec/vectors/{sdk,identity,servers}` (отдельная задача вне `store/`); после `dodged-sdk-core` зеркало сжимается до P/Invoke.
- **TS** — UI-тест читает `text.json`.
- Языконезависимый исполнитель «JSON на stdin → результат на stdout» из §9 нужен сторонним реализациям; для своих реализаций достаточно тестов выше, поэтому он откладывается до второй независимой реализации (критерий Final).

### 5.5 Что добавить

Адрес StoreRoot с `network`; тела `Register`, `TopUp`, `Publish`, `SetTerms`, `Guard`, `Purchase` с `TipList`; сплит на граничных суммах (1 нанограмм, `MIN_PAYOUT ± 1`, 1–3 получателя, `T = 0`); созревание и отзыв; `Invoice` с `meta`; корпус манифеста v3; `contentKey`, `serverKey/2`; `GPWHO2`; `outboard/1`; байты `blobs/1`; `context.json`; стенограмма SDK; `ticket/3`; `schema_hash`; `GPSRV2`; `text.json`; `registry.json`.

## 6. Горячие точки и минимальные правки

| Место | Чем мешает спецификации | Минимальная правка | Когда |
| --- | --- | --- | --- |
| `subscription::wallet()` — глобальный кошелёк (`src-tauri/src/subscription.rs:51`, `:528-531`) | без него не запустить игру и брокер (`games.rs:1161`, `:1417`) — удалить подписку целиком нельзя | перенести `OnceLock` в `wallet_commands.rs` рядом с `WalletState` (≈ 10 строк) | первым, в шаге У1 |
| `SharingState` — 12 полей и ≈ 2 260 строк методов в двух файлах | крючки подписки и профиля вплетены в загрузки и запуск; новые функции (выдержка, согласие, оплата, чаевые, каталог) туда же не помещаются | убрать крючки (У1, У2); новые функции писать отдельными модулями (`sdk_host`, `payment`, `releases`, `catalog/`, `servers`, `updater`), которые берут у `SharingState` только доступ к роли и библиотеке. Загрузки и передачу в библиотеку **не дробить**: они не меняются по сути и закрыты ≈ 3 000 строк тестов (`sharing_commands.rs` и четыре файла `sharing_commands/*_tests.rs`) | по мере шагов |
| `dodged_net::net_role::run` — цикл на 560 строк (`net_role.rs:565-1127`) | ошибка `known_peers` (`:571`, `:765`, `:954-984`) и вся политика кандидатов §4.3 ложатся сюда; внутри же — пуш профилей (`:653-670`, `:842-856`) и кошельки наград | вынести выбор кандидатов в `candidates.rs` с юнит-тестами; `run()` только вызывает его; ветки профиля и наград удалить | шаг 0 и У2 |
| Outboard внутри `swarm-ctl` (`swarm_ctl.rs:390-439`, `:586-630`) | новая ALPN `outboard/1` и удаление `swarm-ctl` | перенести две функции и обработчик в `outboard.rs` на новой ALPN с кадром «32 байта хеша → `len u64 LE ‖ дерево`» | У2 (файл), N1 (ALPN) |
| `iroh_blobs::ALPN` в трёх местах и псевдоним `BLOBS_ALPN` | смена ALPN на `dodged/blobs/1` | одна константа в `wire.rs`, тесты на неё | N1 |
| `game_id: u64` как ключ всего (≈ 100 сигнатур, IPC `FindServers`, журнал библиотеки) | §2: всё именуется `GameKey`; кураторы и билет ссылаются на `GameKey` | тип `GameKey` в `proto::ids`; журнал библиотеки, IPC и команды переключить **один раз** при переходе клиента на семейство open-1 (шаг C3). Журнал без миграции — только testnet | C3 |
| Пять представлений сети | `network` в данных StoreRoot, `dodged://game/<network>/…` | `proto::ids::Network` (−239/−3) и преобразования к строкам и `Network` L1 | О1 |
| `deny_unknown_fields` в манифесте (`release.rs:28`, `:39`, `:48`, `:55`, `:73`, `:92`, `:132`) | §2 п. 2: незнакомое необязательное поле пропускать | v3 — новый модуль без этого атрибута; v1/v2 удаляются в том же шаге (опубликованных игр нет) | P1 |
| Писатель манифеста `json!` (`dodged_net_peer.rs:148-156`, `:464-470`) отдельно от типов читателя | две схемы одного файла | писать через `Serialize` тех же типов `dodged-package`; упаковщик — в `dodged-package` (`plan.rs` + `bin/dodged_pack.rs`) | P1–P2 |
| Контекст `json!` (`game.rs:430`) | §6.5 добавляет `game` и `permissions`; C# читает поиском подстрок | типизированный `proto::context::LaunchContext` с прежними именами полей | L1 |
| Канал SDK синхронный, только кадры 1–4 (`dodged-sdk-proto/src/lib.rs:345-429`); брокер в кошельке (`dodged-wallet/src/lib.rs:993-1022`) | событие `payment_window` (кадр 5), `pay_invoice` ждёт окна и TON | дать `serve` писать события (обработчик получает писатель кадров); один вызов за раз оставить — игра всё равно приостановлена на время окна; брокер перенести в `src-tauri/src/sdk_host.rs` вместе с `serve_api`/`LicensedBroker` (`games.rs:1413-1479`) | L3–L4 |
| Пять правил очистки текста и три правила ника | `meta.title` в окне оплаты, страницы, списки | `proto::text`; все вызовы — на него; TS проверяется `text.json` | О1 |
| Маяк и браузер серверов в `wallet_commands.rs:594-772` | `GPSRV2` с обязательными полями `gameKey`, `gamePort`, `name`, `players`, `maxPlayers`, `ticketVersions` | формат — `proto::gpsrv`; браузер — `servers.rs` | L3 |
| `dodged-ton/src/lib.rs` — адреса, тела, ключи устройств в одном файле | переписывается под open-1 | при переписывании сразу разложить на `address.rs`, `body.rs`, `invoice.rs`, `release.rs`, `split.rs` (не отдельным рефакторингом) | C2 |
| `model.tolk` — константы, хранилища, сообщения, адреса, помощники вместе | новое семейство | при переписывании — файлы раздела 7 | C1 |
| `App.tsx` — 1 584 строки в одном компоненте | новые экраны: кураторы, согласие, окно оплаты, тревоги | новые экраны — отдельными компонентами; мёртвые ветки удалить; `App.tsx` не переписывать | K1, L1, L4 |

**Чего не делать:** не дробить загрузки и установку `SharingState`; не трогать `dodged-ton/src/lite/` (L1) кроме нового режима свежести; не переносить `vendor/`; не заводить генерацию кода из ABI; не делать общий «движок политик»; не переименовывать `dodged-package` (имя `dodged-pack` из `mvp-code-structure.md` выгоды не даёт).

## 7. Контракты `dodged-open-1`

### 7.1 Файлы

Плоско, без подкаталогов; каждый файл — одно правило.

| Файл | Что внутри | Оценка строк |
| --- | --- | --- |
| `src/constants.tolk` | константы §3.8, единицы газа и байтов | ≈ 40 |
| `src/messages.tolk` | 18 сообщений `0x4751xxxx`, `Invoice#47504932`, `InvoiceMeta`, `TipList`, `GrantRoute`, `SaleAuth`, префиксы `what` (`0b00`, `0b10`; `0b01`, `0b11` — резерв) | ≈ 150 |
| `src/storage.tolk` | `RootStorage{network}`, `GameStorage`, `GameMutable`, `Release`, `Terms`, `ReceiptStorage`, `ProfileStorage`, начальные данные | ≈ 90 |
| `src/address.tolk` | `codesHash`, хеш StateInit по хешу кода, адреса потомков (перенос `model.tolk:187-279`) | ≈ 50 |
| `src/split.tolk` | чистые функции: доля сети, пул, доли уровней, доли чаевых | ≈ 50 |
| `src/release.tolk` | `effective(t)`, `Publish` с задержкой, заморозка, созревание `pendingTerms` | ≈ 50 |
| `src/refund.tolk` | отказ от op = 0, явный возврат неотскакиваемого, ответ `Excess` | ≈ 30 |
| `src/store-root.tolk` | `Register`, `TopUp`, отскок `ConfigureGame` | ≈ 70 |
| `src/game-sale.tolk` | `ConfigureGame`, `Purchase`, `Publish`, `SetTerms`, `Guard`, отскок `Grant` | ≈ 200 |
| `src/receipt.tolk` | `Grant`, `ProveReceipt`, отскок `NetworkShare` | ≈ 90 |
| `src/player-profile.tolk` | `NetworkShare`, `ReferralHop`, привязка, чаевые | ≈ 110 |
| `fixtures/toolchain.tolk`, `fixtures/probe.tolk` | проверка компилятора; геттеры констант, сплита и созревания только для выгрузки векторов (в боевом коде геттеров ради тестов нет) | ≈ 60 |
| `lib/family.mjs` | обёртки: коды и раскладки из `build/*.json`, построители тел для тестов | ≈ 200 |

Итого ≈ 930 строк Tolk вместе с fixture (спецификация оценивает ≈ 700 без него). Семейство 4.1 удаляется из `src/` в том же шаге (история — в git); коды `0x4750xxxx` остаются в резерве реестра.

### 7.2 Тесты Sandbox (по шагу 3 плана §12)

| Файл | Что проверяет |
| --- | --- |
| `tests/register.test.mjs` | залог и газ (408), `releaseDelay` ≤ предела (428), адреса в цепи 0 (406), `Registered`, отскок `ConfigureGame` → возврат, `TopUp` и разморозка, простые переводы отклонены, неотскакиваемые `Register` и переводы — деньги возвращены |
| `tests/purchase.test.mjs` | все отказы `Purchase` (416, 406, 409, 417, 410, 418–421, 425, 407, 427, 408), `Purchase` без релиза, `AlreadyPaid`, отскок `Grant` → `PurchaseRefund`, неотскакиваемый `Purchase` |
| `tests/split.test.mjs` | таблица §3.4, граничные суммы, 1–3 получателя, `T = 0`, ненаправленная доля продавцу, равные доли |
| `tests/referral.test.mjs` | первая оплата разворачивает профиль, привязка один раз, себя нельзя, циклы, уровни, замороженный профиль покупателя и уровня 2, отскоки `NetworkShare` и `ReferralHop` |
| `tests/release.test.mjs` | созревание и отзыв на границе `activationAt`, поздняя заморозка, `Publish` при заморозке, откат без окна, снижение цены через 24 ч, повышение сразу |
| `tests/guard.test.mjs` | `Guard` с полями вместе, `listed`, мгновенная смена `invoiceKey`, ответ `Excess`, переезд к контракту-заглушке и `Excess` с адреса записи |
| `tests/receipt.test.mjs` | `ProveReceipt`, резерв лицензии, повторяемые ключи, `Invoice.meta` |
| `tests/invariants.test.mjs` | перебор случайных шагов «вход = выход + газ», на контрактах нет денег сверх залога и резерва, нехватка бюджета на каждом шаге |
| `tests/cells-gas.test.mjs` | `ConfigureGame`, `Grant`, `NetworkShare` < 1023 бит, замер газа (вместо `scripts/measure-mvp.mjs`) |
| `tests/registry.test.mjs` | коды из ABI есть в `spec/registry.json` и не занимают резерв 4.1 |

### 7.3 Генерация паспорта и векторов

Один скрипт `scripts/export-family.mjs` заменяет `export-vectors.mjs` и `export-read-vectors.mjs`: прогоняет сценарии в Sandbox и пишет `spec/families/dodged-open-1/<сеть>.json` (коды и хеши из `build/*.json`, компилятор и sha256 исходников — оттуда же, константы — из `fixtures/probe.tolk`), копию ABI и `spec/vectors/ton/*.json`. Режим `--check` пересобирает и сравнивает. `scripts/deploy.mjs` разворачивает StoreRoot с любого кошелька; `scripts/e2e-testnet.mjs` заменяет `flows-testnet.mjs`, `profile-testnet.mjs`, `publish-testnet.mjs` и `smoke-testnet.mjs`.

### 7.4 Проверить до кода

- Доступ к флагу bounce входящего сообщения в Tolk 1.5 (§3.2) — от него зависит `refund.tolk`.
- Импорт нескольких файлов в `build.mjs` (`fsReadCallback` уже читает любой файл внутри рабочей папки — подтверждено чтением `scripts/build.mjs`).

## 8. Порядок перехода

Каждый шаг — отдельное изменение, после которого проходят `cargo test --workspace --locked` (с тестами AppContainer на Windows), `cd contracts && npm test`, `npm run build && npm run test:ui` и упаковка `tools/package-preview.ps1`.

| № | Шаг | Удаляется / добавляется | Зелёная проверка | Зависит от |
| --- | --- | --- | --- | --- |
| 0 | **`known_peers` и «нет прогресса»** (§12 шаг 1) | поиск в DHT на каждую загрузку; выбор кандидатов в `candidates.rs`; срок «нет прогресса» | вторая игра сеанса ищется в DHT; пир с пустым `Observe` не вешает загрузку | — |
| У1 | **Подписка и награды (клиент)** | перенос `wallet()`; удаление `subscription.rs`, `gp_distribute.rs`, тел и разбора подписки в `dodged-ton`, подписи `Played`/`Served`, крючков приложения, 3 команд, `Subscription.tsx`, читателя UpdateRegistry, `purchases()` | тесты крейтов; UI без панели подписки; `parity.rs` без проверок `Played`/`Served` | — |
| У2 | **Профиль и `swarm-ctl`** | удаление `ProfileRecord`, `PutProfile`, `SetRewardWallet`, `Event::Served`, `RewardTo*`, `Profile*`, `--reward-wallet`; outboard — в `outboard.rs` на прежней ALPN | `net_role` и `pack_swarm` тесты; обновление через `import_from_base`; `v2_tests` | У1 |
| У3 | **Godot и bootstrap** | `dodged-core` bootstrap, ассеты, команды и цикл демо, UI демо, Godot-ветки пакета и `stage-release`, правка `tools/package_preview.py` | тесты `dodged-core`; UI-сценарии; упаковка проходит без ассетов Godot | — |
| О1 | **Общий дом форматов** | `dodged-sdk-proto` → `dodged-proto`: `ids`, `text`, `cbor`; все правила текста и ника — на `proto::text`; правка `mvp-code-structure.md` | `text.json` проходит в Rust и TS. Переименование требует одной строки в `SERVER/Cargo.toml` (вне `store/`, отдельной задачей); если её нельзя — оставить имя пакета | У2 |
| О2 | **`spec/`** | `registry.json`; перенос имеющихся векторов; формат паспорта; лицензии `Apache-2.0 OR MIT` в `Cargo.toml` и `LICENSE`, CC0 для `spec/` | прежние векторы проходят с новых путей | — |
| C1 | **Контракты open-1** | файлы раздела 7, тесты Sandbox, `export-family.mjs`; удаление 4.1 из `contracts/` | `npm test`; паспорт и векторы выгружены | О2 |
| C2 | **`dodged-ton` под open-1** | `address`, `body`, `read`, `release`, `split`, `invoice`, `abi_parity`; удаление `FAMILY`, админа, модератора, казны, `CatalogPtr`, ручного запаса газа | паритет Rust ↔ ABI и векторы | C1, О1 |
| C3 | **testnet и переход клиента** | развёртывание любым кошельком, E2E; паспорт вместо `testnet.json`; `GameKey` как ключ библиотеки, IPC и команд | E2E шага 5 §12; тесты библиотеки на `GameKey` | C2 |
| P1 | **Пакет v3** | манифест v3, `content`, `page`, `list`, `permissions`, `gameKey`, ключ путей; удаление v1/v2 и обёртки в `dodged-net` | корпус «годен / не годен», Unicode-пути, незнакомые `requires` | О1 |
| P2 | **Упаковщик** | `plan.rs` и `dodged_pack` из `dodged_net_peer`; «`Register` → `Publish`» в `publish.rs`; конвертер Dzmp — в пакет игры | сборка пакета fixture и публикация в testnet | P1, C3 |
| N1 | **ALPN данных** | `wire.rs`: `dodged/blobs/1`, `dodged/outboard/1`; узел-раздатчик на VPS обновляется тем же выпуском | тесты роли; `net_role_harness` | У2 |
| N2 | **Обнаружение v2** | `proto::dht`, `proto::whoami`; `tipWallet` в записи; `Event::Delivered`; удаление `GPWHO1` и ключей v1 | `dht-keys.json`, `gpwho2.json`; сервер находит серверы по `serverKey/2` | О1, N1 |
| N3 | **Объявление корней и отбор** | объявление корня с первой группы, поиск прежних корней, кэш, таблица DHT, новый ID на сеанс у невидимого узла, слоты | 32 подставных кандидата; E2E пака через интернет | N2, 0 |
| L1 | **Права и согласие** | `proto::permissions`, `capabilities` вместо `NetworkAccess::Game`, согласия в библиотеке, типизированный контекст, окно согласия | `sandbox_windows`: свой LAN-адрес строго для всех профилей, входящие при `host` | P1 |
| L2 | **Изоляция эталона** | блок «Сообщение игры» вместо текста игры в доверенном окне (`games.rs:1018-1022`), предел и «Остановить» подготовки, запрет экранов сид-фразы при живой игре | UI-сценарии | — |
| L3 | **Билет и SDK** | `ticket/3`, `Welcome.gameKey`, кадр 5, `GPSRV2` и `servers.rs`; SERVER и C# — отдельными задачами вне `store/` | `identity/ticket.json`, `sdk/transcript.json`, `servers/gpsrv2.json` | О1 |
| L4 | **Оплата из игры** | `sdk_host.rs` (брокер из кошелька и `games.rs`), `pay_invoice`, `check_receipt`, окно оплаты, выбор чаевых и журнал | `invoice.json`; проба оверлея поверх окна | C3, N2, L3 |
| L5 | **Выдержка и тревоги** | `release::enable_at`, `releases.rs` | границы `activationAt` и выдержки | C3 |
| K1 | **Каталог кураторов** | страница, списки, метки, «Новинки», пометка копий; удаление индекса модератора, `catalog.rs`, `ton_catalog`, `TonTestnet.tsx` | число чтений TON при открытии витрины не растёт с `gameCount` | P1, C3, N3 |
| U1 | **Запись лаунчера и updater** | `updater.rs`, режим свежести L1 | сдвиг времени: созревание 48 ч, `frozen` останавливает, устаревший блок — отказ | C3, P1 |
| L6 | **`NATIVE_ALLOWLIST`** | удаление `game.rs:63-92` | все проверки L1–L5 | L1–L5 |

**Что параллельно.** После У1–У3 и О1–О2 идут четыре независимые дорожки: контракты (C1 → C2 → C3), пакет (P1), сеть (N1 → N2 → N3) и запуск (L1, L2, L3). Шаг 0 и У3 можно делать в любой момент. После C3 сходятся K1, L4, L5, P2 и U1. L6 — последним. До деплоя в mainnet обязательны C1–C3 и внешний аудит; клиентские дорожки идут параллельно с аудитом (как в §12).

## 9. Оценка строк до → после

Оценка ±30 %: удаления посчитаны по файлам и диапазонам из раздела 2, добавления — по объёму похожего имеющегося кода.

| Крейт или каталог | Сейчас | Удаляется | Добавляется | После |
| --- | --- | --- | --- | --- |
| `dodged-core` | 11 274 | ≈ 2 670 (Godot, allowlist) + 1 349 переносится (конвертер Dzmp) | ≈ 450 (согласия, журнал чаевых, выдержка, предел подготовки) | ≈ 9 050 (≈ 7 700 без конвертера) |
| `dodged-ipc` | 745 | ≈ 250 | ≈ 60 | ≈ 550 |
| `dodged-net` | 12 047 | ≈ 1 600 (`swarm-ctl` ≈ 825, профиль и награды ≈ 210, индекс и обёртка ≈ 230, `GPWHO1` ≈ 140, staging ≈ 200) + ≈ 700 переносится в пакет | ≈ 800 (кандидаты, корни, «отдай или замени», таблица DHT, слоты) | ≈ 10 550 |
| `dodged-package` | 1 638 | ≈ 1 000 (v1/v2, Godot и их тесты) | ≈ 1 900 (v3, `content`, `page`, `list`, пути, упаковщик ≈ 700, корпус) | ≈ 2 550 |
| `dodged-roles` | 4 298 | ≈ 20 | ≈ 200 | ≈ 4 480 |
| `dodged-sdk-proto` → `dodged-proto` | 1 328 | ≈ 40 | ≈ 1 300 (ids, text, context, permissions, dht, whoami, gpsrv, события, `ticket/3`) | ≈ 2 600 |
| `dodged-ton` | 7 910 | ≈ 2 000 (`gp_distribute` 939, подписка и награды ≈ 470, реестр ≈ 90, админ и каталог ≈ 150, тесты ≈ 350) | ≈ 1 300 (open-1, `release`, `split`, `invoice`, `abi_parity`) | ≈ 7 200 |
| `dodged-wallet` | 3 136 | ≈ 170 | ≈ 30 | ≈ 3 000 |
| `dodged-sdk-core` | — | — | ≈ 300 | ≈ 300 |
| `src-tauri` | 11 730 | ≈ 3 300 (подписка 1 327, каталог 829, Godot ≈ 250, крючки и тесты ≈ 450, прочее ≈ 450) | ≈ 2 300 (`sdk_host`, `payment`, `releases`, `catalog/`, `servers`, `publish`, `updater`, согласие) | ≈ 10 700 |
| **Rust всего** (без `vendor/`) | **≈ 54 100** | **≈ 11 000** (+ ≈ 2 000 переносится) | **≈ 8 600** | **≈ 51 000** |
| `launcher/src` (TS/TSX) | 5 721 | ≈ 850 | ≈ 900 | ≈ 5 770 |
| `contracts/src` (Tolk) | 1 477 | 1 477 | ≈ 930 | ≈ 930 |
| `contracts/{lib,tests,scripts}` | 2 901 | ≈ 2 300 | ≈ 2 200 | ≈ 2 800 |

Чистое сокращение Rust невелико (≈ 3 000 строк), потому что спецификация добавляет обновитель, окно оплаты, кураторов, `GPWHO2` и права игр. Выигрыш — в другом: исчезают ≈ 11 000 строк мёртвого кода, одно правило перестаёт жить в нескольких местах, EXE теряет ≈ 24 МБ вшитого Godot, `dodged-core` — зависимости `reqwest`, `flate2`, `sha2`.

## 10. Ограничения отчёта

- Ничего не собиралось и не запускалось; строки посчитаны `wc -l`, вызовы проверены `grep` (макросы и динамические пути могли не попасть).
- SERVER (`dzmp-net`) в этой рабочей копии не найден; его копии форматов указаны по коду лаунчера и документам. C#-клиент прочитан только поиском (`My project/Assets/Dzmp/Scripts/Net/DodgedSdk.cs`, 1 691 строка) — он вне `store/`.
- Номера строк спецификации местами устарели: `NetworkAccess::Game` сейчас в `sandbox.rs:328-333` (в спецификации `:278-283`). Текст `launcher/README.md` называет маяк серверов RSA, а код проверяет Ed25519 (`wallet_commands.rs:748-760`).
- Оценки добавляемого кода — прикидка по аналогам, не план работ.
