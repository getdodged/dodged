# TON integration slice 2: локальная проверка Activity proof/claim

Дата: 03.11.2026

## Цель

Добавлен небольшой локальный preflight слой для `dodged-ton`. Он проверяет
канонически декодированные `ActivityReceipt` и `ActivityClaimBatch` до передачи
их будущему TON-адаптеру. Срез не включает RPC, liteserver/fullnode, отправку
сообщений или реальные mainnet proof.

## Что изменилось

- В `dodged-ton` добавлен прямой `ed25519-dalek 2.2` verifier для
  domain-separated unsigned digest квитанции и claim.
- `ActivityReceipt::validate` теперь отвергает нулевые `queryId`,
  `rightsGeneration` и `epochId`; `verify_signature` проверяет ключ и
  подпись; `validate_signed` связывает decoded receipt с ожидаемыми
  `signerPubkey` и `signerGeneration` активной policy.
- `ActivityClaim::validate` теперь отвергает нулевые `epochId`, `nonce` и
  `signerGeneration`; `validate_signed` проверяет подпись и active signer.
- `ActivityClaimBatch::validate_signed` проверяет единые policy/evidence/budget
  поля, возрастающие `sequence`/`nonce` и канонический порядок beneficiary.
  Поэтому повтор, перестановка, подмена policy/evidence и подпись другим
  activity-ключом отбрасываются до стадии адаптера.
- Добавлены три bounded integration-теста в
  `launcher/crates/dodged-ton/tests/activity_validation.rs`.

Секретный wallet key не входит в API verifier. Локальный digest остаётся
SHA-256 wire preimage; он намеренно не объявляется TON cell hash. Финальная
проверка контракта, funding, mint/transfer и payout по-прежнему выключены
(`enabled=false`).

## Проверка

Команды:

```text
cargo fmt -p dodged-ton -- --check
cargo test -p dodged-ton
```

Результат `cargo test -p dodged-ton`: **19 passed, 0 failed** — 14 unit
тестов, 3 новых `activity_validation`, 1 address parity и 1 storage-read
parity. Rust workspace и контракты не требуют внешнего TON узла для этого
среза.

## Открытые границы

Этот слой доказывает только целостность локального wire-пакета и подпись
зарегистрированным activity-ключом. Он не доказывает физический трафик,
независимость provider и payer, полноту локального delivery journal или
актуальность TON-состояния. До включения наград остаются Rust↔Tolk TL-B/cell
golden vectors, proof-checked reader, bounded funding adapter и отдельная
экономическая фиксация policy.
