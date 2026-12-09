# Промежуточный срез N6: диапазонные обновления и безопасный wire decode

Дата: 03.11.2026

Это не закрывающий отчёт N6. Аппаратная NAT-матрица и синтетика 64 ГБ требуют отдельного стенда; здесь добавлены модели и ограничения, которые можно проверить без сети.

## Реализовано

- `OutboardRequest` ограничивает количество диапазонов, проверяет сортировку, неперекрытие, границы объекта и выравнивание по 16 KiB.
- `OutboardResponse` ограничивает число group proofs перед выделением буферов.
- `PartialUpdate` связывает base/new generation с изменёнными диапазонами.
- `changed_ranges` строит компактные диапазоны по двум картам 16 KiB group hashes.
- `decode_ctl`, `decode_whoami` и `decode_ipc` имеют жёсткие пределы размера; whoami дополнительно проверяет подпись.
- Fuzz-style deterministic test прогоняет 32×2048 произвольных байт через все три декодера и подтверждает отсутствие panic.

## Проверки

- `outboard_request_rejects_unaligned_overlap_and_oversize`.
- `changed_ranges_merge_adjacent_groups_and_keep_tail_size`.
- `partial_update_validates_generation_and_ranges`.
- `whoami_and_ctl_decoders_are_bounded_and_signature_checked`.
- `arbitrary_bytes_never_panic_all_decoders`.
- Общий `cargo test -p dodged-net --lib`: 31 тест, 31 зелёный.

## Что остаётся

- Подключить `OutboardRequest` к ctl ALPN и реальному PackStore partial import.
- Выполнить обновление пака 4 ГБ с изменённой текстурой и проверить объём докачки.
- Провести NAT/IPv6/UDP-block матрицу и синтетику 64 ГБ с перезапуском.
