# Граница фондирования и резерва пула активности — 3 ноября 2026 года

В `dodged-ton` добавлен локальный учёт общего PLAY-пула: `ActivityFunding`,
`ActivityPayout` и `ActivityPoolLedger`. Это bounded boundary между main и будущим
TON-адаптером. Он проверяет эпоху, поколение policy, монотонный query/nonce,
переполнение и доступный остаток пула. Повторный funding с тем же query и digest
идемпотентен; изменённый payload с тем же query отклоняется.

Ledger разделяет `funded`, `reserved` и `paid`. Резерв создаётся до внешнего
перевода, затем адаптер может атомарно принять `commit` или вернуть `release`.
Модуль не содержит wallet key, не отправляет TON-сообщения и не утверждает, что
PLAY действительно профинансирован.

В Tolk-контроллер добавлены:

- `FundRewardPool` (opcode `0x47500206`) с epoch/policy/query/amount;
- bounded поля `fundedPlay`, `reservedPlay`, `paidPlay`, `lastFundingQuery`;
- вложенная `ActivityClaimAmounts` с `requestedPlay` и `totalWork`, чтобы envelope
  оставался в пределах 1023 бит;
- проверка доступного остатка перед резервом claim и getter `rewardPoolAvailable()`.

Контракт по-прежнему выключен до явного `EnableRewards`; funding здесь является
типизированной accounting-границей, а не mint/payout. Реальный jetton adapter,
Rust↔TON cell/TL-B parity, подпись cell hash и sandbox-трассы остаются отдельными
работами перед включением средств.

Проверки:

- `cargo fmt --all`;
- `cargo test -p dodged-ton --quiet`: 12 тестов модуля/среза и существующие
  parity/reads тесты зелёные;
- `npm test` в `contracts`: **36/36**;
- ABI regression tests подтверждают opcode, bounded storage и вложенный amounts cell.

