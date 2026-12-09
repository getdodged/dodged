# DODGED: архитектура контрактов TON

> **История.** Описывает снятые решения и не действует; что действует — [карта документов](../README.md), что снято — [история](history.md).

1 ноября 2026 · **DESIGN + LOCAL PROTOTYPE — схема и локальные Sandbox-контракты; сетевого развёртывания и реальных денежных операций нет.**

> **Решение владельца 1 ноября 2026:** однофазная покупка и License на пару (владелец, игра), каталог с модерацией владельца. Действующий проект — [контракты MVP](mvp-contracts.md). Схема AccountLibrary ниже — история и источник требований (StateInit, аренда, авторизация).

> Глубокая проверка 1 ноября подтвердила в прототипе дефекты денег и жизненного цикла (DC-02…DC-05) и рекомендует однофазную покупку с License item на (owner, game). Параметры сети 2026 года (хранение только по cells, GV12 RichBounce, GV15 без library cells) в §12 ещё не учтены. Решение владельца не принято. [Отчёт](reviews/2026-11-01-deep-contracts.md), [сводка](reviews/2026-11-01-deep-architecture-review.md).

Текущий кандидат: **StoreRoot для создания и однократной конфигурации игр → отдельный GameSale для каждой игры → детерминированный AccountLibrary для каждого кошелька**. Лицензии распределены по владельцам; один популярный разработчик или одна популярная игра не собирают всех покупателей в одном словаре. GameSale принимает оплату и учитывает ограниченные незавершённые операции и обеспеченные денежные обязательства. Root не участвует в каждой покупке и не хранит всех пользователей, лицензии или долги магазина.

Это применение принципа из предоставленных пользователем GemRegistry/GemPlayer к [действующей архитектуре iroh + TON](../Децентрализованный%20магазин%20игр%20—%20iroh.md). Реализован локальный прототип StoreRoot/GameSale/AccountLibrary на Tolk. После повторного обзора полный `npm.cmd run check` прошёл: **25/25 тестов — 21 сценарий покупки и 4 toolchain-проверки**. Проверены compiled TVM contracts, canonical addresses/auth, промежуточные состояния выдачи, повторы, cancel/recovery, выбранные action/bounce failures, caps и пагинация. Исправлен возврат остатка входящего bounceable Buy при ошибке первой reserve/dispatch action; добавлен getter активной операции по владельцу. Точный состав и ограничения — в [контрактном workspace](../contracts/README.md). Claims, production-экономика, релизы/referrals и подключение к лаунчеру ещё отсутствуют; локальный результат не является mainnet-аудитом.

Платежи — native Gram (GRAM) в сети TON; технические названия TON/nanoton в API не обозначают другой актив. Доставка — iroh. Store-валидаторов, сервера авторизации и оператора распределения доходов нет. [Официальная терминология TON](https://ton.org/media/).

## 1. Что переносим из GemRegistry/GemPlayer

Источник: предоставленный пользователем приватный [kehtus/jpgjepeg](https://github.com/kehtus/jpgjepeg), commit `f3f7c3ea73570bd044e7f2da34fc39b941101897`. Просмотрены `gem_registry.tact`, `gem_player.tact`, `gem_messages.tact`. Пользователь сообщил о развёртывании и аудите CertiK; адрес развёртывания, отчёт и соответствие deployed bytecode этому commit в рамках данного обзора не проверялись. Это архитектурное чтение предоставленного кода, не повторный аудит.

| Наблюдение в исходнике | Применение в DODGED |
|---|---|
| GemRegistry хранит owner и три числовых агрегата, без словаря всех игроков: [gem_registry.tact, строки 5–15](https://github.com/kehtus/jpgjepeg/blob/f3f7c3ea73570bd044e7f2da34fc39b941101897/gem_registry.tact#L5-L15) | У StoreRoot ограниченное состояние; каталог и пользователи не становятся его вечной растущей таблицей |
| Адрес GemPlayer вычисляется через StateInit, с передачей code/data при первом сообщении: [gem_registry.tact, строки 48–65](https://github.com/kehtus/jpgjepeg/blob/f3f7c3ea73570bd044e7f2da34fc39b941101897/gem_registry.tact#L48-L65), [gem_messages.tact, строки 14–17](https://github.com/kehtus/jpgjepeg/blob/f3f7c3ea73570bd044e7f2da34fc39b941101897/gem_messages.tact#L14-L17) | Один канонический AccountLibrary на owner в закреплённом protocol family, ленивое развёртывание без глобальной карты адресов |
| Registry проверяет вычисленный child, Player проверяет registry и owner: [gem_registry.tact, строки 16–21](https://github.com/kehtus/jpgjepeg/blob/f3f7c3ea73570bd044e7f2da34fc39b941101897/gem_registry.tact#L16-L21), [gem_player.tact, строки 170–171](https://github.com/kehtus/jpgjepeg/blob/f3f7c3ea73570bd044e7f2da34fc39b941101897/gem_player.tact#L170-L171), [строки 193–194](https://github.com/kehtus/jpgjepeg/blob/f3f7c3ea73570bd044e7f2da34fc39b941101897/gem_player.tact#L193-L194) | Полномочия задаются точным sender и каноническим StateInit, а не адресом из UI |
| В самом Player есть `deposits`, рост `depositCounter` и обходы: [gem_player.tact, строки 14–15](https://github.com/kehtus/jpgjepeg/blob/f3f7c3ea73570bd044e7f2da34fc39b941101897/gem_player.tact#L14-L15), [строки 52–78](https://github.com/kehtus/jpgjepeg/blob/f3f7c3ea73570bd044e7f2da34fc39b941101897/gem_player.tact#L52-L78) | Child-per-owner распределяет рост, но не делает память каждого аккаунта бесконечной: нужны caps и отсутствие полного обхода библиотеки в покупке |

Не переносим игровую экономику eggs/miners, проценты, расчёт доходности и денежные переходы как готовую модель магазина. Лицензия, settlement, повтор покупки, cancel и финализация описаны ниже отдельно. Изменяемый администратор, цена, текущий publisher и payout wallet не входят в ключ адреса библиотеки.

## 2. Продуктовые границы

- Аккаунт — TON-кошелёк. Владелец определяется отправителем внутреннего wallet-сообщения. Seed и способ его хранения в Windows не меняют on-chain identity.
- Одна оплаченная непередаваемая лицензия соответствует паре `(game, owner)` и разрешённым обновлениям этой игры. Новая версия, повторная установка и восстановление кошелька не являются новой покупкой. NFT, перепродажа, подарки и `BuyFor` не входят в первый протокол.
- Бесплатный релиз не требует платной лицензии. Бесплатная установка не создаёт оплаченной продажи, referral income или награды за раздачу; ранее купленное право сохраняется при переводе игры в free.
- Publisher публикует релизы и изменяет будущие sale terms в разрешённых пределах; не может произвольно выдавать лицензии, удалять библиотеку владельца или распоряжаться уже начисленным чужим доходом.
- Оценки игр удалены из продукта решением владельца 1 ноября 2026; голосований в ABI нет.
- Lifetime referral по кошельку запрошена; сравниваются 1/2/3 уровня. База «10%», точные доли и условия срока ещё не утверждены. Для Earn выбрана [схема профинансированных распределений покупателя](network-payments.md); модуль выключен до реализации, проверки PLAY settlement и утверждения экономики.

## 3. TON, identity и отсутствие циклического StateInit

Контракт меняет только собственное состояние одной транзакцией. Взаимодействие контрактов асинхронно; нельзя синхронно вызвать getter другого контракта. Денежный settlement в GameSale и активация записи в AccountLibrary поэтому являются разными подтверждаемыми переходами. [TON: взаимодействие контрактов](https://docs.ton.org/contracts/techniques/security#pulling-data-from-another-contract), [фазы исполнения](https://docs.ton.org/foundations/phases).

Адрес вычисляется из точных code и начальных data. Root/domain, ключ child и family фиксированы; изменяемые данные не подменяют этот исходный шаблон. Child проверяет parent/issuer, отправитель проверяет вычисленный child. [TON: contract sharding](https://docs.ton.org/contracts/techniques/contract-sharding).

Для v1 используем ациклические code cells и закреплённые initial data:

1. **GameSaleCodeV1 и AccountLibraryCodeV1 компилируются без встраивания code друг друга.** Канонический GameSale StateInit содержит root, gameId, family, пустой config, нулевые counters/credits и пустые maps.
2. **StoreRoot закрепляет оба code как ссылки в своём начальном storage.** Клиент доверяет конкретному Root и его проверенному family/state, а не произвольному адресу из UI. Root создаёт GameSale; сообщение однократной конфигурации передаёт ему publisher, sale policy и именно утверждённый AccountLibraryCode.
3. **Initial data AccountLibrary содержат root, owner, family, GameSaleCodeV1 и пустые rows.** Библиотека вычисляет issuer GameSale из этой code cell и общего шаблона его initial data. Подмена gameCode меняет адрес самой библиотеки; GameSale и клиент не используют такой account.
4. **После Configure** GameSale вычисляет AccountLibrary из approved library code, root/owner/family и собственной code cell (`MYCODE` в прототипе). LibraryCode находится в текущем config GameSale, а не в его адресообразующем initial data.

Ссылки конечны: Root data содержат две code cells; Library data содержат только Game code, не его полный StateInit; Game получает Library code после deployment. Ни code, ни initial data не ссылаются рекурсивно на полное начальное состояние друг друга. Общая pure-функция сериализации initial data используется при deployment и проверке issuer: перечислить только root/gameId недостаточно, если состояние содержит ещё поля. Динамического запроса Root или синхронного getter на каждую покупку нет.

```text
GameSaleAddress =
  address(StateInit(GameSaleCodeV1,
    initialGameData(root, gameId, family, allOtherFieldsEmpty)))

AccountLibraryAddress =
  address(StateInit(AccountLibraryCodeV1,
    initialLibraryData(root, owner, family, GameSaleCodeV1, emptyRecords)))
```

Публичный StateInit позволяет заранее развернуть пустой child, но не даёт полномочий его настроить. До правильного Configure GameSale не принимает покупки. Configure принимает только точный Root, только один раз; publisher не передаёт произвольный library code. AccountLibrary принимает Prepare/Finalize/Cancel только от вычисленного GameSale. Самостоятельное изменение `gameId`, `owner`, code или family в UI не создаёт прав. В v1 произвольный `SETCODE` отсутствует: иначе MYCODE и вычисляемая библиотека изменились бы.

Для локального прототипа закрепляются basechain 0, `family:uint32`, `gameId:uint64`, `queryId:uint64`, `operationId:uint64`. Счётчики не переиспользуются и не оборачиваются при переполнении. Ширины и точная сериализация являются частью версии протокола; готовность ABI подтверждается сборкой и sandbox-проверками, а не этой формулой.

Пользовательский запрос приходит из wallet-контракта, который проверяет подпись и replay protection. GameSale использует `src`, а не произвольный buyer/public key из тела. Прямые пользовательские external signed messages контрактам магазина в v1 не нужны. [Wallet V5](https://docs.ton.org/contracts/standard/wallets/v5).

## 4. Контракты и пределы состояния

Таблица описывает целевую product schema. В локальном fixture RootStorage содержит admin/family и две code cells, а игра публикуется admin с заданным gameId; публичная регистрация publisher и автоматическое выделение nextGameId ещё не реализованы. Минимальный GameSale хранит фиксированные seller/protocol credits; общая credit-map и release/referral модули не подключены.

| Контракт | Состояние | Право изменения |
|---|---|---|
| `StoreRoot` | Домен/family, закреплённые code, ограниченная текущая политика публикации/экономики, постоянный nextGameId | Авторизованное управление; publisher запускает создание своей игры по правилам |
| `GameSale` | Root/gameId/family, configure flag, publisher, sale terms, ограниченные platform heads, operation counter, capped pending и credits | Publisher — разрешённые настройки/релизы; buyer — свои запросы; точный AccountLibrary — callbacks |
| `AccountLibrary` | Root/owner/family, pinned GameSale code, capped записи игр: entitlement, maxOperationId, lastOutcome и незавершённая стадия | Канонический GameSale — только запись своей игры; owner — предусмотренные пользовательские операции |
| `GameReleaseRecord` | Один immutable descriptor релиза (хеш, размер, номер, активация) и отдельный статус отзыва; адресов источников нет | GameSale по авторизованной публикации |
| `BuyerReferralProfile` | Owner, finalized lineage до трёх предков, immutable program terms | Owner начинает binding; ожидаемый parent profile отвечает |
| `UpdateRegistry` | Утверждённые launcher/runtime/policy и ограниченные heads/указатели на историю | Отдельная maintainer multisig |

В AccountLibrary ключом является `gameId`, поскольку root/family зафиксированы в самом аккаунте. Ротация publisher не меняет идентичность игры. Запись включает paid operation ID, max accepted operation ID и сохранённый outcome; `Prepared` не считается лицензией. Cancelled tombstones тоже занимают место и входят в cap. В v1 cap неизменяем, rows не удаляются; платное право и replay state не стираются ради следующей покупки.

Root не хранит карту всех Game: адрес выводится по gameId и family; каталог обнаруживается по подтверждённым публикациям/недоверенным индексам. Номер не переиспользуется даже при неуспешном deployment; наличие вычисленного адреса не доказывает правильную конфигурацию. При необходимости история policy/program выносится в immutable records, а не в бесконечную root-таблицу.

Количество лицензий в AccountLibrary растёт с числом игр одного владельца. Это существенно другой масштаб, чем число всех покупателей популярной игры, но предел всё равно конечен. Новая запись отклоняется до settlement, если не хватает рассчитанного резерва cells/gas. Existing entitlements, чтение и recovery должны продолжать работать при заполнении. Автоматическое создание новой пустой библиотеки или перенос маршрута при cap не разрешены: страницы/миграция требуют отдельного протокола.

GameSale также имеет жёсткие caps: pending по op ID, индекс активной операции по owner, credits и количество новых beneficiaries. На одного owner в одной игре — одна изменяющая операция одновременно. Нельзя вынести лицензии из GameSale, а затем незаметно заменить их бесконечным словарём referral credits. Короткий bounced prefix должен находить операцию по ID без обхода покупателей.

Отдельный DeveloperAccount не нужен для минимального пути. Полномочия разработчика и его payout закрепляются в каждой игре; будущая страница/профиль разработчика может индексировать его игры, но не собирать все лицензии покупателей.

## 5. Покупка: escrow, prepare, settlement, activation

GameSale проверяет paid mode, положительную цену, `expectedTermsVersion`, `maxPrice`, `validUntil`, canonical owner, доступность pending/credits и достаточный budget. Цена, recipients, доли, family и terms hash замораживаются в pending. Последующая смена цены не меняет принятый запрос. Deadline ограничивает приём Buy, не означает SLA завершения или автоматический refund: поздний Prepared может завершить принятую покупку, пока owner явно не начал cancellation. Principal отделён от газа и storage reserve.

```mermaid
sequenceDiagram
    participant W as Wallet покупателя
    participant G as GameSale
    participant A as AccountLibrary покупателя
    W->>G: Buy + principal + budget
    Note over G: Escrow, bounded pending, immutable terms
    G->>A: PrepareLicense(gameId, operationId, termsHash)
    A-->>G: Prepared(gameId, operationId, termsHash)
    Note over G: Одна транзакция: escrow → credits, SettledAwaitAck
    G->>A: FinalizeLicense(gameId, operationId, termsHash)
    Note over A: PaidActive; запись idempotent outcome
    A-->>G: ActivatedAck(gameId, operationId, termsHash)
    Note over G: Закрыть соответствующий pending
```

Если утверждённая экономика включает lifetime referral, GameSale **до Prepare/settlement** получает authenticated snapshot canonical BuyerReferralProfile и сохраняет его в pending. Отсутствие ответа не подменяется пустой lineage; эта дополнительная стадия описана в разделе 9.

**Prepare.** Библиотека проверяет issuer, gameId, owner своей identity, family, operation ID, terms hash, budget и cap. Для новой допустимой операции создаёт `Prepared`; права запуска ещё нет. Повтор той же операции возвращает сохранённый ответ, не создаёт ещё одну запись. Уже оплаченная игра отвечает `AlreadyOwned` на новую покупку; повтор старого сообщения не отменяет paid state.

**Settlement.** Только соответствующий `Prepared` от точного AccountLibrary позволяет GameSale атомарно превратить escrow в обеспеченные seller/protocol/разрешённые referral credits, увеличить settledSales и записать `SettledAwaitAck`. Finalize направляется той же библиотеке. Ошибка постановки обязательного сообщения не игнорируется; режимы action phase проверяются отдельно.

Если Finalize не удалось поставить в исходящие сообщения в action phase этой же GameSale-транзакции, весь переход откатывается: остаются Preparing и escrow. Если сообщение уже было отправлено, но позднее его обработка в AccountLibrary неуспешна, settlement GameSale остаётся действительным: сохраняются credits и требуется Finalize recovery. Эти две стадии отказа нельзя считать одним результатом.

**Activation.** Только соответствующий Finalize переводит запись `Prepared → PaidActive`. Библиотека фиксирует paid operation и возвращает ACK. Повтор Finalize возвращает ACK без повторной активации. GameSale очищает pending только после правильного ACK с совпадающими game/op/terms. Повторный callback не начисляет credits и не увеличивает продажи.

Лаунчер разрешает платный запуск по `PaidActive` в проверенном AccountLibrary. `Preparing` и `SettledAwaitAck` отображаются как незавершённая покупка. После settlement деньги уже распределены в ledger GameSale; недоставленная финализация требует recovery, а не второй оплаты. После активации задержавшийся ACK не отнимает право владельца.

## 6. Отмена, повторы, bounce и возвраты

| Стадия GameSale | Principal | Разрешённое действие |
|---|---|---|
| `AwaitReferral / Accepted`, Prepare ещё не отправлен | Escrow в GameSale | Подтверждённая отмена до dispatch и технический refund |
| `Preparing` | Escrow в GameSale; у AccountLibrary может быть Prepared | Перейти в `Cancelling`, отправить CancelLicense; ждать соответствующий CancelledAck |
| `Cancelling` | Escrow остаётся зарезервирован | Повторить Cancel/запросить outcome; не выплачивать по одному timeout |
| Терминальный отказ/подтверждённая отмена до settlement | Escrow в GameSale | Exact-price refund исходному buyer и cleanup pending в одной транзакции без игнорирования monetary action |
| `SettledAwaitAck` | Обеспеченные credits в GameSale | Только повтор Finalize/запрос outcome и TopUp |
| `Completed`, библиотека PaidActive | Credits/завершённые выплаты | Повторная покупка не создаёт доход; новая цена возвращается |

Если Prepare уже мог уйти в AccountLibrary, cancellation завершается через tombstone. `CancelLicense` записывает `Cancelled(operationId, termsHash)` даже когда соответствующий Prepare ещё не пришёл. Такой tombstone не даёт позднему Prepare оживить отменённую операцию. Повтор Cancel повторяет ACK; старый op не изменяет более новый op или PaidActive. GameSale возвращает цену только по правильному CancelledAck, находясь в Cancelling.

`AlreadyOwned` содержит paid operation ID. Терминальный отказ новой покупки допустим только при `paidOp < newOperationId`: оплаченная запись сохраняется, новая цена не становится credits. Если paidOp совпадает с текущей операцией, это восстановление уже активированного права, а не основание refund. Одного `UnknownYet`, отсутствия callback или истечения времени для refund недостаточно.

Для новой игры при полном AccountLibrary нужен явный `CapacityRejected`, а не бесконечный цикл bounce/cancel. В v1 cap неизменяем и rows никогда не удаляются, поэтому отсутствующая игра уже не может поместиться в этом family. Аутентичный CapacityRejected на Prepare или Cancel отсутствующей игры является терминальным отказом до settlement и разрешает возврат цены. Если когда-либо появится удаление rows или расширяемый cap, это основание терминального отказа надо перепроектировать.

Минимальная схема не требует отдельной бесконечной refundable-map или постоянной стадии RefundReady. При правильном терминальном ответе refund и удаление соответствующего pending входят в одну транзакцию: точная цена, non-bounceable transfer, без игнорирования ошибки monetary action. Если action phase неуспешна, прежний pending/escrow сохраняется и Resume повторно получает терминальный ответ. Если позднее будет выбран pull-refund, его ограниченное состояние и stages нужно добавить явно; сейчас второго денежного механизма нет.

После локального settlement отмена технической покупки запрещена. Resume повторяет только сообщения протокола и добавляет gas; principal остаётся в GameSale и не посылается второй раз. Поздние ответы сопоставляются с op/stage/terms; отсутствие pending не создаёт новую операцию. Permissionless sponsor может финансировать Resume/TopUp, но не менять recipients, суммы или владельца.

Классический bounce может содержать только короткий префикс. Разбор bounced выполняется до обычной команды; обязательны проверка отправителя, op, stage и вернувшейся суммы. Bounce Finalize после settlement ведёт к повторной финализации, не к refund. Для Prepare безопасное восстановление не должно обходить Cancel/tombstone протокол. Газ, уже потраченный сетью, не обещается вернуть вместе с ценой. [TON: internal messages](https://docs.ton.org/foundations/messages/internal).

**Технический refund** и **возврат уже купленной игры** различаются. После settlement credits могут быть выведены. Продуктовый refund требует заранее заданного escrow/window либо отдельно обеспеченного резерва и согласованного отзыва entitlement. Эта политика не выбрана и остаётся mainnet-блокером. Недоступный peer, отсутствие скачки и timeout не доказывают основание вернуть уже распределённую оплату.

## 7. Credits, claims и счётчики

В выбранном кандидате monetary ledger находится в GameSale, а paid entitlement — в AccountLibrary. Это требует prepare/finalize handshake и честного отображения промежуточного состояния. Корень не аккумулирует все долги магазина. Для минимального локального стенда допустимы фиксированные seller/protocol recipients; fixture-процент не утверждает production-экономику.

```text
P = principal в целых nanotons
D + T + S + R1 + R2 + R3 = P
Balance ≥ escrow + unpaidCredits + refundableObligations + requiredReserve
```

`D` — developer, `T` — protocol, `S` — storefront, `Ri` — разрешённые уровни referral. Неиспользуемые компоненты равны нулю. Gas/storage/excess не входят в P; округление и получатель остатка фиксируются в terms. Будущие variable recipients требуют worst-case проверки cap **до принятия денежных обязательств**. Освободившийся нулевой credit можно удалить после завершённого перевода; entitlement и replay state к нему не привязаны.

Целевой `ClaimCredit(queryId, amount)` принимает сообщение от beneficiary и переводит только в этот же wallet. Уменьшение credit и постановка перевода коммитятся вместе. Для terminal native payout рассматривается non-bounceable transfer без обязательного callback wallet: ошибка его compute не превращает доставленную сумму в новый долг. `+2` не используется для monetary action с debit; вывод всего contract balance и уничтожение account не являются claim. Точные режимы и ошибки action phase проверяются в sandbox. **В минимальном prototype seller/protocol credits пока являются ledger; ClaimCredit ещё отсутствует.** [TON: send modes](https://docs.ton.org/foundations/messages/modes).

Publisher и payout wallet разделены. Ротация publisher не передаёт прошлый credit новому адресату. Sale terms влияют только на новые принятые покупки. Pending сохраняет исходных beneficiaries до completion/refund; ручное переименование их в текущий payout недопустимо.

Целевой GameSale увеличивает settledSales в том же локальном settlement, что и credits, ровно один раз; в минимальном fixture этот статистический счётчик пока отсутствует. Он обозначает settled оплату, которая временно может ожидать активации библиотеки. Бесплатная установка, duplicate buy, неуспешная операция и обновление игры не увеличивают его. Суммирование callback-дельт от всех аккаунтов не требуется. Общая статистика каталога вычисляется по играм, без единой центральной таблицы всех продаж.

## 8. Минимальные интерфейсы

Таблица задаёт целевой минимальный протокол. Точные сообщения локального prototype определены в [messages.tolk](../contracts/src/messages.tolk) и [storage.tolk](../contracts/src/storage.tolk): command opcode — uint32, operation ID — uint64; queryId присутствует в Buy и pending, а не обязательно в каждом внутреннем ответе. Корреляция короткого bounce и versioned wire schema должны быть проверены до production; динамические поля и размеры сообщений ограничены.

| Сообщение | Направление | Проверка |
|---|---|---|
| `CreateGame` | Publisher wallet → StoreRoot | Publisher = src; правила публикации, budget/bond/fee; уникальный gameId |
| `ConfigureGameOnce` | StoreRoot → GameSale | Exact root, configured=false, canonical library code/policy family; один раз |
| `AuthorizeProgramTerms` | StoreRoot → GameSale | Exact root, bounded versioned policy; не меняет принятые pending |
| `Buy` | Buyer wallet → GameSale | Expected terms, maxPrice, deadline; owner=src; cap и budget |
| `PrepareLicense / Prepared` | GameSale ↔ AccountLibrary | Canonical peer, gameId/op/terms, owner identity, row cap |
| `FinalizeLicense / ActivatedAck` | GameSale ↔ AccountLibrary | Совпадающий prepared/settled op; повтор идемпотентен |
| `CancelBeforeSettlement` | Buyer wallet → GameSale | Exact owner; только до settlement |
| `CancelLicense / CancelledAck` | GameSale ↔ AccountLibrary | Tombstone maxOp, правильная стадия, запрет изменения PaidActive |
| `Resume / ReadOutcome / LicenseOutcome` | Sponsor → GameSale ↔ AccountLibrary | Gas-only recovery; без нового principal и без изменения recipients |
| `AlreadyOwned / CapacityRejected` | AccountLibrary → GameSale | Exact peer/op/terms; paidOp/stage или terminal immutable-cap условие; refund только до settlement |
| `PurchaseRefund` | GameSale → исходный buyer | Результат подтверждённой отмены/отказа; exact principal transfer и cleanup pending вместе |
| `ClaimCredit` (следующая граница) | Beneficiary wallet → GameSale | Amount ≤ credit; exact debit/send; reserve сохраняется; пока не реализован |
| `TopUp` | Любой wallet → конкретный контракт | Добавляет operating/storage balance, не меняет права |
| `PublishRelease / InitRelease / ReleaseInitialized` | Publisher → GameSale ↔ ReleaseRecord | Publisher auth; immutable descriptor; head только после правильного ACK |
| `RevokeRelease` | Publisher → GameSale → ReleaseRecord | Expected hash/sequence; адресов источников в ABI нет (решение владельца 1 ноября 2026) |

В prototype реализованы getters `gameAddress(gameId)`, `libraryAddress(owner)`, `license(gameId)`, `rowCount()`, `identity()`, `licensePage(afterGameId, limit)`, `accounting()`, `pendingOperation(opId)`. Cursor страницы исключающий, `-1` начинает обход, limit — от 1 до 16; gameId 0 и max uint64 проверены. В ответ входят все статусы; entitlement даёт только Paid, а identity getter не заменяет проверку canonical address и доказательство состояния. Для продукта ещё нужны отдельные terms/release getters. Контрактные ответы приходят сообщениями, клиент выполняет getter над проверенным состоянием.

Source имена минимальных сообщений: `PublishGame` соответствует CreateGame, `ConfigureGame` — однократной ConfigureGameOnce, `Prepare/Finalize/CancelPurchase` — сообщениям библиотеки нижеописанного handshake, `Cancel` — пользовательской CancelBeforeSettlement. Публичная регистрация publisher, изменение terms, payouts/claims, referral и releases ещё не следуют из технической root-admin публикации fixture. Production ABI не объявляется готовым по этой таблице.

Referral и software-management сообщения разделов 9 и 11 добавляются при реализации соответствующих модулей. `SetVote`, `ApplyVote`, `ShardSnapshot`, `get_sale_shard_address` и `claimDeliveryReward` не входят в текущий ABI. Сторонний reward module не использует ClaimCredit как ввод произвольной суммы за трафик.

## 9. Lifetime referral: сохранить обещание, не выдумать экономику

Запрошена пожизненная привязка wallet к referrer для будущих платных покупок. «10%» пока не имеют утверждённой базы: 10% комиссии при protocol fee 10% — это 1% цены; 10% цены из той же комиссии потребляют её целиком. Один смысл нельзя выбрать молча.

| Уровни | Снимок profile | Дополнительные beneficiaries, максимум |
|---|---|---|
| 1 | Прямой пригласивший | 1 |
| 2 | Пригласивший и его parent | 2 |
| 3 | До трёх предков | 3 |

Общий pool ограничивается один раз. Три уровня не означают три дополнительных раза по 10%; прежние `7/2/1` были примером, а не решением. Missing-ancestor, rounding и refund rules входят в immutable program terms. Увеличение числа уровней влияет на credits/rent/gas и измеряется отдельно.

BuyerReferralProfile детерминирован по domain/owner и имеет фиксированный снимок до трёх адресов; глобальной карты всех профилей нет. Для предлагаемого lifetime режима перед первой покупкой owner один раз финализирует parent либо явно пустую lineage. Бесплатное скачивание/создание кошелька profile не требуют. Это отдельная транзакция с gas и явным согласием на неизменяемость, не серверная регистрация.

Состояния: `Unbound → Binding → Finalized`. Только owner начинает `BindReferral`; `ReadParentLineage / ParentLineage` работают с точным ожидаемым parent, который уже Finalized. Child сохраняет parent и допустимые предки, отвергая owner/self и повторяющихся beneficiaries. Циклы предотвращает порядок финализации и неизменяемость связей; один лимит глубины недостаточен. Public initial state остаётся Unbound: чужой предварительный deploy не означает owner consent.

Перед settlement GameSale через `ReadFinalizedReferral / ReferralSnapshot` получает именно canonical profile. Пользовательское none, timeout, bounce или frozen profile не отключают lifetime выплату. Bind и Buy в одной wallet-подписи не гарантируют порядок межконтрактной доставки; первый UI ждёт Finalized. Покупка вообще без profile требует отдельного доказуемого протокола отсутствия/конкурентной привязки; такой режим пока не утверждён.

Terms закрепляют scope, fee base, total rate, уровни, доли, missing-ancestor и refund rules. Новые программы не уменьшают старые обязательства скрытой сменой глобального процента. Совместимость следующих families и финансирование lifetime обещания решаются до mainnet. Начисление — один раз при successful settlement; free/failed/duplicate покупки дохода не дают.

Рекурсивного обхода всей referral сети нет. Новый wallet не наследует binding автоматически. Несколько кошельков одного человека и сговор остаются экономическим риском; referral graph не доказывает уникальность людей.

## 10. Комиссия и будущий PLAY

Ориентир protocol fee — около 10% продажи, окончательная экономика не утверждена. План PLAY: **50% удержанной protocol fee направляется в buyback pool**. При цене 100 GRAM и комиссии 10 GRAM это 5 GRAM для buyback; gas отдельно. Это доля комиссии, не половина выручки. Storefront/referral должны укладываться в согласованный бюджет; несовместимые доли отвергаются.

Выкуп не реализован. Нужны утверждённый token contract, маршрут обмена, slippage, периодичность, финансирование и отказоустойчивость. Зачисление pool не равно обмену; сжигание, reward distribution и гарантированная цена не следуют автоматически. Продуктовый refund должен учитывать необратимость уже исполненного buyback.

RewardPolicy по умолчанию `enabled=false`. Earn PLAY выражает желание раздавать файлы, не создаёт денежного долга и не разрешает неограниченные транзакции. Для free release `rewardEligible=false` проверяется будущим reward-контрактом. Лицензия, подпись получателя, hash файла и локальный счётчик трафика не доказывают физическую передачу независимому человеку.

После сравнительного разбора выбраны [NetworkGrant и bounded receiver batches](network-payments.md). Канонический GameSale после завершённой покупки может ровно один раз профинансировать отдельный grant; это восстанавливаемый этап, не условие сохранения уже выданной лицензии. Grant проверяет issuer/funding, owner распоряжения, свой nonce, конечный остаток и cap batch. Синхронного getter чужой библиотеки на каждую выплату нет. Первый cap — 16 строк на сообщение для стенда; несколько batches не пополняют grant и не требуют хранить всю историю providers в одном dictionary.

До onchain-принятия награда ожидаемая и добровольная. После принятия принятые обязательства отделяются от свободного остатка и не исчезают при expiry. Прямые выплаты в стандартные wallet не требуют дополнительного глобального reward ledger/claim. Не более одной bounded очереди на grant, идемпотентный Process/Resume, защита principal/rent и frozen/deleted lifecycle обязательны. Обычный native reference не подтверждает PLAY: jetton adapter должен отдельно решать funding, сообщения, неоднозначные результаты и recovery.

Для будущего платного relay выбран отдельный режим зарезервированных cumulative obligations на фиксированного beneficiary. Общий резерв с произвольными оффчейн ваучерами не обеспечивает каждого из получателей. Цена покупки не равна неизбежному расходу стороны, контролирующей buyer/seller/referrals; budget ограничивает расход, но не доказывает физическую передачу. Reward module не выпускает лицензии и не меняет прошлые purchase credits. `NetworkGrant`, `SettleBatch` и relay vouchers ещё не входят в реализованный ABI; подробные гарантии, источники и критерии — в новом документе.

## 11. Релизы, версии code и runtime

Publisher wallet авторизует `PublishRelease` в своём GameSale. Файловый peer не получает publisher-полномочий. Descriptor содержит sequence/parentSequence, platform, manifestHash/size, activationAt, access mode и immutable reward eligibility. Manifest hash — BLAKE3 точных байтов манифеста, а не TON cell/StateInit hash. Контракт не хранит chunks и не сканирует содержимое игры. См. [пакет игры](../.archive/2026-11-13-sdk-docs/game-package-v1.md) и [транспорт](transport-architecture.md).

GameReleaseRecord имеет отдельный адрес `(game, platform, sequence)`; номер не переиспользуется. Новый head появляется только после правильного ACK и применяется по activationAt времени цепочки. Старый разрешённый релиз доступен до активации нового; rollback на прежние байты — новый sequence. Адресов источников запись не содержит: раздающих находят по хешу в сети. Исторически free descriptor остаётся free и не становится основанием оплачиваемой раздачи задним числом.

UpdateRegistry отдельно утверждает launcher/runtime/policy по maintainer multisig и задержкам активной спецификации. `PublishSoftware / RevokeSoftware` требуют отдельной авторизации; publisher игры не может разрешить свою DLL или отозванный runtime. Клиент проверяет entitlement, release, manifest, runtime approval и локальную установку.

В v1 code family закреплён: у publisher нет произвольной команды upgrade или удаления paid state. Замена root allowlist не превращает произвольный issuer в источник старых прав. Новый GameSaleCode/AccountLibraryCode означает явный новый family и другие вычисляемые адреса; чтение старых библиотек сохраняется. Перенос прав, replay state и lifetime obligations требует отдельной миграции с единственным авторитетным местом записи. Тихое перенаправление owner на пустой account запрещено.

Publisher/payout ротация — изменение разрешённых полей GameSale, не его stable gameId и не owner библиотеки. Потеря кошелька или переход на другой адрес не переносит непередаваемые права автоматически. Административное «восстановление» чужих библиотек в MVP не вводится.

## 12. Ёмкость, rent и стоимость

TON ограничивает состояние аккаунта; число записей нельзя получать делением условных 8 MB на размер JSON. В открытых docs приведены default `max_acc_state_cells=65 536` и `max_acc_state_bits=67 043 328`; live network config не закреплён здесь как production-параметр. Config 43 и соответствующая версия node schema имеют приоритет над табличной оценкой. Dictionary также расходует cells на ветвление. [Лимиты](https://docs.ton.org/foundations/limits), [config 43](https://docs.ton.org/foundations/config#param-43-account-and-message-limits), [dictionaries](https://docs.ton.org/languages/func/dictionaries).

Измеряются независимо:

```text
AccountLibrary = compiledCode + identity + gameRows(including tombstones) + inFlightState
GameSale       = compiledCode + policy + boundedPending + boundedCredits + releaseHeads
StoreRoot      = compiledCode + fixedFamily + boundedPolicy + counters
```

Caps задаются по фактическим serialized cells/bits, depth и gas предельной операции с запасом. В локальном prototype library rows и pending ограничены 16 записями каждый; это параметры проверки границы, а не обещание production-вместимости. Фиксированные test budget/reserve и 10% protocol fee также не являются измеренной ценой или утверждённой экономикой. Попытка новой покупки должна отказать до потери principal, если library row, pending или worst-case credit recipients не помещаются. Нельзя удалять права/дедупликацию ради места.

Существующий [сериализационный эксперимент](evidence/ton-state-capacity.json) и [measure-state.cjs](../.archive/2026-11-12-godot-tools/tools/contracts/README.md) относятся к прежнему SaleShard. В нём упрощённые license/credit dictionaries, нет compiled business code и полного pending/recovery state. Его числа не являются вместимостью AccountLibrary, ценой покупки или подтверждением текущего протокола. Новый layout требует отдельного измерения.

Для текущего прототипа добавлен [воспроизводимый baseline](evidence/ton-prototype-baseline.json), команда `npm run measure` в `contracts/`. Он считает DAG compiled StateInit и стоимость полного успешного trace по закреплённому Sandbox config. Root — 67 cells, AccountLibrary с 16 Paid — 91, GameSale с 16 pending — 124. Первый trace с созданием библиотеки расходует 0.008320343 GRAM по разнице балансов всех участников. Это один локальный fixture, включая treasury; не live-цена, не оценка rent/TPS и не основание автоматически увеличивать caps.

Storage, compute, forward/action fees измеряются по полному trace, включая deployment, Prepare/ACK/Finalize, claims и recovery. Фиксированную цену покупки в GRAM/USD и превосходство одного layout по gas не обещаем. [TON: комиссии](https://docs.ton.org/foundations/fees).

Operating reserve отделён от escrow/credits/refunds. В текущем AccountLibrary отдельный долговременный storage reserve ещё не реализован. Rent начисляется независимо от активности; контракт может заморозиться или быть удалён. «Пожизненная лицензия» не означает бесплатного вечного хранения. Нужны заранее определённое финансирование, permissionless TopUp, контроль достаточного резерва и восстановление подтверждённого paid/replay state. Переинициализация утраченной библиотеки как пустой не считается recovery; возвращение Sandbox snapshot в fault test также не является production-thaw. Frozen/недоступное состояние — не доказательство отсутствия лицензии. [TON: состояния аккаунта](https://docs.ton.org/foundations/status).

## 13. Почему выбран AccountLibrary

| Вариант | Преимущество | Ограничение / решение |
|---|---|---|
| Один root или DeveloperContract со всеми лицензиями | Короткий локальный путь | Рост по всем покупателям; не выбираем |
| AccountLibrary на owner + GameSale на игру | Библиотека восстанавливается по owner; распределение по пользователям, один account на множество их игр | Cap одной библиотеки и межконтрактный settlement/activation; **текущий кандидат** |
| Game + SaleShard по owner-prefix | Лицензия и credits атомарны в одном shard | Фиксированный routing, конечная ёмкость shard и миграция; прежний кандидат для сравнения |
| License на owner/game | Постоянный размер каждой лицензии | Deployment/rent на каждую игру; claims и discovery могут дробиться; не вводим параллельно |

Per-License можно сделать с локальным settlement/credits непосредственно в license, сократив handshake, но тогда у каждой покупки отдельный денежный ledger. Это отдельная альтернатива, не измеренная оптимизация. Ни её, ни SaleShard не добавляем вторым источником лицензий к AccountLibrary.

AccountLibrary устраняет общий словарь лицензий; он не обещает бесконечную память каждого owner или неограниченную производительность одного GameSale. Если реальные измерения покажут нехватку ёмкости/нагрузки, новая схема согласуется до migration; имена «shard» и «child» сами по себе не дают множитель пропускной способности.

## 14. Клиент, обнаружение библиотеки и доверие

Для закреплённого root/family owner вычисляет AccountLibrary, затем читает пагинированные game records. Это основной путь восстановления библиотеки после импорта кошелька. Seed восстанавливает identity, но не содержит список покупок или список всех исторических protocol families. Клиент сохраняет совместимость с разрешёнными старыми families; local index/indexer hints ускоряют поиск, а каждое право перепроверяется.

Незавершённую покупку выбранной игры клиент находит через `GameSale.activeOperation(owner)`: 0 означает отсутствие активной операции, положительный ID читается через `pendingOperation`. Getter использует уже существующий bounded индекс; новых постоянных записей для истории не создаёт. Это позволяет восстановить Resume/Cancel после перезапуска до доставки Prepare. Проверка подлинности прочитанного состояния остаётся задачей клиента.

Indexer, RPC, subscription и peer не определяют entitlement. Нужна проверка состояния правильного адреса относительно доверенного masterchain; два RPC не являются криптографическим доказательством. Текущий wallet balance preview такой проверки не подтверждает. [TON: доступ к сетевым данным](https://docs.ton.org/foundations/network/adnl-tcp).

Состояния и referral связи в TON публичны. Seed, пароль, IP и приватные сведения о компьютере в контракты не передаются; псевдонимный адрес не гарантирует анонимности. [TON: публичность on-chain данных](https://docs.ton.org/contracts/techniques/security#sending-sensitive-data-on-chain).

PCK остаётся публично распространяемым по content hash. Лицензия не создаёт криптографический DRM и не заставляет чужой клиент соблюдать правила. Подпись publisher подтверждает полномочие утвердить root, а не безопасность GDScript/ресурсов; runtime sandbox остаётся отдельной границей.

## 15. Проверки до testnet/mainnet

Для новых контрактов выбран Tolk. Локальный workspace закрепляет compiler/SDK/Sandbox и собственный fixture; факт компиляции проверяет toolchain, не весь ledger. Официальная документация TON рекомендует Acton как toolchain; конкретный локальный стенд и его версии описываются отдельно, без неявного обещания соответствия production. [TON: инструменты](https://docs.ton.org/contracts/overview).

Границы минимального бизнес-fixture отделяются от целевого протокола: claims ещё отсутствуют; arbitrary invalid non-bounceable Buy не имеет продуктового refund flow; второй Buy при активном pending отклоняется до изменения ledger и требует корректного bounceable запроса клиента. Срок Buy проверяется на входе, автоматического таймера refund нет. Recovery проверяется явным Resume; непроверенные bounce/action/rent сценарии не объявляются закрытыми по обычной успешной покупке.

Гейты для дальнейшего развития и mainnet перечислены ниже; часть конкретных сценариев уже пройдена в локальном prototype. Выполненное покрытие и искусственно введённые Sandbox-сбои перечислены в workspace README; этот список не означает, что все production-гейты закрыты:

1. Ациклические code/data dependencies; одинаковый initial data hash у deployer и verifier; pinned gameCode в AccountLibrary; чужой/предварительный deploy не получает Configure/issuer права.
2. Первая покупка, duplicate buy с новым ID, повторы Prepare/Finalize/ACK, одна активная операция на owner/game; право и доход не удваиваются.
3. Canonical root/GameSale/AccountLibrary, owner src, family/code, game/op/terms hash; сообщения одного Game не меняют записи другого.
4. Prepared ещё не entitlement; settlement credits создаёт один раз; после задержки Finalize покупка восстанавливается без второго principal.
5. Cancel до/после Prepare, поздний Prepare после tombstone, повтор CancelledAck, UnknownYet, CapacityRejected при полном immutable cap, AlreadyOwned с проверкой paidOp; refund только из подтверждённой pre-settlement стадии.
6. Compute/action failure, bounce с коротким телом, отсутствие bounce, низкий budget; escrow/credits/refund conservation и exact recipient сохраняются.
7. Claim/refund monetary action: debit коммитится вместе с переводом, проигнорированной ошибки нет; сбой compute получающего wallet не создаёт повторной выплаты.
8. Caps library rows/tombstones, pending и credit recipients; заполнение не отнимает старые права и не оставляет принятую цену без допустимого recovery.
9. Publisher/payout/terms rotation, code family immutability, overflow без reuse; старые права и frozen terms не изменяются.
10. Lifetime referral 0/1/2/3 уровней после выбора экономики: owner consent, finalized parent, отсутствие self/duplicate ancestors, rounding, conservation, неизменяемость условий.
11. Rent, low reserve, frozen/deleted account и восстановление paid/replay state; долгосрочное финансирование не заменяется одноразовым тестовым balance.
12. Release hashes/sequence, delayed activation, revoke/source rotation, free access и runtime approvals; новые версии не требуют повторной покупки.
13. Total trace fees, deployment, peak cells, depth, rent при закреплённом network config и recovery costs; сравнение альтернатив только по одинаковым сценариям.

До mainnet остаются обязательными: финальная комиссия и бюджет после buyback; база/уровни/lifetime referral; исполнение buyback; product refund policy; publication fee/bond; реальные caps и rent funding; доказательства состояния в клиенте; governance, upgrades/migration и независимый review. Reward protocol и токеномика PLAY решаются отдельно до реальных начислений.

**Архитектура применена к схеме, протоколу и проверенному локальному бизнес-прототипу.** Покупка/выдача права подтверждены в ограниченных Sandbox-сценариях; production-платежи, полный lifecycle, testnet и mainnet имеют отдельные критерии.
