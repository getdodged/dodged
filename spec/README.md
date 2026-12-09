# `spec/`: правила DODGED в машинном виде

Норма — [открытый протокол v1](../docs/open-protocol-v1.md) (§2 реестр, §3 семейство, §10 векторы). Здесь те же правила в виде файлов, по которым любая реализация (Rust, C#, TS, сторонний клиент) проверяет себя. Всё в `spec/` — **CC0-1.0** ([`LICENSE`](LICENSE)); код контрактов и эталонный код — `Apache-2.0 OR MIT`.

Правило одного источника: файлы цепи пишет скрипт из исходников Tolk, файлы вне цепи — тесты эталонных крейтов. Руками правятся только части `registry.json` вне ключей `ton`, `tonUsdRate` и `tonVip` и этот README.

```text
spec/
  LICENSE                      CC0-1.0
  registry.json                реестр §2: коды, теги, магии, ALPN, метки, права, requires, kind, SDK
  families/dodged-open-1/
    testnet.json mainnet.json  описание 4-контрактного семейства, спутника VipPass, Курса UsdRate и доски по сетям
    abi/*.json                 ABI компилятора Tolk для четырёх контрактов семейства и спутника VipPass
  vectors/ton/                 векторы цепи (пишет contracts/scripts/export-family.mjs)
  vectors/{package,net,sdk,identity,servers}/, vectors/text.json
                               векторы вне цепи (пишут тесты dodged-sdk-proto и dodged-package)
  text-filter.json             данные фильтра текста эталонного лаунчера (политика, не протокол)
```

## Соглашения о значениях

| Что | Как записано |
| --- | --- |
| адрес | `"0:<64 hex>"` (raw, цепь 0); `addr_none` — `null` |
| цена в долларах (`priceUsd`, `floorUsd`) | десятичная строка в микро-USD₮: `"10000000"` = 10 $; `"0"` — цены в $ нет, платится цена в GRAM |
| курс (`rate`, `lastRate`) | десятичная строка, нанограммы за 1 USD₮; `"0"` — курса нет |
| `coins`, суммы | десятичная строка в нанограммах: `"10000000000"` = 10 GRAM |
| `uint64` (`queryId`, `gameId`) | десятичная строка |
| `uint256`, `bits256` (ключи, хеши, `item`, `invoiceKey`) | 64 hex-цифры без `0x`; адрес цепи 0 в `bits256` — его 32 байта |
| целые до 32 бит, `bool` | число JSON, `true`/`false` |
| хеш ячейки, хеш кода, SHA-256 | hex без `0x` |
| ячейка | `boc` — BoC в base64, `hash` — её хеш, `bits`/`refs` — размер корня. **Сравнивать ячейки по `hash`**: байты BoC зависят от флагов сериализатора |
| код семейства внутри поля | `"code:GameSale"` и т. п. — ячейка, равная коду из описания семейства |
| коды операций, теги | `0x` и 8 hex-цифр в нижнем регистре |
| метки | точные байты; `\u0000` в JSON — один нулевой байт |

`fields` в векторах — разбор ячейки по ABI компилятора: имена полей Tolk, вложенные ячейки — вложенные объекты, `Maybe` — `null` или значение, объединение (`what`) — `{"Access": {…}}` или `{"ByInvoice": {…}}`, `InvoiceMeta.title` — строка.

## Описание семейства: `families/dodged-open-1/<сеть>.json`

| Поле | Что |
| --- | --- |
| `family`, `network`, `networkId` | `dodged-open-1`; `testnet` / `mainnet`; −3 / −239 |
| `treasury`, `treasuryOwner`, `treasuryDataHash`, `treasuryDeploy` | адрес казны (`StateInit {code Treasury, data {owner, pendingOwner: none}}`), её владелец, хеш начальных данных и правило деплоя; при временном владельце — `"treasuryOwnerProvisional": true` |
| `storeRoot`, `storeRootDataHash`, `storeRootDeploy` | адрес StoreRoot этой сети (`StateInit` из кода StoreRoot и начальных данных `{network, gameCount: 1, treasury, deposit, gameSaleCode, receiptCode}`; Курса и VIP корень не знает), хеш начальных данных и запас при деплое (0,01 GRAM в mainnet) |
| `registerDeposit` | что новая запись этой сети держит сверх `keep`, в нанограммах — поле `deposit` начальных данных StoreRoot: в mainnet и testnet 0 (регистрация без залога, 19.11); запись держит аренду на год |
| `vip` | спутник `VipPass` этой сети (протокол §3.13, не входит в `codesHash`): `code` (`hash`, `depth`, `boc`), `constants` (`VIP_TERM`, `VIP_MIN_PAYOUTS`, `VIP_MIN_TREASURY_BPS`, `MAX_VIP_PAYOUTS`, `MAX_VIP_UPDATES`, `VIP_PLAN_WINDOW`, `VIP_KEEPER_GRACE`, `VIP_KEEPER_FLOOR`, `VIP_RENT_SECONDS`) и `budgets` (`buy`, `update`, `distribute`, `distributeImport`, `state`) |
| `usdRate` | Курс `UsdRate` этой сети (протокол §3.14) — тот, что клиент называет в `Register` и `SetPrice` и через который платит в $: `address`, `dataHash`, `code`; `sources` — три источника в порядке слотов (0 — `dedust-v2`, 1 — `stonfi-v2`, 2 — `tonco-v2`): `format`, `address` и ровно одно из двух. В mainnet — `read`: что проверено у пула и когда (`checked`; `codeHash` — хеш кода пула, у STON.fi — хеш библиотеки, на которую ссылается код, `library: true`; `admin` — кто может заменить код пула, `upgradeDelay` — через сколько секунд; у DeDust ещё `factory`, `factoryCodeHash`, у STON.fi `router`, у TONCO `router`, `routerFlags`, `routerVersion`, `poolAdmin` — может заблокировать пул). Другой хеш кода или ждущая замена — повод не доверять ответам. В testnet — `mock`: заглушка пула (`contract`, `note`, `dataHash`, `code`, `data {boc, fields}`, `deploy`), её адрес — хеш кода и данных, состояние задаёт кто угодно. Дальше `minDepth` (наименьший резерв USD₮ в микро-USD₮; ниже голоса нет), `constants` (`PENDING_TTL`, `USD_UNIT`, `AGREE_BPS`), `budgets` (`rate` — свой бюджет Курса; `sources` — что требует каждый пул за ответ: `{gas, messages: 1, bits, cells}`) и `deploy` |
| `board` | доска `Board` рядом с семейством: `address`, `dataHash`, `code` (`hash`, `depth`, `boc`), `prices` — `BoardPrices {usdRate, floorUsd, floorGram}` (Курс, цена места в микро-USD₮ и запасная в нанограммах), `pricesCell` (ячейка `BoardPrices`: `boc`, `hash`, `bits`, `refs`), `constants` (`PROPOSAL_TERM`, `MAX_PROPOSALS`, `PLACE_STEP`, `NODES_PER_PLACE`, `NODES_INTERVAL`, `NODES_WINDOW`, `NODES_FUND_WRITES`), `budgets` (`propose` и `nodes` — худшая запись `SetNodes`, газ и ввод со StateInit доски, которую доска держит сверх `keep`: `{gas, messages, bits, cells}`, как все бюджеты описания) и `deploy` |
| `codesHash` | хеш ячейки без битов со ссылками `gameSaleCode, receiptCode` (§3.1) |
| `codes.<Контракт>` | `hash`, `depth` и `boc` кода четырёх контрактов семейства: StoreRoot, GameSale, Receipt, Treasury |
| `compiler` | пакет и версия компилятора (`@ton/tolk-js`) |
| `sources` | `files` — SHA-256 каждого файла семейства в `contracts/src/*.tolk`, включая `usd-rate.tolk` (без `board.tolk`, `usd-rate-contract.tolk` и `vip-pass.tolk`); `hash` — SHA-256 строк `"<sha256>  src/<файл>\n"`, отсортированных по пути |
| `constants` | константы §3.9 из кода (через пробу `contracts/fixtures/probe.tolk`) |
| `budgets` | газовые бюджеты §3.9 в единицах (`{gas, messages, bits, cells}`): `purchase`, `register`, `vote` (бюджеты `VipPass` лежат в `vip.budgets`) |

Файлы сетей различаются `network`, `networkId`, казной, `registerDeposit`, `storeRoot`, `storeRootDataHash`, Курсом (`usdRate`) и доской (`board`). Окончательная проверка — хеши кодов, а не исходников: перевод строк или пробелы меняют `sources`, но не код.

**Проверка семейства:** собрать `contracts/src` компилятором из `compiler` → хеши кодов совпали с `codes` (и `vip.code`, `usdRate.code`, `board.code`) → посчитать `treasury`, `usdRate.address`, `storeRoot` и `board.address`; в mainnet — хеш кода каждого источника совпал с `usdRate.sources[i].read.codeHash` → прочитать аккаунты с доказательствами liteserver. Клиент признаёт только `storeRoot` из файла своей сети (§2) и отвергает работу в mainnet при `treasuryOwnerProvisional: true`.

## Реестр: `registry.json`

- `ton` пишет скрипт выгрузки из ABI и прогона: коды сообщений (кто принимает и кто шлёт), тег `Invoice`, префиксы `what`, роли `Share`, коды ошибок с их смыслом и контрактами (`9` и `63` — у всех четырёх контрактов ядра семейства), снятые коды (`retired`: код, снятый с сообщения, другому сообщению не выдаётся — включая `0x47510080..84` прежнего `PlayerProfile` и `ActivateVip`).
- `tonVip` пишет тот же скрипт из ABI `VipPass` (`abi/VipPass.json`): коды `BuyVip` (`0x47510085`), `UpdatePlan` (`0x47510086`), `Distribute` (`0x47510087`), коды ошибок 401/406/407/408/419/427/429/435/437/441/444, get-методы (`vipUntil`, `vipPeriod`, `params`, `minValues`, `budgetUnits`) и хранилище `VipPassStorage`.
- `tonUsdRate` пишет тот же скрипт из ABI Курса: коды `Quote`, `Priced`, `Refund`, `Flush`, запросы и ответы трёх источников (`DedustRequest`/`DedustReply`, `StonRequest`/`StonReply` — один код на двоих, `ToncoRequest`/`ToncoReply`), отказы 401, 406, 408, 440, get-методы, хранилище и правила `rateOfVotes` и `usdToGram`; `sameAs: "ton"` — код или смысл тот же, что у семейства. `tonUsdRate.testnet` — только заглушки `MockDedust` (`SetDedust`, отказ 263), `MockSton` (`SetSton`), `MockTonco` (`SetTonco`), в описание mainnet они не попадают.
- Остальное пишется руками по тексту нормы (редакция 15): сети, доска `tonBoard`, резерв кодов 4.1 (`tonReserved41`), ALPN и коды сброса `outboard/1`, магии датаграмм, метки разделения доменов, ссылка, `kind`, `requires`, `blockCodecs`, права, словарь меток кураторов (`object` — только с `rel` и ровно одним из `built` или `at`, без текста), схема контекста, SDK (виды кадров, методы `1..5`, биты `features` `0..4`, ошибки, ключи `Welcome`), биты `Delegation`, билет, ключи `DGWHO1` и `peers/1`, заявки `changes/1` (`changes`: ключи записи, пределы, коды сброса; бит права 6 `PROPOSE`), поля маяка, зарезервированные значения будущего социального слоя (`reserved.sdkMethods` `6..13`, биты `5..12`).
- Тест `contracts/tests/registry.test.mjs`: каждый код и тег ABI есть в реестре под своим именем, лишних нет, ни один не совпадает с кодом 4.1, действующие и зарезервированные номера методов SDK не пересекаются, сообщения — `0x4751xxxx`, единственное значение open-1 в диапазоне `0x4750xxxx` — тег `Invoice`.

## Векторы цепи: `vectors/ton/`

Источник — прогон собранных контрактов в `@ton/sandbox` (версия — в поле `sandbox` каждого файла) с фиксированными адресами участников (`0:1111…` издатель, `0:2222…` страж, `0:3333…` продавец, `0:4444…` покупатель и т. д.) и временем `1 900 000 000`. JS-формулы `contracts/lib/family.mjs` и `contracts/lib/vip.mjs` только строят входы; скрипт сверяет их с прогоном. В каждом файле — `codesHash` семейства, к которому он относится.

| Файл | Вход → результат | Кому |
| --- | --- | --- |
| `addresses.json` | по сетям: Treasury, Курс (`usdRate`: `sources`, `minDepth`, хеш данных, `codeHash`, адрес; в testnet — три заглушки `mocks`, в mainnet их нет), StoreRoot; GameSale по `gameId` (1, 2, 3, 1000, 2³², 2⁶⁴ − 1); спутники `VipPass` по кошельку (с `networkId` и `treasury`); квитанции по владельцу и ключу (0, 1, 2²⁵⁶ − 1, повторяемый ключ) → хеш начальных данных и адрес | `dodged-ton::address`, `dodged-ton::usd_rate` |
| `messages.json` | все сообщения §3.3 (`client`, `external`, `contract`, включая `BuyVip`, `UpdatePlan`, `Distribute`) и ячейки `Keys`, `Codes`, `Invoice`, `InvoiceMeta`, `Refs`, `Delivery`, `Sale`, `PlanEntry`, `VipPlanLine`: BoC, размер корня, верхняя оценка компилятора (`maxBits`, `maxRefs`), поля | `dodged-ton::body`, `dodged-ton::vip` |
| `split.json` | P, кураторы оплаты (`curators`: `{seeder, size}`, `size` — вес) и отчёт о скачке (`report`: `{seeder, size}`, `size` — байты) → `s`, `n` (казна с покупки ничего не берёт), `toCurators` (по строке), `c` (их сумма), `t = n − c`, `lines` (по строке отчёта), `rest` (продавцу ролью 2) и выплаты `Share` по ролям (`line` — номер в своём списке); все суммы — строки; `minPayout` этого конфига и пороги `oneCurator`, `fourCurators`, `oneLine`, `secondLineOfThreeToOne`; `Refs`, которые запись отвергает (429, 427) | `dodged-ton::split` (показ в окне оплаты) |
| `accept.json` | правила А и Б: тело (пустое, комментарий, < 32 бит, незнакомый и знакомый op, запасные префиксы `what`) × bounce × контракт → `top-up` / `returned` / `refused` и код выхода; незнакомый RichBounce; развёртывание по правилу Б | все клиенты |
| `bounces.json` | отказы и возвраты §3.5 → кто что получил (`amount`: точная доля или `"rest"`; `value`: что пришло при конфиге Sandbox) и что осталось в семействе | история платежей, аудит |
| `invoice.json` | квитанции разработчика с **публичным** тестовым ключом (seed `07…07`): ячейка, подпись Ed25519 над её хешем, тело `Purchase`, ключ квитанции (повторяемый — `hash{item, queryId}`, его ячейка), оплаченный Receipt; квитанции, которые контракт отвергает, с кодом | `dodged-ton::invoice`, `pay_invoice` |
| `states.json` | сырые данные аккаунтов после прогона → поля хранилищ §3.1 и `VipPassStorage {network, treasury, wallet, period?}` (§3.13), а также `stateHash` | `dodged-ton::read` |
| `vip.json` | спутник `VipPass` (протокол §3.13): `BuyVip` (`0x47510085`, `Fee {gameId: until, key: walletHash}`, пол казны `≥ 15 %`, 30-дневный эскроу + газовый резерв), внешнее `UpdatePlan` (`0x47510086`, подпись `vipKey`, `PlanEntry`, `VipPlanLine` в б. п.), безразрешительное `Distribute` (`0x47510087`, `Share` ролями 6/7/8, награда keeper после 24 ч, остаток казне обычным пополнением, `Excess(surplus)`, сброс `period = null`), все отказы | `dodged-ton` (`vip.rs`, `read.rs`; `tests/parity.rs`) |
| `board.json` | доска `Board` семейства testnet (спутник, не входит в ядро): сырые данные после прогона → поля (`treasury`, `prices` `BoardPrices`; `proposals`: запись → `{expiresAt, paid, nodeKey, nodesSeq, nodesAt, nodes}`) и `live` — что читатель оставляет на время блока `at` (места с `expiresAt > at`); `rate` прогона, `floor` по нему (`usdToGram`) и `fund` (доля цены, что остаётся на доске); `minValues` — `{propose, rentAhead, nodes}` (`rateFees` — в `fees.json`); `nodeKeys` — публичные тестовые ключи узлов (seed и ключ); `setNodes` — внешние `SetNodes`: поля `NodesEntry`, ячейки списка и `NodesEntry`, подписываемый хеш `signedHash`, тело и код выхода (отказ — до `accept`, без транзакции); `prices` — цена истёкшего места `{expiresAt, paid, floor, now, price}`: `max(floor, (2 × paid) >> k)`, `k = ⌊(now − expiresAt) / placeStep⌋`, с `k ≥ 128` — `floor` | `dodged-ton::board` |
| `usd-rate.json` | Курс testnet над тремя заглушками: `usdUnit`, `pendingTtl`, `earlyTtl`, `agreeBps`, `minDepth` (сборы Курса — в `fees.json`); `usdToGram` — `{priceUsd, priceGram, rate, result}` (запасная цена, коридор ×2 с обеих сторон, округление вверх); `rateOfVotes` — `{votes: [3], rate}`: медиана трёх, больший из двух при согласии в `AGREE_BPS`, иначе 0; `votes` — голос каждого формата (`dedust {reserve0, reserve1}`, `ston {locked, reserve0, reserve1}`, `tonco {priceX96, liquidity}` → `vote`), каждый — настоящий прогон, где отвечает только этот источник; среди них вектор TONCO 16.11 (950 326 411) и граница 2⁶⁴; `messages` — тела `Quote`, трёх запросов, `RateNonce`, трёх ответов (`rest` — что Курс не читает), `Priced`, `Refund`, `Flush` и `Set*` заглушек с полями; `flows` — все транзакции прогонов `{at, from, msg, bounce, value, exitCode}`: ответ трёх, отказ цели (`Refund`), три отскока, ожидание молчащего TONCO, чужой ответ TONCO с другой меткой, `Flush`; `states` — сырые данные Курса и поля | `dodged-ton` (разбор `Quote`/`Priced`/`Pending`, чтение Курса; адрес — в `addresses.json`); голоса считает только Курс — `rateOfVotes` и `votes` для сторонних клиентов |
| `fees.json` | цены конфига (параметры 18, 21, 25 цепи 0) и бюджеты → сборы в нанограммах; минимальные значения, которые принимает контракт (на 1 нанограмм меньше — 408) | окно оплаты, деплой |

Бюджеты в нанограммах (`fees.json` и `board.budgets`, деление с округлением вверх):

```text
usdToGram(usd, gram, rate) = rate = 0 или usd = 0 ? gram : min(max(⌈usd × rate / 10⁶⌉, ⌊gram / 2⌋), 2 × gram)
queryValue(i)      = 2 × budget(usdRate.budgets.sources[i]) + gasFee(usdRate.budgets.spareGas)  (fees.json `sourceQueries`: что требует пул за ответ; Курс шлёт вдвое и запас газа пулу)
rateFees           = Σ queryValue(i) + rate.fee                          (fees.json: каждый Quote несёт его сверх платежа и своей пересылки)
пересылка Quote    = lumpPrice + fwd(биты и ячейки тела Quote, корень тоже)  (оценка сверху для originalForwardFee, который Курс удерживает: верна при любой упаковке тела кошельком, в корне или в ref)
gasFee(g)          = g ≤ flatLimit ? flatGasPrice : flatGasPrice + ⌈(g − flatLimit) × gasPrice / 2¹⁶⌉
fwd(bits, cells)   = ⌈(bitPrice × bits + cellPrice × cells) / 2¹⁶⌉
budget             = gasFee(gas) + messages × lumpPrice + fwd(bits, cells)
budget(vote)       = messages × (gasFee(gas) + lumpPrice + fwd(bits, cells))  (каждая из трёх транзакций худшего пути голоса и её сообщение — по своей цене; `gas`, `bits`, `cells` — на одну)
minPayout          = MIN_PAYOUT_FORWARDS × lumpPrice                      (150 × 66 667 = 10 000 050 нанограммов при конфиге ноября 2026)
vipMin             = VIP_MIN_PAYOUTS × minPayout                          (наименьшая оплата VIP: 25 × 10 000 050 = 250 001 250 нанограммов при том же конфиге)
rentAhead(state)   = ⌈(bitPricePs × bits + cellPricePs × cells) × rent.seconds / 2¹⁶⌉  (fees.json `rentAhead`: state — `rent.states` описания семейства)
нехватка(state)    = max(rentAhead(state) + долг аренды − (баланс до сообщения − аренда), 0)  (StoreRoot, запись, доска; клиент баланс не читает и прикладывает rentAhead, лишнее — сдачей)
предел тела Quote  = различных ячеек тела ≤ usdRate.quote.cells и их бит ≤ usdRate.quote.bits  (тело — ячейка `body` и всё под ней, без ячейки Quote; больше — 408; fees.json `quote.fee` — lumpPrice + fwd такого тела)
минимум Register   = max(registerDeposit сети, rentAhead(record)) + budget(register) + нехватка(storeRoot)
минимум Purchase   = P + budget(purchase) + нехватка(record)              (лицензия — как любая квитанция: резерва хранения нет)
                     P = usdToGram(priceUsd, priceGram, rate) при цене в $: тогда только как тело Quote к Курсу, + rateFees + пересылка Quote + долг аренды Курса
                     (бюджет — минимум: приложенное сверх возвращается одним Excess от квитанции)
минимум Vote       = budget(vote) + долг аренды лицензии                  (getStorageDuePayment; у лицензии без долга — budget(vote))
минимум BuyVip     = amount + budget(vip.budgets.buy) + escrowReserve + долг аренды VipPass (getStorageDuePayment; у нового — 0); amount ≥ vipMin, казне ≥ 15 %
escrowReserve      = (vipKey ≠ 0 ? MAX_VIP_UPDATES × budget(vip.budgets.update) : 0) + budget(vip.budgets.distribute) + lumpPrice + fwd(vip.budgets.distributeImport) + keeperReward(escrow) + vipRent(VIP_RENT_SECONDS)   (при escrow = 0 резерв 0)
UpdatePlan         = внешнее, значения нет: принимается при балансе ≥ escrow + budget(distribute) + lumpPrice + fwd(distributeImport) + keeperReward(escrow) + vipRent(VIP_TERM) + gasFee(update.gas)
Distribute         = внешнее/внутреннее, безразрешительное после until: принимается при балансе ≥ budget(vip.budgets.distribute)
минимум Propose    = цена места + budget(board.propose) + нехватка(board, фонд засчитан)  (цена места: usdToGram(floorUsd, floorGram, rate) или цена истёкшего места, board.json `prices`;
                     казне — цена − фонд, фонд = min(цена, недостающее доске до keep + NODES_FUND_WRITES × nodes) остаётся на доске)
                     при цене доски в $ — тело Quote к Курсу: + rateFees + пересылка Quote; прямо — 439
SetNodes           = внешнее, значения нет: доска принимает его при балансе после платы за ввод ≥ rentAhead(board) + долг аренды + budget(board.nodes)
```

Цены — конфиг Sandbox по умолчанию; в сети клиент берёт их из параметров конфига блока. Запись параметра 18 — последняя по порядку ключей запись с `utime_since ≤ now`, где `now` — `gen_utime` блока, из которого прочитан конфиг.

## Как обновлять

Из `store/contracts`:

```text
npm run export     # сборка, прогоны, запись spec/families/, spec/vectors/ton/ и ключей ton, tonUsdRate, tonVip в registry.json
npm run check      # npm test, затем export --check: пересобрать в памяти и сравнить со spec/
```

`--check` сравнивает каждый файл семейства и векторов побайтно, а `ton`, `tonUsdRate` и `tonVip` в `registry.json` — по значению; на расхождении печатает пути JSON со старым и новым значением, лишние файлы в своих каталогах и выходит с кодом 1. Любая правка `contracts/src` меняет хеши кодов, а с ними адреса и векторы: после неё — `npm run export`, просмотр разницы и проверка зеркал.

## Векторы вне цепи

`vectors/package/`, `net/`, `sdk/`, `identity/`, `servers/` и `text.json` закрепляют эталонные крейты: тесты сверяют с файлом, а меняется файл вместе с кодом (план кода §4–5): `dodged-sdk-proto` (тексты, DHT-ключи, `DGWHO1`, справочная `peers/1` — `net/peers.json`, заявки предложений изменений `changes/1` — `net/changes.json` (годная, по негодной на каждую проверку, отзыв, выбор самой поздней, тема `changesRoot`, запрос и ответы), контекст и стенограмма SDK, ключ квитанции — `sdk/receipt-key.json`, `ticket/3`, маяк `DGSRV1` — `servers/beacon.json`, `server_hello` — `servers/server-hello.json`) и `dodged-package` (манифест v3, пути). Файлы `dodged-sdk-proto` тест переписывает сам при `DODGED_WRITE_VECTORS=1 cargo test -p dodged-sdk-proto`; `identity/player-id.json` и `identity/game-address.json` посчитаны отдельно, скриптом на Python, и кодом только сверяются.

| Файл | Что закрепляет | Кому |
| --- | --- | --- |
| `vectors/text.json` | правило текста: разделы `unicode`, `hidden`, `clean`, `nickname`, `nicknameClean` — скрытые символы (протокол §1); разделы `spam` (вход → причина отказа `link` / `contact` / `wallet` / `word` или `null`) и `squeeze` (сжатие повторов при показе) — фильтр текста названий и описаний | `dodged-sdk-proto::text` (`spam`, `squeeze`); фильтр — только в Rust, зеркала в интерфейсе нет (`launcher/src/text.ts` повторяет одно правило ника) |
| `text-filter.json` | данные фильтра: таблицы приведения к простому виду (`drop`, `ranges`, `chars`, `digits`, `dots`), схемы и окончания адресов (`schemes`, `tlds`, `hosts`), слова контактов (`contacts`) и списки слов (`words`). Это политика эталонного лаунчера, а не протокол: файл встроен в сборку и меняется только с версией лаунчера; другой клиент вправе иметь свой. Лежит в `spec/`, чтобы правило и его зеркало читали одни данные | `dodged-sdk-proto::text::filter`, `launcher/src/text.ts` |
| `vectors/identity/game-address.json` | один разбор адреса игры (протокол §2): ссылка `dodged://<сеть>/<GameKey>`, GameKey из 64 hex-цифр, адрес записи в TON (raw и friendly) → GameKey или причина отказа (другая сеть, не цепь 0, не адрес) | `dodged-sdk-proto::ids::parse_address` |
| `vectors/package/ok/list-review-labels.json`, `vectors/package/bad/list-at-*.json`, `bad/list-built-not-hex.json` | метки проверки версий лаунчера в списке куратора (протокол §6): `approve` — только с `rel` и `release`; `object` — с `rel` и ровно одним из `built` (BLAKE3, 64 hex-цифры) и `at` (1–8 мест `{path, from, to}`, счёт строк с 1, `from ≤ to`, `path` — путь по правилу §4: ссылка вместо пути не пройдёт); свободного текста у метки нет. Поля случая и состав корпуса — [`vectors/package/README.md`](vectors/package/README.md) | `dodged-package` (`list.rs`, тест `shared_corpus`) |
| `vectors/package/ok/launcher-parent.json`, `ok/game-parent.json`, `ok/game-source.json`, `bad/launcher-parent-*.json`, `bad/game-parent-not-hex.json`, `bad/game-source-not-object.json` | `payload.parent` и `payload.source` (протокол §4): необязательный `manifestHash` релиза-родителя, 64 hex-цифры, не нули, у игры и лаунчера; исходники — обязательны у лаунчера, необязательны у игры, всегда целые файлы; манифест без полей читается как раньше | `dodged-package` (`manifest.rs`, тест `shared_corpus`) |
| `vectors/package/ok/page-header-hero.json`, `bad/limit-header-over.json` | картинки страницы (протокол §4): необязательные `page.header` (Header Capsule) и `page.hero` (Library Hero) рядом с `page.cover` (Library Capsule) — `{blake3,size}`, предел картинки 1 MiB | `dodged-package` (`manifest.rs`, тест `shared_corpus`) |
| `vectors/package/ok/blocks-*.json`, `ok/launcher-blocks.json`, `ok/limit-block-pack-exact.json`, `ok/limit-blocks-1000000.json`, `bad/blocks-*.json`, `bad/limit-block-over.json`, `bad/limit-blocks-over.json`, `bad/limit-pack-over.json` | `content.json` в блоках — запись `blocks/1` в `requires` (протокол §4): блоки `raw` и `zstd`, блок из двух файлов, файл в двух паках, пустой файл между блоками, файл 100 GiB, лаунчер в блоках; отказы — незнакомый кодек, `raw` со `stored ≠ size`, суммы файлов и блоков, сумма пака, пак без блоков, номер пака вне списка, блок 0 байт, блок и `stored` больше 16 MiB, пак больше 512 MiB, блоков больше 1 000 000, `blocks/1` без поля `blocks`, `blocks/1` у списка куратора | `dodged-package` (`content.rs`, тест `shared_corpus`) |
| `vectors/package/ok/unpack-raw-zstd.json`, `bad/unpack-*.json` | распаковка блоков по байтам паков (`packBytes`): кадр zstd даёт больше или меньше `size`, два кадра, пропускаемый кадр, лишние байты, окно больше 16 MiB, словарь, контрольная сумма, заявленный размер кадра, битый и оборванный кадр, чужой хеш блока. Поля случая и состав корпуса — [`vectors/package/README.md`](vectors/package/README.md) | `dodged-package` (`block.rs`, `decode_block`) |
| `vectors/net/changes.json` | заявки предложений изменений (протокол §5.5) в testnet на время `now`: годная, без родителя, отзыв, незнакомый ключ, на сутки вперёд, ровно 30 дней; по негодной на каждую проверку по порядку (длина, CBOR, слот, родитель без дерева, чужая игра, время, право `PROPOSE`, срок и отзыв доверенности, подписи кошелька и устройства); выбор действующих по кошельку и слоту в два момента; `changesRoot`, запрос и ответы | `dodged-sdk-proto` (`change.rs`, тест `shared_vectors`), `dodged-net` (`changes.rs`) |

Кодеки блока — ключ `blockCodecs` в `registry.json`.

**Не гарантирует:** фильтр текста — правило одного клиента: векторы `spam` обязательны для эталонного лаунчера и его зеркала, а не для всех клиентов протокола.
