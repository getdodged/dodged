# Срез reverse Get и таймера прогресса

Дата: 3 ноября 2026 г.

## Что добавлено

В `launcher/crates/dodged-net/src/reverse_get.rs` добавлен переиспользуемый
срез для сценария SeedOffer:

- `ReverseGetOffer` ограничивает предложение одним хешем и размером объекта;
- `open_reverse_get_provider` открывает исходящее соединение автора к узлу,
  который будет получать объект;
- `ReverseGetProvider` запускает штатный `iroh-blobs` provider на этом
  исходящем соединении и закрывает его при выборе relay или другого не-IP пути;
- `receive_reverse_get` выполняет обычный `execute_get` на принятом соединении
  и проверяет, что полный blob появился в локальном store.

Таким образом, автор не делает удалённый Push: он инициирует QUIC-соединение,
а получатель принимает решение о Get на двунаправленном соединении.

## Таймер прогресса

`fetch_range_with_progress_timeout` добавлен в `pack_transport`. Для заголовка
и payload используется окно 15 секунд без байтов. Каждый успешно прочитанный
фрагмент сбрасывает окно; зависший stream освобождает соединение с ошибкой.
Старый `fetch_range` использует это окно по умолчанию. Для upstream
`iroh-blobs::execute_get` progress callback в версии 0.104.0 не экспортирован,
поэтому в swarm остаётся отдельный общий deadline.

## Проверки

- новый тест `author_outgoing_connection_receiver_executes_get` проверяет
  исходящее направление автора и полный blob;
- существующий тест `author_outgoing_iroh_blobs_reverse_get` сохранён;
- тест `range_progress_timeout_rejects_stalled_stream` проверяет зависший
  range stream;
- форматирование выполняется через `cargo fmt --all`.

Тесты loopback подтверждают только локальный direct-only baseline. Проверки
closed↔closed NAT, LAN и отсутствие payload на relay требуют внешнего стенда и
в этом отчёте намеренно не объявляются выполненными.
