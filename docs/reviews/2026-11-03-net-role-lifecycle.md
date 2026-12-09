# Жизненный цикл загрузки net-role и bootstrap-адреса

Дата: 03.11.2026  
Срез: сетевой worker `dodged-net`

## Изменения

В `net_role` завершён bounded lifecycle для сетевой загрузки:

- при перезапуске роли и при `Shutdown` активные загрузки получают `DownloadFailed`, а их задачи отменяются;
- `CancelDownload` возвращает ошибку для неизвестного request id и отправляет точный hash для отменённой загрузки;
- объект добавляется в таблицу раздачи после успешной проверки, поэтому неуспешная загрузка не публикуется как готовая;
- `Start` очищает реестр объектов при смене managed-каталога;
- публичный `Mode` всегда сообщает реальный `EndpointId` роли, даже если main передал нулевое или устаревшее поле.

Поток подтверждений получил переиспользуемый `PackSwarmReport::delivery_observation_batches`: request id теперь передаётся в каждое наблюдение, а batch sequence и размер пачек проверяются одной функцией перед IPC. Это убирает ручное разбиение в worker и не позволяет переполнить sequence.

`Request::Start.bootstrap` подключён к локальному `iroh::MemoryLookup`. Роль принимает только bounded `BootstrapNode` с валидным EndpointId, ненулевым портом и IPv4/IPv6 адресом; relay, DNS и произвольные URI не добавляются.

## Проверки

- `cargo test -p dodged-net --lib --quiet` — **68/68**;
- `cargo fmt --all` — успешно;
- добавлены тесты стабильного public identity, bounded bootstrap и отказа от повторного EndpointId;
- добавлена проверка request id в delivery observations и bounded batches.

Внешние LAN/NAT/AppContainer проверки и фактический on-chain settlement остаются отдельными границами спецификации и этим срезом не подменяются.
