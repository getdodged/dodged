# PackSwarmDownloader — промежуточный срез

Дата: 2026-11-03

Добавлен модуль `launcher/crates/dodged-net/src/pack_swarm.rs`. Он использует
`PackStore` как единственное локальное хранилище и `dodged/pack-range/1` как
direct-only транспорт:

- до шести параллельных диапазонов;
- один переиспользуемый iroh `Connection` на пира;
- порядок rarest-first через общий планировщик;
- повтор запроса после ошибки и общий `PeerHealth`;
- проверка BLAKE3 каждой группы 16 KiB по outboard манифеста до записи;
- resume через `PackStore::validate`, с повторной сверкой уже сохранённых групп с outboard и пропуском полностью подтверждённых частей;
- итоговый отчёт содержит пир, диапазон и число байт, принятых в этой сессии.
- `PackSwarmReport::delivery_observations` переводит уникальные проверенные
  группы в bounded IPC observations с generation/sequence; wallet и payout
  данные в этот отчёт не попадают.

Добавлены loopback-проверки: два провайдера, повторное использование direct
транспорта и докачка после заранее подтверждённой первой части.

`cargo test -p dodged-net --lib` после подключения `DeliveryCheckpoint` и
экспорта модуля: **44/44 зелёных**. Полный N3/N6 acceptance всё ещё открыт:
нет реального Observe/PEX bitfield, отмены дубликатов endgame, NAT-матрицы и
проверки нулевого payload через принудительный relay.
