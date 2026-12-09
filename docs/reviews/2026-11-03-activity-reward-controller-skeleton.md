# Скелет reward-контроллера активности: 3 ноября 2026

Добавлен отдельный Tolk-контракт `ActivityRewardController` и запись в
`contracts/contracts.config.json`. Контракт пока является только границей ABI
и replay: он не выпускает PLAY, не платит GRAM и не отправляет claim.

## Что реализовано

- Канонические opcode-сообщения `RevenueShare` (0x47500200),
  `SubmitActivity` / `ActivityReceipt` (0x47500201) и bounded
  `ActivityClaimBatch` (0x47500202).
- Контекст, объект и work квитанции лежат в отдельных ячейках. Квитанция
  содержит activity public key и подпись; проверяются epoch, expiry, поколение
  подписанта, уникальные байты и монотонный sequence.
- `RevenueShare` принимается только от настроенной казны, для текущего
  поколения policy и со строго возрастающим query id. Голый перевод не создаёт
  права.
- Для claim проверяется граница `1 <= K <= 16`, текущая эпоха, expiry,
  beneficiary, строго возрастающий replay nonce и подпись bounded payload.
- Policy хранит activity key, generation, окно эпохи, PLAY budget, floor
  denominator и per-work cap. Увеличить generation может только admin.
- Состояние остаётся `enabled=false`, пока admin явно не отправит
  `EnableRewards`. Funding, mint и исполнение claim в этом skeleton отсутствуют.

## Проверки

- `npm run build` в `contracts`: успешно; code hash
  `e8fe709899b2e5c1f01495e4c4f01b8a1f3959a4a48ba927e7abc31925e382da`.
- `npm test` в `contracts`: 34/34 теста успешно, включая существующие
  контракты.

## Ограничения и следующий этап

Это не mainnet-ready контракт. Нет проверенной Ed25519/TON sandbox-трассы,
canonical-byte parity с `dodged-ton`, Rights/Treasury-адаптера,
финализации эпохи и timeout шардов, funding PLAY jetton или фактической выплаты.
`ActivityClaimBatch.claims` пока bounded opaque cell; разбор каждой строки и
parity с Rust wire ABI нужно согласовать до включения средств. В production
контракт включать нельзя.
