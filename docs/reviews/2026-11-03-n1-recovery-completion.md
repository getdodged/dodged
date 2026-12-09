# N1: восстановление, ремонт и read-only PackStore

Дата: 03.11.2026

В `PackStore` добавлены две кодовые проверки N1:

- `validate_repairs_ten_corrupt_groups` портит по одному байту в десяти 16 KiB-группах, проверяет, что `validate` переводит sealed-пак в `Partial` и возвращает ровно десять повреждённых диапазонов, затем восстанавливает все группы и проверяет исходный корень;
- `resume_after_wal_reopen_five_cycles` пять раз имитирует обрыв после записи `.part` и WAL, открывает store заново и проверяет накопление verified bytes, затем докачивает последнюю группу и запечатывает объект.

Существующая проверка `writes_reopens_and_serves_readonly` подтверждает отсутствие второй копии при открытии sealed pack, а `impossible_reserve_fails_before_file_creation` проверяет отказ предвыделения до создания файлов. Реальный kill отдельного процесса и физический disk-full стенд остаются внешними проверками Windows.

Проверки:

- `cargo fmt -p dodged-net` — зелёный;
- `cargo test -p dodged-net --lib packstore --quiet` — 8/8;
- протокол, WAL-формат и read-only граница не менялись.
