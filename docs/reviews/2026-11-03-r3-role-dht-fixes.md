# Пакет R3: роль, DHT, IPC, процессы — отчёт 03.11

Дата: 03.11.2026. Задание — раздел R3 [полной перепроверки](2026-11-03-full-recheck.md), правила §3 [брифа](2026-11-03-network-recheck-brief.md). Работа выполнена в изолированной копии `store/.lanes/r3/launcher` (база для diff — `store/.lanes/r3.base/launcher`). Спецификация и другие документы не менялись: нужные правки перечислены ниже. Коммитов нет.

## Проверки (из `store/.lanes/r3/launcher`, последовательно)

| Проверка | Итог |
| --- | --- |
| `cargo fmt --all -- --check` | чисто |
| `cargo test --workspace` | 195 passed, 0 failed, 4 ignored (база: 195 / 4) |
| `cargo build -p dodged --bin dodged` + `net_role_harness` | `net role IPC/restart harness: PASS` |
| Кодировка по `crates src-tauri/src vendor/librqbit-dht` (+ `PATCHES.md`, `.diff`) | пусто |
| Переводы строк в изменённых файлах | LF, как были |

Тесты `dodged-net` прогнаны трижды подряд полным набором — стабильно. Сеть в тестах — только loopback. Настоящий Mainline, NAT, AppContainer не проверялись.

## Пункты R3

1. **`delivery-ctl/1` с публичного роутера снят.** `serving_router` принимает только `/iroh-bytes/4` (и `dodged/outboard/1` до слияния R2). Ветка пересылки `observation_rx` → main, `send_observation_batch` и поле `Session.delivery` удалены; `DeliveryObservationBatch` в main приходит только из собственных загрузок с `proof` (`handle_download_finished`). Модуль `delivery_ctl.rs` оставлен для будущих наград; удалены дубли `DeliveryFrame` + `encode_frame`/`decode_frame` (`delivery.rs`, `domain_digest` теперь принимает любой `Serialize`), собственный SHA-256 в `ObservationCursor` (через `domain_digest`) и `observation_event`. Тест: `net_role::tests::public_endpoint_does_not_accept_delivery_ctl` — внешний клиент не подключается к публичному endpoint по `delivery-ctl`, по `/iroh-bytes/4` подключается.
2. **`RemoveObject` снимает объявление.** `MainlineBackend::unannounce(key)` останавливает задачу повторных объявлений; роль вызывает его для публичного DHT-узла. Тест: `discovery::tests::mainline::invisible_not_discoverable` (после `unannounce` объявлений нет).
3. **Предел кандидатов до whoami.** `find_providers` проверяет кандидатов по мере прихода из `get_peers`: не больше 32 кандидатов за поиск (`MAX_PROVIDER_CANDIDATES`) и 8 whoami одновременно (`WHOAMI_PARALLEL`), до `limit` проверенных. `find_peers` (выдача без проверки) удалён. Тест: `discovery::tests::junk_candidates_do_not_crowd_out_a_provider` — 8 мусорных кандидатов впереди не скрывают настоящего.
4. **whoami с nonce.** В `NodeRecord` добавлено поле `nonce` — подпись покрывает nonce запроса. Новый `parse_whoami`: nonce совпадает; запись публичная; `valid_until` в `[now, now + 1 ч]`; 1–8 адресов, порт ≠ 0; все адреса — глобальные unicast (loopback — только от loopback-ответчика, для тестовой сети); IP ответившего есть среди адресов. Тест: `discovery::tests::whoami_parse_rejects_replay_and_unbounded_records` — чужой nonce, чужой ответчик, 60 адресов, loopback, LAN и дальний `valid_until` отклоняются.
5. **Лимитер whoami.** `WhoamiLimiter`: ключ — IPv4-адрес или IPv6 /64, не больше 4096 источников (новый сверх предела не обслуживается, устаревшие вычищаются). Подпись остаётся синхронной в читателе сокета DHT, но её число ограничено лимитером (≤ 4096 × 10 в минуту). Тест: `discovery::tests::whoami_limiter_is_per_64_and_bounded`.
6. **Только глобальные адреса в публичной записи.** `is_global_unicast` отсекает LAN (10/8, 172.16/12 — включая docker 172.17/16, 192.168/16), CGNAT/Tailscale 100.64/10, link-local, loopback, multicast, broadcast, документационные и зарезервированные диапазоны, IPv6 вне 2000::/3, ULA fc00::/7, fe80::/10, 2001:db8::/32. `signed_record` фильтрует адреса endpoint и берёт не больше 8. Тест: `discovery::tests::only_global_unicast_addresses_are_public`. Решение обратимо (одна функция-фильтр).
7. **Частота `DownloadProgress`.** Не чаще раза в 250 мс на запрос (`PROGRESS_INTERVAL`), байты пропущенных событий учитываются в скорости; итоговое состояние всегда уходит вместе с `DownloadComplete`. Тест: `net_role::tests::download_progress_is_rate_limited`.
8. **`Validate` отдельной задачей.** Перепроверка идёт в `spawn_blocking` внутри задачи, результат возвращается в цикл через канал (`Status` или `Error 422`); цикл IPC продолжает работать. Проверка: harness отправляет `Validate` и сразу `GameRunning`, получает оба ответа.
9. **Поиск переживает смену режима.** В сеансе два DHT-узла: `search` (только чтение, весь сеанс) и `public_dht` (вместе с публичным endpoint). Смена режима трогает только публичный. Тест: `net_role::tests::invisible_role_downloads_from_dht_without_request_peers` — поиск запущен, режим переключён Public → Invisible, поиск находит раздающего, загрузка проходит.
10. **Частичные отказы смены режима.** Публичная сторона (endpoint + DHT-узел) собирается целиком и только потом ставится; при ошибке endpoint закрывается, сеанс остаётся невидимым. Ошибки shutdown публичного endpoint и прежнего сеанса пишутся в stderr и не обрывают роль. Тест: `net_role::tests::failed_public_switch_leaves_session_invisible` (занятый порт DHT).
11. **Ошибка в `Start`.** Перед выходом роль отправляет `Event::Error { code: 500, "start failed: …" }`. Проверка: harness ждёт `Error 500` после `Start` с неверным слотом, затем выход и перезапуск.
12. **Бюджет перезапусков.** Сброс после 60 с работы (`started_at`, `reset_after_stable_runtime`) удалён, остаётся окно 10 мин. Заодно исправлено «на единицу меньше»: прежнее условие разрешало 2 перезапуска; теперь третий сбой ещё перезапускается, четвёртый исчерпывает бюджет (§7.2). Тест: `dodged-roles::tests::backoff_is_bounded_and_monotonic`.
13. **vendor `dht.rs`.** Отправитель входящего запроса (кроме `ro=1`) попадает в таблицу только после ответа на наш `ping` с тем же id. Тест: `discovery::tests::mainline::querying_node_enters_table_only_after_ping` (молчащий отправитель не попадает, отвечающий — попадает). Тестовая сеть из 16 узлов поправлена, правило — нет: `network()` ждёт, пока входной узел заполнит дальний бакет (8 узлов), иначе первые объявления уходили на входной узел. `PATCHES.md` и `librqbit-dht.diff` обновлены.
14. **Ошибка разбора кадра.** Читатель stdin вынесен в `read_requests`; канал — `Result<Request, String>`. Ошибка кадра приходит в `Error 400` со своим текстом и останавливает чтение; кадр-событие отклоняется прежним текстом, чтение продолжается. Тест: `net_role::tests::frame_errors_keep_their_reason`.
15. **Дубли и лишнее.**
    - IPC: удалены `Event::Progress`, `ObjectComplete`, `ObjectFailed`, `Reachability(..)`, `ObjectKind`, поля `AddObject.kind/priority`, `Request::DeliveryCheckpoint` вместе с `dodged_ipc::DeliveryCheckpoint` и `last_checkpoint` роли (main его никогда не отправлял; вернётся вместе с адаптером доставки). Перечисление `Reachability` осталось в `Status`.
    - `Option<Option<Message>>` заменён на `Result<Request, String>` (п. 14).
    - `discovery.rs`: удалены `Discovery`, `DiscoveryMode`, `DiscoveryCache`, `PublicPex`, `MemoryDht`, трейт `DhtBackend`, `ContentAnnouncement`, `refresh_content`, `resolve_pkarr(_cached)`, `publish_pkarr`, кодеки pkarr, `MainlineBootstrap`, `SeedOffer`/`SeedOfferGate`/`SeedDecision`, `find_content`, `DodgedLink`, `IpStack`, `peer_key`, неиспользуемые константы и `DhtKey` Display/AsRef. Файл: 1704 → 990 строк (вместе с тестами). Дубль константы `MAX_BOOTSTRAP_NODES` в `net_role.rs` удалён.
    - `src-tauri/src/bin/dodged_net_role.rs` **оставлен**: его собирает и упаковывает `tools/build_net_appx.ps1` (`target/release/dodged_net_role.exe`, `entryPoint = "dodged_net_role::main"`); `tools/test_net_appx.ps1` его не использует.
    - Двойной подъём DHT при `Start` в режиме Public устранён (п. 9: поиск и публичный узел — разные узлы, каждый поднимается один раз).
16. **`relay.rs`.** PoW по §10: `BLAKE3("dodged/v1/relay-pow" || endpoint_id клиента || day || nonce)`. В `PowTicket` поле `relay_id` заменено на `client`, `verify_pow`/`mine_pow`/`RelayPolicy::admit` принимают EndpointId клиента; `RelayConfig.relay_id` удалён. Тест: `relay::tests::pow_ticket_is_bound_to_client_and_day` (формула сверяется явно; билет чужого клиента отклоняется).

## Итоговая таблица IPC для §7.1

| Направление | Сообщение |
| --- | --- |
| main → net | `Start { mode, dirs, limits, bootstrap, network { relays, portmapper, dht_bootstrap } }`, `SetMode(Invisible \| Public)`, `AddObject { hash, size }`, `RemoveObject { hash }`, `InstallCommitted { hash }`, `Validate { hash }`, `Download(DownloadSpec { request_id, hash, size, peers, proof, base })`, `CancelDownload { request_id }`, `SetLimits(Limits)`, `GameRunning(bool)`, `Shutdown` |
| net → main | `Status { mode, public_node_id, reachability, peers, rates }`, `DownloadProgress { request_id, hash, verified_bytes, total_bytes, peers }` (≤ 4/с на запрос), `DownloadComplete { request_id, hash, total_bytes, downloaded_bytes, providers_used }`, `DownloadFailed { request_id, hash, reason }`, `DeliveryObservationBatch { scope_id, sequence, observations }` (только по собственным загрузкам с `proof`), `Error { code, message }` |

Коды `Error`: 400 — неверный кадр, 404/409/422/503 — отказ команды, 500 — сбой `Start` перед выходом роли.

## Баланс строк

Подсчёт diff против `r3.base`; «тесты» — модули `#[cfg(test)]` и `net_role_harness.rs`.

| | Добавлено | Удалено | Итог |
| --- | --- | --- | --- |
| Рабочий код (вкл. vendor `dht.rs` +27/−4, `sharing_commands.rs` −26) | 466 | 1282 | **−816** |
| Тесты | 377 | 376 | +1 |

`discovery.rs` переписан почти целиком (−888 / +214 рабочего кода). Без vendor итог рабочего кода −839.

## Правки в `src-tauri/src/sharing_commands.rs`

Только удалены ветки `apply_event` для удалённых событий: `Event::Progress`, `Event::ObjectComplete`, `Event::ObjectFailed`, `Event::Reachability` (−26 строк). Ничего больше не менялось. Следствие для R1/R4: поле `NetworkSnapshot.progress` и тип `SharingProgress` больше нигде не заполняются (в `SharingStatus.progress` всегда `None`) — удалить вместе с полем UI.

## Для слияния с R2

В `net_role.rs` из `serving_router` убраны параметр `delivery` и строка `.accept(crate::DELIVERY_CTL_ALPN, …)`; строки `OUTBOARD_ALPN` не тронуты, но соседствуют — при трёхстороннем слиянии конфликт возможен в этом блоке. Регистрация outboard не менялась.

## Строки для §14 (журнал решений, 03.11.2026)

- whoami: запись подписывается вместе с nonce запроса (поле `nonce` в `NodeRecord`); клиент принимает её, только если nonce совпал, IP ответившего есть среди адресов, адресов 1–8 и все глобальные unicast, `valid_until ≤ now + 1 ч`. Loopback допускается только от loopback-ответчика (тестовые сети). Формат несовместим с прежним: сид `dodged_net_peer` на testnet нужно пересобрать.
- В публичной записи «кто ты» — только глобальные unicast-адреса (без LAN, ULA, CGNAT/Tailscale, link-local, docker); решение по умолчанию ради приватности, владелец может изменить. Следствие: узел за NAT без проброса портов и без внешнего адреса на интерфейсе в DHT не находится.
- Лимитер whoami: 10 запросов в минуту на IPv4-адрес или IPv6 /64, не больше 4096 источников; подпись в читателе сокета DHT ограничена этим лимитом.
- Поиск: до 32 кандидатов из DHT за поиск, до 8 whoami одновременно, первые `limit` проверенных.
- В сеансе роли два DHT-узла: только чтение для поиска на весь сеанс и публичный (порт `PublicPorts.dht`) вместе с публичным endpoint. Смена режима пересоздаёт только публичный.
- `RemoveObject` останавливает повторные объявления ключа; запись у чужих узлов живёт до истечения.
- `DownloadProgress` — не чаще 250 мс на запрос.
- `Validate` выполняется задачей, результат — `Status` или `Error 422`.
- Сбой `Start` — `Error 500` и выход роли.
- Бюджет перезапусков: 3 перезапуска в окне 10 мин без сброса по времени работы.
- vendor librqbit-dht: отправитель запроса попадает в таблицу маршрутизации только после ответа на наш ping (BEP 5).
- `delivery-ctl/1` на публичном endpoint не принимается; модуль остаётся для будущих наград ([доказательство доставки](../network-delivery-proof.md)). `Request::DeliveryCheckpoint` удалён до появления адаптера доставки.
- PoW relay считается от EndpointId клиента (§10), `RelayConfig.relay_id` удалён.

## Правки нормативных разделов спецификации (внести в R4)

- **§4.1, таблица «Входящие»:** убрать `dodged/delivery-ctl/1` (и `pack-range`), список ALPN публичного endpoint — `/iroh-bytes/4` (+ `swarm-ctl/1` после R2).
- **§4.3, «Запрос „кто ты“»:** запись `{endpoint_id, nonce, quic_addrs[] (1–8, только глобальные unicast), flags, relay_url?, relay_cert_spki_hash?, valid_until, sig}`; подпись покрывает nonce; правила приёма (nonce, адрес ответившего, `valid_until ≤ now + 1 ч`); лимит — 10/мин на IPv4 или IPv6 /64, до 4096 источников.
- **§4.3, «Невидимый узел»:** вместо «смена режима пересоздаёт узел DHT» — «поиск идёт через отдельный узел только для чтения на весь сеанс; публичный DHT-узел живёт вместе с публичным endpoint»; поиск — до 32 кандидатов, до 8 whoami одновременно.
- **§4.3, «Слой DHT»:** убрать «Записи pkarr пока хранятся локально (`MemoryDht` внутри backend)» — локального хранилища pkarr больше нет; публикация pkarr не реализована. `peerKey` в коде отсутствует (определение ключа оставить как план или убрать). `SeedOffer` в коде удалён — абзац пометить планом.
- **§7.1:** заменить таблицу на итоговую выше; убрать `ImportPartial`, `DeliveryCheckpoint`, `Progress`, `ObjectComplete`, `ObjectFailed`, `Reachability`, поля `kind/priority`.
- **§7.2:** «до 3 перезапусков за 10 мин» — уточнить, что счётчик не сбрасывается по времени работы; `DeliveryObservationBatch` переносит только наблюдения собственных загрузок, `DeliveryCheckpoint` — после адаптера доставки.
- **§10, «Билет»:** формула уже верная; добавить, что билет привязан к клиенту и дню, а не к relay.

## Что осталось

- `wire.rs` (вне зоны пакета): `decode_ctl`, `decode_whoami`, `decode_ipc`, `CtlFrame` используются только в тестах; `decode_whoami` дублирует `parse_whoami` без проверки nonce. Удалить отдельным мелким пакетом.
- `Request::AddObject` в production main не отправляет — используется только harness для проверки `Validate`. Оставлен; решить вместе с R1.
- `DELIVERY_CAPABILITY`, `DeliverySummaryV1`, `DeliveryCtlSession` — заготовка наград, вне тестов не используется (оставлено по решению R3.1).
- Подпись whoami по-прежнему считается в читателе сокета DHT (ограничена лимитером); вынос в отдельную задачу потребует правки vendor с владением сокетом.
- Внешние проверки (настоящий Mainline, NAT, AppContainer) не выполнялись.
