# Укрепление activity accounting и replay

Дата: 03.11.2026  
Область: `dodged-ton`, Tolk `ActivityRewardController`

## Изменения

- `ActivityFunding` и `ActivityPayout` получили bounded-декодирование собственных canonical bytes. Декодер проверяет domain/version, длину, адрес и денежные границы до создания объекта.
- `ActivityPoolLedger` теперь идемпотентно принимает повтор того же payout nonce и digest; повтор с изменённым payload отклоняется.
- Добавлены typed `commit_claim` и `release_claim`. Они проверяют epoch/policy, монотонный settlement nonce, наличие резерва и безопасную арифметику; повтор того же settlement не списывает резерв повторно.
- В Tolk replay для `RevenueShare` хранит digest события рядом с `(receiptAddress, queryId)`. Одинаковая доставка того же тела идемпотентна, тот же query с другим телом отклоняется.
- `FundRewardPool` получил такую же идемпотентность по hash входного тела. Повтор с изменённой суммой при том же query отклоняется.
- Accounting вынесен в `RewardAccounting`-cell, чтобы storage-контракт оставался в лимите обычной TON cell; добавлены `CommitRewardPool` и `ReleaseRewardPool`. Эти сообщения меняют только bounded accounting и не переводят GRAM/jetton.

## Проверки

- `cargo test -p dodged-ton --quiet` — 14 unit-тестов, parity/reads прошли.
- `npm test --silent` в `store/contracts` — 36/36.
- Tolk 1.5.0 собрал `ActivityRewardController`; новый code hash: `0c25aaee07f1ff58a66bcd54415b0de1ed445b93ca5b8b4cd02f8a7d9bfb7f3c`.

Граница остаётся disabled-by-default: код не содержит mint, wallet key, RPC или автоматический payout. Фактический трафик по-прежнему не выводится из одного digest; это accounting/replay слой для будущего явно включаемого адаптера.
