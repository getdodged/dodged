# Лаунчер на контрактах редакции 4.1: подписка, ключ устройства, отметки, сервер раздачи (04.11.2026)

Отчёт исполнителя. Нормативы — [контракт игрока](../player-profile-spec.md) §3, §4, §6, §8, §13 и раздел «Что менять в лаунчере» [редакции 4.1](2026-11-04-contracts-rev4.md). Архив до правок — `.archive/2026-11-04-before-launcher-rev4.tar.gz` (`launcher` без `target`/`node_modules`). `contracts/` не менялся. В TON ничего не отправлялось: только чтения (перезапись векторов testnet).

## Что сделано
- **`dodged-ton`:**
  - адреса 4.1: `Codes.player_profile`, `codesHash` по трём кодам, `RootConfig { catalogHash, fees, rewardPool? }` в `store_root_address`, `GameMutable` без `classChangedAt`, `Parties` с `Fees`, `Codes` без `vaultCode`; начальные данные профиля — 280 бит (`profile_data`), `profile_address`, `profile_init` (StateInit);
  - разбор: `parse_game` без `classChangedAt`/`vault`, новый `parse_profile` (`ProfileState`: ключи, `Month` со слотами и играми, `RewardState`, помощники `month_paid`, `games`, `close_pending`, `close_due_period`, `live_rights`), `parse_reward_terms`;
  - чтения L1: `Store::profile` (адрес, баланс, состояние; чужой кошелёк/корень — отказ, Frozen — ошибка), `Store::reward_terms`, `history(…, after, …)`, `ProvenTx::source`;
  - тела `AddDeviceKey`/`RemoveDeviceKey`, ячейки `Played`/`Served`, `signed_body` (по тегу ячейки — `PlayedSigned` или `ServedSigned`), `distribute_body`, `external_message` (`ext_in`, StateInit по ссылке), `slot_key`, `to_boc`, `parse_address`, `Codes::from_pinned`, периоды (`EPOCH`, `PERIOD`, `period_of`, `period_start`), `CLOSE_FEE`, `MAX_GAMES`;
  - путь SubVault удалён: `sub_vault_address`, `sub_vault_init`, `allocate_body`, векторы `vault`/`allocate`/`vaultInit`, `vault_code`, `class_changed_at`;
  - векторы JS↔Rust перевыпущены командами `node scripts/export-vectors.mjs` и `node scripts/export-read-vectors.mjs`; `tests/parity.rs` сверяет адреса, StateInit профиля, тела ключей, `Played`/`Served` и подписанные тела (подпись ed25519 по публичному тестовому seed) и `Distribute`. Адрес раздающего в векторе `served` (`seller` песочницы) в файле векторов не записан — он закреплён в тесте константой.
- **`dodged-wallet`:**
  - `sign_transfer(messages, seqno, wallet_id)` — одна транзакция из 1–4 сообщений `Outgoing` для V4R2 и V5R1. Внешнее сообщение собирается само: тело и StateInit — ссылками (у `tonlib-core` тело из 4 сообщений вставлялось в ячейку, и StateInit развёртывания не помещался). `sign_testnet` удалён;
  - `wallet_id`: развёрнутого кошелька — из доказанного чтения, иначе `default_wallet_id(testnet)` (V5R1 testnet — `0x7FFFFFFD`, не mainnet); `chain_address(testnet)` считает адрес с этим `wallet_id`;
  - ключ устройства (`device_key.rs`): ed25519, seed под DPAPI (своя энтропия) в `wallet/device-key.json`, привязан к аккаунту (другой аккаунт или порча — новый ключ); `device_public_key`, `sign_device_claim` — подписывает только ячейки с тегом `Played`/`Served`. Ключи и подписи не логируются.
- **Основной процесс (`src-tauri`), `subscription.rs`:**
  - покупка игры (`ton_buy`) и подписки (`subscription_buy`): если L1 не показывает ключ этого устройства в профиле, в ту же транзакцию идёт `AddDeviceKey` (0,05), со StateInit профиля, если профиль не развёрнут; нативное окно — «Купить «X» и подключить это устройство?»;
  - подписка — `Purchase(Period)` у P: текущий месяц по цене остатка (как `periodPrice`, не меньше суток) или следующий по `subPrice`; текущий не предлагается и не продаётся в последние 10 минут;
  - отметки: «установка завершена» (`sharing_commands::install_release`) → `note_played` для бесплатной (цена 0 по L1) игры с флагом API в манифесте; очередь `state/played-queue.json` (`atomic_json`), отправка `PlayedSigned` внешним сообщением через liteservers (`ton_reads::send_external`, без TON Center) только когда L1 показывает свой ключ и оплаченный месяц; удаление из очереди — когда L1 показывает игру в месяце, повтор неподтверждённой — через 60 с; повторы после оплаты/подключения — 9 раз по 20 с, а также при каждом «Обновить» в панели;
  - при запуске: `Distribute`, если свой месяц закончился или права просрочены и на профиле есть `CLOSE_FEE`; затем отправка очереди;
  - «Подключить это устройство» (`device_connect`) — отдельная транзакция `AddDeviceKey`, кнопка видна при оплаченном месяце без ключа;
  - панель `src/Subscription.tsx` на странице «TON (тест)»: статус месяца, «Этот месяц: игры А и Б, по 50 %», «Права на награды: N MiB», оплата текущего или следующего месяца;
  - `ReleaseManifest.sdk_abi` — необязательное поле `sdkAbi` ([API](../dodged-api.md) §3), `uses_api()`.
- **`gp_distribute`** — бинарник в `dodged-ton` (`src/bin/gp_distribute.rs`): по L1 читает новые транзакции P и всех GameSale (курсор lt на аккаунт в файле состояния), собирает отправителей, считает и читает их профили; отправляет `Distribute` в окне `--spread` (72 ч) после срока по хешу кошелька; профиль перечитывается к сроку закрытия или после нового платежа; без денег профиля на газ — не шлёт. `--dry-run`, `--every`, `--config`. TON и ключи ему не нужны.
- **Testnet 4.1** (сообщение координатора): `src-tauri/ton/testnet.json` перезакреплён на StoreRoot `kQAKF4eM…` и коды `contracts/build` (ключ `playerProfile`); векторы `tests/vectors/testnet` перезаписаны `record_lite_vectors` (только чтения), добавлен аккаунт профиля кошелька стенда — `lite_vectors.rs` разбирает его настоящие данные (месяц 10 оплачен, игра 1 отмечена, ключ, слот, права). Рекордер обновил `config/accelerator.json` (новый key block testnet), поэтому цепочка до головы стала короче: «отстающий» сервер в `lite_pool.rs` теперь отстаёт на одно звено, а не на два.
- **Документы:** `launcher/README.md`, [L1](../ton-liteserver-proofs.md) (§5.2, раздел редакции 4.1), [контракт игрока](../player-profile-spec.md) §8 — сделанное и отступления.

## Отступления
Записаны в [контракте игрока](../player-profile-spec.md) §8. Главное: **«запуск игры» не отмечается** — в лаунчере ещё нет запуска сетевой игры (запускается только своя сцена без `gameId`); хук `subscription::note_played` нужно вызвать из будущей команды запуска. Покупка требует доказанного чтения профиля: если L1 недоступен, покупка не начнётся.

## Тесты
- `cargo fmt --all --check` — чисто; `cargo build --workspace --all-targets` — без предупреждений.
- `cargo test --workspace` — зелёный: лаунчер 34, `dodged-ton` 15 + 2 + 9 + 12 + 4 + 1, кошелёк 13, net 78, core 36, ipc 8, roles 8; ignored — только стенды сети. Новые: `parity::device_key_bodies_match_js_builder`, `parity::external_message_wraps_the_body_and_an_optional_state_init`, `reads::tests::profile_storage_parses_month_rights_and_keys`, `reads.rs` — `RootConfig`; `lite_vectors` — профиль testnet; `lite_pool` — `history` после lt и `source`; `gp_distribute` — локальная модель (dry-run, курсор, окно, нехватка газа) и окно смещения; кошелёк — 1–4 сообщения V4R2/V5R1 (5 и 0 — отказ, StateInit при seqno 0, адрес V5R1 testnet ≠ mainnet), ключ устройства (DPAPI, перезапуск, подписи только `Played`/`Served`, смена аккаунта и порча); лаунчер — очередь отметок, запрет текущего месяца в последние 10 минут, цена месяца, окно «и подключить это устройство»; `ReleaseManifest.sdkAbi`.
- `net_role_harness`, `npm run test:ui` (38 сценариев, новый — панель подписки), `tsc --noEmit` — зелёные.
- Ignored-стенды testnet (не запускались): `testnet_e2e_subscription_pays_the_month_and_connects_the_device`, `testnet_e2e_add_device_key`, `testnet_e2e_played_marks_the_free_game`, `testnet_e2e_distribute_closes_the_ended_month` (закрытие месяца 10 — с 27.11.2026), прежние `testnet_e2e_purchase…` и стенд установки.

## Баланс строк
Против архива, без учёта переводов строк; векторы (`vectors/*.json`, `tests/vectors/testnet/*`) и `testnet.json` не считаются.

| Файл | + | − |
| --- | --- | --- |
| `crates/dodged-ton/Cargo.toml` | 1 | 1 |
| `crates/dodged-ton/src/lib.rs` | 233 | 98 |
| `crates/dodged-ton/src/reads.rs` (с тестом профиля) | 327 | 23 |
| `crates/dodged-ton/src/providers.rs` | 66 | 7 |
| `crates/dodged-ton/src/lite/proof.rs` | 14 | 0 |
| `crates/dodged-ton/src/bin/gp_distribute.rs` (новый) | 439 | 0 |
| `crates/dodged-ton/tests/parity.rs` | 123 | 27 |
| `crates/dodged-ton/tests/reads.rs` | 6 | 11 |
| `crates/dodged-ton/tests/lite_pool.rs` | 11 | 13 |
| `crates/dodged-ton/tests/lite_vectors.rs` | 17 | 13 |
| `crates/dodged-ton/tests/lite_proxy.rs` | 1 | 13 |
| `crates/dodged-ton/examples/record_lite_vectors.rs` | 11 | 14 |
| `crates/dodged-wallet/src/lib.rs` | 148 | 70 |
| `crates/dodged-wallet/src/device_key.rs` (новый) | 71 | 0 |
| `crates/dodged-wallet/src/device.rs`, `mnemonic.rs`, `storage.rs`, `vault.rs` | 60 | 17 |
| `crates/dodged-wallet/src/tests.rs` | 120 | 4 |
| `crates/dodged-net/src/manifest.rs` | 17 | 0 |
| `src-tauri/src/subscription.rs` (новый) | 497 | 0 |
| `src-tauri/src/ton_reads.rs` | 162 | 171 |
| `src-tauri/src/wallet_commands.rs` | 107 | 48 |
| `src-tauri/src/main.rs`, `sharing_commands.rs`, `build.rs`, `capabilities/main.json` | 30 | 3 |
| `src/api.ts`, `src/App.tsx`, `src/Subscription.tsx` (новый) | 135 | 1 |
| `tests/ui/launcher.spec.ts` | 79 | 2 |
| `launcher/README.md` | 6 | 3 |
| **Итого** | **2681** | **539** |

Код без тестов: ≈ +1 700 / −450; основной рост — `subscription.rs` (≈ 400 строк кода), `gp_distribute` (≈ 300) и разбор профиля (≈ 230).

## Что осталось
- Сетевая часть наград (следующий агент): swarm-ctl `RewardTo`, учёт проверенных байтов по раздающим в `dodged-net`/IPC, счётчики и отправка `ServedSigned` из загрузок; строка «получено за раздачу».
- Отметка при запуске сетевой игры — когда появится команда запуска.
- Прогон ignored-стендов на testnet (координатор), закрытие месяца 10 после 27.11.2026.
- У V5R1 в testnet адрес для чтений теперь считается с testnet `wallet_id`, а адрес в карточке аккаунта (`status.address`) — mainnet-форма; показ адреса по сети — отдельная задача интерфейса.
- `gp_distribute` читает не больше 4096 новых транзакций аккаунта за проход; развёртывание сервера (VPS, расписание) — до mainnet.
