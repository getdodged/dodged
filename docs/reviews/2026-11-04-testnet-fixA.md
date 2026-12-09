# Testnet: семейство с fixA (04.11.2026)

Отчёт исполнителя. Основание: [исправления fixA](2026-11-04-fixA.md), раздел «ABI — для выката в testnet»; образец — [выкат rev3](2026-11-04-testnet-rev3-e2e.md). Работа — в основном дереве, коммитов нет. Архив до правок — `.archive/2026-11-04-before-testnet-fixA.tar.gz`: `.deploy/testnet.deployment.json`, `src-tauri/ton`, `tests/vectors/testnet`, `config/accelerator.json`, `contracts/scripts`, `ton_reads.rs`; мнемоники в нём нет. Сеть — только testnet. Мнемонику читал только `wallet()` в `contracts/scripts/_ton.mjs`. На Netcup не заходил: он не понадобился (§2).

## 1. Адреса

Записаны в `contracts/.deploy/testnet.deployment.json` (`family: rev3-fixA`; семейство без fixA — первым в `history`) и в `launcher/src-tauri/ton/testnet.json` (StoreRoot, UpdateRegistry и коды из `contracts/build`).

| Что | Адрес (testnet) |
| --- | --- |
| StoreRoot, код `66e200aa…` | `kQAloiqSUg1w9JEpVk5kg2EcyXIQOc6hO288Yg7WhsUuCN0h` |
| UpdateRegistry, код `bf8dec2c…` (новый, поэтому и адрес новый) | `kQAJP4He8WAKxigCktNjw68t8JqxEMeukPY9neDO8H99y2bd` |
| P = GameSale(root, 0), код `3990215e…`, `subPrice` 0,1 TON | `kQCz0u_SyNas4ZklSfNeOYIhFwGOQz3Y3QGNWhiGt7ybIW6I` |
| GameSale 1 «DODGED Test», бесплатная | `kQBEsaGc0ZCElcM4-Q0rGGOK2aNHqkV-T_5M51y9pPb4uxah` |
| GameSale 2 «DODGED Test Paid», 0,05 TON | `kQA7Sk-LkjoaJh660bcq-dNg__uZyWuBVkPS1rZbzecf8SRt` |
| SubVault(P, W, период 10), код `ead7671b…` | `kQBwG8dSMG-O03DypMGUn86gER004TIj9Uy9U5qJ7tzbvlJ7` |
| Деплойщик (admin, moderator, treasury), `sellerPayout`, W | прежние, см. [rev3](2026-11-04-testnet-rev3-e2e.md) §1 |

Обе игры одобрены с первым релизом `manifestHash = b7f796ed…18ba` (`releaseId 1`).

## 2. Индекс каталога

Запись индекса (`CatalogGame` в `dodged-net/src/manifest.rs`) — `gameId`, название, жанр, цена, превью, страница. Адресов в ней нет. Номера игр и цены прежние, поэтому содержимое индекса и `catalogHash` не меняются. Поставлен прежний `catalogHash = bb945c51…de03`; объект уже лежит на раздатчике Netcup. Новая публикация не нужна.

## 3. Транзакции и траты

Хеши транзакций в кошельке-отправителе и в контракте (первые 16 знаков).

| Время UTC | Кошелёк → куда | Что | Сумма, TON | Итог |
| --- | --- | --- | --- | --- |
| 02:57:04 | деплойщик → StoreRoot | развёртывание (`d16d487e…`) | 0,05 | активен |
| 02:57:20 | деплойщик → UpdateRegistry | развёртывание (`1bb36fa5…`) | 0,05 | активен |
| 02:58:19 | деплойщик → StoreRoot | `DeployPlatform` (`3e562333…`) | 0,2 | P развёрнута с первого раза (резерва перед режимом 64 больше нет); сдача 0,1456 → StoreRoot → казна |
| 02:59:29 | деплойщик → StoreRoot | `Approve` игры 1, цена 0 (`8233457f…`) | 0,2 | LISTED, сдача 0,1461 вернулась |
| 02:59:55 | деплойщик → StoreRoot | `Approve` игры 2, цена 0,05 (`9344c192…`) | 0,2 | LISTED, сдача 0,1461 вернулась |
| 03:00:21 | деплойщик → StoreRoot | `SetCatalog bb945c51…` (`12695777…`) | 0,05 | exit 0, сдача 0,0496 |
| ≈03:02 | W → GameSale 2 | `Purchase(Access)`, сообщение `6ed501a2…` | 0,55 | Receipt PAID (а) |
| ≈03:04 | W → P | `Purchase(Period 10)`, сообщение `54cded78…` | 0,6 | Receipt PAID (б) |
| 03:05:57 | W → SubVault | `Allocate [(1, 1)]` со StateInit, сообщение `684ce0d2…` | 0,05 | `SubShare` — 428, отскок (в) |
| 03:07:44 | деплойщик → StoreRoot | `Hide(1, true)` (`bc57a609…`) | 0,1 | HIDDEN (г) |
| 03:08:18 | деплойщик → StoreRoot | `Hide(1, false)` (`4740a500…`) | 0,1 | LISTED (г) |
| 03:08:58 | деплойщик → StoreRoot | `RootSetConfig` (moderator и treasury прежние) (`d71b9eb3…`) | 0,1 | сдача 0,0996 (д) |

Балансы: деплойщик 1,9962 → 1,7411 TON (в том числе +0,0253 казне от покупок), W 1,3632 → 1,1630 TON. Итого с обоих кошельков ушло **≈ 0,455 TON** (бюджет 1,5). W не пополнялся. Почти всё лежит на контрактах: резервы StoreRoot, UpdateRegistry, P и игр — по 0,05, SubVault 0,0626, квитанции, продавец +0,04.

**Что мешало скриптам.** TON Center дважды оборвал соединение (`ECONNRESET`), а `call` в `_ton.mjs` такую ошибку не повторял. В первый раз `deploy` упал после развёртывания StoreRoot и UpdateRegistry, во второй `approve` упал ещё до отправки: `gameCount` остался 1, повторного `Approve` не было. Исправлено: `ECONNRESET` добавлен в шаблон повторяемых ошибок, одна строка.

## 4. Проверки на сети

### а) Покупка игры 2

`cargo test -p dodged testnet_e2e_purchase -- --ignored --nocapture` — новый стенд `ton_reads::tests::testnet_e2e_purchase_keeps_the_sale_balance`. Он оборачивает `e2e_purchase(2)` и доказанно читает баланс GameSale 2 до и после покупки.

```text
sendMessage: taken by 3 liteservers
Purchase(Access) message 6ed501a2…2d63 to EQA7Sk-Lkjoa…
Receipt PAID: 16 s
buyer 1.363189097 -> 1.249044684 (spent 0.114144413), seller 0.100784699 -> 0.140784683 (+0.039999984)
Мои игры (proven history): [2]
GameSale 2 0.050000000 -> 0.049999974
```

- Продавец получил 80 % цены. Покупатель заплатил 0,1141: цену, резерв квитанции и газ, теперь вместе со сбором пересылки `Grant`.
- **Баланс GameSale не уменьшился на сбор пересылки.** −26 нанотон — плата за хранение за ≈3 минуты с `Approve`. До fixA GameSale платила за пересылку сама, ≈1,8 мGRAM с каждой покупки.
- Первый прогон упал на строгом `after >= before` именно из-за этих 26 нанотон. Теперь допуск — 1000 нанотон, в 1800 раз меньше прежнего сбора. Повторять покупку не стал: лицензия уже PAID, повторный прогон ничего бы не проверил.

### б) Подписка — Purchase(Period 10)

`cargo test -p dodged testnet_e2e_subscription -- --ignored --nocapture` — **1 passed, 129 с.**

```text
P kQCz0u_SyNas… subPrice 0.100000000, period 10, SubVault kQBwG8dSMG-O…
Receipt(P, W, period) PAID: 8 s
owner 1.249044684 -> 1.167642839 (spent 0.081401845); SubVault 0.000000000 -> 0.060989938;
  80% of the period price: 0.060989721..0.060990000
```

На неразвёрнутом адресе SubVault ровно 80 % цены оставшейся части периода.

### в) Allocate в текущем периоде

Тот же стенд, затем `Allocate [(1, 1)]`:

```text
Allocate(game 1) message 684ce0d2…8657
the refused share back at SubVault: 24 s
SubVault 0.060989938 -> 0.062554734; seller unchanged
```

- Транзакция GameSale 1 (TON Center): вход `SubShare` 0,06099 от SubVault, **exit 428**, отскок 0,06057 обратно в SubVault.
- Деньги снова на балансе эскроу: 0,0626 = отскок + резерв 0,002. Продавцу ничего не пришло. Неизрасходованную часть 0,05 SubVault вернул W.
- Стенд изменён под это правило. В текущем периоде он ждёт отскок: новая транзакция SubVault и баланс больше двух резервов. После конца периода запуск с `DODGED_E2E_PERIOD=<номер периода>` пропускает покупку и проверяет долю у продавца, как раньше.

### г) Hide туда и обратно

| Шаг | Статус игры 1 | StoreRoot | Сдача |
| --- | --- | --- | --- |
| до | 1 (LISTED) | 0,050000000 | — |
| `Hide(1, true)`, 0,1 | 2 (HIDDEN) | 0,050000000 | 0,09734 → StoreRoot → казна |
| `Hide(1, false)`, 0,1 | 1 (LISTED) | 0,050000000 | 0,09734 → StoreRoot → казна |

`Hide` обходится оператору ≈0,0031 за вызов. Баланс StoreRoot не растёт: сдача GameSale после `SetHidden` приходит простым переводом и уходит в казну.

### д) Сдача отправителю

- `SetCatalog`: из 0,05 вернулось 0,04955.
- `RootSetConfig`: из 0,1 вернулось 0,09961.

Обе транзакции StoreRoot — exit 0, исходящее сообщение деплойщику. Баланс StoreRoot после каждой — 0,05.

### Сквозная установка

`testnet_e2e_installs_release_from_public_seed` не запускался: по брифу его прогонит координатор после слияния сетевого кода. У W уже есть оплаченная лицензия игры 2. Поэтому этот стенд пропустит покупку («license already PAID») и сразу проверит «Мои игры», релиз и паки. Баланс W — 1,163, порог стенда — 1 GRAM.

## 5. Векторы L1 и проверки

Команда `record_lite_vectors -- testnet 107440402000003 4f447f59…5966` — подсказка на последнюю транзакцию StoreRoot (`RootSetConfig`). Она проверила 520 вызовов, 8314 ссылок: `init_block` 58834988 → голова 95654218. Ускоритель в `config/accelerator.json` теперь начинается с key block 95609216. Перезаписаны `tests/vectors/testnet/`: StoreRoot и GameSale 1 нового семейства, оплаченная лицензия W на игру 2, кошельки V4R2/V5R1, история StoreRoot. Цель фаззинга `lite_answers` берёт StoreRoot нового семейства (одна строка).

| Проверка | Результат |
| --- | --- |
| `npm run build` → `npm test` в `contracts` | 51 из 51; коды `66e200aa…`, `3990215e…`, `ead7671b…`, `bf8dec2c…` — как в fixA |
| `cargo test -p dodged-ton` | 38 passed, 0 failed, 2 ignored (`lite_proxy`, живой `lite_pool`) |
| `cargo test -p dodged ton_reads` (без сети) | 1 passed, 2 ignored |
| `#[ignore]` на testnet: `testnet_e2e_purchase…`, `testnet_e2e_subscription…` | см. §4 а; 1 passed (129 с) |
| `cargo clippy -p dodged --tests` по `ton_reads.rs`, `rustfmt --check` | чисто |
| `python -I tools/check_docs.py` | OK: 187 документов, 1350 ссылок |

Кодировка и переводы строк сохранены: в `mvp-contracts.md`, `monetization-subscriptions.md`, `ton-liteserver-proofs.md` и `README.md` правки сделаны байтами внутри строк, CRLF остались; в остальных файлах — LF. На C: в конце 33 ГБ свободно. После работы не осталось запущенных процессов.

## 6. Баланс строк

`git diff --no-index --numstat --ignore-cr-at-eol` против архива.

| Файл | + | − |
| --- | ---: | ---: |
| `src-tauri/src/ton_reads.rs`: только тесты — `account_of`, стенд покупки, отскок в стенде подписки и `DODGED_E2E_PERIOD` | 51 | 11 |
| `contracts/scripts/_ton.mjs` (`ECONNRESET`), `deploy-testnet.mjs` (`family`) | 2 | 2 |
| `fuzz/fuzz_targets/lite_answers.rs` (адрес StoreRoot) | 1 | 1 |
| `src-tauri/ton/testnet.json` (2 адреса, 2 кода) | 4 | 4 |
| Документы: `mvp-contracts.md`, `monetization-subscriptions.md`, `ton-liteserver-proofs.md`, `README.md` | 5 | 5 |

Код без тестов не менялся, кроме одной строки в скрипте. Векторы `tests/vectors/testnet/*`, `accelerator.json` и манифест `.deploy` перезаписаны данными.

## 7. Отложено

- **Успешная доля подписки на сети.** Её можно проверить только после конца периода 10, то есть с 27.11.2026 00:00 UTC (`EPOCH + 11·30 суток`). Команда: `DODGED_E2E_PERIOD=10 cargo test -p dodged testnet_e2e_subscription -- --ignored --nocapture`. Ожидается, что продавец игры 1 получит баланс эскроу без резерва. В песочнице это уже покрыто («SubShare only after the period end…» и прежние тесты `Allocate`).
- Сквозная установка с загрузкой паков — у координатора (§4).
- Раздатчик по-прежнему не следит за StoreRoot сам; здесь это не понадобилось, потому что индекс не изменился.
