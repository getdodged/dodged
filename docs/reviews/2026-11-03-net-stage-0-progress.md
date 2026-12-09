# Прогресс N0: стенд iroh

Дата: 03.11.2026

Это промежуточная запись, а не закрывающий отчёт N0. Этап не переводится дальше, пока не закрыты диск, FSStore, AppContainer, запрет relay для payload и LAN со вторым ПК.

## Что добавлено

- В workspace `launcher` добавлен crate `dodged-net`.
- Зафиксированы зависимости `iroh = 1.4.1`, `iroh-blobs = 0.104.0`, `bao-tree = 0.17.0`.
- Добавлен независимый `blake3_parity`: корень после импорта в `MemStore` сравнивается с обычным `blake3::hash` для 0, 1, 1024, 16 KiB−1, 16 KiB, 16 KiB+1, 1 MiB+7 и отдельного 64 MiB.
- Добавлен direct-path smoke: два локальных endpoint без relay, проверяются `Connection::paths()`, `Path::is_ip()`, `Path::is_relay()` и событие `Connection::path_events()` при закрытии.
- Добавлен CLI `n0_loopback` для передачи одного blob через `iroh-blobs::BlobsProtocol` между двумя `MemStore`.
- Добавлен smoke исходящего соединения автора: автор открывает direct-only connection, получатель принимает payload; отдельный тест `author_outgoing_iroh_blobs_reverse_get` проверяет полноценный iroh-blobs reverse Get.
- Добавлен первый рабочий `SwarmDownloader`: известные прямые peers, диапазоны по 1 MiB, параллельные задачи до 6, retry на другой peer, пропуск уже имеющихся диапазонов, проверка выбранного direct-only пути перед payload, watcher `path_events` на время передачи и сериализуемый transport-отчёт по каждому проверенному диапазону для будущей атрибуции.
- Добавлен CLI `n0_disk_read`: `FsStore` с `InlineOptions::NO_INLINE` сравнивается с raw-файлом и `MemStore`, включая последовательное и позиционное чтение 16 KiB-группами.

## Воспроизводимые запуски

Команды выполняются из `store/launcher`:

```powershell
cargo test -p dodged-net --lib
$env:DODGED_N0_BYTES='1048576'; cargo run -p dodged-net --bin n0_loopback
$env:DODGED_N0_BYTES='67108864'; cargo run -p dodged-net --bin n0_loopback
$env:DODGED_N0_BYTES='1073741824'; cargo run -p dodged-net --bin n0_loopback
```

Результаты на текущем ПК:

| Объём | Время | Скорость |
| ---: | ---: | ---: |
| 1 MiB | 18 мс | 55.56 MiB/s |
| 64 MiB | 582 мс | 109.97 MiB/s |
| 1 GiB | 9.202 с | 111.28 MiB/s |

`cargo test -p dodged-net --lib`: 4 теста, 4 зелёных. Эти цифры не являются LAN-целью N0: передача выполнена внутри одного ПК, CPU отдельно не профилировался.

После добавления swarm scheduler: `cargo test -p dodged-net --lib` — 10 тестов, 10 зелёных. Тест `split_download_uses_multiple_direct_providers` поднимает два источника, заранее загружает первый диапазон в получатель, затем докачивает оставшиеся диапазоны с двух прямых peers и проверяет полный корневой blob и per-piece transport report. Тест `failed_provider_retries_next_direct_peer` закрывает первый источник перед загрузкой и проверяет переход на второй. Тест `persisted_partial_resume_after_store_restart` закрывает и заново открывает `FsStore`, сохраняет статус `Partial` и докачивает blob после перезапуска хранилища. Тест `transport_report_roundtrips_for_ipc_boundary` проверяет postcard-сериализацию отчёта. Тест `verified_bytes_use_blake3_chunks_and_piece_bounds` проверяет расчёт evidence на границах 1 KiB chunk и 1 MiB piece. Тест `author_outgoing_iroh_blobs_reverse_get` проверяет настоящий reverse Get: blob находится у автора, автор открывает исходящее соединение, а получатель выполняет `execute_get` на принятом соединении. Пулы соединений переиспользуют один direct-only `Connection` на peer; таймаут подключения — 10 с, общий wall-clock deadline передачи диапазона — 15 с.

`verified_bytes` в отчёте вычисляются из фактических iroh `ChunkNum` по 1 KiB, а не из служебных QUIC/bao-байт; логический piece остаётся 1 MiB.

## Первый результат по диску

Команда: `$env:DODGED_N0_BYTES='16777216'; $env:DODGED_N0_REPEATS='5'; cargo run -p dodged-net --bin n0_disk_read`.

| Источник | Режим | Повторы | Медиана | P95 | Скорость по реально прочитанным байтам |
| --- | --- | ---: | ---: | ---: | ---: |
| raw-файл | sequential | 5 | 4 мс | 4 мс | 3723.61 MiB/s |
| MemStore | sequential | 5 | 18 мс | 20 мс | 876.85 MiB/s |
| FsStore | sequential | 5 | 2358 мс | 2431 мс | 6.79 MiB/s |
| raw-файл | random 16 KiB | 5 | <1 мс | <1 мс | измерение ограничено точностью таймера |
| MemStore | random 16 KiB | 5 | <1 мс | <1 мс | измерение ограничено точностью таймера |
| FsStore | random 16 KiB | 5 | 33 мс | 35 мс | 7.87 MiB/s |

Это воспроизводит существенный разрыв FsStore с MemStore на данном Windows-ПК, но ещё не является окончательным решением о PackStore: нужны 64 MiB/1 GiB, warm/cold-ish перезапуски, CPU/RSS и end-to-end проверка через provider. Benchmark не смешивает import/hash со временем чтения и сверяет BLAKE3 всех прочитанных байтов.

`iroh-blobs 0.104.0` в собственном README помечен как не готовый production-quality. Поэтому стенд фиксирует поведение закреплённой версии и не объявляет её базой production без собственного PackStore и повторной проверки.

Дополнительный прогон на 64 MiB (`DODGED_N0_REPEATS=3`) дал: raw-file sequential 3553.19 MiB/s (18 ms), MemStore 684.08 MiB/s (93 ms), FsStore 6.05 MiB/s (10578 ms); random-16KiB — 1341.99, 242.02 и 6.10 MiB/s соответственно. Это усиливает сигнал в пользу собственного позиционного PackStore, но не заменяет kill/resume и CPU/RSS-профилирование.

Три release-прогона 1 GiB через `tools/measure_n0_release.ps1` (`cargo build --release -p dodged-net --bin n0_loopback`) дали 318.41–322.56 MiB/s (2.67–2.71 Gbit/s), wall 3.175–3.216 с, CPU 7.750–7.969 с, 2.410–2.504 условных ядра, 0.902–0.928 ядра на 1 Gbit/s и максимум RSS 2025.3–2041.1 MiB; все завершились с exit 0. Нормированный критерий N0 ≤1 ядра на 1 Gbit/s на этом loopback-профиле выполнен; результат относится к двум MemStore и не заменяет LAN-профиль.


## Что остаётся до закрытия N0

1. Release CPU/RSS baseline 1 GiB снят тремя повторами: 0.902–0.928 ядра на 1 Gbit/s и 2025.3–2041.1 MiB RSS; повторить профиль для disk/provider после появления PackStore, потому что текущий baseline относится к двум MemStore.
2. Расширить disk benchmark до 1 GiB, warm/cold-ish запусков и CPU/RSS; затем воспроизвести kill/resume отдельным child-процессом с жёстким завершением. Текущий тест покрывает корректное закрытие/reopen `FsStore`, но не жёсткое завершение процесса.
3. Зафиксировать Windows AppContainer: UDP/QUIC разрешены, запись остаётся в разрешённой папке. Сейчас package identity/AppX manifest отсутствуют, поэтому проверка остаётся manual/unverified до N5. `CheckNetIsolation.exe LoopbackExempt -s` выполнен: список исключений пуст, это не заменяет запуск упакованной роли.
4. Доказать enforcement direct-only на уровне отправки payload: одного наблюдения `is_relay` недостаточно; при relay-пути передача должна быть отклонена или остановлена до отправки. Текущий hard barrier — отдельный endpoint с `RelayMode::Disabled`, `clear_relay_transports()` и `clear_address_lookup()`; совмещение relay-сигналинга и строгого direct-only payload на одном endpoint не доказано.
5. Повторить 1 GiB и 4-source тест по LAN со вторым ПК; отдельно GSO on/off, если стенд доступен.
6. Reverse Get для закрытого baseline endpoint и отсутствие relay-транспорта проверены тестом `author_outgoing_iroh_blobs_reverse_get`; остаётся LAN/NAT acceptance-проверка нулевой передачи через relay.

До выполнения этих пунктов N1 не начинать и закрывающий файл `*-net-stage-0.md` не создавать.
