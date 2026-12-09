# ABI-срез proof/reward: 2026-11-03

## Что добавлено

В `launcher/crates/dodged-ton/src/activity.rs` закреплена каноническая wire-модель для будущего reward-контроллера:

- `ActivityReceipt` с контекстом покупки, правом, эпохой, provider, уникальными байтами, очками по классам, sequence, commitment и activity-подписью;
- `RevenueShare` с идентичностью Receipt, payer, классом qualifying-платежа, фактической суммой комиссии и поколением policy;
- `ActivityClaim` и bounded `ActivityClaimBatch` для эпохального PLAY-пула;
- domain-separated SHA-256 digest для квитанции, RevenueShare и claim batch;
- явная little-endian сериализация с версией wire и обратным разбором;
- лимит `MAX_CLAIMS_PER_BATCH = 16` и проверки эпохи/sequence/срока/параметров бюджета.

Ключи wallet и отправка транзакций в этот слой не передаются. Сериализация является ABI-кандидатом, а не утверждением, что соответствующий TON-контракт уже развернут.

## Проверки

- `cargo test -p dodged-ton` — 3 теста crate и 1 интеграционный parity-тест зелёные;
- проверены round-trip для всех трёх wire-сущностей;
- проверены domain separation, изменение digest при смене sequence и отказ batch из 17 заявок.

## Границы

В срезе ещё нет Tolk-контракта reward-контроллера, проверки Ed25519 в TON, Rights/RevenueShare on-chain, финансирования PLAY, claim execution или доказательства физического трафика. Эти части остаются отдельным контрактным этапом; текущие типы предназначены для согласования ABI между main и будущим контрактом.
