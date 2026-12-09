# Укрепление ABI ActivityRewardController

Дата: 3 ноября 2026 года.

После независимого аудита в `contracts/src/activity-reward-controller.tolk`
внесены два ограниченных изменения. Выплаты PLAY и переводы GRAM по-прежнему
отсутствуют, а `enabled` остаётся выключенным до явного административного
включения.

## Replay RevenueShare

Глобальный `lastRevenueQuery` заменён bounded-состоянием из четырёх страниц по
два слота. Каждый слот хранит `(receiptAddress, queryId)`. Повтор того же
`queryId` для того же Receipt принимается идемпотентно, меньший query отклоняется,
а новый Receipt занимает свободный слот. После восьми Receipt контракт
останавливает событие кодом `453`; это безопасная граница скелета, а не попытка
изобразить неограниченный словарь.

## Envelope claim

`ActivityClaimBatch.claims` теперь является типизированной ячейкой
`ActivityClaimEnvelope`. Контракт проверяет версию, эпоху, beneficiary, число
строк, ненулевой `totalWork`, диапазоны sequence/nonce, hash вложенного payload
и ограничение размера дерева (`K <= 16`, до 64 ячеек и 64 KiB данных). Сам
payload отдельных claim-строк остаётся opaque до отдельного TL-B/cell parity
вектора; поэтому этот срез не включает funding, mint или выплату.

## Проверки

- `npm run build` в `contracts`: Tolk 1.5.0, новый code hash
  `2d8680b868230310f1353ffeae21ca42a88504477d6d6571d8c33401c6433974`;
- `npm test`: запускается после сборки и проверяет все существующие контрактные
  тесты;
- Rust canonical bytes и TON cell hash пока не объявляются взаимозаменяемыми:
  для этого нужен отдельный builder и фиксированный parity vector в Sandbox.

Следующий денежный срез должен добавить такой вектор, проверку связи
`RevenueShare` с Rights и безопасный funding adapter. До этого контроллер
остаётся ABI-кандидатом.
