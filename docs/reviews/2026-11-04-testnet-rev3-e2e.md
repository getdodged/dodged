# Testnet: семейство rev3 и этап 5 L1 «Стенд» (04.11.2026)

Отчёт исполнителя. Основание: [контракты по редакции 3](2026-11-04-contracts-rev3.md), [доказательства liteserver](../ton-liteserver-proofs.md) §8 (этап 5), прежний сквозной тест — [E2E](2026-11-03-e2e-testnet.md) и [F1](2026-11-03-f1-cleanup-e2e.md). Работа — в основном дереве, коммитов нет. Архив до правок — `.archive/2026-11-04-before-testnet-rev3.tar.gz` (`contracts/scripts`, `contracts/lib`, `.deploy/testnet.deployment.json`, `dodged-ton`, `dodged-wallet/src`, `src-tauri/src`, `src-tauri/ton`; без мнемоники). `deploy-testnet.mjs` и `_ton.mjs` попали в него уже с первыми правками; их прежний вид — в `.archive/2026-11-04-before-rev3.tar.gz`. Сеть — только testnet. Мнемоника деплойщика читалась только `wallet()` в `contracts/scripts/_ton.mjs`, на сервер не передавалась.

## 1. Адреса нового семейства

Записаны в `contracts/.deploy/testnet.deployment.json` (прежнее семейство — в `history`) и `launcher/src-tauri/ton/testnet.json` (адрес StoreRoot и коды из `contracts/build`).

| Что | Адрес (testnet) |
| --- | --- |
| StoreRoot (`gameCount` с 1) | `kQAi-aKT8OSZLMrxQKUapOnAcOfOd1JY4ywQKk1I2T7JXItQ` |
| P = GameSale(root, 0), `subPrice` 0,1 TON | `kQACgMz2kiyKtWK24EGUYa6dN6lXjioj2RI5cIWGTsIv3-X_` |
| GameSale 1 «DODGED Test», бесплатная | `kQCsqkGGDAImAeMNbh4GrLNlhsq5jvk5p8738ZsIe6MlJRh2` |
| GameSale 2 «DODGED Test Paid», 0,05 TON | `kQCaBp1Pzzqcmcx2rVUSIqzfGzlZUc3aUBYOeT4lVG450j6S` |
| UpdateRegistry (код не менялся, адрес прежний) | `kQByR0-FLsavnejzrg9LrzV2JLVY0AaM73Rdyj6idiPRuJ-Q` |
| Деплойщик (admin, moderator, treasury) | `0QCnN83Tg5-r-2oxrQlUR7bnmNy8rekwQGOTS2WA2MGkJRSd` |
| `sellerPayout` обеих игр — подкошелёк деплойщика (`walletId + 1`), сам ничего не отправляет | `0QBfTkk-0ZbOvoQyjPVl0QJAPKKaqwzSazJc9Nq5XxpTFmG1` |
| Тестовый кошелёк лаунчера W (V4R2, DPAPI, `%TEMP%\dodged-e2e-wallet`) | `kQCzr_kIv2ZKlOU_DHjAAknlOmInGUfCNr7JtYlZQI0gy-gR` |
| SubVault(P, W, период 10) | `kQA2xF4VGmSwIacfMYdTZ-lY9vaOt9bOH-azEwG8tVr6tZ7S` |

Обе игры одобрены с первым релизом `manifestHash = b7f796ed…18ba` (`releaseId 1`, отдельный `Publish` не нужен). Индекс каталога изменился (две игры): `catalogHash = bb945c51…de03`, 172 байта.

## 2. Транзакции и траты

Хеши транзакций кошельков (первые 16 знаков; полные — в обозревателе testnet по адресу кошелька).

| Время UTC | Кошелёк → куда | Что | Сумма, TON | Итог |
| --- | --- | --- | --- | --- |
| 23:58:59 | деплойщик → StoreRoot | развёртывание (`7395a0f5…`) | 0,05 | активен |
| 23:59:11 | деплойщик → StoreRoot | `DeployPlatform` (`4e1e4587…`) | 0,2 | **action 37**: StoreRoot с 0,05 не хватило на резерв 0,05 и пересылку; 0,2 остались на StoreRoot |
| 00:02:42 | деплойщик → StoreRoot | `DeployPlatform` повтор (`e90eafa8…`) | 0,2 | P развёрнута, сдача вернулась на StoreRoot |
| 00:11:57 | деплойщик → StoreRoot | `SetCatalog bb945c51…` (`4bbbfd22…`) | 0,05 | exit 0 |
| 00:12:57 | деплойщик → StoreRoot | `Approve` игры 1, цена 0 (`10c106bd…`) | 0,2 | LISTED |
| 00:13:19 | деплойщик → StoreRoot | `Approve` игры 2, цена 0,05 (`2846e9a5…`) | 0,2 | LISTED |
| 00:16:32 | деплойщик → W | пополнение (`a8287df5…`) | 1,5 | — |
| 00:18:03 | W → P | `Purchase(Period 10)` (`358b9b37…`) | 0,6 | Receipt PAID |
| 00:18:49 | W → SubVault | `Allocate [(1, 1)]` со StateInit (`f9cb9d80…`) | 0,05 | доля у продавца игры 1 |
| 00:23:04 | W → GameSale 2 | `Purchase(Access)` (`5ccb5e86…`) | 0,55 | Receipt PAID |

Балансы: деплойщик 4,321 → 1,935 TON, из них 1,5 — пополнение W; W 1,5 → 1,302 TON. Итого с обоих кошельков ушло **≈ 1,08 TON** (бюджет 3 TON); большая часть лежит на контрактах (резерв и сдача StoreRoot ≈ 0,44, резервы GameSale, P, квитанций, продавец ≈ 0,1).

**Найденный дефект скриптов.** `getSeqno` в `_ton.mjs` возвращал 0 при любой ошибке чтения (лимит TON Center) — тогда кошелёк подписывал seqno 0, внешнее сообщение отбрасывалось, а следующее удачное чтение seqno выглядело как подтверждение. Так три первые попытки `Approve` в сеть не попали: скрипт считал их отправленными и падал на ожидании GameSale («not active»), TON не потрачен. Исправлено: 0 — только для неразвёрнутого кошелька, ошибка чтения повторяется.

## 3. Покупка (лаунчерный путь)

`cargo test --release -p dodged testnet_e2e_installs -- --ignored --nocapture` — `sharing_commands::tests::testnet_e2e_installs_release_from_public_seed`, теперь с покупкой: `catalogHash` из TON → индекс из DHT → платная игра индекса → `ton_reads::tests::e2e_purchase` → релиз → паки с Netcup → установка во временный корень. **1 passed, 208 с.**

```text
catalog: 172 bytes in 1.20 s, providers used 1
catalog: gameId 2 «DODGED Test Paid»
confirm: Купить «DODGED Test Paid»? | Сумма: до 0.55 GRAM (…) | Сеть: TON testnet.
sendMessage: taken by 3 liteservers
Purchase(Access) message 58b19f86e826a8d66d70e7c7bdeeba7d15132a28d61899540608047e2eb14742
Receipt PAID: 6 s
buyer 1.394677829 -> 1.302387367 (spent 0.092290462), seller 0.060784706 -> 0.100784705 (+0.039999999)
Мои игры (proven history): [2]
pack 69b92306: 50331648 bytes in 10.04 s = 4.8 MiB/s
pack d40504ab: 671088640 bytes in 50.43 s = 12.7 MiB/s
install: 0.14 s; library: обе BLAKE3 совпадают
```

- Путь — функция `wallet_commands::buy`, как у `ton_buy`: цена и тело из `ton_reads::access_intent` (`Action`), подпись после подтверждения. Нативное окно в тесте заменено внедряемой функцией `yes` (печатает вопрос и отвечает «да»); в UI остаётся `confirm_native`.
- Квитанция PAID и «Мои игры» (`Store::purchases` по доказанной истории W, право — `Store::receipt`) — доказанные чтения `Action` (два сервера).
- Продавцу пришло 80 % цены (0,04; −1 нанотон хранения): 10 % протокола и 10 % пула без реферера — казне. Покупатель потратил 0,0923: цена 0,05, резерв квитанции ≈ 0,04 и газ; остальное от 0,55 вернулось.

## 4. Подписка

`cargo test -p dodged testnet_e2e_subscription -- --ignored --nocapture` — `ton_reads::tests::testnet_e2e_subscription_reaches_the_free_game`. **1 passed, 173 с.**

```text
P … subPrice 0.100000000, period 10, SubVault kQA2xF4VGmSw…
confirm: Купить «подписка DODGED, период 10»? | Сумма: до 0.6 GRAM (…)
Receipt(P, W, period) PAID: 19 s
owner 1.500000000 -> 1.399466171 (spent 0.100533829); SubVault 0.000000000 -> 0.061299908;
  80% of the period price: 0.061299351..0.061300246
Allocate(game 1) message 4c6bc917…d951
share at the seller of game 1: 21 s
SubVault 0.061299908 -> 0.002000000; seller 0.000000000 -> 0.060784706 (+0.060784706)
```

- `Purchase(Period 10)` — тот же `buy` и `purchase_intent` с `PurchaseWhat::Period`. Цена текущего периода — остаток периода: 0,0766 TON; на SubVault — ровно 80 % (в пределах цены на моменты до и после отправки).
- `Allocate` строит лаунчер: новые `dodged_ton::allocate_body` и `sub_vault_init` (первый `Allocate` разворачивает эскроу). Паритет с JS — `tests/parity.rs` (хеши тела и StateInit из `export-vectors.mjs`).
- Эскроу оставил резерв 0,002; продавец игры 1 получил 0,0593 доли + неизрасходованную часть `SHARE_GAS` = 0,0608.

## 5. Отправка через liteservers

- `liteServer.sendMessage` / `liteServer.sendMsgStatus` в TL (`lite::tl`, id `0x690ad482` / `0x3950e597` — CRC32 объявлений `lite_api.tl`), `TonReader::broadcast` — сразу до 3 серверов (сначала доказавшие голову), результат — сколько приняли. Принятие ничего не доказывает: итог читается с доказательствами. После отправки голова сеанса сбрасывается (`forget_head`), чтобы следующее чтение шло по новому блоку.
- Кошелёк теперь только подписывает: `WalletStore::sign_testnet` (было `ton_send_testnet`) возвращает BoC внешнего сообщения, по желанию со StateInit адресата. Отправляет основной процесс: `ton_reads::send_testnet` — liteservers, а TON Center (`dodged_wallet::testnet_send_boc`) только если ни один не принял. Возвращается хеш внешнего сообщения.
- Все три сообщения W ушли через liteservers (на покупке напечатано `taken by 3 liteservers`), запасной путь не понадобился.

## 6. Подмены через прокси

`cargo test -p dodged-ton --test lite_proxy -- --ignored --nocapture` — `a_tampering_proxy_is_refused`. Прокси — реализация `LiteTransport` между читателем и настоящими liteservers testnet: транспорт ADNL честный, прокси меняет одно в запросе или ответе. Каждая подмена обязана закончиться `Forged` и баном, значение не возвращается.

**1 passed, 469 с; отклонены все 15 подмен** (8 серверов testnet; честный сеанс до подмен — голова 95629319). Каждая — `ReadError::Forged`, в UI текст «liteserver … прислал неверное доказательство и заблокирован на сутки».

| Подмена | Где | Итог |
| --- | --- | --- |
| бит подписи валидатора | `getBlockProof`, последняя прямая ссылка | Forged |
| `node_id_short` подписи (чужой валидатор) | то же | Forged |
| `validator_set_hash` | то же | Forged |
| неизвестный тип набора подписей | конструктор набора | Forged |
| `root_hash` целевого блока | все вхождения | Forged |
| `file_hash` целевого блока | все вхождения | Forged |
| `config_proof` (набор валидаторов и веса) | байт BoC | Forged |
| `dest_proof` | байт BoC | Forged |
| `shard_proof` | `getAccountState` | Forged |
| `proof` аккаунта | то же | Forged |
| присланное состояние `state` | то же | Forged |
| ответ про другой адрес | запрос переписан на GameSale 1 | Forged |
| ответ на другой (старый) блок | запрос переписан на key block ускорителя | Forged |
| байт BoC транзакций | `getTransactions` | Forged |
| честная страница чужой истории | запрос переписан на GameSale 1 и её `last_tx` | Forged |

Первый прогон дал 14 из 15: подмена истории тогда переписывала только адрес, сервер отвечал `liteServer.error` (такой транзакции у чужого аккаунта нет), и пул честно считал это недоступностью, а не подделкой. Подмену сделал честной чужой страницей — отклонена как подделка.

Остальные пункты §8 L1 проверены раньше на записанных векторах и пулом: pruned-ветвь, подмена `code_hash` и присланного состояния (`account_forgeries_are_rejected`), пропуск и подмена транзакции (`history_forgeries_are_rejected`), вес ровно 2/3, лишний и чужой валидатор (`chain_forgeries_are_rejected`), блок старее монотонного (`trust_store_is_monotonic_and_ignores_downloaded_roots`, `the_newest_proven_head_is_taken`).

## 7. Фаззинг

`crates/dodged-ton/fuzz`, цель `lite_answers` (первый байт — тип ответа: `getBlockProof` → `verify_proof` от ускорителя, `getAccountState` → `verify_account` на доказанной голове векторов, `getTransactions` → `verify_transactions`, `masterchainInfo`, `sendMsgStatus`). Запуск — `cargo fuzz run -O lite_answers` с `RUSTC_BOOTSTRAP=1` (nightly не ставился) и каталогом MSVC с `clang_rt.asan_dynamic-x86_64.dll` в `PATH` (без ASan libFuzzer на Windows не линкуется). Семена — 10 записанных ответов testnet.

- **Первый прогон нашёл панику за секунды:** `tonlib-core 0.26.11` `BagOfCells::parse` берёт ячейку по номеру ссылки без проверки (`bag_of_cells.rs:70`, `index out of bounds … 18446744073709551493`); так же — номер корня и размер выделения по числу ячеек из заголовка. Любой liteserver мог так уронить чтение в основном процессе.
- **Исправление** — `lite::proof::parse_boc` для всех недоверенных BoC (`verify_account`, `verify_transactions`, `config_proof`/`dest_proof` в `chain`): сначала `check_boc` проходит заголовок и ячейки так же, как `tonlib-core`, и отказывает, если номер корня или ссылки не указывает на существующую ячейку (ссылка — только вперёд) или ячеек больше половины длины; остальные паники парсера ловятся `catch_unwind` и тоже становятся отказом. Тест `lite::proof::tests::a_boc_naming_a_missing_cell_is_refused_not_panicking`.
- **Повторный прогон 5 мин:** 437 595 запусков, ~1450/с, покрытие 3433, корпус 480, падений нет. Это короткий прогон, не кампания: длительный фаззинг — до mainnet, на CI.

## 8. Векторы L1

`record_lite_vectors -- testnet 107416654000004 8114f1bd…9069` (голова 95633589, 520 проверенных вызовов цепочки от `init_block`) перезаписал `tests/vectors/testnet/` и ускоритель testnet в `config/accelerator.json`: StoreRoot нового семейства, GameSale 1, оплаченная лицензия W на игру 2, кошельки V4R2/V5R1, история StoreRoot. Первая запись не годилась: между подсказкой и записью кто-то отправил StoreRoot три сообщения, и подсказка `getTransactions` перестала быть последней транзакцией; запись повторена. Тесты `providers_read_the_testnet_deployment` и `a_release_older_than_seen_is_refused` снова включены; в `lite_pool` «отстающий» сервер теперь кончает цепочку за 2 ссылки до головы (в новой записи 6 ссылок, было 14), отметка `releaseId` в тесте несёт StoreRoot; проверка времени головы в `lite_vectors` берёт окно записи из `index.json`; `testnet_accounts_are_proven` снова проверяет адрес и разбор GameSale 1 и квитанцию игры 2.

## 9. Прочие правки

- **Кэш чтений привязан к StoreRoot.** `state/ton-reads-testnet.json` хранил `releaseId` по номеру игры; после передеплоя игра 1 нового семейства (`releaseId 1`) отклонялась бы у владельца как «старше проверенного 2». Теперь в кэше записан StoreRoot, отметки другого семейства сбрасываются (`providers::Cache.root`).
- `deploy-testnet.mjs`: `deploy [subPrice]` разворачивает StoreRoot, UpdateRegistry и P и пишет манифест с историей; `fund <адрес> <TON>` пополняет W. `publish-testnet.mjs`: `approve <цена> <manifestHash>` и `catalog <catalogHash>` вместо `game`.
- **Статусы документов:** `AGENTS.md` (строка «Подписка платформы»: «развёртывание — следующий шаг» → «развёрнуто в testnet 04.11»), `README.md`, [контракты MVP](../mvp-contracts.md) §8а, [подписка](../monetization-subscriptions.md), [доказательства liteserver](../ton-liteserver-proofs.md) §1, §5.1, §10, [спецификация сети](../network-iroh-spec.md) §14, `contracts/README.md` (новые команды).
- **Netcup.** Изменён только наш сервис `dodged-net-peer`: на время `stage-catalog` он остановлен, затем запущен. Добавлен один объект — индекс каталога `bb945c51…` (172 байта); манифест и паки прежние, бинарник, юнит и firewall не менялись. `proportion-*` — `Up 2 weeks`. Откат: `systemctl stop dodged-net-peer && rm /var/lib/dodged-net-peer/state/packs/bb945c51*` и запуск.

## 10. Проверки

Из `store/contracts` и `store/launcher`, последовательно:

| Проверка | Результат |
| --- | --- |
| `npm test` в `contracts` | 47 из 47 |
| `node scripts/export-vectors.mjs` → `cargo test -p dodged-ton --test parity` | 2 passed (+ хеши `Allocate` и StateInit SubVault) |
| `cargo fmt --all -- --check` | чисто |
| `cargo test --workspace` | **207 passed, 0 failed, 7 ignored** (база 203 / 7): +2 вернувшихся `lite_pool`, +1 `send_message_is_encoded_and_its_status_read`, +1 `a_boc_naming_a_missing_cell_is_refused_not_panicking`; ignored: −2 `lite_pool`, +1 `lite_proxy`, +1 подписка |
| `cargo build -p dodged --bin dodged` | без предупреждений |
| `cargo clippy` по `dodged-ton`, `dodged-wallet`, `dodged` | новых предупреждений нет (прежние — в `dodged-wallet/src/device.rs`, `storage.rs`, `sharing_commands.rs:436`) |
| `cargo run -p dodged-roles --example net_role_harness` | PASS |
| `npm run test:ui` / `npx tsc --noEmit -p .` | 36 из 36 / чисто |
| `#[ignore]` на testnet: покупка+установка, подписка, прокси | 1 passed (208 с), 1 passed (173 с), 1 passed (469 с) |
| фаззинг `lite_answers`, 5 мин | 437 595 запусков, падений нет (после исправления) |
| `python -I tools/check_docs.py` из `store/` | OK: 182 документа, 1323 ссылки |
| кодировка (шаблон — шаг 7 [брифа](2026-11-03-network-recheck-brief.md)) по `launcher/src`, `tests`, `crates`, `src-tauri/src`, `contracts/scripts`, `docs`, `AGENTS.md`, `README.md` | пусто |

На C: в конце 30 ГБ свободно. Временные корни e2e удалены тестами; корпус фаззера (`fuzz/corpus`, `fuzz/target`) — в игнорируемых каталогах крейта.

## 11. Баланс строк

`git diff --no-index --numstat --ignore-cr-at-eol` против архива (для `deploy-testnet.mjs`, `_ton.mjs` — против `before-rev3`).

| Часть | + | − | Итог |
| --- | ---: | ---: | ---: |
| `dodged-ton` без тестов: `lib.rs` (`allocate_body`, `sub_vault_init`) 54/2, `proof.rs` (`parse_boc`, `check_boc`) 70/3, `pool.rs` (`broadcast`, `forget_head`, общий `order`) 31/5, `tl.rs` (`sendMessage`) 26/1, `providers.rs` (кэш по StoreRoot) 11/3, `chain.rs` 4/4 | 196 | 18 | +178 |
| Кошелёк: `lib.rs` (`sign_testnet`, StateInit) 25/17, `tx.rs` 10/8 | 35 | 25 | +10 |
| `src-tauri` без тестов: `ton_reads.rs` (`send_testnet`) ≈25/3, `wallet_commands.rs` (`send_testnet` общий для `ton_buy` и стенда) 21/9 | 46 | 12 | +34 |
| Скрипты JS: `deploy-testnet` 34/12, `publish-testnet` 34/19, `_ton` 7/2, `export-vectors` 5/2 | 80 | 35 | +45 |
| Тесты: стенд в `ton_reads.rs` ≈284, `lite_proxy.rs` 332 (новый), `sharing_commands` 12/7, `lite_pool` 12/11, `lite_vectors` 19/9, `parity` 11/2, `tl`/`proof` 12+18, `record_lite_vectors` 6/6 | 706 | 35 | +671 |
| Фаззинг: `fuzz/Cargo.toml` 25, `fuzz_targets/lite_answers.rs` 66, `.gitignore` 4 | 95 | 0 | +95 |

Новых сущностей сверх задачи нет: отправка — метод существующего пула, `Allocate` — функции рядом с `purchase_body`, стенд — `#[ignore]`-тесты на функциях `ton_buy` (`buy`, `send_testnet`), скрипты — новые команды существующих файлов.

## 12. Что осталось до mainnet

- Внешний аудит контрактов и проверки L1 (подписи, Merkle, разбор BoC); длительный фаззинг на CI.
- `getConfigParams` и переход через hardfork; ускоритель mainnet обновить перед выпуском; решить, хранить ли бан между запусками.
- Запас газа покупки (`PURCHASE_GAS_MARGIN_NANOTON`) считать по конфигу сети, а не фиксировать.
- Протокол «результат неизвестен» в UI: сообщение принято серверами, но квитанция ещё не доказана — сейчас его ждёт только тест.
- Окно подтверждения и UI для `Period` и `Allocate` (после MVP), учёт игрового времени для весов.
- Mainnet-развёртывание с официальной мультиподписью вместо одного ключа; `DeployPlatform` — с запасом на резерв StoreRoot (здесь первый вызов упал с action 37).
- Нагрузочный стенд `P`; раздатчик пока не следит за StoreRoot сам (новый индекс положен вручную).
