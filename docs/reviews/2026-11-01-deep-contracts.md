# Глубокий обзор TON-контрактов DODGED (направление A)

> Независимый отчёт агента от 2026-11-01. Не mainnet-аудит, не сертификация; сетевого развёртывания и переводов не было. Vault/seed пользователя не читались.

Область: `contracts/src` ([README стенда](../../contracts/README.md)), тесты/скрипты стенда, [архитектура TON](../ton-contract-architecture.md), контрактные части [network-payments](../network-payments.md) и спецификации iroh. Предыдущий [обзор TON](2026-11-01-ton-audit.md) перепроверен, его верные выводы не повторяются.

## 1. Краткий вывод

1. Стенд воспроизводится: `npm.cmd run check` — **25/25 pass, 0 fail** (3.2 s); `npm.cmd run measure` — code hashes и baseline совпали с прежним отчётом (67/91/124 cells, 0.008320343 GRAM).
2. Авторизация, канонический StateInit и изоляция игр в прототипе корректны. Новый обход прав не найден.
3. Сломаны денежная часть и жизненный цикл. Пробный тест подтвердил три дефекта:
   - сверх цены покупатель платит **≈0.40 GRAM**, из них ≈0.25 GRAM навсегда остаются в GameSale без владельца;
   - если AccountLibrary удалили, а потом пересоздали пустой, она отвечает молча; pending остаётся Settled, и владелец больше никогда не может купить эту игру;
   - если AccountLibrary заморожена, principal (escrow) блокируется без выхода.
4. Двухфазный протокол Prepare/Prepared/Finalize/ActivatedAck для TON избыточен. Коммит одного аккаунта атомарен, сообщения между одной парой контрактов доставляются по порядку (FIFO), а bounce исключает успех той же доставки. Хватает одной фазы. Деньги идут вместе с сообщением, как у jetton/Getgems.
5. **Рекомендация.** GameSale без состояния покупок плюс отдельный непередаваемый License-item на каждую пару (owner, game), в стиле SBT. Одна фаза Grant, сразу push-выплаты, при bounce — возврат. Не нужны pending/caps/claims/tombstones, нужно ~2 tx вместо 5. Финальное состояние лицензии детерминировано, поэтому её можно доказать и разморозить даже из frozen.
6. Изменились факты сети (config mainnet на 2026-11-01). Хранение данных в basechain с 2026-04-29 подешевело: bit = 0, cell = 135. Аренда AccountLibrary — тысячные доли GRAM в год. С GV15 (2026-07-23) обычный контракт не может публиковать library cells, поэтому сжатие code через библиотеки недоступно.
7. Инструменты актуальны: Tolk 1.5.0, Sandbox 0.45.0 и core 0.63.1 — последние версии в npm, Tact помечен deprecated. Sandbox эмулирует GV15, а в mainnet уже GV16.

Уверенность: высокая по фактам кода, тестов и config; средняя–высокая по выбору дизайна; цифры fee для нового дизайна — оценка, требуют замера.

## 2. Находки

| ID | Серьёзность | Место | Суть | Рекомендация | Уверенность |
|---|---|---|---|---|---|
| DC-01 | P1 (дизайн) | [game-sale.tolk:21–37, 115–153](../../contracts/src/game-sale.tolk); account-library.tolk:26–99 (`contracts/legacy/account-library.tolk`, удалён 2 ноября 2026, архив `.archive/2026-11-02-legacy-contracts-and-dumps.zip`) | 2PC даёт 5 контрактных tx и 6 промежуточных стадий: Preparing/Settled/Cancelling в G, Prepared/Paid/Cancelled в A. Плюс Resume/Cancel/tombstones. Всё это защищает от сбоев, которых в TON нет: коммит A атомарен; провал = откат состояния + bounce; A→G FIFO. Лицензия появляется только на 4-м хопе | Одна фаза: Grant несёт деньги → License фиксирует PAID и платит, или возвращает деньги (AlreadyOwned/Capacity). Если Grant отскочил — G возвращает деньги buyer. См. §3 | средняя–высокая |
| DC-02 | P1 | [model.tolk:10–12](../../contracts/src/model.tolk); [game-sale.tolk:83, 101, 106](../../contracts/src/game-sale.tolk); account-library.tolk:15–19 (`contracts/legacy/account-library.tolk`, удалён 2 ноября 2026, архив `.archive/2026-11-02-legacy-contracts-and-dumps.zip`) | **Проверено пробой**: buyer заплатил `price + 400 315 535` nano. Сеть израсходовала ~0.008, рост G сверх credits — 0.253 GRAM, баланс A — 0.139 GRAM. Вывести свободный остаток G нельзя: нет sweep/claim. Resume/Cancel тоже оставляют ~0.05 | Передавать остаток (mode 64 после reserve) и возвращать `Excesses` owner на финальном шаге. Budget считать в контракте по config (`calculateGasFee`/`calculateForwardFee`), не константами. Явную долю под rent класть в License как reserve | высокая |
| DC-03 | P1 | [game-sale.tolk:22–36](../../contracts/src/game-sale.tolk) (AutoDeployAddress), [model.tolk:94–96](../../contracts/src/model.tolk), account-library.tolk:64–65 (`contracts/legacy/account-library.tolk`, удалён 2 ноября 2026, архив `.archive/2026-11-02-legacy-contracts-and-dumps.zip`) | **Проверено пробой**: StateInit прикладывается и к Prepare, и к Finalize (а CancelPurchase идёт тем же путём). Если A удалить между Prepared и Finalize, Finalize заново разворачивает пустую A, молча делает `return` и не шлёт ACK. G остаётся Settled навсегда, `activeOperation=1`, повторный Buy — exit **418**. Слот pending потерян: после 16 таких GameSale отвечает 419 всем. Это первопричина TON-02, а прежний отчёт её последствия недооценил | StateInit — только в первом сообщении. Finalize/Cancel слать на обычный адрес с RichBounce: удаление станет видно по exit −1. A на неизвестный op отвечает явным `Unknown`. В рекомендованном дизайне pending в G нет вовсе | высокая |
| DC-04 | P1 | [game-sale.tolk:105–114, 159](../../contracts/src/game-sale.tolk) | **Проверено пробой**: при frozen A и Prepare, и оба CancelPurchase получают compute `skipped`, bounce игнорируется. Pending остаётся Cancelling, escrow 1 GRAM заблокирован, выхода нет | Bounce обрабатывать по op/stage. В одной фазе bounce Grant — однозначное основание для возврата (§3). Для frozen — протокол из §4 | высокая |
| DC-05 | P1 | [model.tolk:6](../../contracts/src/model.tolk); [game-sale.tolk:86](../../contracts/src/game-sale.tolk) | `PENDING_CAP` общий на игру для всех покупателей: не больше 16 покупок одновременно — предел пропускной способности в день релиза. Цикл покупки уже купленной игры (AlreadyOwned → возврат цены) занимает слоты. После исправления DC-02 стоит ~0.005 GRAM за цикл, то есть даёт дешёвый griefing. Любой застрявший pending (DC-03/04) теряет слот навсегда | Убрать состояние покупок из горячего G: деньги идут с сообщением, состояние — в License | средняя–высокая |
| DC-06 | P2 | [model.tolk:62–69, 86–88](../../contracts/src/model.tolk) | Каждая A хранит в data весь code GameSale: **34 из 61 cells** пустой A (code A = 24 cells, G = 34, замер build). Это ~56% аренды и forward fee каждого сообщения G→A. Library cells не помогут: с GV15 «Change library» доступно только special/governance-аккаунтам | В License хранить адрес G (как NFT item хранит collection). Если AccountLibrary останется — хранить codeHash+depth G и считать hash StateInit через SHA-256 representation, с тестовыми векторами | высокая |
| DC-07 | P2 | account-library.tolk (`contracts/legacy/account-library.tolk`, удалён 2 ноября 2026, архив `.archive/2026-11-02-legacy-contracts-and-dumps.zip`) (нет reserve) | Явного storage reserve нет. В A накапливается «случайный» остаток DC-02. Состояние frozen A (dict с paidAt/termsHash) нельзя восстановить без архивной копии точного state. При нулевом балансе A на 256 строк замёрзнет через ~2.9 года (§4) | Схема §4: детерминированное PAID-состояние, prepaid reserve, TopUp, признание frozen лицензии по hash | высокая |
| DC-08 | P2 | [game-sale.tolk:25–35, 159](../../contracts/src/game-sale.tolk); stdlib `common.tolk:1677–1681` | Используется `Only256BitsOfBody`, bounce-обработчики пустые. С GV12 (mainnet 2025-11-13) есть RichBounce: exit code, фаза, полное тело. Tolk 1.5 его поддерживает. Без него G не отличит «нет state/frozen» (−1/−2) от логической ошибки | RichBounce на всех денежных сообщениях между контрактами, явная обработка каждого op | высокая |
| DC-09 | P2 | [store-root.tolk:13–23](../../contracts/src/store-root.tolk) | Admin — один неизменяемый адрес без ротации. Reserve без +16: при сбое action вход 0.6 остаётся в Root. Publish-budget 0.5 оседает в G без вывода | Admin Root/UpdateRegistry — official multisig v2 (§5). Явный sweep сверх обязательств на фиксированный treasury | высокая |
| DC-10 | P2 | [game-sale.tolk:82](../../contracts/src/game-sale.tolk); [model.tolk:135](../../contracts/src/model.tolk) | В Buy нет `expectedTermsHash`, хотя §5 архитектуры его требует. `queryId` не возвращается в PurchaseRefund: кошельку/лаунчеру нечем сопоставить ответ с запросом | Добавить в ABI v1 до ротации terms | высокая |
| DC-11 | P3 | scripts/measure-prototype.mjs:154–158 (`contracts/scripts/measure-prototype.mjs`, удалён 2 ноября 2026, архив `.archive/2026-11-02-legacy-contracts-and-dumps.zip`) | `npm run measure` перезаписывает [baseline](../evidence/ton-prototype-baseline.json). После перезаписи `--check` прошёл, но к доказательству неизменности сравнение с самим собой ничего не добавляет | По умолчанию `--check`, запись — отдельным флагом | высокая |
| DC-12 | P3 | Sandbox default config | Ценовые параметры 18/21/25 Sandbox совпадают с mainnet (декодировано): gas 66.67 nano/gas, lump 66 667, cell 135. Но GV в Sandbox 15, а в mainnet [16](https://tonapi.io/v2/blockchain/config): лимиты out-queue, исправление unfreeze. Param 43 tonapi показывает `max_acc_state_bits=2048`; это расходится с docs (67 043 328), сверить raw BOC | Закрепить снимок mainnet config в тестах. Лимиты брать из raw config | высокая / средняя (43) |
| DC-13 | P3 | [ton-contract-architecture.md §12](../ton-contract-architecture.md) | Документ не учитывает изменения 2026 года: новые цены хранения, запрет библиотек GV15, RichBounce GV12, GV13/14/16 | Обновить при переходе к ABI | высокая |

Проверка прежнего отчёта. TON-01 верен: правило +16 и уточнение GV14 о возврате остатка при bounce-on-action-fail. TON-02 верен, но первопричина и тяжесть — см. DC-03/04. TON-03 и TON-05 в рекомендованном дизайне отпадают: ClaimCredit не нужен при push-выплатах, cap библиотеки — при License-item. Таблица fee прежнего отчёта корректна как расход сети, но не показывает, что остаток budget теряет покупатель (DC-02).

Порядок сообщений. TON гарантирует FIFO только для пары «отправитель → получатель» (по lt). Между разными отправителями, например wallet и спонсором Resume, порядка нет. Текущий код этому не противоречит. Целочисленные ширины без ошибок: coins до 2^120, op — uint64 с отказом при переполнении, cap — uint16. Getters корректны; статус Prepared (1) в `license()` клиент обязан не считать лицензией. MYCODE безопасен при отсутствии SETCODE.

## 3. Сравнение дизайнов

Fee считаются по config mainnet (param 21: flat 6 667 nano за ≤100 gas, далее 66.67 nano/gas; param 25: lump 66 667 + 6 667/cell + 66.67/bit).

| Критерий | (c) текущий 2PC | (a) одна фаза + AccountLibrary | **(b) одна фаза + License (owner, game)** |
|---|---|---|---|
| Tx контрактов на покупку | 5: Buy@G, Prepare@A, Prepared@G, Finalize@A, Ack@G | 2–3: Buy@G, Grant@A (+Settle@G, если выплаты идут через G) | 2: Buy@G, Grant+deploy@L. Выплаты — исходящие сообщения L |
| Хопов до «licensed» | 4 | 2 | 2 |
| Состояния | 6 + Resume/Cancel/tombstones | только сообщение в полёте; в A — Paid | только сообщение в полёте; в L — Paid |
| Восстановление | Resume/Cancel; frozen/deleted A — тупик (DC-03/04) | bounce → возврат; frozen A → возврат по bounce | bounce → возврат; повторный Grant → AlreadyOwned → возврат |
| Caps | pending 16 на игру, строки 16 на owner, tombstones | строки на owner (CapacityRejected → возврат из A) | нет |
| Сложность (оценка) | ~460 строк Tolk, 3 контракта | ~-40% | минимальная: G — terms + валидация, L — ~3 сообщения |
| Rent на owner | 61 cell фикс. + ~1.9 cell/строку | то же (27 cell фикс. при DC-06) | ~12–16 cells на лицензию (code ~11–14 + 1 data, оценка) |
| Сеть на покупку | замер 0.0083 GRAM (с treasury) + потеря 0.39 | ≈0.002–0.003 (оценка) | ≈0.0017–0.0025 (оценка) + reserve |
| Upgrade/миграция | новый family; перенос строк сложен | то же | новый family; `prove_ownership` (TEP-85) даёт перенос без миграции state |
| Видимость в кошельке | нет | нет | опционально getters TEP-62/85: SBT в Tonkeeper/Tonviewer |
| Каталог «мои игры» | один account read + страницы | один read | обход каталога по вычисленным адресам или подсказки индексатора + проверка каждой |

Как работает одна фаза. Lost update и двойной исход исключены на уровне протокола. Один Buy порождает ровно один Grant. Grant либо успешно коммитит L, либо отскакивает: bounceable-сообщение идёт в порядке Storage → Credit, поэтому долг frozen-получателя не съедает value, и bounce с телом приходит обратно ([фазы](https://docs.ton.org/foundations/phases), 2026-11-01). Обработчик bounce в G пересылает value владельцу с mode 64 non-bounceable, такое action упасть не может. Повторная покупка и параллельные Buy одного owner: второй Grant видит PAID и возвращает деньги из L. Разные игры независимы по построению адреса.

Production-образцы:
- jetton wallet — детерминированный child на (owner, master); value идёт с сообщением, bounce восстанавливает баланс;
- NFT collection/item — item хранит адрес collection и проверяет `sender == collection`, пересчитывать code не нужно;
- Getgems sale — push-выплаты seller/royalty/fee в одной tx;
- TEP-85 SBT — непередаваемость и `prove_ownership`;
- TON DNS — годовое продление; это пример «истечения из-за аренды», которого нам надо избежать;
- wallet v5 extensions к покупке не относятся.

**Рекомендация: (b).** GameSale как «collection» для License-items. Push-выплаты seller/protocol/treasury buyback и excess владельцу — из L в tx Grant. Выплаты через G и claims не нужны. Ограничения:
- Продуктовый refund-window с немедленными выплатами несовместим. Если окно нужно, L держит principal до `releaseAt`, потом любой вызывает `Release` (продавец заинтересован, keeper не обязателен).
- Lifetime referral добавляет один хоп чтения profile до выплаты. Решается отдельно, на выбор формы лицензии не влияет.

## 4. Аренда хранения и «пожизненная» лицензия

Источник — config mainnet, [tonapi /v2/blockchain/config](https://tonapi.io/v2/blockchain/config) (2026-11-01). Значения совпадают с декодированным default config Sandbox 0.45.0.

**Param 18:** с `utime_since=1777500000` (2026-04-29) basechain `bit_price_ps=0`, `cell_price_ps=135`; masterchain — 1000/500000. Одна cell-год = 135·31 536 000/2¹⁶ ≈ **64 963 nano ≈ 0.000065 GRAM**. Размер в bits больше не тарифицируется, только количество cells.

**Param 21:** `freeze_due_limit=0.1 GRAM`, `delete_due_limit=1 GRAM`. Долг начисляется лениво, при следующей tx. При долге >0.1 аккаунт замерзает: хранятся только hashes ([status](https://docs.ton.org/foundations/status)); при >1 удаляется.

| Аккаунт (cells: замер / оценка) | GRAM/год сейчас | До freeze при нуле, лет | До delete, лет |
|---|---:|---:|---:|
| A пустая, 61 (замер) | 0.0040 | 25 | 252 |
| A 16 строк, 91 (замер) | 0.0059 | 17 | 169 |
| A 64 строки, ~181 (1.875 cell/строку) | 0.0118 | 8.5 | 85 |
| A 256 строк, ~541 | 0.0351 | 2.9 | 28 |
| A 16 строк без code G (DC-06), ~57 | 0.0037 | 27 | 270 |
| GameSale настроенный, 62 / 16 pending, 124 | 0.0040 / 0.0081 | — | — |
| License-item, ~15 (оценка) | 0.0010 | ~100 | ~1000 |

До 2026-04-29 (bit 1, cell 500) A на 16 строк стоила 0.039 GRAM/год, в ~6.6 раза дороже. Цены меняются голосованием валидаторов в обе стороны, поэтому слово «пожизненная» нельзя держать на одном предоплаченном балансе.

**Рекомендуемая схема (для License-item):**
1. PAID-состояние L детерминировано: `{sale, owner, status=PAID}`. paidAt/termsHash не хранить: они есть в истории tx и в `prove_ownership`-событии. Тогда hash StateInit оплаченной лицензии вычисляет кто угодно.
2. Frozen = лицензия есть. Лаунчер по proof сверяет `frozen_hash == hash(StateInit(LCode, PAIDdata))` и считает лицензию действительной. Разморозить может любой: отправить этот StateInit и оплатить долг. Архив не нужен (GV16 исправил unfreeze при fixed prefix; у нас prefix не используется).
3. Prepaid reserve при покупке: `reserve = cells × cellPrice × H`. H = 20–50 лет — решает владелец. Например, 15 cells × 50 лет ≈ 0.05 GRAM. Считать on-chain через fee-функции config. L никогда не отправляет ниже reserve.
4. Permissionless `TopUp`. Лаунчер показывает «оплачено ≈N лет» и предлагает пополнение при N < порога, только с явной подписью пользователя.
5. Удаление (долг >1 GRAM, при текущей цене ~1000 лет для L) — единственный путь к потере. Резерв: доказательство исторической tx покупки через archive proof. Это fallback, не основной путь.

Для AccountLibrary пункт 2 невозможен: dict с paidAt нельзя воссоздать. Потребуются архивные копии точного state у лаунчера и seed-peers. Peers хранят эти данные, но полномочий не получают.

## 5. Обновления и UpdateRegistry

- v1 неизменяем: без SETCODE в G/L. Новая версия — новый Root/family с новыми адресами. Клиент принимает объединение утверждённых families, список закреплён в лаунчере и UpdateRegistry. Перенос state не нужен: старые лицензии читаются всегда.
- Двойная покупка между families: в L v1 заложить `prove_ownership(dest, payload)` (TEP-85). Тогда G/L v2 примет доказательство от вычисленного L v1 без синхронного чтения. Добавить это нужно сейчас, позже не получится.
- UpdateRegistry, admin Root и treasury — **official [multisig-contract-v2](https://github.com/ton-blockchain/multisig-contract-v2)** (аудиты Zellic и Trail of Bits; логика неизменяема; проверено 2026-11-01). Свою multisig не писать. Registry — маленький append-only контракт: команды только от адреса multisig, задержка `activationAt ≥ now + delay` проверяется on-chain (в multisig v2 своего timelock нет), отзыв — отдельной записью.

## 6. Network payments: реализуемость и стоимость

- **NetworkGrantV1 отдельным контрактом — да.** Держать денежный grant внутри L/A значит смешивать полномочия лицензии с деньгами; внутри G — возвращать глобальную map. В схеме (b) финансирование grant — ещё одна исходящая выплата из tx Grant лицензии; отдельного handshake с G не нужно. Deploy grant ≈ 30 cells/12k bits → ~0.001 GRAM forward + ~0.0005 compute (оценка). Исчерпанный или просроченный grant уничтожается (128+32) с возвратом остатка buyer: в нём нет прав, только деньги, rent уходит. Поле generation в адресе позволяет обнаружить повторный deploy.
- **SettleBatch 1/4/16.** Пределы: 255 actions на tx, gas_limit 1 000 000, сообщение ≤8192 cells/2²¹ bits, суммарно out-сообщений в tx ≤20 480 cells (GV15). Тело на 16 строк ≈16×(267+~68) ≈5.4k bits, ~6 cells. Оценка: 1 строка ≈0.0006 GRAM, 4 ≈0.001, 16 ≈0.0025–0.003 (compute ~20–30k gas ≈0.0015–0.002 + 16×lump 0.0000667). Порог из [§12](../network-payments.md): при доле расходов 5% выплата на строку ≥ ~0.004 GRAM. Cap 16 по ресурсам с большим запасом, его определяет UX, а не сеть.
- **RelayVoucher.** CHKSIGNU ~26 gas, после 10 проверок в tx дороже (по спецификации TVM, не перепроверено). Claim целиком ≈10–15k gas ≈0.001 GRAM. GV14 отвергает identity/нулевой pubkey; ключ всё равно проверять при открытии lane.
- **PLAY jetton.** Опасные места:
  - адрес собственного jetton wallet вычислять из закреплённого JW code или TEP-89 с проверкой;
  - `transfer_notification` принимать только от своего JW;
  - `excesses` не считать ACK;
  - bounce `internal_transfer` возвращает токены в JW grant без уведомления контракта, из-за чего расходится учёт;
  - первая выплата получателю разворачивает его JW;
  - нужен forward_ton_amount;
  - library-code для нового PLAY недоступен (GV15).

  Каждая строка — 2–3 tx: jetton-выплата в разы дороже native. Решение «native сначала» верное.

## 7. Toolchain

| Компонент | Локально | Последний (npm, 2026-11-01) | Комментарий |
|---|---|---|---|
| @ton/tolk-js | 1.5.0 | 1.5.0 (опубл. 2026-10-15) | актуален |
| @ton/sandbox | 0.45.0 | 0.45.0 (2026-09-18) | эмулирует GV15, mainnet GV16 |
| @ton/core | 0.63.1 | 0.63.1 (2026-02-11) | актуален |
| @tact-lang/compiler | — | 1.6.13, deprecated: «Tact is deprecated… learn Tolk» | Tact не выбирать |
| Acton | — | рекомендован [docs](https://docs.ton.org/contracts/overview); ставится не из npm (пакет `acton` 0.3.1 2022 г. — посторонний) | локально не проверялся |

Tolk — правильный выбор. Это официальный рекомендуемый язык, компилирует в тот же TVM, а RichBounce/createMessage/лениво загружаемые структуры упрощают протокол. Риск — молодость компилятора 1.x. Меры: закрепить версию, хранить golden code hash, просматривать сгенерированный Fift на денежных путях, тестировать дифференциально на mainnet-config. Опытные FunC-аудиторы есть: на FunC написаны multisig v2, jetton, wallet v5. Наличие аудиторов именно для Tolk не проверено — запросить у 2–3 фирм заранее. FunC стоит рассматривать, только если аудитор откажется от Tolk.

## 8. Что решить до продолжения реализации (по порядку)

1. Форма лицензии и протокола: одна фаза + License (owner, game) (рекомендация) против AccountLibrary. Это блокер, от него зависит всё остальное.
2. Политика возврата: немедленный push или escrow-окно с `Release`.
3. Аренда: горизонт prepaid reserve (H), признание frozen-лицензии по hash, TopUp в UX. Формулировку «пожизненная» заменить на честную.
4. Возврат excess и расчёт budget on-chain (DC-02); RichBounce на всех денежных сообщениях (DC-08).
5. ABI v1: `expectedTermsHash`, `queryId` в ответах, `prove_ownership`, опциональные getters TEP-62/85, точная сериализация.
6. Экономика выплат: доли seller/protocol/buyback/referral, округление, получатель остатка, адреса treasury.
7. Governance: multisig v2 для Root/Registry/treasury, задержка активации, процедура новых families.
8. Grant/SettleBatch — после пунктов 1–6, native сначала. PLAY adapter — отдельный этап.
9. Тестовая база: снимок mainnet config (GV16) в Sandbox, property/fuzz по сохранению денег, сценарии frozen/deleted/unfreeze, замер новых fee.

## 9. Что проверено фактически и что предположено

Проверено запуском:
- `npm.cmd run check` (25/25);
- `npm.cmd run measure` и `node scripts/measure-prototype.mjs --check`;
- декодирование params 8/18/21/25 из default config Sandbox и сравнение с mainnet (tonapi);
- размеры code из `build/*.json`: A 24 cells/10 307 bits, G 34/18 386, Root 7/2 706.

**Временная проба** `contracts/tests/tmp-deep-review.test.mjs` (3 теста, все прошли) подтвердила DC-02, DC-03, DC-04 и наличие StateInit в Prepare и Finalize. Файл удалён до завершения; существующие файлы не правились.

Проверено чтением: весь `src/*.tolk`, тесты, stdlib Tolk 1.5 (BounceMode, reserve/send modes, calcHash), первоисточники — [GlobalVersions](https://github.com/ton-blockchain/ton/blob/master/doc/GlobalVersions.md) (GV12–17), [libraries — limited availability](https://docs.ton.org/foundations/serialization/library), [fees](https://docs.ton.org/foundations/fees), [phases](https://docs.ton.org/foundations/phases), [status](https://docs.ton.org/foundations/status), multisig v2 README. Все — 2026-11-01.

Предположения, требуют замера:
- размер code License (~11–14 cells);
- fee дизайна (b) и SettleBatch;
- cells на строку A при 64/256 (линейная экстраполяция);
- точная семантика deletion (по `delete_due_limit`);
- поведение CHKSIGN при >10 подписях;
- поле 43 у tonapi.

Пропускная способность одного G в TPS не измерялась.

## 10. Вопросы владельцу

1. Принимаем License (owner, game) вместо AccountLibrary? Цена решения: список «мои игры» строится обходом каталога или подсказками индексатора, зато пропадают caps и миграции.
2. Нужен ли refund-window после покупки? Если да, какой длины? От этого зависит, будут ли выплаты немедленными.
3. На сколько лет предоплачивать хранение при покупке (20/50) и кто платит: покупатель (в цене) или протокол из комиссии?
4. Показывать лицензии в кошельках как SBT (TEP-62/85)? Плюс — видимость. Минус — риск попасть в спам-фильтры и публичность покупок.
5. Состав подписантов multisig v2 и задержка активации для UpdateRegistry и Root.
6. Готовы ли запросить у аудиторов подтверждение работы с Tolk 1.5 до заморозки ABI?
