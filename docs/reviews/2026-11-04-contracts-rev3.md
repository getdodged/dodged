# Контракты по редакции 3: единая оплата, подписка платформы, SubVault (04.11.2026)

Отчёт исполнителя. Норматив — [контракты MVP](../mvp-contracts.md) §8а (редакция 3), решения владельца — [подписка платформы](../monetization-subscriptions.md) §1–§2. Всё проверено только в `@ton/sandbox`: в testnet ничего не развёрнуто, транзакций нет, мнемоника не читалась. Архив состояния до правок — `.archive/2026-11-04-before-rev3.tar.gz`.

## 1. Задача 1 — контракты

- **Единая оплата.** `Purchase { queryId, what: Access | Period | ByInvoice, expectedPrice, referrer? }` заменила `Buy` и `Pay` (`game-sale.tolk`). Общая часть — один путь:
  - каталог, workchain;
  - цена и ключ из варианта;
  - `expectedPrice ≥ цена` (409);
  - достаточность суммы (408);
  - один `sendGrant`.

  `expectedTermsHash` у `Access` сохранён (410). Вариант не на своём месте — 417.
- **Админ-сообщения.** `SetFrozen { frozen }` и `SetKeys { publisher?, guardian?, invoiceKey? }` (страж) заменили пять прежних. `SetTerms` записывает `classChangedAt` при смене класса; смена класса чаще `PERIOD` — 412.
- **StoreRoot.** Семейство с `gameCount = 1`; `DeployPlatform { subPrice, vaultCode }` (админ) разворачивает `P = GameSale(root, 0)` через общий с `Approve` метод `configure`.
- **Режим платформы.**
  - `Period`: будущий период — `subPrice`, текущий — пропорционально остатку, не меньше суток; номера от текущего до +12 (411).
  - В `Grant.seller` — адрес `SubVault(P, W, period)`.
  - `SweepIn` пересылает пришедшее на `parties.treasury` `P`.
  - `subPrice` — это `price` `P`, `vaultCode` — в `Codes` `P`.
- **`SubShare { period }`** — у всех игр: каталог (416), `price = 0` и не `P` (417), `classChangedAt ≤ start(period)` (413). Да — пересылка на `sellerPayout`, `NoBounce`, режим 64; нет — исключение и отскок. `onBouncedMessage` разбирает только `Grant`.
- **`SubVault`** — новый `contracts/src/sub-vault.tolk`: `Allocate` (1–8 долей, проверки, пыль, `SubShare` с отскоком) и `Sweep` (после конца периода + 60 суток, режим 128 + 32). Формула `vaultDestination` — в `model.tolk` рядом с `receiptDestination`.
- **Receipt и ReferralProfile не правились.**
  - Код Receipt после сборки побайтно прежний (`75e7c640…`).
  - Исходник ReferralProfile прежний, но его код изменился (`e6c43355…` → `7c852316…`): профиль пересчитывает адрес GameSale из её начальных данных (`initialGame` в `model.tolk`), а в них добавились `classChangedAt` и `vaultCode`. Так и должно быть: это новое семейство (§8а, `codesHash`).
- **`contracts/lib/mvp.mjs`:**
  - построители `purchaseBody` + `what.{access, period, invoice}`, `setKeysBody`, `setFrozenBody`, `allocateBody`, `sweepBody`, `sendDeployPlatform`;
  - формула `vaultInit`/`vaultAddressJS`, getter `vaultAddress`;
  - `periodOf`/`periodStart`, константы.

  Удалены `buyBody`, `payBody`, `setInvoiceKeyBody`, `simpleBody`.
- **Скрипты.** `measure-mvp.mjs` замеряет все варианты `Purchase`, `Allocate` на 1 и 8 игр, `Sweep` и хранение эскроу. Скрипты testnet (`flows`, `smoke`) переведены на новые построители, но не запускались.
- **Векторы JS↔Rust.**
  - `export-vectors.mjs`: код `SubVault`, адреса `P` и эскроу, хеши тел `Purchase` трёх вариантов.
  - `export-read-vectors.mjs`: состояние `P` (`vaultCode`, `subPrice`), `classChangedAt` у игры, сменившей класс.

Новые коды: StoreRoot `88dba806…`, GameSale `71b442be…`, SubVault `62fa0646…`.

## 2. Задача 2 — лаунчер

- **`dodged-ton`:**
  - начальные данные StoreRoot (`gameCount = 1`) и GameSale (`classChangedAt`, `vaultCode`);
  - `sub_vault_address(vault_code, P, owner, period)`;
  - `PurchaseWhat` и `purchase_body`: один построитель тела для `Access`, `Period`, `Invoice`;
  - `reads::GameState` с полями `class_changed_at` и `vault_code` (код эскроу лаунчер берёт из проверенного состояния `P`).

  Паритет: `tests/parity.rs` (адреса, `P`, `SubVault`, побайтное совпадение тел `Purchase` с JS) и `tests/reads.rs` (разбор `P` и `classChangedAt`).
- **`src-tauri`.** `ton_reads::purchase_intent` — одна функция намерения оплаты (адрес GameSale, сумма, тело `Purchase` с `expectedPrice` = показанная цена). `access_intent` строит `Purchase(Access)` для `ton_buy`; `Period` и `Invoice` пойдут через неё же. `wallet_commands::buy`, окно подтверждения и UI не менялись.
- **Развёртывание.** `testnet.deployment.json` и `src-tauri/ton/testnet.json` не тронуты. Следствие: до развёртывания нового семейства чтение игр и покупка на нынешнем testnet-деплое не работают, потому что формулы и разбор GameSale — уже новые.

## 3. Задача 3 — архив

- **Прототип наград.** Перед удалением проверены ссылки (grep): кроме самих модулей и их тестов, ни лаунчер, ни UI, ни скрипты развёртывания их не используют. `activity_name` в схемах Tauri — команда macOS, не наша. В архив `.archive/2026-11-04-activity-rewards-prototype.tar.gz` ушли:
  - `contracts/src/activity-reward-controller.tolk` и `contracts/tests/activity-reward-boundary.test.mjs`, запись в `contracts.config.json` и артефакты сборки;
  - `dodged-ton/src/activity*.rs`, `tests/activity_validation.rs` и прежний `lib.rs` с реэкспортами.

  Строка о прототипе добавлена в [награды за активность](../network-activity-pool.md) и [план MVP](../mvp-plan.md) §9.
- **Политика relay.** Вне тестов из `relay.rs` используются только `relay_mode` и `portmapper_config` (роль `net`, разбор `NetworkOptions.relays`). Pin SPKI, PoW, лимиты, draining и их четыре теста — в `.archive/2026-11-04-relay-policy-prototype.tar.gz`. В [спецификации сети](../network-iroh-spec.md) §10 — строка «заготовка в архиве до этапа R».

## 4. Газ и хранение (Sandbox, цена и `subPrice` 1 GRAM)

| Сценарий | Сгорело, GRAM | Стоит сверх цены |
| --- | --- | --- |
| `Purchase(Access)`, первая оплата кошелька | 0.00471 | 0.0618 |
| `Purchase(Access)`, вторая игра | 0.00460 | 0.0417 |
| `Purchase(Access)`, повтор | 0.00205 | 0.0003 |
| `Purchase(Invoice)`, первая / следующая | 0.00484 / 0.00472 | 0.0229 / 0.0028 |
| `Purchase(Period)`, первая / следующая | 0.00481 / 0.00469 | 0.0229 / 0.0028 |
| `Allocate`, 1 игра (с развёртыванием) | 0.00175 | 0.0032 |
| `Allocate`, 8 игр (с развёртыванием) | 0.00965 | 0.0213 |
| `Sweep` | 0.00246 | — |

- Газ: `P` при `Purchase` — 11 204, `Allocate` — 15 885 / 71 216, `SubShare` — 6 728, `Sweep` — 2 155, `SweepIn` — 6 488.
- Эскроу: 12 ячеек / 6649 бит. Самый долгий срок до `Sweep` (12 периодов вперёд + 60 суток, 443 суток) стоит 0.00095 GRAM хранения. По замеру `VAULT_RESERVE` = 0.002, `SHARE_GAS` = 0.002 (GameSale тратит ≈0.0005), минимум приложенного к `Allocate` — `2 × n × SHARE_GAS`.
- Оценку §8а «0,03–0,05 на 8 игр» замер не подтвердил: стоит 0.021.

## 5. Тесты

`npm test` в `contracts`: **47 из 47** (было 37, из них 3 — прототип наград).

- **34 прежних сценария** переписаны на `Purchase`, ни один не потерян: 8 в `mvp`, 14 в `mvp-adversarial`, 8 в `payments`, 4 в `toolchain`. Повторявшиеся помощники вынесены в `tests/helpers.mjs`.
- **13 новых в `tests/platform.test.mjs`** — группы 1–9 §8а:
  - 409 у всех вариантов;
  - 417 вне места;
  - StoreRoot;
  - цены и границы `Period`, три периода одной транзакцией;
  - `classChangedAt`;
  - `Allocate` на 1 и 8 игр с пылью и равенством весов;
  - все отказы `Allocate`;
  - `SubShare` с отскоками и повторным `Allocate`;
  - поддельная `SubShare`;
  - `Sweep` с поздним переводом и `Allocate` после него;
  - неразвёрнутый и замороженный адрес выплат;
  - хранение эскроу.

`cargo test --workspace`: **203 passed, 7 ignored** (база 225 / 5).
- Убрано 17 тестов прототипа наград (14 в модулях `activity*`, 3 в `activity_validation`) и 4 теста политики relay.
- Добавлен 1 тест паритета тел `Purchase`.
- 2 теста `lite_pool` (`providers_read_the_testnet_deployment`, `a_release_older_than_seen_is_refused`) отключены с пометкой: они проигрывают ответы liteserver, записанные с прежнего testnet-семейства, а адрес и разбор его GameSale новой формуле не соответствуют.
- `testnet_accounts_are_proven` и `a_forged_proof_bans_its_server` оставлены: из них убраны только проверки адреса и разбора GameSale прежнего семейства.

Итог: 225 − 17 − 4 + 1 − 2 = 203. Перезаписать векторы и включить тесты — при развёртывании нового семейства.

Остальные проверки:
- `cargo fmt --check`, сборка `dodged` без предупреждений, `net_role_harness` — PASS;
- `npm run test:ui` — 36 из 36, `tsc` — чисто;
- `check_docs` — OK;
- проверка кодировки ([шаблон — шаг 7](2026-11-03-network-recheck-brief.md)) по `contracts/src contracts/tests launcher/crates launcher/src launcher/src-tauri/src` — пусто.

## 6. Баланс строк

Считалось по архиву до правок (добавлено / удалено).

| Часть | + | − | Итог |
| --- | --- | --- | --- |
| Tolk (`model`, `game-sale`, `store-root`, новый `sub-vault`) | 305 | 145 | +160 (из них `sub-vault.tolk` — 92) |
| Rust (`dodged-ton` lib/reads, `src-tauri` ton_reads/wallet_commands) | 129 | 65 | +64 |
| JS lib и скрипты | 170 | 55 | +115 (замер платформы +42, векторы +34) |
| Тесты (JS и Rust) | 481 | 116 | +365 (новый `platform.test.mjs` — 310) |
| В архив: прототип наград (Tolk, Rust, тесты) | 0 | 2414 | −2414 |
| В архив: политика relay | 3 | 531 | −528 |

`game-sale.tolk` почти не вырос (+7): `Buy` и `Pay` слились в `Purchase`, пять админ-сообщений — в два, сохранение и возврат сдачи вынесены в общий хвост.

## 7. Отклонения от §8а и почему

1. **`Allocate` несёт `root`, `saleCodeHash`, `saleCodeDepth`.** По норме данные эскроу — только `{sale, owner, period}`, а без `root` и хеша кода GameSale адрес `GameSale(root, gameId)` не вычислить. Эскроу проверяет присланное, пересобирая из него свой `sale` (подмена — 424). Хранить их или вводить сообщение через `P` было бы дороже.
2. **Повтор `DeployPlatform` отклоняет сама `P`** (414: она уже настроена), а не StoreRoot. Так StoreRoot не нужен отдельный флаг; приложенное к повтору остаётся на StoreRoot.
3. **`DeployPlatform` без «параметров»:** издатель и страж `P` — кошелёк админа, адреса выплат и релиза нет. `subPrice` меняется обычным `SetTerms` от админа. Сообщения для смены `vaultCode` нет: другой код эскроу — другое семейство.
4. **`EPOCH` = 01.01.2026 UTC.** Период 0 давно прошёл, поэтому ключ квитанции периода никогда не совпадает с ключом лицензии (0) и не получает её 50-летний резерв.
5. **Газ долей.** Каждая доля уходит с надбавкой `SHARE_GAS`. Неизрасходованная часть надбавки приходит продавцу вместе с долей, потому что у `SubShare` нет поля суммы. Сама доля точная.
6. **Имя варианта** в Tolk — `ByInvoice`: имя `Invoice` занято подписанной ячейкой счёта (§3а). В ABI это 2-битный префикс, на формат не влияет.
7. **Скрыть можно и `P`:** модераторский `Hide` с номером 0 останавливает продажу периодов. `SweepIn` при этом работает. Вводить отдельный запрет не стал.
8. **Казна `P`** записывается при `DeployPlatform` и не следует за `RootSetConfig` — как у всех игр, это прежнее поведение `parties.treasury`.

## 8. Что осталось

- Развернуть новое семейство в testnet и обновить `src-tauri/ton/testnet.json` и `.deploy`. Затем перезаписать векторы L1, вернуть два отключённых теста и прогнать `flows-testnet.mjs`.
- Окно подтверждения для `Period` и `Invoice` и распределение в лаунчере — после MVP, через `purchase_intent`.
- Нагрузочный стенд `P` (1 млн оплат в месяц) и внешний аудит — до mainnet.
