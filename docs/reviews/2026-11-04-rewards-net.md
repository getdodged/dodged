# Награды за раздачу: сеть, учёт байтов и отправка `ServedSigned` (04.11.2026)

Отчёт исполнителя. Нормативы — [контракт игрока](../player-profile-spec.md) §5.2–§5.4 и §8, [сеть](../network-iroh-spec.md) §4.2, §7.1, §8. Основа — [предыдущий шаг](2026-11-04-launcher-rev4.md): тело `ServedSigned`, подпись `Served` ключом устройства, очередь и отправка внешних сообщений через liteservers с подтверждением L1. Второго механизма нет: отчёты идут через ту же очередь и `flush`.

Архив до правок — `.archive/2026-11-04-before-rewards-net.tar.gz` (`launcher` без `target`/`node_modules`). В TON ничего не отправлялось, ignored-стенды не запускались, Netcup не трогался.

## Что сделано
- **swarm-ctl** (`crates/dodged-net/src/swarm_ctl.rs`):
  - новые варианты в конце `SwarmCtl`: `RewardToRequest` и `RewardTo { wallet: Option<TonWallet> }`; `Hello { 1, 1 }` (минор не проверяется);
  - `SwarmCtlProtocol` отвечает на `RewardToRequest` **без `ServeController`**: слот отдачи, пауза и лимит не участвуют, ответ — десятки байт;
  - клиент `fetch_reward_to` (одно соединение через `connect_direct`, таймаут 10 с) и `learn_reward_wallets` (параллельно, кэш на сеанс роли; ответ запоминается, ошибка — нет);
  - пир минора 0 не знает варианта: postcard отклоняет кадр, пир закрывает соединение. Для клиента это ошибка без бана — «кошелька нет»;
  - переименование по §4.2: `OUTBOARD_ALPN` → `SWARM_CTL_ALPN`, `OutboardProtocol` → `SwarmCtlProtocol` (строка ALPN и провод прежние).
- **Кошелёк раздающего:**
  - IPC `Start { …, reward_wallet: Option<TonWallet> }`; `TonWallet { workchain: i8, hash }` — в `dodged-ipc`;
  - main передаёт адрес своего аккаунта (`subscription::reward_wallet`, сеть testnet, как у остальных чтений);
  - роль отдаёт его только в `serving_router`, то есть публичному endpoint. Невидимый endpoint отклоняет все входящие до ALPN (`invisible_endpoint_refuses_incoming_before_alpn` проверяет и `SWARM_CTL_ALPN`), а запрос клиента о себе ничего не несёт: качающий свой кошелёк и профиль не сообщает;
  - `dodged_net_peer --reward-wallet <адрес>` — сырой `0:<hex>` или user-friendly (base64/base64url, CRC16).
- **Учёт байтов по раздающему** (роль `net`):
  - рой ведёт байты загрузки по EndpointId источника. Каждые 256 MiB (`SERVED_SNAPSHOT_BYTES`) они идут в `PackSwarmProgress.served`, в конце — в `report.pieces`, который раньше отбрасывался;
  - кошельки пиров запрашиваются фоном в начале загрузки и ещё раз после неё — у источников, приславших байты;
  - `Event::Served { request_id, providers: [ServedBy { wallet, bytes }] }` — накопительно за сеанс роли, по кошельку. Раздающие без кошелька не входят, без кошельков событие не шлётся. Финальное `Served` уходит перед `DownloadComplete`.
- **main** (`sharing_commands.rs`, `subscription.rs`):
  - `DownloadSnapshot::credit` превращает накопительное значение в прирост по кошельку. Сумма по запросу не больше размера объекта (`Exact` или предел `Bounded`), поэтому за месяц — не больше своих активных и завершённых загрузок. При перезапуске роли счёт сеанса обнуляется (`restore_requests`), кредит запроса остаётся;
  - журнал наград — поле `served` в той же `state/played-queue.json` (`atomic_json`): на текущий месяц по кошельку — байты, MiB последнего отчёта, время отправки, флаг «пора». Прошлый месяц удаляется: отчёт принимается только в своём;
  - запись идёт в одном рабочем потоке через канал: монитор роли не ждёт ни диска, ни L1;
  - флаг «пора» ставят завершение любого пака (если байты выросли) и +2 GiB с прошлого отчёта (`SERVED_EVERY`);
  - `flush` (тот же, что для `Played`) подписывает `Served { profile, period, provider, mib }` и отправляет `ServedSigned` через liteservers. Условия: L1 показывает свой ключ и живые права; прирост против слота в цепи ≥ 32 MiB (`SERVED_STEP`); новые слоты — тем, кто отдал больше, пока у месяца (всех устройств) меньше 8 слотов; свой слот обновляется всегда. Неподтверждённый отчёт повторяется через 60 с;
  - очередь теперь сохраняется до отправки: сбой отправки повторяется по `RESEND`, а не сразу.
- **Интерфейс:** в панели подписки, кроме «Права на награды: N MiB», — «Отправлено отчётов о раздаче: N · M MiB»: слоты месяца с ключом этого устройства по L1 (`served_providers`, `served_mib`).
  - «Получено за раздачу» **не сделано**: нужен разбор входящих `RewardShare` (значение и op) в истории кошелька. У `ProvenTx` есть только отправитель, а без курсора по lt пришлось бы читать всю историю — это не «дёшево». Записано в «Что осталось».
- **Документы:**
  - [сеть](../network-iroh-spec.md): §4.2 (кадры, переименование, правило «варианты только в конец»), §7.1 (`Start.reward_wallet`, `Event::Served`), §8 (учёт для наград), §14 (три строки);
  - [контракт игрока](../player-profile-spec.md) §8: сделанное и отступления 7–10;
  - `launcher/README.md`, `crates/dodged-net/README.md`.

## Тесты
| Что | Тест |
| --- | --- |
| Кадры туда-обратно, старый провод `OutboardRequest` читается старым enum, `RewardToRequest` им отклоняется | `swarm_ctl::tests::reward_frames_roundtrip_and_keep_the_old_wire` |
| `RewardTo` при занятых слотах (пауза отдачи), `None` у узла без кошелька; старый пир закрывает соединение быстро — ошибка без бана, без записи в кэш | `swarm_ctl::tests::reward_to_takes_no_slot_and_an_old_peer_has_no_wallet` |
| Рой с двумя раздающими (по куску через один): байты по кошельку = отданному каждым, сумма = размер | `pack_swarm::tests::bytes_by_reward_wallet_match_each_provider` |
| Сведение по кошельку, раздающие без кошелька пропущены | `net_role::tests::served_groups_bytes_by_wallet` |
| Потолок прироста размером объекта, перезапуск роли | `sharing_commands::tests::served_bytes_are_bounded_by_the_download` |
| Журнал: права и ключ по L1, шаг 32 MiB, отчёт по завершении пака, повтор через 60 с, новый месяц | `subscription::tests::served_reports_wait_for_rights_and_a_done_pack_and_move_by_the_step` |
| Каждые 2 GiB без завершения пака | `subscription::tests::served_reports_go_every_2_gib_during_a_pack` |
| Не больше 8 слотов (со слотами другого устройства), берутся те, кто отдал больше; свой слот не занимает новый | `subscription::tests::at_most_eight_slots_go_to_the_providers_that_gave_most` |
| Адрес из журнала читается как кошелёк из `RewardTo` | `subscription::tests::journal_provider_is_the_wallet_from_reward_to` |
| Паритет тела `Served`/`ServedSigned` с векторами контрактов (тот же сырой адрес через `parse_address`) | `dodged-ton` `tests/parity.rs` (прежний, зелёный) |
| IPC `Start` с кошельком и `Served` туда-обратно | `dodged-ipc` `start_request_roundtrips` |
| `--reward-wallet`: сырой и user-friendly адрес, неверная CRC | `dodged_net_peer` `reward_wallet_takes_raw_and_user_friendly_addresses` |

Прогоны:
- `cargo fmt --all --check` — чисто;
- `cargo build --workspace --all-targets` — без предупреждений;
- `cargo test --workspace` — зелёный: лаунчер 39 (было 34), net 82 (было 78), ipc 8, peer 1, остальные без изменений; ignored — только стенды;
- `net_role_harness` — PASS;
- `npm run test:ui` — 38/38, сценарий подписки проверяет новую строку;
- `tsc --noEmit` — чисто.

Не проверено: снимок `served` каждые 256 MiB на живой загрузке такого размера (логика — одна проверка порога в `pack_swarm`), сквозной путь до `ServedSigned` в testnet (по правилу задачи в TON ничего не отправлялось).

## Совместимость с раздающим на Netcup
Сейчас на Netcup — сборка без `RewardTo` (swarm-ctl минор 0).
- **Новый лаунчер ↔ старый раздающий:** загрузки идут как раньше, `OutboardRequest` не менялся. На `RewardToRequest` старый узел закрывает соединение: клиент считает, что кошелька нет, не банит и спросит снова при следующей загрузке. В лог раздающего пишется отказ `outboard request refused` — по одному на загрузку клиента. Байты этого раздающего наградами не учитываются.
- **Старый лаунчер ↔ новый раздающий:** `Hello { 1, 1 }` старому клиенту подходит (минор он не проверяет), остальной провод прежний.
- **После пересборки** координатором — запуск с `--reward-wallet <адрес>`; без флага узел отвечает `RewardTo { wallet: None }`.

## Баланс строк
Против архива, без учёта переводов строк. Переводы строк и кодировка сохранены. У `sharing_commands.rs`, `api.ts`, `launcher.spec.ts`, `README.md` — CRLF: `cargo fmt` переводит `sharing_commands.rs` в LF, после него CRLF восстановлен.

| Файл | + | − | из них тесты + |
| --- | --- | --- | --- |
| `crates/dodged-ipc/src/lib.rs` | 41 | 0 | 16 |
| `crates/dodged-net/src/swarm_ctl.rs` | 247 | 35 | 122 |
| `crates/dodged-net/src/net_role.rs` | 117 | 13 | 34 |
| `crates/dodged-net/src/pack_swarm.rs` | 77 | 4 | 64 |
| `crates/dodged-net/src/bin/dodged_net_peer.rs` | 76 | 7 | 19 |
| `crates/dodged-net/src/lib.rs`, `pack_blobs.rs` (переименование) | 7 | 4 | — |
| `crates/dodged-roles/src/lib.rs`, `examples/net_role_harness.rs` | 3 | 0 | 3 |
| `src-tauri/src/subscription.rs` | 347 | 7 | 136 |
| `src-tauri/src/sharing_commands.rs` | 72 | 6 | 24 |
| `src/api.ts`, `src/Subscription.tsx` | 7 | 0 | — |
| `tests/ui/launcher.spec.ts` | 5 | 0 | 5 |
| `launcher/README.md`, `crates/dodged-net/README.md` | 4 | 4 | — |
| **Итого** | **1003** | **80** | **423** |

Код без тестов: ≈ +580 / −80. Основной рост:
- журнал и отправка в `subscription.rs` — ≈ 210;
- swarm-ctl — ≈ 125: ответ, клиент, кэш;
- разбор адреса у `dodged_net_peer` — ≈ 55, без новой зависимости.

Документы: `network-iroh-spec.md` ≈ +10/−6, `player-profile-spec.md` ≈ +5/−1, этот отчёт.

## Что осталось
- **«Получено за раздачу»:** входящие `RewardShare` в истории своего кошелька — разбор значения и op у `ProvenTx` и курсор по lt, как в `gp_distribute`.
- **Кошелёк узнаётся только при запуске роли:** main передаёт его в `Start`. Аккаунт, созданный после запуска роли, она узнает при следующем запуске; можно добавить его в `SetMode`.
- **Пересборка и перезапуск раздающего на Netcup** с `--reward-wallet` — делает координатор.
- **Сквозной стенд testnet:** покупка с `rewardBps > 0` → загрузка у раздающего с кошельком → `ServedSigned` → слот в L1. Нужен ignored-тест по образцу `testnet_e2e_played_marks_the_free_game`.
- **Остаток при смене месяца теряется:** байты прошлого месяца, не дошедшие до отчёта, удаляются — контракт принимает отчёт только в текущем периоде.
- **Отказ контракта не различается:** например, 436 — доля меньше `SERVED_FEE`. Такой отчёт повторяется через 60 с при каждом `flush`, пока L1 его не покажет. Предпроверку 436 можно добавить, когда `SERVED_FEE` появится в `dodged-ton`.
- **Лишние соединения:** запросы `RewardTo` идут отдельными короткими соединениями вне предела роя `MAX_CONNECTIONS` — до числа пиров загрузки (≤ 40) в начале каждой загрузки.

## Проверка координатором и стенды testnet (04.11)
- **Основное дерево** после контрактов 4.1, лаунчера 4.1 и сетевой части наград:
  - `cargo build --workspace --all-targets` — без предупреждений;
  - `cargo test --workspace` — 230 passed, 0 failed, 11 ignored;
  - `net_role_harness` — PASS;
  - UI — 38/38, `tsc` — чисто;
  - контракты — 62/62;
  - `sharing_commands.rs` — CRLF сохранён.
- **Стенды testnet** (семейство 4.1, кошелёк W пополнен на 0,5 TON со счёта деплойщика):
  - `testnet_e2e_add_device_key` — ключ устройства лаунчера в `deviceKeys` за 30 с;
  - `testnet_e2e_subscription` — месяц у P уже PAID, месяц оплачен в профиле, ключ на месте;
  - `testnet_e2e_played` — игра 1 в месяце (её уже отметил скрипт выката, повтор подтверждён чтением L1);
  - `testnet_e2e_distribute` — «nothing to close in period 10», ожидаемо до 27.11;
  - `testnet_e2e_purchase_keeps_the_sale_balance` — лицензия игры 2 уже PAID, баланс GameSale 2 не изменился.
- **Netcup.** Изменён только сервис `dodged-net-peer`:
  - бинарник собран на сервере из текущего дерева (1 мин 07 с, без предупреждений), SHA-256 `05d0b54ffb9c04d5…`;
  - drop-in `/etc/systemd/system/dodged-net-peer.service.d/reward-wallet.conf` добавляет `--reward-wallet 0QBfTkk-…FmG1` (подкошелёк деплойщика в testnet);
  - endpoint id прежний `67a32e96…6d24`, объявлено 5 объектов;
  - `proportion-*` не трогались.
  - Откат: `rm /etc/systemd/system/dodged-net-peer.service.d/reward-wallet.conf && install -m 0755 /opt/dodged-net-peer/bin/dodged_net_peer.before-rewards /opt/dodged-net-peer/bin/dodged_net_peer && systemctl daemon-reload && systemctl restart dodged-net-peer.service`.
- **Сквозная установка** — `testnet_e2e_installs_release_from_public_seed` (release): **1 passed, 171,5 с**. Каталог и манифест из DHT, паки 50 MiB за 7,0 с и 640 MiB за 47,1 с (13,6 MiB/s) с Netcup, установка 0,15 с, BLAKE3 обоих паков совпал. Путь `ServedSigned` из реальной загрузки этим стендом не проверяется — нужен отдельный стенд.
