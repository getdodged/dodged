# Контракты, редакция 4.1: подписка и награды в контракте игрока (04.11.2026)

Норматив — [контракт игрока](../player-profile-spec.md), ред. 4.1 (§13 — отступления реализации); ABI, коды и газ — [контракты MVP](../mvp-contracts.md) §8а. Архив до правок — `.archive/2026-11-04-before-rev4.tar.gz` (contracts/src, lib, scripts, tests, docs; без мнемоники). В testnet ничего не отправлялось, `launcher/` не менялся.

## Что сделано
- **SubVault удалён целиком:** `sub-vault.tolk` и запись в сборке, `vaultDestination`, `Codes.vaultCode`, `DeployPlatform.vaultCode`, геттер `vaultAddress`, `VAULT_RESERVE`, `SWEEP_DELAY`, `SHARE_GAS`, сообщения `Allocate`/`Sweep`/`SweepIn`, то же в `lib/mvp.mjs`, скриптах и тестах.
- **GameSale:** удалены `classChangedAt` и ошибки 412, 413, 428; `SubShare {}` без полей (каталог — 416, бесплатна и не `P` — 417, иначе отскок); `MAX_PERIODS_AHEAD = 1`; у `P` `GrantPay.seller = null`; `Parties.fees` и сообщение `SetFees` от корня.
- **StoreRoot:** `RootConfig { catalogHash, fees, rewardPool? }` вместо ячейки каталога; `SetRewardTerms` (админ, пачками игр) и `Points` (профиль → пул или казна); `DeployPlatform { subPrice }`; геттер `rewardTerms`.
- **Receipt:** `R` и `points` по `fees` из `GrantPay` (только при `fee ≥ tMin` и включённых наградах), казна получает `fee − R`; у `P` 80 % — полем `sub` в `ReferralBind`; новая ячейка `rewards: ^BindRewards`.
- **PlayerProfile** (вместо `ReferralProfile`, адрес по той же формуле): ключи `AddDeviceKey`/`RemoveDeviceKey` (≤ 4, вытеснение самого раннего), открытый месяц `Month` с `subPaid`/`next`/`owed`/слотами/играми, права `RewardState`, внешние `PlayedSigned`/`ServedSigned`/`Distribute` с проверками до `accept`, закрытие месяца (`RewardShare`, `Points`, срок прав, `SubShare` поровну, `next` → новый месяц), отскок → казна. Резерва хранения нет, в том числе в реферальных путях.
- **`lib/mvp.mjs`:** тела `addDeviceKeyBody`, `removeDeviceKeyBody`, `playedCell`/`playedBody`, `servedCell`/`servedBody`, `distributeBody`; чтения `month`, `rewardState`, `deviceKeys`, `slotKey`; `StoreRoot(…, fees)`, `sendSetRewardTerms`, `NO_REWARDS`.
- **Скрипты:** `deploy-testnet.mjs` — `DeployPlatform` без кода эскроу; `flows-testnet.mjs` — шаг 9 (месяц у `P`, `AddDeviceKey`, подписанный `Played`, чтение `month`), `_ton.mjs` — `sendExternal`; `measure-mvp.mjs` — замер §9; `export-vectors.mjs` и `export-read-vectors.mjs` обновлены и проверены выводом во временную папку (в `launcher/` не записывались).
- **Документы:** §8а [контрактов](../mvp-contracts.md) → 4.1, имена профиля в §1/§5; SubVault, «эскроу» и `ReferralProfile` убраны из [подписки](../monetization-subscriptions.md), [подписей](../identity-and-signatures.md), [плана](../mvp-plan.md) (+ пункт «сервер раздачи `Distribute`»), [наград за активность](../network-activity-pool.md), `README.md`, `contracts/README.md`; в [спецификацию](../player-profile-spec.md) записаны замер §9 и отступления §13. Строка журнала `network-iroh-spec.md` от 04.11 про редакцию 3 оставлена как история.

Главные отступления (подробно — §13 спецификации): одна оценка `CLOSE_FEE` вместо `SHARE_FEE`, газ закрытия последним источником берётся из выплат слотов; явное поле `owed`; `Slot` без ключа устройства в значении; `SetRewardTerms` рассылает `SetFees` пачками (`fromGameId`, `count`); `Distribute` разрешён всегда, когда есть что закрыть; новые коды 438–440.

## Тесты
`npm test` — **62 из 62** (было 51). Покрытие правил §12.1 — список в [§8а](../mvp-contracts.md); кратко: граница периода (поздний `ReferralBind` → казна), позднее закрытие через два месяца, два устройства (ключи и раздельные слоты), просрочка прав (сначала слоты, потом казна; новая покупка не оживляет остаток), покупка без подписки, переполнение слотов (9-й — 434), отказы до `accept` (каждый проверен как бесплатный: баланс профиля не меняется), «принятый отчёт не размывается», вход = выход (точное равенство баланса до закрытия сумме сообщений, сборов и остатка), пустой профиль с долгом аренды, размеры ячеек; закрытие только со слотами (лицензия без подписки, права выбраны — газ из выплат слотов пропорционально `gram`); перебор 500 случайных шагов с фиксированным seed — принятое внешнее не падает, отклонённое бесплатно, части баланса сходятся (вне теста прогнан ещё на 11 seed, все зелёные).

## Газ (замер Sandbox, `node scripts/measure-mvp.mjs`)
| Сценарий | До `accept` | Газ профиля | Сгорело, GRAM |
| --- | --- | --- | --- |
| `Purchase(Period)` первая / следующий месяц | — | 19 338 / 19 921 | 0,0090 / 0,0091 |
| `Purchase(Access)` 10 GRAM с правами | — | 18 145 | 0,0091 |
| `AddDeviceKey` | — | 7 914 | 0,0006 |
| `PlayedSigned` (1…4 игры) | 4 842…5 370 | 9 877…10 405 | 0,0008 |
| `ServedSigned` (1…8 слотов) | 5 993…6 293 | 14 182…16 557 | 0,0011…0,0013 |
| `Distribute`, 4 игры + 8 слотов | 4 587 | 61 332 | 0,0111 (профиль 0,0058) |

- **На подписчика в месяц ≈0,014 GRAM** (4 отметки 0,0033 + закрытие 0,0111 с 8 слотами); отчёты (0,0099 за 8) оплачивает `SERVED_FEE` из доли раздающих.
- По замеру: `CLOSE_FEE` = 0,012 (худшее закрытие — 4 игры, 8 слотов, просрочка прав, `next` — 0,0089: сборы 0,0052 + пересылки 0,0008 + `POINTS_GAS`; запас 34 %), `SERVED_FEE` = 0,0015, `POINTS_GAS` = 0,003.
- Покупка подорожала с 0,0047 до 0,009: профиль тяжелее, и в сообщениях едет его код.
- Аренда профиля 0,0043–0,0053 GRAM в год (66–81 ячейка, в основном код; config 18: bit 0, cell 135). Долг 0,1 (заморозка) — через ≈23 года.

## Размеры ячеек (полные адреса, максимальные `coins`)
`ProfileMutable` 810 бит / 3 ссылки; `Month` 542 / 1; лист слота ≤ 715; `RewardState` 220; `ReferralBind` 878 / 2; `BindRewards` 312; `GrantPay` 706; `Parties` 706 / 1; `RootConfig` 695; ячейка `Points` 898 / 1; `ServedSigned` 800 / 1; `Served` 630. Тест требует запас ≥ 64 бит. Квитанция: 13 ячеек / 5808 бит, граница `RECEIPT_STORAGE_*` поднята до 14 / 6144.

## Баланс строк
Без учёта переводов строк, против архива. Код контрактов `src/*.tolk`: 1164 → 1462 (+298). В редакции 4 без наград было 1202. Рост даёт 4.1: награды, слоты, `Points`, `SetRewardTerms`/`SetFees`, ключи добавлением и удалением. Удалены эскроу и правила класса игры.

| Файл | + | − |
| --- | --- | --- |
| `contracts/src/player-profile.tolk` (новый) | 423 | 0 |
| `contracts/src/referral-profile.tolk` (удалён) | 0 | 125 |
| `contracts/src/sub-vault.tolk` (удалён) | 0 | 82 |
| `contracts/src/model.tolk` | 94 | 48 |
| `contracts/src/store-root.tolk` | 47 | 8 |
| `contracts/src/game-sale.tolk` | 22 | 34 |
| `contracts/src/receipt.tolk` | 18 | 9 |
| `contracts/lib/mvp.mjs` | 89 | 40 |
| `contracts/tests/platform.test.mjs` | 464 | 181 |
| `contracts/tests/mvp-adversarial.test.mjs` | 4 | 3 |
| `contracts/scripts/measure-mvp.mjs` | 90 | 35 |
| `contracts/scripts/export-vectors.mjs` | 22 | 11 |
| `contracts/scripts/flows-testnet.mjs` | 22 | 3 |
| `contracts/scripts/export-read-vectors.mjs` | 5 | 5 |
| `contracts/scripts/_ton.mjs` | 4 | 0 |
| `contracts/scripts/deploy-testnet.mjs` | 2 | 2 |
| `contracts/README.md`, `contracts.config.json` | 5 | 10 |
| `docs/mvp-contracts.md` | 88 | 102 |
| `docs/player-profile-spec.md` (§9, §13) | ≈30 | ≈10 |
| `docs/monetization-subscriptions.md`, `identity-and-signatures.md`, `mvp-plan.md`, `network-activity-pool.md`, `README.md` | ≈17 | ≈14 |

## Что менять в лаунчере (`launcher/crates/dodged-ton` и др.)
Новое семейство кода: все адреса меняются. Векторы перевыпустить командами `node scripts/export-vectors.mjs` и `node scripts/export-read-vectors.mjs` (они пишут в `launcher/crates/dodged-ton/vectors/`).

**Удалить:** путь SubVault (`sub_vault_address`, код эскроу из данных `P`, тело `Allocate`, векторы `vault`/`allocate`/`vaultInit`), чтение `classChangedAt`, `vaultCodeHash` в чтениях `P`, имя `ReferralProfile` (код теперь `PlayerProfile`).

**Адреса и данные:**
- `codesHash` = хеш ячейки с тремя ссылками (код GameSale, Receipt, PlayerProfile), формула прежняя.
- Начальные данные профиля: `root, wallet, codesHash:uint256, ^mutable`, где `mutable` = `referrer addr_none (2 бита 00), bound 0, treasury addr_none (00), saleCodeHash uint256 = 0, saleCodeDepth uint16 = 0, keys 0, month 0, rewards 0` — 280 бит.
- StoreRoot, 4-я ссылка — `RootConfig { catalogHash:uint256, rewardBps:uint16, pointsPerTon:uint32, tMin:coins, rewardPool:addr? }`; `catalogHash` на прежнем месте (первые 256 бит).
- `GameMutable`: после `termsHash` сразу ссылки (`classChangedAt` нет). `Parties { sellerPayout?, treasury?, rewardBps:uint16, pointsPerTon:uint32, tMin:coins, ^keys }`. `Codes { ^receiptCode, ^profileCode }` — без бита `vaultCode`.

**Тела (внутренние, от кошелька):**
- `Purchase` без изменений (`Period` — только текущий или следующий месяц).
- `AddDeviceKey`: `0x47500054, key:uint256`; `RemoveDeviceKey`: `0x47500057, key:uint256`. Отправлять на адрес профиля со StateInit `profileInit`, значение ≈0,05; сдача возвращается. Первую оплату и `AddDeviceKey` — одной транзакцией кошелька.
- Админ: `DeployPlatform`: `0x47500002, subPrice:coins` (без ссылки); `SetRewardTerms`: `0x47500006, rewardBps:uint16, pointsPerTon:uint32, tMin:coins, rewardPool:addr?, fromGameId:uint64, count:uint8` (значение ≥ `count × 0,006` + 0,05).

**Внешние сообщения** (ext-in на адрес профиля, без StateInit и значения; через liteservers):
- `PlayedSigned`: `0x47500055, signature:bits512, key:uint256, ^Played`, где `Played` = `0x4750504C, profile:addr, period:uint32, gameId:uint64`; подпись ed25519 по хешу ячейки `Played`.
- `ServedSigned`: `0x47500058, signature:bits512, key:uint256, ^Served`, где `Served` = `0x47505356, profile:addr, period:uint32, provider:addr, mib:uint32`; `mib` накопительно за месяц по паре (раздающий, свой ключ), шаг ≥ 32 MiB.
- `Distribute`: `0x47500056`.
- Отказ (сеть не приняла сообщение) коды не возвращает; проверять результат чтением L1. Причины для эмуляции — §8а: 401 ключ/подпись/профиль, 411 не текущий период, 432 месяц не оплачен, 433 нет прав, 434 слоты заняты, 435 шаг < 32 MiB, 436 доля < `SERVED_FEE`, 437 закрытию не хватает газа, 438 уже 4 игры, 439 игра уже отмечена, 440 нечего закрывать.

**Чтения профиля** (геттеры и разбор данных):
- `month` → `(period или −1, subPaid, next, owed, slots: HashmapE 256 → Slot{provider:addr, mib:uint32, pts:uint32, gram:coins}, games: n × uint64)`; ключ слота — `hash(cell(provider addr, key uint256))`.
- `rewardState` → `(rights, rewardBalance, rightsUntilPeriod)`; `deviceKeys` → HashmapE 256 → `uint32 addedAt`; `profileInfo` — как раньше. У корня — `rewardTerms` → `(rewardBps, pointsPerTon, tMin, pool?)`.
- Хранилище: `ProfileMutable { referrer?, bound, treasury?, saleCodeHash, saleCodeDepth:uint16, keys, month: Maybe ^Month, rewards: Maybe ^RewardState }`; `Month { period:uint32, subPaid:bit, next:coins, owed:coins, slotsCount:uint4, slots:HashmapE, games:остаток }`; `RewardState { rights:uint64, rewardBalance:coins, rightsUntilPeriod:uint32 }`.

**Поведение лаунчера:**
- Не предлагать текущий месяц в последние 10 минут: поздний `ReferralBind` уходит в казну.
- Отметки и отчёты держать в очереди `state/`, пока L1 не покажет свой ключ в `deviceKeys`.
- При запуске отправлять `Distribute`, если `month.period < текущего` или права просрочены.
- `AddDeviceKey`, если своего ключа нет в профиле.
- Право на API в бесплатной игре по-прежнему даёт `Receipt(P, W, текущий период)` в статусе `PAID`.

## Ограничения
- Сервер раздачи `Distribute` и `RewardPool` (этап 2) не написаны; `Points` без пула уходят газом в казну.
- `subPrice` 10 TON задаётся у `P` командой `SetTerms` при выкате, в коде цены нет.
- Распределение `CLOSE_FEE` — оценка: последняя игра (или казна) получает разницу между оценкой и фактическим газом.
- Внешний аудит и нагрузочный стенд — до mainnet ([план](../mvp-plan.md)).
