# Срез Observe iroh-blobs

Дата: 03.11.2026  
Этап: подготовка N3, без закрытия внешних сетевых ворот N0/N2/N6.

В vendored `iroh-blobs 0.104.0` уже есть протокол `Observe`, который возвращает `Bitfield` с размером объекта и диапазонами проверенных BLAKE3-чанков. DODGED подключил этот API к read-only `PackBlobStore`: для полного объекта возвращается complete bitfield, для частично записанного объекта — только диапазоны, прошедшие `PackStore::validate`; неподтверждённые байты не объявляются доступными.

Размеры намеренно разделены. `Observe` использует канонические `bao_tree::ChunkNum` по 1 KiB, как требует iroh-blobs, а `.obao` и транспортная проверка DODGED продолжают использовать группы 16 KiB. Это не меняет формат PackStore и не подменяет activity evidence.

Добавлен интеграционный тест `observe_reports_verified_partial_groups`: он создаёт pack из трёх групп, записывает только первую, получает bitfield через реальный iroh-blobs Router и проверяет размер, 16 проверенных 1-KiB чанков и отсутствие чанка следующей группы. Также сохранены тесты remote fetch и `.obao`.

`Observe` пока остаётся совместимостным слоем iroh-blobs. Планировщик DODGED по-прежнему выбирает pieces через собственный direct-only range scheduler: upstream bitfield ещё не связан с PEX/rarest-first и не используется как доказательство передачи. Это оставляет квоты, WAL, verified-only запись и атрибуцию под контролем DODGED.

Проверки после среза:

- `cargo check -p dodged-net --bins` — зелёный;
- `cargo test -p dodged-net --lib pack_blobs` — 3/3;
- `cargo fmt --all -- --check` — зелёный;
- `python -I tools/check_docs.py` — 128 документов, 1027 локальных ссылок, `original_spec=unchanged`.

Следующий отдельный срез может адаптировать `Observe` к availability-aware планировщику. До появления теста с несколькими реальными peers это не объявляется заменой собственного scheduler.
