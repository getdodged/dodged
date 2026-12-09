# Срез TON proof/accounting: привязка claim к policy

Дата: 03.11.2026  
Область: `ActivityRewardController`, Rust `dodged-ton`, contracts ABI.

В текущем ABI `ActivityClaimBatch` подписывался activity-ключом, но его opaque envelope не содержал проверяемой привязки к активной policy. Из-за этого подписанный payload мог быть подготовлен для другой версии параметров, пока оставался в допустимых пределах бюджета.

Добавлена bounded-привязка policy:

- `RewardPolicyBinding` хранит `policyHash` в отдельной cell-reference, поэтому `RewardPolicy` остаётся в пределах лимита обычной TON cell;
- `ActivityClaimBinding` переносит тот же hash в claim envelope через reference;
- `ConfigureRewardPolicy` отклоняет policy без ненулевого hash;
- `ActivityClaimBatch` принимает claim только при равенстве `envelope.binding.policyHash` и активного `policy.binding.policyHash`;
- Rust `ActivityClaimInput` и `ActivityClaim::validate` отклоняют нулевой policy hash до подписи;
- ABI-тест проверяет наличие binding cells и наличие on-chain проверки в исходнике.

Это связывает claim с версией политики и не объявляет opaque evidence самостоятельным доказательством физического трафика. Funding, mint, transfer и Rust↔TON cell/golden-vector parity по-прежнему остаются отдельными границами.

Проверки:

- `npm test --silent` в `contracts` — 37/37;
- code hash `ActivityRewardController`: `e221257e53287ee0ec9fe8889fc219f5f5c34c6483f853cbb0919187d41bd5cd`;
- `cargo test -p dodged-ton --quiet` — 14 passed/targets зелёные;
- `cargo fmt -p dodged-ton -- --check` — зелёный.

Следующая обязательная граница перед включением rewards — golden-vector parity для TON cell и отдельный sandbox-тест funding/reservation/settlement. Этот срез не включает реальный mint или payout.
