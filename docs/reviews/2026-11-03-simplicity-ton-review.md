# Проверка упрощения TON-границы

Дата: 03.11.2026

Проверен `dodged-ton` и disabled-by-default reward controller. В ABI сохранены policy hash, привязка claim к активной политике, nonce/digest replay-защита, bounded batch, а funding и payout остаются typed accounting-границей и не включают mint/transfer.

Удалён однофункциональный приватный trait `ActivityAddressEncoding`, который дублировал кодирование адреса в `activity_funding.rs`. Вызовы используют общий encoder `ActivityAddress`; wire-формат и публичная граница не меняются.

Проверки: `cargo fmt -p dodged-ton -- --check`; `cargo test -p dodged-ton --quiet` — 14 тестов crate, parity и reads проверки зелёные. Более крупные удаления (typed settlement или изменение opaque claim payload) отклонены: они затрагивают replay и policy boundary.

Mint/transfer и Rust↔TON cell parity остаются отдельным ABI-gate.
