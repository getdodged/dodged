# Сборщик ActivityReceipt — 3 ноября 2026 года

В `dodged-ton` добавлен переиспользуемый builder канонической
`ActivityReceipt`. Он принимает публичный итог принятого ledger: количество
уникальных проверенных байт, points по классам, sequence и `evidence_digest`
v2, а также контекст payment/policy (игра, Receipt, payer, epoch, manifest и
provider).

Builder проверяет ненулевой Rights generation, срок действия, sequence,
уникальный объём и work. Подпись проходит через узкий trait
`ActivityReceiptSigner`: main передаёт digest адаптеру ключа, а net и UI не
получают секретный материал. В wire-типе добавлены `signing_bytes` и
`signing_digest`; они обнуляют поле подписи перед хешированием и устраняют
циклическую конструкцию `hash(signature)`.

Builder не отправляет сообщения TON, не хранит wallet key, не создаёт funding и
не включает выплаты. Tolk ABI отделяет unsigned receipt cell от signature без
циклического `hash(signature)`, но локальный Rust digest ещё не является TON
cell hash. Main должен сам преобразовать
`DeliveryLedger::beneficiary_totals()`/`evidence_digest()` в публичный
`ActivityLedgerSummary`, после чего отдельный адаптер может подготовить draft.
До появления Rust↔TON cell parity adapter и golden vector результат нельзя
считать готовой onchain-квитанцией.

Проверки: `cargo fmt --all -- --check`; `cargo test -p dodged-ton --quiet` —
5 unit-тестов, parity и reads проходят.
