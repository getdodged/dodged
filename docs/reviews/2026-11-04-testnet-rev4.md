# Testnet: семейство редакции 4.1 (04.11.2026)

Отчёт исполнителя. Норматив — [контракт игрока](../player-profile-spec.md), ABI и газ — [редакция 4.1](2026-11-04-contracts-rev4.md); образец — [выкат fixA](2026-11-04-testnet-fixA.md). Работа — в основном дереве, коммитов нет. Архив до правок — `.archive/2026-11-04-before-testnet-rev4.tar.gz`: `contracts/.deploy/testnet.deployment.json` и `contracts/scripts`, мнемоники в нём нет. Сеть — только testnet. Мнемонику деплойщика читал только `wallet()` в `_ton.mjs`. Лаунчер не запускался, `launcher/` не менялся, на Netcup не заходил. `npm test` в `contracts` до выката — 62 из 62.

## 1. Адреса

Записаны в `contracts/.deploy/testnet.deployment.json` (`family: rev4.1`, поле `rewardTerms`; семейство fixA — первым в `history`). `launcher/src-tauri/ton/testnet.json` не трогал: его обновит агент лаунчера или координатор.

| Что | Адрес (testnet) |
| --- | --- |
| StoreRoot, код `518e3090…` | `kQAKF4eMZqvL8QsXcu_2fQobuQqNrH0I4pC5t-UhAwFNrcLi` |
| P = GameSale(root, 0), код `ca7ff903…`, `subPrice` **0,5 TON** | `kQBltRR_i3c-EiDIrn4q_qlr-cSBBkOaY-gT4wqeDTSPRBnT` |
| GameSale 1 «DODGED Test», бесплатная | `kQB7ghQ-JOysRIhDf1xOi7w08DT5iZ6fPeB2EQzYetDPzznf` |
| GameSale 2 «DODGED Test Paid», 0,05 TON | `kQA_kJ3SxdJF3aa8aUcLC7cXapXNfbWHHXeRSkzW2bWOee9g` |
| UpdateRegistry, код `bf8dec2c…` не менялся, адрес прежний | `kQAJP4He8WAKxigCktNjw68t8JqxEMeukPY9neDO8H99y2bd` |
| PlayerProfile кошелька W, код `cd3e18d6…` (Receipt `d9216b31…`) | `kQDFtgq4-uHkwl8Nu5JDmiihdMPGhYz4ZSdtyW6uY-nJRH0Y` |
| Деплойщик (admin, moderator, treasury), `sellerPayout`, W | прежние, см. [rev3](2026-11-04-testnet-rev3-e2e.md) §1 |

- Обе игры одобрены с первым релизом `manifestHash = b7f796ed…18ba`.
- Индекс каталога не изменился: номера игр и цены прежние, адресов в нём нет. Поэтому поставлен прежний `catalogHash = bb945c51…de03`.
- Условия наград: `rewardBps = 5000`, `pointsPerTon = 20000`, `tMin = 0,001`, пула нет. Геттер `rewardTerms` у корня совпал. Копия в `Parties` у игр 0, 1 и 2 после `SetFees` тоже совпала: её разбирали из данных GameSale.

## 2. Транзакции и траты

Хеши транзакций кошелька-отправителя (первые 16 знаков).

| Время UTC | Кошелёк → куда | Что | Сумма, TON | Итог |
| --- | --- | --- | --- | --- |
| 06:48:30 | деплойщик → StoreRoot | развёртывание (`73d2d564…`) | 0,05 | активен |
| 06:48:46 | деплойщик → StoreRoot | `DeployPlatform 0,5` (`410cca08…`) | 0,2 | P развёрнута с первого раза |
| 06:49:04 | деплойщик → StoreRoot | `Approve` игры 1, цена 0 (`1889ea5a…`) | 0,2 | LISTED |
| 06:49:23 | деплойщик → StoreRoot | `Approve` игры 2, цена 0,05 (`11789013…`) | 0,2 | LISTED |
| 06:49:44 | деплойщик → StoreRoot | `SetCatalog bb945c51…` (`a7bf7584…`) | 0,05 | exit 0 |
| 06:51:34 | деплойщик → StoreRoot | `SetRewardTerms`, игры 0–2 (`a7d309fa…`) | 0,068 | exit 0, `SetFees` ×3 — exit 0 |
| 06:52:30 | W → P | `Purchase(Period 10)` (`8e68f0a4…`) | 0,5 | **408**: мало значения, отскок 0,4996 |
| 06:56:07 | W → P | `Purchase(Period 10)` повтор (`c7933d2b…`) | 0,8 | Receipt PAID (а) |
| 06:56:37 | W → профиль | `AddDeviceKey` (`8e1bde6b…`) | 0,05 | ключ в `deviceKeys` (б) |
| ≈06:57 | — → профиль | внешние `PlayedSigned` + 2 отказа | 0 | (в) |
| 06:57:50 | W → GameSale 2 | `Purchase(Access)` (`97a72604…`) | 0,55 | Receipt PAID (г) |
| ≈06:59 | — → профиль | внешние `ServedSigned`, `Distribute` (отказ) | 0 | (г, д) |

- **Первая покупка месяца упала с 408.** В скрипте было 0,5. Нужно не меньше цены остатка месяца (0,379) + `PURCHASE_GAS` 0,35, то есть около 0,73. В скрипте поставлено 0,8, для `Access` — 0,55, как в прошлый раз. Отскок обошёлся W в 0,0009.
- **Балансы.** Деплойщик: 1,7411 → 3,5522. В 06:47:50, до выката, на него пришли 2 TON с `EQCSES0T…`; это пополнение не моё. Без него деплойщик потратил **0,1888**, в том числе сюда вошли поступления казне от покупок. W: 1,1630 → 0,6680, то есть **−0,4950**; из них 0,3223 лежат на профиле самого W. Вместе ушло **≈ 0,684 TON** при бюджете 1,5. Остальное на контрактах: StoreRoot 0,05, P и игры примерно по 0,0546, квитанции; продавец получил +0,04.

## 3. Проверки на сети

`node scripts/profile-testnet.mjs terms 5000 20000 0.001` — 5 из 5. `node scripts/profile-testnet.mjs check` — **10 из 10**. W открывается из DPAPI-хранилища стенда `%TEMP%\dodged-e2e-wallet` только в памяти. Ключ устройства — одноразовый, `77730e56…`.

| | Проверка | Результат |
| --- | --- | --- |
| а | `Purchase(Period 10)` у P | Receipt `kQB-SSf2…` PAID. На профиле `month = {period 10, subPaid}`, доля подписки 0,302814: она в окне 80 % цены остатка месяца 0,302796…0,302815. С комиссии 10 % (0,0379 ≥ `tMin`) выданы права: `rights 757`, `rewardBalance 0,018926` |
| б | `AddDeviceKey` от W | ключ в `deviceKeys` |
| в | `PlayedSigned` за игру 1 | `games = [1]`; принятая отметка стоила профилю 0,0008 |
| в | повтор той же отметки (439) | не принят, баланс и последняя транзакция профиля не изменились |
| в | отметка чужим ключом (401) | не принята (tonhub — 500), профиль не изменился |
| г | `Purchase(Access)` игры 2 | PAID; права 757 → 857 (+100 = 0,005 × 20000), `rewardBalance` +0,0025 (50 % комиссии), права до периода 12 |
| г | `ServedSigned`, provider — подкошелёк деплойщика `0QBfTkk-…`, `mib = 64` | слот `{mib 64, pts 64, gram 0,000100064}`; `owed` 0 → 0,000100064; права 857 → 793, `rewardBalance` 0,019826 (0,0016 − `SERVED_FEE` 0,0015 = доля в слоте) |
| д | `Distribute` сейчас (440) | не принят (tonhub — 500), профиль не изменился (0,322301) |
| е | балансы P, GameSale 2, StoreRoot | P 0,054597082 → 0,054597035, GameSale 2 0,054597103 → 0,054597020, StoreRoot 0,05 → 0,05. Разница −47 и −83 нанотон — это плата за хранение за несколько минут. Допуск — 1000 нанотон, как в fixA. На пересылки и выплаты покупок контракты не тратились |

Коды отказов внешних сообщений сеть не возвращает. Здесь указаны коды, которые ожидаются по правилам §8а. Проверяется только то, что сообщение не принято: баланс и `lastTransaction` профиля не изменились.

## 4. Отложено: закрытие месяца 10

Проверить закрытие можно только после конца периода 10: **с 27.11.2026 00:00 UTC**. Команда (из `contracts`, ключ W не нужен — только его адрес):

```text
node scripts/profile-testnet.mjs close
```

До конца периода команда печатает, когда закончится месяц, и выходит с кодом 2. После конца она отправляет внешнее `Distribute` и печатает профиль, месяц, права, GameSale 1 и раздающего до и после. Ожидается:
- месяц 10 закрыт;
- игре 1 пришёл `SubShare` на 0,3028 − `CLOSE_FEE` 0,012 ≈ 0,291, и GameSale 1 сразу переслала его продавцу `0QBfTkk-…`;
- раздающему (тот же подкошелёк) — `RewardShare` на 0,0001;
- `Points` 0,003 ушли корню и, раз пула нет, в казну;
- права (793, 0,0198) остаются до периода 12.

## 5. Баланс строк

Против архива, `git diff --no-index --numstat`.

| Файл | + | − |
| --- | ---: | ---: |
| `contracts/scripts/deploy-testnet.mjs` (`family: rev4.1`) | 1 | 1 |
| `contracts/scripts/profile-testnet.mjs` (новый: `terms`, `check`, `close`; W из DPAPI стенда) | 191 | 0 |
| Документы: `mvp-contracts.md`, `monetization-subscriptions.md`, `README.md` (статус и адреса) | 4 | 4 |

Новый скрипт понадобился потому, что в `flows-testnet.mjs` все роли играет деплойщик. Подписи от W, `SetRewardTerms` и закрытие месяца там не выразить без переписывания. Манифест `.deploy` перезаписан данными. Переводы строк сохранены: в документах CRLF, правки сделаны байтами.

## 6. Что дальше

- `launcher/src-tauri/ton/testnet.json`: StoreRoot `kQAKF4eM…` и коды из `contracts/build`, а также векторы (`export-vectors.mjs`, `export-read-vectors.mjs`) — у агента лаунчера или координатора.
- Закрытие месяца — §4, после 27.11.2026.
