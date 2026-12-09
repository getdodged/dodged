# Сборщик epoch ActivityClaim — 3 ноября 2026 года

В `dodged-ton` добавлен детерминированный builder `ActivityClaim` и
`ActivityClaimBatch`. Он принимает immutable snapshot work по beneficiary,
бюджет PLAY эпохи, floor denominator, cap на единицу work, policy/evidence
digest, sequence/nonce и expiry.

Формула расчёта:

```text
raw = floor(playBudget * work / max(totalWork, floorDenominator))
claim = min(raw, perWorkCap * work)
```

Умножения используют checked arithmetic. Batch сортируется по beneficiary,
не принимает повторные адреса, смешанные эпохи и больше 16 строк. Подпись
проходит через `ActivityClaimSigner`; ключ остаётся в main, а builder не
отправляет сообщения и не выполняет mint/payout.

Проверки: `cargo fmt --all -- --check`; `cargo test -p dodged-ton --quiet`
— 9 unit-тестов, parity и reads зелёные. Покрыты пропорциональное деление,
floor, cap, expiry, overflow и bounded batch.
