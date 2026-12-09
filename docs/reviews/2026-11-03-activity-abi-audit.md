# Независимый аудит ActivityRewardController и ABI активности

Дата: 3 ноября 2026 года.

Проверены `contracts/src/activity-reward-controller.tolk`, сгенерированный
`contracts/build/ActivityRewardController.json` и типы
`launcher/crates/dodged-ton/src/activity.rs`.

## Результат

Скелет компилируется, opcode и состав полей сообщений зафиксированы, а
состояние наград выключено до явного `EnableRewards`. Контракт не выпускает
PLAY, не отправляет GRAM и не расходует claim: это безопасная граница ABI, а
не готовая денежная реализация.

Проверки:

- `npm test` в `contracts`: 34/34;
- `cargo test -p dodged-ton`: 3 unit, 1 parity и 1 reads тест успешно;
- Tolk 1.5.0 code hash `e8fe709899b2e5c1f01495e4c4f01b8a1f3959a4a48ba927e7abc31925e382da`.

## Найденные границы

1. `RevenueShare` сейчас защищён одним глобальным `lastRevenueQuery`. Это
   требует строго возрастающих query id от всех квитанций и не реализует
   описанный в `network-activity-pool.md` ключ `(receiptAddress, queryId)`.
   До включения казны нужно выбрать один из двух вариантов: канонический
   глобальный sequence Treasury или bounded dictionary последних query id по
   адресу квитанции. Текущая реализация не должна объявляться идемпотентной
   для нескольких независимых Receipt-контрактов.
2. `ActivityClaimBatch.claims` намеренно является opaque cell. Контракт
   проверяет только `count`, epoch, beneficiary, expiry, nonce и подпись
   payload; он не разбирает строки `ActivityClaim`, не проверяет их epoch,
   beneficiary и сумму work. Это соответствует статусу skeleton, но не
   допускает funding или выплату.
3. Rust ABI подписывает domain-separated canonical bytes, тогда как Tolk
   проверяет hash переданной TON cell. Полной Ed25519/canonical-byte parity
   нет. Любая попытка включить `SubmitActivity` или claim до отдельного
   векторного теста может отвергать корректные квитанции или принимать другой
   envelope.
4. `SubmitActivity` хранит только последний глобальный sequence. Проверки
   связи с `RevenueShare`, Rights, payer и фактическим расходом quota ещё нет;
   `evidenceDigest` остаётся commitment и не является независимым доказательством
   физической передачи.

Эти пункты оставлены как явные блокеры следующего контрактного среза. В этот
аудит не включались funding PLAY, jetton wallet, keeper, epoch finalization и
проверка TON Sandbox: они требуют отдельной спецификации и трасс.

