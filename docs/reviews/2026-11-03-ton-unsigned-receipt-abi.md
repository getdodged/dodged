# ABI unsigned ActivityReceipt — 3 ноября 2026 года

В `ActivityRewardController` граница подписи отделена от внешней ячейки
квитанции. `ActivityReceiptUnsigned` содержит context/object/work и
`signerPubkey`, а `ActivityReceipt` добавляет подпись отдельным полем.
Контракт проверяет `isSignatureValid(receipt.unsigned.hash(), signature,
signerPubkey)`. Поэтому хеш больше не зависит от самой подписи и не образует
циклическую конструкцию.

Rust-сборщик уже подписывает отдельный unsigned preimage через
`ActivityReceipt::signing_bytes()` и `signing_digest()`. Это сохраняет
локальный канонический wire-формат и не передаёт секретный ключ в `net` или UI.

Полный Rust↔TON parity ещё не объявлен: Rust digest сейчас является
domain-separated SHA-256 над локальными каноническими байтами, а Tolk verifier
использует hash unsigned TON cell. Кроме того, TON `address` и локальный
`ActivityAddress` имеют разные TL-B-представления. Нельзя считать результат
builder готовой onchain-квитанцией, пока не появятся единый TL-B builder и
golden vector в Sandbox.

Проверка: `npm run build` в `contracts` проходит; новый code hash
`aed6d52b70dac0afb3afaf8a4f050e54269179f430197cda9cbe8da22abe52fa`.
Funding, mint, payout и `EnableRewards` не включены.
