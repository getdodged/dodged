# Сквозной технический и состязательный аудит `player-profile-spec.md` (редакция 4)

4 ноября 2026 · **Только анализ, код и контракты не менялись.**
Предмет проверки: [Контракт игрока: подписка и награды за раздачу](../player-profile-spec.md) (редакция 4) на совместимость с фактическим кодом контрактов (`contracts/src/*.tolk`, `contracts/tests/*.mjs`), сервисами лаунчера (`dodged-ton`, `dodged-wallet`, `dodged-net`, `dodged-ipc`, `src-tauri`) и смежными спецификациями (`mvp-contracts.md`, `monetization-subscriptions.md`, `identity-and-signatures.md`, `privacy-and-identity.md`, `network-iroh-spec.md`).

Аудит выполнен параллельно по 7 направлениям:
1. Контракты Tolk и логика переходов состояния (`PlayerProfile`, `Receipt`, `GameSale`, `StoreRoot`).
2. Низкоуровневые ограничения TVM (лимиты ячеек 1023 бита / 4 ссылки, лимит 10 000 бесплатного газа до `acceptExternalMessage()`, Action Phase и резервирование баланса).
3. Теория игр, математика выплат и экономика DePIN (размытие долей, `fees_i`, слоты, wash-trading и этап 2 PLAY).
4. Клиентский стек `dodged-ton` и `dodged-wallet` (чтения L1, деривация адресов, мульти-транзакции V4R2/V5R1, DPAPI `DeviceKey`).
5. Сетевой стек `dodged-net` и `dodged-ipc` (протокол `swarm-ctl`, проверка Bao, учёт кусков по пирам, порог `SERVED_STEP`, `dodged-seed`, приватность).
6. Сценарии жизненного цикла клиента (мульти-устройства до 4 ключей, очереди отложенных отметок/ваучеров, стыки периодов, покрытие сервера `gp-distribute`).
7. Архитектурная консистентность документации и преемственность с ревью [подписки](2026-11-04-sub-integration.md) и [наград](2026-11-04-rewards-review.md).

---

## 0. Главный вердикт

1. **Концептуально и архитектурно — решение верное.**
   Объединение реферальной цепочки, подписки платформы и DePIN-наград за раздачу внутри одного детерминированного контракта `PlayerProfile` с единым проверенным входом денег и прав (`ReferralBind` от `Receipt`), единым ключом устройства под DPAPI (`SetDeviceKeys`) и общим безгазовым закрытием месяца (`Distribute`) — радикально чище, дешевле и надёжнее прежних `SubVault` (ред. 3), `ActivityRewardController` и `NetworkGrant`.
2. **Инженерно («всё ли продумано и готово ли к переносу в код как есть») — нет, требуются точечные правки спецификации до начала кодирования.**
   Найдено **12 критических и существенных дефектов** (на уровне лимитов ячеек TVM, бухгалтерии нативного баланса TON, игровой теории DePIN, синхронизации нескольких устройств и роя `dodged-net`). Буквальная реализация спецификации приведёт к `CellOverflow` (exit code 8), списанию газа `ServedSigned` из денег подписки, возможности отмечать бесплатные игры без оплаченной подписки и ретроактивному обнулению выплат честным раздающим со стороны покупателя.

---

## 1. Трёхсторонний рассинхрон текущего состояния репозитория

| Компонент | Фактическое состояние в коде на 04.11.2026 | Что требуется для редакции 4 (`player-profile-spec.md`) |
| :--- | :--- | :--- |
| **Контракты Tolk (`contracts/src/*.tolk`)** | **Половина ред. 4:** `SubVault`, `Allocate`, `Sweep`, `SweepIn`, `classChangedAt` уже удалены; подписка перенесена в `player-profile.tolk` (`SetDeviceKeys`, `PlayedSigned`, `Distribute`, `SubShare`), но в `model.tolk:36` стоит `MAX_GAMES = 8` (в спеке `4`), а **контура наград (`SetFees`, `rewardBps`, `pointsPerTon`, `rewardPool`, `rights`, `rewardBalance`, `slots`, `ServedSigned`, `RewardShare`, `Points`) в коде ещё нет**. | Дописать структуры и правила наград в `model.tolk`, `store-root.tolk`, `game-sale.tolk`, `receipt.tolk`, `player-profile.tolk`. Поскольку `Parties` входит в `emptyGameMutable()`, а `ProfileMutable` — в `initialProfile()`, это изменит `StateInit`, адреса `GameSale`/`PlayerProfile` и `codesHash`. |
| **Крейт `dodged-ton` (`launcher/crates/dodged-ton/`)** | **Целиком на ред. 3:** `profile_address` (`src/lib.rs:335-354`) собирает старый 3-битный `ProfileMutable { referrer, bound }`; остались мёртвые `sub_vault_address`, `vault_data`, `sub_vault_init`, `allocate_body` (`src/lib.rs:206-274`); `parse_game` (`src/reads.rs:125-170`) читает удалённые `class_changed_at` и `vault_code` (упадёт при чтении любого `GameSale` ред. 4). Векторы `vectors/*.json` старше `export-vectors.mjs`. | Удалить код `SubVault`, обновить `empty_game_mutable`/`parse_game`/`profile_address`/`profile_init`, добавить `parse_profile` и `Store::profile()`, сериализатор `HashmapE(256, bool)` для `SetDeviceKeys` и обёртку `external_message_boc` для внешних сообщений профиля. |
| **Крейт `dodged-wallet` (`launcher/crates/dodged-wallet/`)** | `sign_testnet` (`src/lib.rs:522-596`) принимает одиночное сообщение (хотя `create_external_msg` внутри уже принимает срез сообщений, а `TransferMessage` поддерживает `StateInit` на строках `580-582`). Ключа устройства (`device.key`) в коде нет. У V5R1 в `mnemonic.rs:176` зашит mainnet `wallet_id`. | Расширить `sign_testnet` до среза `1..=4` сообщений (`[Purchase, SetDeviceKeys + StateInit]`), добавить генерацию и DPAPI-хранение `device.key`, функции `device_public_key()`, `sign_played()`, `sign_served()`. |
| **Сеть `dodged-net` и `dodged-ipc`** | Поблочная проверка Bao идёт в процессе `net` (`pack_swarm.rs:833-863`); статистика пиров `report.pieces` отбрасывается в `net_role.rs:965`; в `SwarmCtl` (`swarm_ctl.rs:48-57`) есть только `OutboardRequest`/`Outboard`; в `ReleaseManifest` (`manifest.rs:28-34`) нет флага использования DODGED API. | Расширить `SwarmCtl` (`RewardTo`, `Served`) и IPC (`net ↔ main`), вести в `main` персистентный счётчик `mib` за `period` и квоту подписи по `DownloadSpec.size`, добавить флаг API в `ReleaseManifest`. |
| **Смежные документы (`docs/*.md`)** | `mvp-contracts.md` (§1, §3, §5, §8а), `monetization-subscriptions.md` (§1, §2, §7), `identity-and-signatures.md` (§2, §6, §7) и `README.md` всё ещё ссылаются на `SubVault`, `Allocate`, `ReferralProfile` и создание `device.key` только для соцфункций вне MVP. | Синхронизировать все четыре документа с ред. 4 после утверждения правок в `player-profile-spec.md`. |

---

## 2. Критические проблемы в смарт-контрактах и TVM (Блок А)

### А1. [CRITICAL] Переполнение ячеек TVM (`CellOverflow`, лимит 1023 бита и 4 ссылки)
Базовые размеры в TVM: `address` = 267 бит, `address?` = до 267 бит, `coins` = до 124 бит (`VarUInteger 16`). В одной ячейке помещается не более 3 адресов (`3 × 267 = 801 ≤ 1023`, `4 × 267 = 1068 > 1023`).

1. **`ProfileMutable` (`contracts/src/model.tolk:132-140`):**
   - Текущий размер: `referrer` (267) + `bound` (1) + `treasury` (267) + `saleCodeHash` (256) + `saleCodeDepth` (16) + `keys` (1 бит, 1 ref) + `sub` (1 бит, 1 ref) = **809 бит, до 2 ссылок** (свободно всего 214 бит).
   - С полями ред. 4 (§6): `+ rights: uint64` (64) + `rewardBalance: coins` (124) + `rightsUntil: uint32` (32) + `rewardPool: address?` (267) = **1296 бит > 1023 бит → `CellOverflow` (exit code 8)**.
   - *Ловушка этапа 1:* пока `rewardPool == null` (2 бита) и суммы `coins` небольшие (~44 бита), суммарный размер составит ~950 бит — все тесты этапа 1 пройдут, но на этапе 2 при установке ненулевого `rewardPool` (+265 бит) контракт сломается!
   - **Решение:** вынести поля наград в дочернюю ячейку `rewards: Cell<RewardState>` (3-я ссылка в `ProfileMutable`):
     ```tolk
     struct RewardState {
         rights: uint64
         rewardBalance: coins
         rightsUntilPeriod: uint32
         rewardPool: address?
     } // макс. 487 бит, 0 ссылок
     ```
2. **`ReferralBind` (`contracts/src/model.tolk:364-371`):**
   - Текущий размер: `op` (32) + `queryId` (64) + `pool` (124) + `sub` (124) + `referrer` (267) + `treasury` (267) = **878 бит, 1 ссылка (`auth`)**.
   - С полями ред. 4 (§2, §7): `+ fee` (124) + `reward` (124) + `pointsPerTon` (32) + `rewardPool?` (267) = **1425 бит > 1023 бит → `CellOverflow` в `Receipt`**.
   - **Решение:** вынести `fee`, `reward`, `pointsPerTon`, `rewardPool` во вторую дочернюю ячейку `rewards: Cell<BindRewards>` внутри `ReferralBind`.
3. **Слоты раздающих `slots <= 8` в открытом месяце (§6):**
   - 1 слот `(provider: address, mib: uint32, fees: coins)` = до **423 бит**; 8 слотов = **3384 бита** (в плоский `slice`, как `games`, не влезут даже 2 слота).
   - **Решение:** хранить `slots: map<address, ProviderSlot>` + явный счётчик `slotsCount: uint4` (4 бита) в `SubState`. Счётчик `slotsCount` избавляет от итерации словаря до `acceptExternalMessage()`.
4. **Сообщение `Points { period, buyer, [(provider, pts)] }` (§5.5, §7):**
   - `op` (32) + `period` (32) + `buyer` (267) + `8 × (address 267 + uint32 32)` = **2723 бита > 1023 бит**.
   - **Решение:** передавать список как `map<address, uint32>` или в до 3 дочерних ячейках (по ≤ 3 пары `(address, uint32)` = 897 бит в каждой; 3×`ENDC` в `roll` стоят 1500 газа против ~4500 газа на сборку словаря). Также необходимо сразу зафиксировать константу `POINTS_GAS`, прикладываемую к сообщению `Points`.

#### Проверка лимита бесплатного газа до `acceptExternalMessage()` (10 000 газа в TVM)
Снята пошаговая трассировка TVM (`vm_logs_gas` в `@ton/sandbox`) для текущего `PlayedSigned`:
- **До `ACCEPT`** тратится **3416 газа** (на 1-й игре) / **3944 газа** (на 4-й игре), включая `DICTUGET` в `keys` (326 газа) и `HASHCU + CHKSIGNU` (130 газа; первые 10 вызовов `CHKSIGNU` в TVM стоят по 26 газа).
- **После `ACCEPT`** тратится **3814 газа** (`roll` + 3×`ENDC`).
- Для **`ServedSigned`** со структурой `RewardState` и `slots: map<address, ProviderSlot>` + `slotsCount: uint4` расход газа **до `ACCEPT`** составляет **~3600–4000 газа** (запас до лимита 10 000 — около 6000 газа), а полный газ транзакции — **~9500–10 200 газа (`≈ 0,00085 TON`)**, что укладывается в оценку §9.

---

### А2. [CRITICAL] Десинхронизация `rewardBalance` и нативного баланса TON → двойное списание `fees_i` за счёт подписки и отбрасывание `RewardShare` (§5.3, §5.4, §6)
1. **Что происходит по тексту §5.3–5.4 и §6:**
   - Каждое принятое внешнее сообщение `ServedSigned` **сразу сжигает реальный газ** (`~0,00085 TON`) с нативного баланса `PlayerProfile`, но хранимое поле `rewardBalance` при этом не уменьшается (растёт только `fees_i` слота).
   - При закрытии месяца (§5.4) раздающему начисляется брутто $\text{gross}_i = \lfloor \text{rewardBalance} \times \text{pts}_i / \text{rights} \rfloor$, выплачивается нетто $\text{net}_i = \text{gross}_i - \text{fees}_i$, после чего в строке 76 указано:
     > *«`rewardBalance` уменьшается на выплаченное»* ($\sum \text{net}_i$).
2. **Три следствия этой ошибки:**
   - **Кража газа `ServedSigned` у подписки:** поскольку нативный баланс уже уменьшился на $G_{\text{served}} \approx \sum \text{fees}_i$ во время месяца, а в `Distribute` уменьшается ещё на $\sum \text{net}_i = \sum \text{gross}_i - \sum \text{fees}_i$, реальный остаток наград на счёте равен $R_0 - \sum \text{gross}_i$. Но хранимое поле `rewardBalance` становится равным $R_0 - \sum \text{net}_i = R_0 - \sum \text{gross}_i + \sum \text{fees}_i$ — **выше реального остатка на $\sum \text{fees}_i$**! На шаге 2 (§6) формула подписки `баланс - next - rewardBalance` вычитает этот завышенный `rewardBalance`, **списывая газ всех `ServedSigned` повторно — уже из денег подписки (`SubShare`)**!
   - **Молчаливый дроп выплаты последнему раздающему при отсутствии подписки:** если у игрока нет подписки (`sub = 0`, купил только платную игру), то при полном расходе прав ($P = \text{rights}$) перед `Distribute` на контракте лежит $R_0 - G_{\text{served}}$, из которых также вычитается газ самого `Distribute` (`~0,0015 TON`) и `fwd_fee` сообщений `RewardShare`. В Action Phase при отправке последнего `RewardShare` (`SEND_MODE_PAY_FEES_SEPARATELY | SEND_MODE_IGNORE_ERRORS`) на счету не хватает `~0,002 TON`, и **TVM молча отбрасывает перевод последнему раздающему (он получает 0 TON)**!
   - **Падение `Distribute` при $\text{gross}_i < \text{fees}_i$:** если доля раздающего $\text{gross}_i$ оказалась меньше накопленных им `fees_i` (из-за размытия другими раздающими или нескольких обновлений при малом `reward`), вычитание `gross_i - fees_i` без `max(..., 0)` вызывает исключение TVM (exit code 5) **после `acceptExternalMessage()`**, замораживая закрытие месяца и позволяя сжечь весь баланс контракта повторами.
- **Решение:**
  1. Учитывать на каждом слоте резерв на отправку выплаты `REWARD_SHARE_FEE` (при создании слота `slot.fees = SERVED_FEE + REWARD_SHARE_FEE`, при обновлении `slot.fees += SERVED_FEE`) и до `accept` в `ServedSigned` проверять, что $\sum \text{slot}_j.\text{fees} + \Delta\text{fee} \le \text{rewardBalance}$.
  2. Чистую выплату зажимать снизу нулём: $\text{net}_i = \max(\text{gross}_i - \text{slot}_i.\text{fees},\; 0)$.
  3. При закрытии месяца уменьшать `rewardBalance` на полную израсходованную брутто-сумму (а при `rights == P` обнулять `rewardBalance = 0`, отдавая пыль округления последнему раздающему или в казну, чтобы не оставалось состояния `rights == 0 && rewardBalance > 0`).
  4. При расчёте базы подписки в `roll()` вычитать из `base` не номинальный `rewardBalance`, а реально оставшийся на счету баланс наград (за вычетом уже сгоревшего в течение месяца газа `ServedSigned`).

---

### А3. [CRITICAL] Смешение открытого месяца подписки и слотов раздачи (`{ period, games <= 4, next, slots <= 8 }`, §6)
В текущем `contracts/src/player-profile.tolk` факт того, что подписка на текущий месяц оплачена, определяется просто наличием `m.sub != null && s.period == p.period`. Если объединить `games` и `slots` в одну структуру открытого месяца без дополнительных флагов:
1. **Отметки `PlayedSigned` без оплаты подписки:** покупатель платной игры (без подписки!) скачивает игру $\to$ приходит `ServedSigned` и открывает месяц `period` для записи `slots` $\to$ теперь `m.sub != null && s.period == p.period` истинно, и игрок может слать `PlayedSigned` бесплатно, сжигая `rewardBalance` на газ!
2. **Покупка следующего месяца `CUR + 1` блокирует `ServedSigned` в текущем месяце `CUR`:** в `player-profile.tolk:100` при `self.sub == null` покупка `CUR + 1` создаёт `s.period = CUR + 1`. В результате весь текущий месяц `CUR` отчёты `ServedSigned` для периода `CUR` будут отвергаться!
3. **Потеря оплаты подписки в `credit()`:** если в месяце `CUR` сначала пришёл `ServedSigned` (создав `s.period = CUR`), а потом игрок купил подписку на `CUR`, текущий `credit(CUR, sub, held)` (`player-profile.tolk:99-108`) не попадёт ни в одну ветку (`self.sub != null`, `period != s.period + 1`, `period + 1 != s.period`)!
4. **Запись `rewardBalance` внутрь `s.next`:** в `player-profile.tolk:106, 143-147` при покупке `CUR` после `CUR + 1` вызывается `self.sub = month(CUR, keep)`, где `keep = priorBalance(in.valueCoins)` включает в себя `rewardBalance`. В итоге `rewardBalance` превращается в `s.next`!
5. **Выметание баланса режимом 128 при `n == 0`:** в `player-profile.tolk:82-85` ветка `if (n == 0) pay(self.treasury!, base - keep, external, false)` при `external = true` использует `SEND_MODE_CARRY_ALL_BALANCE (128)` (игнорируя `value = 0`) и забирает весь баланс сверх резерва в казну, даже если подписка в этом месяце вообще не покупалась (были только `slots`).
- **Решение:**
  - Добавить в `SubState` булев флаг `subPaid: bool`.
  - При покупке следующего месяца `CUR + 1` (когда `self.sub == null`) открывать `SubState` с `period: CUR, subPaid: false, next: sub` — тогда `s.period` всегда равен текущему (или незакрытому прошлому) месяцу, ветка `period + 1 == s.period` в `credit()` исчезает, а `ServedSigned` в месяце `CUR` работает всегда.
  - В `PlayedSigned` проверять `(s.period == p.period && s.subPaid) || (s.period + 1 == p.period && s.next > 0)`.

---

### А4. [HIGH] Подтверждённый баг в существующем `player-profile.tolk:99-108` (`credit`) на границе периодов
Если `Purchase(Period { P0 })` отправлен на последних секундах месяца `P0`, `GameSale(0)` принимает его (`now < periodStart(P0 + 1)`), но 3 хопа `GameSale → Receipt → PlayerProfile (ReferralBind)` доходят до профиля уже в `P0 + 1`:
- **Сценарий 1 (стирание отметок `games` нового месяца):** `P0 + 1` был оплачен заранее (`s.period == P0 + 1`). В первые секунды `P0 + 1` игрок отметил игру `G1` (`s.games = [G1]`). Тут доходит запоздавший `ReferralBind(P0)`: в `credit(P0, sub, held)` срабатывает `else if (period + 1 == s.period)` и выполняет `self.sub = month(P0, held)`, **стирая `[G1]` в пустой слайс**!
- **Сценарий 2 (потеря целого месяца `P0 + 2`):** если в начале `P0 + 1` игрок уже оплатил `P0 + 1` и `P0 + 2` (`s.period = P0 + 1, s.next = 8 TON, held = 16 TON`), запоздавший `ReferralBind(P0)` перезаписывает состояние в `month(P0, 16 TON)`, сливая деньги `P0 + 1` и `P0 + 2` в `s.next = 16 TON` периода `P0`. Следующий же `roll()` переводит `P0` в `month(P0 + 1, 0)`, обнуляя `next` — в итоге все 16 TON раздаются за `P0 + 1`, а оплаченный `P0 + 2` пропадает!
- **Решение:** в `ReferralBind` проверять: если `auth.key < currentPeriod` (оплаченный месяц к моменту доставки в профиль уже истёк и отметить в нём игры нельзя), сразу пересылать `msg.sub` в `msg.treasury`, не вызывая `credit()`. А в лаунчере не предлагать покупку уходящего месяца в последние 10 минут периода.

---

### А5. [HIGH] Ловушка `rightsUntil = now + 2 периода` (§5.1, §5.4) и невозможность закрыть истёкшие права при `sub == null`
1. **Истечение прав посреди открытого месяца:**
   Если покупка совершена 15-го числа месяца 10, то `rightsUntil = now + 2 * PERIOD` наступает **15-го числа месяца 12**. В первой половине месяца 12 (с 1-го по 14-е число) права действительны (`now < rightsUntil`), раздающие отдают трафик и шлют `ServedSigned`. Но вызвать `Distribute` за месяц 12 можно **только после конца месяца 12 (30-го числа)**, когда `now >= rightsUntil` уже гарантированно прошёл! Если проверять `rightsUntil` до расчёта выплат закрываемого месяца, все раздающие месяца 12 потеряют награды в пользу казны. То же произойдёт при любом задержанном вызове `Distribute` за месяц 11.
2. **Отказ `Distribute` при `sub == null`:**
   Если игрок купил платную игру (`rewardBalance > 0`), но ничего не качал (или закрыл первый месяц с остатком прав, так что `m.sub == null`), то после `now >= rightsUntil` внешний `Distribute` (`assert (m.sub != null ...)`, `player-profile.tolk:240`) падает с ошибкой `423`, и невостребованный `rewardBalance` невозможно перевести в казну.
3. **Автозакрытие старого месяца внутри `ServedSigned`:**
   Если в месяце `M - 1` все `rights` уже выбраны слотами `M - 1`, но `Distribute` ещё не вызывали, в storage висит `rights > 0`. Когда в месяце `M` приходит `ServedSigned`, проверка `rights > 0` до `accept` проходит, после чего `roll()` закрывает `M - 1` и обнуляет `rights = 0`.
- **Решение:**
  - Задавать срок прав в целых периодах: `rightsUntilPeriod = currentPeriod + 2`.
  - В `roll()` **сначала** выплачивать награды раздающим за закрываемый `s.period` (поскольку их отчёты были приняты в период действия прав), и **только после** вычитания `rights -= P` проверять `if (currentPeriod >= rightsUntilPeriod)` для перевода остатка `rewardBalance` в казну.
  - Разрешить внешний `Distribute`, когда `(m.sub != null && now >= periodStart(s.period + 1)) || (r.rewardBalance > 0 && currentPeriod >= r.rightsUntilPeriod)`.
  - В `ServedSigned` до `accept` при незакрытом прошлом месяце (`s.period < p.period`) проверять, что `p.period < r.rightsUntilPeriod` (и либо требовать предварительного `Distribute`, либо проверять остаток прав после прошлого месяца).
  - В `ReferralBind` перед начислением новых прав сбрасывать в казну старый `rewardBalance`, если `currentPeriod >= r.rightsUntilPeriod` (чтобы покупка на `0,05 TON` не «воскрешала» давно просроченный `rewardBalance`).

---

### А6. [MEDIUM] Дыра при `fee < T_MIN` (§2 vs §5.1), разрядность `fee * pointsPerTon` и «Пустой профиль» (§6)
1. **Утечка `reward` покупателю при `fee < T_MIN`:** в §2 `Receipt` всегда вырезает `R = T * rewardBps` из доли казны и шлёт в `ReferralBind`, а в §5.1 `PlayerProfile` добавляет `rewardBalance += reward` только при `fee >= T_MIN`. Если `fee < T_MIN` (например, покупка подписки в последний день месяца за `0,33 TON`, где `fee = 0,033 TON < 0,05 TON`), не зарезервированный в `keep` `reward` возвращается покупателю в `returnGasChange` за счёт казны!
   - **Решение:** проверку `fee >= T_MIN && rewardBps > 0 && pointsPerTon > 0` должен делать сам `Receipt` (при невыполнении `R = 0`, и казна получает полную `T`). Также в `SetFees` обязательна проверка `rewardBps <= 10000`.
2. **Разрядность `rights`:** `fee` имеет тип `coins` (нанотоны, $10^9$), а `pointsPerTon: uint32` — очки за 1 TON. В коде формула §5.1 должна быть `muldiv(fee, pointsPerTon, 1_000_000_000)`.
3. **Неточность в §6 «Пустой профиль»:** при передеплое удалённого профиля через `initialProfile` теряется не только `referrer`, но и **`keys` (ключи устройств)**, а при попадании пустого изменённого профиля в `AccountFrozen` (долг > 0,1 TON) сообщение `ReferralBind` с `initialProfile` и `NoBounce` не сможет его разморозить.

---

## 3. Теоретико-игровые и экономические уязвимости DePIN (Блок Б)

### Б1. [CRITICAL] Атака ретроактивным размытием (Retroactive Dilution Attack, §5.4)
В §5.4 очки раздающего в конце месяца нормируются на сумму всех заявленных `mib`:
$$P = \min\!\left(\sum_j \text{mib}_j,\; \text{rights}\right), \qquad \text{pts}_i = \left\lfloor \frac{P \times \text{mib}_i}{\sum_j \text{mib}_j} \right\rfloor.$$
- **Сценарий атаки:** У покупателя `rights = 1024`, `rewardBalance = 0,5 TON`. Честный раздающий $A$ отдал покупателю `1024 MiB`, получил подписанный `Served` и отправил `ServedSigned(A, mib = 1024)` в блокчейн.
  После скачивания игры покупателю от пира $A$ больше ничего не нужно. До конца месяца покупатель своим же ключом устройства бесплатно подписывает на свой второй кошелёк $B$ один отчёт `Served(B, mib = 2_000_000_000)` и отправляет его в свой профиль.
  При закрытии месяца:
  $$\text{pts}_A = \left\lfloor \frac{1024 \times 1024}{2{,}000{,}001{,}024} \right\rfloor = 0, \qquad \text{pts}_B = 1024.$$
  Покупатель **задним числом обнуляет уже принятый в блокчейн отчёт честного раздающего $A$** и забирает себе 100 % `rewardBalance` и 100 % очков PLAY!
- **Даже без злого умысла:** если честный покупатель купил инди-игру (`rights = 1000`), скачал её у пира $A$ (`1000 MiB`), а затем в том же месяце скачал бесплатные моды на `50 000 MiB` у других пиров, выплата пиру $A$ размоется в **50 раз**.
- **Решение:** списывать (резервировать) `rights` в момент приёма каждого `ServedSigned` по правилу **First-Come-First-Served**: $\Delta\text{pts}_i = \min(\Delta\text{mib}_i,\; \text{remainingRights})$. Тогда принятый в блокчейн `ServedSigned` сразу фиксирует очки `pts_i` за раздающим, и ни один последующий отчёт не может размыть уже принятую в цепь работу.

### Б2. [HIGH] Смешивание разных `pointsPerTon` и перезапись `rewardPool` между играми (§2, §5.1)
В §2 `SetFees` задаёт `rewardBps`, `pointsPerTon`, `rewardPool?` для каждой игры отдельно, но в `PlayerProfile` они складываются в единые скаляры `rights`, `rewardBalance`, `rewardPool`:
- Покупка в игре с `rewardPool = null` перезаписывает `m.rewardPool = null` в профиле и отключает выплату PLAY за ранее купленные игры (и наоборот: покупка с `fee = 0,05 TON` в игре с `rewardPool != null` подключает все старые дешёвые `rights` к пулу PLAY).
- Покупка в игре с малым `rewardBps` и большим `pointsPerTon` размывает цену 1 очка (`rewardBalance / rights`) для всех остальных игр в профиле.
- **Решение:** сделать `rewardBps`, `pointsPerTon`, `rewardPool` едиными параметрами платформы (в `StoreRoot`), так как стоимость доставки 1 MiB по сети iroh не зависит от того, какой именно игре принадлежат байты.

### Б3. [HIGH] Голодание роя при `SERVED_STEP = 256 MiB` и `MAX_PROVIDERS = 8` (§5.2, §5.3)
- В `pack_swarm.rs:44` и `net_role.rs:74` рой качает куски по 1 MiB параллельно с 5–8 пиров (round-robin). При скачивании игры весом **1–1,5 GiB** с 5–8 пиров каждый пир отдаст по **150–200 MiB** — **ни один пир не достигнет порога `256 MiB`, ни один отчёт `Served` не будет подписан**, и 100 % `rewardBalance` уйдёт в казну! А игры и обновления `< 256 MiB` не оплачиваются вообще никогда.
- **Решение:** снизить `SERVED_STEP` с `256 MiB` до **32–64 MiB** (в ревью наград `2026-11-04-rewards-review.md:30, 59` изначально и предлагалось 32–64 МБ). На частоту ончейн-транзакций это не влияет, так как в блокчейн всё равно отправляется только последний кумулятивный ваучер, а от спама промежуточными ваучерами защищает `SERVED_FEE`.

### Б4. Подтверждение формулы самопокупки (Wash Trading) и лимит `RewardPool` (§5.5)
- Полный расчёт подтвердил: при самопокупке (платной игры, инвойса или подписки `P` с отметкой своей бесплатной игры) фармер возвращает себе 80 % доли продавца + 10 % реферального пула (через 3 своих кошелька 75/20/5) + $\text{rewardBps} \cdot 10\%$ через самораздачу, теряя ровно $(1 - \text{rewardBps})T$ в казну за $T \cdot \text{pointsPerTon}$ очков.
- Формула верхней границы курса в §5.5 $\text{playPerPoint} \times \text{Price}_{\text{PLAY}} < \frac{1 - \text{rewardBps}}{\text{pointsPerTon}}\text{ GRAM}$ **математически точна** *(с примечанием: если 50 % поступлений казны идёт на buyback PLAY, в который разгружается фармер, порог безопасности вдвое ниже)*.
- На этапе 2 в `RewardPool` дополнительно нужен жёсткий потолок эмиссии PLAY на период (`maxPlayPerPeriod`), чтобы при резком росте рыночного курса PLAY внутри месяца пул не опустошили одним крупным самоинвойсом до реакции администратора.

---

## 4. Стыковка с лаунчером, сетью и приватностью (Блок В)

### В1. [CRITICAL] Коллизия кумулятивного `mib` при нескольких устройствах одного игрока (`SetDeviceKeys <= 4`)
В §7 подписанная ячейка `Served { profile, period, provider, mib }` не содержит идентификатора устройства — счётчик `mib` кумулятивен для пары **`(profile, provider)`**:
- Если у игрока 2 устройства (ПК-1 и ПК-2 с одним кошельком), и ПК-1 скачал у сидера $S$ `512 MiB` (подписав `mib = 512`), а затем ПК-2 качает у того же сидера $S$ `256 MiB`, то локальный счётчик ПК-2 равен `256 MiB`. ПК-2 подпишет `Served(..., mib = 256)`, который контракт **отвергнет** (`256 < 512 + 256`)!
- Та же проблема возникает на одном ПК после переустановки лаунчера или удаления `LocalAppData/DODGED/state`.
- Кроме того, если ПК-1 и ПК-2 одновременно отправляют первую покупку с `SetDeviceKeys` (полная перезапись `m.keys = msg.keys` в `player-profile.tolk:200`), второе сообщение затрёт ключ первого ПК, а если на ПК-2 пользователь только играет в бесплатные игры по уже купленной на ПК-1 подписке (без новых покупок на ПК-2), ключ ПК-2 вообще не попадёт в `SetDeviceKeys`.
- **Решение:**
  1. Для `Served`: либо включить индекс ключа устройства `keyIdx: uint2` в `Served` (храня в слоте 4 счётчика `mib[4]`), либо при рукопожатии `swarm-ctl` раздающий $S$ вместе с `RewardTo { wallet }` передаёт качающему пиру последний имеющийся у него `ServedSigned` для `(profile, period, S)`. Процесс `main` на ПК-2 проверяет подпись по списку своих ключей `profile.keys` из L1 и продолжает счётчик с `prev_mib + 256`!
  2. Для `SetDeviceKeys`: разрешить в лаунчере отправку отдельной лёгкой транзакции `SetDeviceKeys`, если подписка/покупки уже есть в профиле, а локального ключа устройства ещё нет в `profile.keys`.

### В2. [HIGH] Деанонимизация «Невидимого» покупателя при передаче `Served` по `swarm-ctl`
- По `privacy-and-identity.md:60` и `monetization-subscriptions.md:24` (Решение 12) невидимый узел генерирует одноразовый `EndpointId` на каждую сессию (`net_role.rs:137`), чтобы пиры в P2P не могли связать его IP-адрес с TON-кошельком.
- Но отправка `Served { profile, period, provider, mib }` раздающему пиру по прямому QUIC-соединению `swarm-ctl` (§5.2) **раскрывает любому раздающему пиру (отдавшему 1 шаг трафика) адрес `PlayerProfile` скачивающего игрока, откуда однозначно читается его TON-кошелёк и вся история его покупок в привязке к его прямому IP-адресу**.
- **Решение (2 варианта на выбор владельца):**
  - *Вариант А (полная приватность + простота):* не пересылать `Served` пиру в P2P вообще. Раздающий сообщает `RewardTo { wallet }`, а `ServedSigned` отправляет в блокчейн через liteservers **сам лаунчер покупателя** (по завершении загрузки или периодически). Тогда пир в P2P видит только IP без кошелька, в `swarm-ctl` не нужен обратный поток ваучеров, а безключевой `dodged_net_peer` на VPS тоже может получать награды на холодный кошелёк.
  - *Вариант Б (оставить передачу `Served` пиру по `swarm-ctl`):* тогда необходимо явно обновить `privacy-and-identity.md`, указав, что при наличии активных `rights > 0` скачивание с платных раздающих раскрывает раздающему пиру адрес `PlayerProfile` / TON-кошелёк покупателя.

### В3. [MEDIUM] Слепая зона сервера `gp-distribute` (§6)
- В §6 указано: *«сервер раздачи (до mainnet) — идёт по истории `Purchase` у P, распределяет нагрузку на 72 ч»*.
- Однако права и `rewardBalance` начисляются и при покупке **платных игр** (`GameSale(gameId > 0)`), и при оплате **инвойсов**. Покупателей платных игр, не покупавших подписку `P`, в истории `P` нет — сервер `gp-distribute` никогда не закроет им месяц раздачи и не вернёт невостребованный `rewardBalance` в казну после `rightsUntil`.
- **Решение:** сервер `gp-distribute` должен обходить новые транзакции всех `GameSale(0..gameCount)` (или входящие переводы `treasuryCut` на адрес `treasury`, куда попадает доля с каждого оплаченного `Receipt` любой игры).

### В4. [MEDIUM] Детали реализации в `dodged-net`, `dodged-ipc` и `src-tauri`
1. **Разные ALPN в `dodged-net` и блокировка слота в `swarm_ctl.rs`:**
   - Скачивание кусков идёт по ALPN `/iroh-bytes/4`, а `swarm-ctl` — по ALPN `dodged/swarm-ctl/1` (разные QUIC-соединения).
   - Сейчас `OutboardProtocol::serve` (`swarm_ctl.rs:119`) вызывает `self.controller.acquire(remote_id)`, занимая единственный слот пира (`max_slots_per_peer = 1` в `serve.rs:47`). Для кадров `RewardTo` / `Served` занимать слот `ServeController` нельзя, иначе во время скачивания пака соединение `swarm-ctl` получит отказ `PeerSlotsExhausted`.
2. **Квота подписи `Served` в процессе `main`:**
   - Поскольку Bao проверяется в песочнице `net`, а ключ устройства лежит в `main`, процесс `main` должен разрешать подпись очередного шага `Served` только при наличии активной загрузки `DownloadSpec` и ограничивать суммарный прирост `mib` размером скачиваемых паков, чтобы скомпрометированный `net` не мог в фоне подписать весь `rights` на кошелёк атакующего.
3. **Персистентность в `main` и отказ от fallback в TON Center:**
   - Накопленные за `period` байты по каждому `provider: wallet` и очередь неотправленных `PlayedSigned`/`ServedSigned` должны сохраняться на диске в `state/` (и отправляться только после того, как L1-чтение `PlayerProfile` подтвердило доставку `SetDeviceKeys` и `ReferralBind`).
   - При отказе liteserver на внешние сообщения профиля (`PlayedSigned`, `ServedSigned`, `Distribute`) не вызывать fallback `testnet_send_boc` (TON Center) в `src-tauri/src/ton_reads.rs:324-327`, так как отказ liteserver означает отказ контракта до `accept`.

---

## 5. Сводный чеклист правок перед реализацией

1. **`store/docs/player-profile-spec.md`:**
   - Вынести `RewardState` в дочернюю ячейку `ProfileMutable`, `BindRewards` — в дочернюю ячейку `ReferralBind`, `slots` определить как `map<address, ProviderSlot>` со счётчиком `slotsCount: uint4`, а в `SubState` добавить `subPaid: bool`.
   - Заменить постфактум-нормировку `pts_i = P * mib_i / Σ mib` на списание `rights` при приёме `ServedSigned` (First-Come-First-Served: $\Delta\text{pts}_i = \min(\Delta\text{mib}_i,\; \text{remainingRights})$).
   - Скорректировать учёт `rewardBalance` и `fees_i` (вычитать брутто-расход, резервировать `REWARD_SHARE_FEE`, защитить вычитание через `max(..., 0)`).
   - Заменить `rightsUntil = now + 2 периода` на `rightsUntilPeriod = currentPeriod + 2` (проверять после выплаты за закрываемый месяц) и разрешить `Distribute` при `sub == null`, когда `rewardBalance > 0 && currentPeriod >= rightsUntilPeriod`.
   - Проверять `fee >= T_MIN` в `Receipt` до вырезания `R` из комиссии казны; сделать условия наград едиными на уровне платформы (или запретить размытие `pointsPerTon` / затирание `rewardPool`).
   - В `ReferralBind` при `auth.key < currentPeriod` сразу пересылать опоздавший `msg.sub` в казну, не портя `self.sub`.
   - Снизить `SERVED_STEP` до `32–64 MiB`, синхронизировать `mib` между устройствами игрока и расширить `gp-distribute` на все покупки.
2. **Код контрактов (`store/contracts/`):** реализовать обновлённую схему ред. 4, поставить `MAX_GAMES = 4`, вынести `emptyGameMutable()` за цикл в `roll()`, перегенерировать `vectors/*.json` и покрыть тестами все новые ветви.
3. **Код лаунчера (`store/launcher/`):** обновить `dodged-ton`, `dodged-wallet`, `dodged-net`, `dodged-ipc` и `src-tauri` по п. 1 и п. 4.

---

## 6. Как закрыто (координатор, 04.11)
Все находки приняты и внесены в [спецификацию](../player-profile-spec.md), редакция 4.1. Реализацию ведёт агент контрактов; итог будет в `2026-11-04-contracts-rev4.md`.

| Находка | Решение в 4.1 |
| --- | --- |
| А1 ячейки | `Month` и `RewardState` — отдельные ячейки; `BindRewards` — дочерняя ячейка `ReferralBind`; `slots: map` + `slotsCount`; `Points` — не больше 3 пар на ячейку; тест размеров (§6, §2, §5.7) |
| А2 `rewardBalance` и баланс TON | учёт при приёме отчёта, `SERVED_FEE` остаётся на газ; отчёт с `Δgram < SERVED_FEE` отклоняется до `accept`; части баланса — явные поля; газ закрытия — из подписки, без неё — из `rewardBalance`, с проверкой до `accept` (§5.4, §6) |
| А3 месяц и слоты | флаг `subPaid`; оплата следующего месяца — в `next`, открыт текущий (§4.1, §6) |
| А4 граница периода | опоздавший `ReferralBind` — `sub` в казну; лаунчер не продаёт уходящий месяц в последние 10 минут (§4.1) |
| А5 срок прав | `rightsUntilPeriod`; проверка после выплаты; `Distribute` и без подписки; просроченный остаток — в казну, в том числе при новой покупке (§5.1, §5.6, §6) |
| А6 `T_MIN`, разрядность, пустой профиль | `T_MIN` проверяет `Receipt`; `muldiv`; при повторном развёртывании теряются и ключи, лаунчер добавляет их снова; заморозка — через ~30 лет (§2, §6) |
| Б1 ретроактивное размытие | «первым пришёл — первым записан» при приёме `ServedSigned` (§5.4) |
| Б2 разные условия у игр | условия наград общие для платформы, в `StoreRoot` → `SetFees` в игры; адреса пула в профиле нет, `Points` идут через корень (§2, §5.7) |
| Б3 голодание роя | `SERVED_STEP = 32 MiB`, отправка по завершении пака и не реже чем каждые 2 GiB (§5.2) |
| Б4 самопокупка и пул | граница курса записана, с поправкой на выкуп; `maxPlayPerPeriod` в пуле (§5.7) |
| В1 несколько устройств | слот — пара (раздающий, ключ устройства); `AddDeviceKey`/`RemoveDeviceKey` вместо перезаписи; отдельная транзакция `AddDeviceKey` для нового устройства (§3, §5.3) |
| В2 приватность | вариант А, решение владельца: отчёт отправляет только лаунчер покупателя, раздающий сообщает лишь `RewardTo { wallet }` (§5.2) |
| В3 сервер раздачи | обходит P и все GameSale (§6) |
| В4 сеть и main | `RewardTo` без слота отдачи; счётчики main ограничены размером своих загрузок; очередь в `state/`; без TON Center для внешних сообщений (§5.2, §8) |
| §1 состояние лаунчера | список правок — §8 спецификации |
