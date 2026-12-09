# Срез протокола подтверждения доставки

Дата: 2026-11-03

Это промежуточный срез, а не готовый платёжный ABI. В `dodged-net/src/delivery.rs` добавлены канонические типы управляющего протокола:

- `DeliveryOpen`, `DeliveryAccept`, `DeliveryCheckpoint`, `DeliveryClose`;
- нормализованный raw TON-адрес без передачи wallet key в net-role;
- bounded postcard encoding/decoding до 64 KiB;
- domain-separated SHA-256 для binding, checkpoint и `DeliverySummaryV1`;
- `CheckpointCursor`, который отклоняет откат cumulative bytes и конфликт повторного sequence;
- ограничение отчёта до 16 allocations и approved scope.

Проверки: `cargo test -p dodged-net --lib` — **46/46 зелёных**, `cargo test -p dodged-core` — **26/26 зелёных**; тесты проверяют round-trip, domain separation, монотонность checkpoint, лимиты summary и main-ledger дедупликацию.

Digest связывает локальный отчёт с будущим контрактным batch, но не доказывает независимую физическую передачу. Подпись activity-ключом, durable журнал main, TON adapter, funded NetworkGrant и реальный ctl stream ещё не подключены. Wallet key и отправка транзакций остаются за пределами net-role.
