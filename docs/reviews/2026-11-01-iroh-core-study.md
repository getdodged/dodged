# iroh 1.4.1 без relay: конфигурация, знакомство закрытых узлов, лимиты

Независимый отчёт агента, 2026-11-01; решение владельцем ещё не утверждено.

Источник: исходники `iroh 1.4.1`, `iroh-base 1.4.1`, `iroh-relay 1.4.1`, `noq-proto 1.4.0`, `noq 1.4.0`, `portmapper 0.19.3` из архивов crates.io (те же файлы показывает `https://docs.rs/crate/<crate>/<ver>/source/`), [llms-full.txt](https://docs.iroh.computer/llms-full.txt), [политика выпусков](https://docs.iroh.computer/about/release-policy), GitHub Security Advisories и release notes. Всё просмотрено 2026-11-01. Ссылка вида `iroh/src/endpoint.rs:1106` означает `https://docs.rs/crate/iroh/1.4.1/source/src/endpoint.rs`, строка 1106. Код не компилировался, стенд не запускался. Дизайн — [transport-architecture.md](../transport-architecture.md), разделы «Соединения без relay на старте», «Первый запуск», «Видимый IP».

## 1. Краткий вывод

- Режим «только прямые IP» в iroh 1.4.1 штатный: у `Builder::empty()` relay выключен, у `presets::Minimal` — тоже, он задаёт только crypto provider. `connect()` с одними IP-адресами рассылает QUIC Initial на все известные адреса и повторяет их по PTO, пока не истечёт idle timeout (30 с).
- Штатная пробивка NAT в iroh (QNT, `n0_nat_traversal`) **relay не требует**, но работает только **внутри уже открытого соединения**. Для двух закрытых узлов без общего соединения она ничего не даёт.
- Знакомство закрытых узлов реализуется **поверх публичного API без патча iroh**. Открытый узел передаёт каждому наблюдаемый адрес другого, оба одновременно вызывают `connect()`. Дубликаты соединений iroh не устраняет — это делает наш код.
- Свой внешний адрес без relay iroh не узнаёт: net report и QAD работают только с relay, а сообщения `OBSERVED_ADDRESS` от пиров iroh игнорирует. Нужно своё сообщение «наблюдаемый адрес» и `Endpoint::add_external_addr`.
- Проброс портов без relay частично работает: mapping запрашивается при bind и продлевается, но периодический `procure_mapping` пропускается. Есть только IPv4, настройки — лишь «вкл/выкл», статуса нет. Рекомендуется выключить встроенный и запустить свой `portmapper::Client`.
- Для защиты есть фильтр входящих по IP до TLS (`RouterBuilder::incoming_filter`) и hooks. Встроенных лимитов на число соединений и handshakes нет. Адреса-кандидаты QNT от пира не проверяются и не проходят через hooks.
- «Раздача не мешает игре»: пауза и лимиты по факту запуска игры, общий token bucket на отдачу, ограничение окон приёма. LEDBAT через `ControllerFactory` осуществим, но это второй этап после замеров.
- Минимальная безопасная версия — 1.4.0: в ней rustls с исправлениями RUSTSEC-2026-0346…0349; три GHSA iroh закрыты в 1.1.0. Закрепить 1.4.1. Форк не нужен. Нужны 4–5 upstream-запросов.

## 2. Рекомендуемая конфигурация endpoint

| Параметр | Значение | Обоснование (проверено) |
| --- | --- | --- |
| Пресет | `Endpoint::builder(presets::Minimal)` + явный `.relay_mode(RelayMode::Disabled)` как страховка | `Minimal` только задаёт crypto provider (`iroh/src/endpoint/presets.rs`). `Empty` без provider даёт `BindError::InvalidCryptoProvider` (`endpoint.rs:235`). `N0` добавляет Pkarr/DNS n0 и relay по умолчанию. `N0DisableRelay` = `N0` без relay, но с публикацией в `dns.iroh.link` — это сторонняя инфраструктура и утечка IP, не использовать |
| Address lookup | Не добавлять. Адреса приходят из DHT, PEX и знакомства, передаются в `EndpointAddr` | Без lookup `connect` работает только с переданными адресами (`endpoint.rs:1063`) |
| `secret_key` | `SecretKey::from_bytes(&[u8;32])` хранится у контроллера (DPAPI) и передаётся worker'у. Ротация раз в 30 дней и по кнопке «новая личность»; для одной загрузки — ключ сессии | Без ключа при каждом запуске генерируется новый (`endpoint.rs:229`). Это не ключ кошелька, AppContainer-граница не нарушается |
| `bind_addr` | IPv4 `0.0.0.0:P` (обязательный), IPv6 `[::]:P'` с `BindOpts::set_is_required(false)`. При ошибке bind — пересоздать builder с портом 0 и показать «порт случайный, ручной проброс невозможен» | Пользовательский адрес заменяет `0.0.0.0:0`/`[::]:0` (`endpoint.rs:332`). При занятом порте bind падает (`:347`), автоматического отката нет. IPv6 по умолчанию «может не подняться» (`socket/transports.rs:146`) |
| `alpns` / Router | `dodged/swarm/1`, `dodged/range/1`, ALPN gossip. Регистрировать только через `Router::builder(..).accept(..)` | `spawn` сам вызывает `set_alpns` (`protocol.rs:512`); сервер выбирает первый совпавший из своего списка (`endpoint.rs:539`) |
| Версии ALPN | Новая версия — новый ALPN. Клиент предлагает `[v2]` + `ConnectOptions::with_additional_alpns([v1])`, сервер держит обе до окончания поддержки | `endpoint.rs:1838` |
| Окна | `stream_receive_window` 4 MiB, `receive_window` (на соединение) 16 MiB, `send_window` 16 MiB; число соединений ограничено (см. §6) | По умолчанию в noq: поток 1,25 MB (≈100 Мбит/с при RTT 100 мс), соединение `VarInt::MAX`, отправка 10 MB (`noq-proto/src/config/transport.rs:572`). BDP 1 Гбит × 50–100 мс = 6–12 MB; при 4–8 параллельных запросах кусков 4 MiB на поток достаточно. Окно соединения ограничиваем ради памяти |
| Потоки | `max_concurrent_bidi_streams` 32, `max_concurrent_uni_streams` 8 | По умолчанию 100/100; меньше — меньше работы для злоумышленника |
| Idle / keep-alive | Не трогать: idle 30 с (noq), keep-alive 5 с, path idle 15 с, multipath 8, QNT-адресов 32 | Задаются в `QuicTransportConfigBuilder::new` (`endpoint/quic.rs:155`). Значения ниже минимума игнорируются с warning (`:473`, `:538`); 5 с держат NAT-биндинги |
| Congestion | Сначала Cubic по умолчанию; Bbr3 и свой LEDBAT — через `congestion_controller_factory` после стенда | `quic.rs:420`; типы конфигов берутся из `noq_proto::congestion`, нужна прямая зависимость `noq-proto =1.4.0` |
| Portmapper | `PortmapperConfig::Disabled` и свой `portmapper::Client` (см. §4) | В iroh есть только `Enabled{}`/`Disabled` (`iroh/src/portmapper.rs`) |
| 0-RTT, keylog | Не использовать | `into_0rtt` — по явному выбору, есть риск replay; keylog раскрывает ключи |
| `online()` | **Не вызывать** | Ждёт подключения к home relay; без relay ждёт вечно (`endpoint.rs:1372`) |
| Завершение | Закрыть соединения своими кодами, затем `router.shutdown().await` | Сначала `ProtocolHandler::shutdown`, затем отмена accept-задач и `endpoint.close()` (`protocol.rs:609`–`613`). `close` ждёт подтверждения до ≈3 с (`endpoint.rs:1716`) |

Набросок (не компилировался):

```rust
use iroh::{Endpoint, RelayMode, SecretKey, endpoint::{presets, BindOpts, PortmapperConfig, QuicTransportConfig, VarInt}};
use iroh::protocol::{Router, IncomingFilterOutcome};

fn transport() -> QuicTransportConfig {
    QuicTransportConfig::builder()
        .max_concurrent_bidi_streams(VarInt::from_u32(32))
        .max_concurrent_uni_streams(VarInt::from_u32(8))
        .stream_receive_window(VarInt::from_u32(4 << 20))
        .receive_window(VarInt::from_u32(16 << 20))
        .send_window(16 << 20)
        .build() // idle/keep-alive/multipath/QNT — значения iroh по умолчанию
}

fn builder(key: &SecretKey, port: u16) -> Result<iroh::endpoint::Builder, AnyErr> {
    Ok(Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::Disabled)
        .secret_key(key.clone())
        .portmapper_config(PortmapperConfig::Disabled)   // свой portmapper::Client
        .transport_config(transport())
        .hooks(EgressPolicy::default())                  // §6
        .bind_addr(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port))?
        .bind_addr_with_opts(SocketAddrV6::new(Ipv6Addr::UNSPECIFIED, port.wrapping_add(1), 0, 0),
                             BindOpts::default().set_is_required(false))?)
}

let ep = match builder(&key, PORT)?.bind().await { Ok(ep) => ep, Err(_) => builder(&key, 0)?.bind().await? };
let router = Router::builder(ep.clone())
    .incoming_filter(Arc::new(move |inc| limiter.verdict(inc)))   // IP до TLS: Accept/Retry/Reject/Ignore
    .accept(b"dodged/swarm/1", swarm)
    .accept(b"dodged/range/1", range)
    .spawn();
// наблюдаемый адрес от открытого узла → ep.add_external_addr(addr).await
```

## 3. Работа без relay

### Что iroh делает при connect с одними IP

Цепочка проверена по исходникам.
1. `Endpoint::connect_with_opts` (`endpoint.rs:1106`) вызывает `before_connect`, затем `resolve_remote`. Адреса записываются в состояние удалённого узла с пометкой `Source::App`. Address lookup запускается, если пути нет; без сервисов он сразу даёт `NoServiceConfigured` (`socket/remote_map/remote_state.rs:870`, `:925`).
2. noq отправляет Initial на подставной mapped-адрес. iroh, пока путь не выбран, **рассылает каждую датаграмму на все известные пути** этого EndpointId, кроме своих адресов (`remote_state.rs:793`). На одну отправку отводится 3 с (`DATAGRAM_SEND_TIMEOUT`, `:77`).
3. Повторы Initial идут по PTO noq: `initial_rtt` = 333 мс (`transport.rs:592`). Вывод по RFC 9002: интервалы ≈1, 2, 4, 8 с. Попытка обрывается по `max_idle_timeout` = 30 с. Комментарий «10 seconds» в `endpoint.rs:1151` константой не подтверждён.
4. После handshake соединение регистрируется в `RemoteStateActor`, затем вызывается `after_handshake` (`endpoint/connection.rs:346`–`359`), запускается QNT.

### QNT: работает и без relay, но только внутри соединения

- `trigger_holepunching` (`remote_state.rs:517`) берёт **клиентское** соединение с наименьшим ConnId. Тип пути не проверяется — подходит и прямой путь. Пробивка повторяется при изменении кандидатов, иначе не чаще раза в 5 с (`:52`).
- Ход раунда (`noq-proto/src/n0_nat_traversal.rs:456`, `:789`):
  - клиент отправляет `REACH_OUT` со своими адресами;
  - клиент проверяет `ADD_ADDRESS` сервера — off-path PATH_CHALLENGE, до 9 попыток (`:32`), задержка от `initial_rtt/10` с ростом до 2 с (`:306`);
  - сервер одновременно проверяет адреса из `REACH_OUT`.
- Кандидаты: локальные адреса интерфейсов, Portmapped, QAD (только с relay), а также заданные через `external_addr` или `add_external_addr` (`socket.rs:1826`).
- **Вывод:** relay iroh использует лишь как первый путь, чтобы передать кандидатов. Если прямое соединение уже есть, QNT улучшит путь. Посредник данные iroh не пересылает, поэтому для двух закрытых узлов первое соединение должно появиться за счёт одновременного `connect`.

### Одновременный connect, дубликаты, свой адрес

- **Одновременный `connect` двух закрытых узлов** (вывод из кода и устройства NAT):
  - адрес, не зависящий от адресата (EIM), и фильтр по адресу или порту: Initial каждой стороны открывает свой NAT для другой, ближайший повтор PTO проходит. Возникают 1 или 2 соединения;
  - симметричный NAT (EDM, многие CGNAT): наблюдаемый порт не совпадает — не сработает;
  - оба за одним публичным IP: нужен hairpin или обмен LAN-адресами.

  Для попытки пробивки полезен `ConnectOptions::with_transport_config` с `initial_rtt` ≈100 мс — повторы чаще. iroh предупреждает о побочных эффектах таких настроек, проверить на стенде.
- **Дубликаты.** iroh хранит все соединения к EndpointId и открывает на них общие пути; «Both endpoints may initiate holepunching» (`remote_state.rs:512`). Удаления дублей нет. Правило: сохраняем соединение, где клиент — меньший EndpointId; второе закрываем кодом `DUPLICATE` после handshake сохраняемого. Пул соединений по EndpointId обязателен: каждый `connect()` создаёт новое QUIC-соединение.
- **Свой внешний адрес без relay:**
  - net report пропускается при пустом relay map (`socket.rs:795`);
  - события `NoqPathEvent::ObservedAddr` iroh отбрасывает (`remote_state.rs:635`), и настройки `send/receive_observed_address_reports` (`quic.rs:447`) нам их не отдают;
  - внешний адрес даёт portmapper (только IPv4).

  Решение — своё сообщение в `dodged/swarm/1`. Открытый узел читает `conn.paths()` → выбранный путь → `remote_addr()` (`connection.rs:1184`, `path_watcher.rs:460`) и отвечает «я вижу тебя как IP:порт». Узел сравнивает ответы двух и более открытых узлов: одинаковый порт — EIM. Затем вызывает `add_external_addr` (`endpoint.rs:1025`), и адрес уходит в кандидаты QNT и в `Endpoint::addr()`.

### Варианты знакомства и рекомендация

| Вариант | Суть | Оценка работ | Сопровождение |
| --- | --- | --- | --- |
| (a) Одновременный connect на уровне приложения | Сообщения `Register`, `IntroRequest`, `Intro{id, observed, lan?, t0, role}` через общий открытый узел. Оба делают `connect` в момент `t0`, лишние соединения закрываются | 2–3 недели вместе с тестами в сетевых namespace (Linux) и стендом с реальными роутерами | Низкое: только стабильный API |
| (b) `add_custom_transport` | Своя UDP-транспортная надстройка | 5–8 недель | Высокое: за feature `unstable-custom-transports` без semver (`endpoint.rs:814`); отдельный сокет — другое NAT-отображение. Не рекомендуется |
| (c) Патч magicsock/QNT | Например, `Endpoint::punch(id, addrs)` — пробные пакеты с сокета iroh без нового соединения; или приём кандидатов от посредника | 1–2 недели на патч и затем 1–3 дня на каждый minor (≥ раз в 4 недели) и security-patch | Среднее-высокое: зависимость от выпусков n0, задержка исправлений |
| (d) Запрос в upstream | API для off-path пробы и наблюдаемого адреса | Дни на issue/PR | Сроки не наши |

**Рекомендация: (a) сейчас, (d) параллельно, (c) только если стенд покажет, что дубли или тайминги неустранимы.** Патч iroh для знакомства закрытых узлов не нужен.

## 4. Проброс портов и наблюдаемость

### Проброс портов (portmapper 0.19.3, используется iroh 1.4.1)

- **Протоколы:** PCP → NAT-PMP → UPnP, только UDP и IPv4; результат — `SocketAddrV4` (`portmapper/src/lib.rs:632`, `iroh/src/portmapper.rs`).
- **Без relay:**
  - mapping запрашивается при bind через `update_local_port` (`iroh/src/socket.rs:955`);
  - продлевается на середине срока, срок UPnP — 2 ч, середина — 1 ч (`upnp.rs:18`); при `Renew` и `Expired` mapping запрашивается заново (`lib.rs:532`);
  - периодический `procure_mapping` в `DirectAddrUpdateState::run` вызывается после выхода по пустому relay map (`socket.rs:795`–`802`). Поэтому после смены сети новое отображение, вероятно, ждёт `Renew`/`Expired` — вывод, проверить на стенде.
- **Настройки и статус:** iroh даёт только `Enabled{}`/`Disabled`; выбор протоколов (`portmapper::Config`) и статус наружу не отдаются. В метриках есть счётчики `portmap.*`.
- **Рекомендация:** выключить встроенный и держать свой `portmapper::Client::new(Config{..})` той же версии на порт QUIC:
  - `probe()` → `ProbeOutput{upnp, pcp, nat_pmp}` — для UI;
  - `watch_external_address()` → `add_external_addr`/`remove_external_addr`;
  - `procure_mapping()` при смене сети;
  - `deactivate()` при «Не раздавать».

  Для DHT-ответчика на отдельном порте — второй Client.
- **Внешний IP из mapping не гарантирует доступность.** Если он частный, 100.64/10 или двойной NAT, считать узел закрытым до обратной проверки. Обратный вызов должен идти от узла, которому мы не слали пакеты, иначе фильтр по адресу ложно пропустит.
- **Windows Firewall:** в iroh нет кода работы с брандмауэром. Нужно входящее правило UDP для `dodged-net.exe`; для AppContainer — capability `internetClientServer`, а для LAN — `privateNetworkClientServer` (вывод, проверить).
- **UPnP и IDS:** SSDP-поиск идёт multicast на 239.255.255.250:1900, это видят IDS и брандмауэры (`iroh/src/portmapper.rs`, doc-комментарий). Включать только при «Раздавать»; в настройках — «UPnP/NAT-PMP/PCP: вкл/выкл».

### Наблюдаемость

- **Соединение:**
  - `paths()`, `paths_stream()`, `path_events()` (`Opened`/`Closed` с итоговой статистикой, `Selected`, `Lagged`); по пути — `remote_addr`, `is_ip`, `is_relay`, `rtt`, `stats()`;
  - `PathStats`: rtt, udp tx/rx, cwnd, `bandwidth_estimate`, `congestion_events`;
  - `ConnectionStats`: отправлено и потеряно пакетов и байт;
  - `congestion_state(path)`.
- **Endpoint:** `remote_info(id)` — адреса и их использование; `metrics()` — `holepunch_attempts`, `num_direct_conns_added`, `portmap.*`, …; `bound_sockets()`, `watch_addr()`. `addr()` содержит и частные LAN-адреса — перед PEX в интернет их надо отфильтровать; `addr_filter` действует только на публикацию в lookup (`endpoint.rs:626`).
- **net report без relay** пуст (`net_report()` → `None`).
- **Статусы UI вычисляем сами:**
  - «Доступен всем» — успешный обратный вызов с незнакомого открытого узла;
  - «Доступен частично» — исходящие QUIC работают, обратного вызова нет; подтип EIM или EDM по совпадению наблюдаемых портов;
  - «Нет UDP» — нет ни одного ответа QUIC/DHT за N с.

## 5. Управление скоростью

- **Что есть в noq-proto 1.4.0:**
  - `CubicConfig` (по умолчанию), `NewRenoConfig`, `Bbr3Config` (`congestion.rs:12`);
  - trait `Controller` (`on_ack(now, sent, bytes, pn, app_limited, &RttEstimator)`, `on_congestion_event`, `window`, `metrics` → `pacing_rate`) и `ControllerFactory::build`;
  - в `RttEstimator` публичны `get()`, `min()`, `conservative()`.

  Зрелость Bbr3 в продакшене не проверялась.
- **LEDBAT-подобный контроллер:**
  - осуществимо: задержка очереди = `now − sent − min_rtt`, цель 25–60 мс, при превышении — уменьшать окно;
  - объём: ≈400–700 строк и тесты, 2–4 недели со стендом;
  - риски: шум ack delay (до 25 мс), отдельный контроллер на каждый путь multipath, latecomer-эффект, LEDBAT уступает только при общем узком месте.

  Контроллер выбирается на уровне endpoint (`transport_config`), для исходящих — через `ConnectOptions`, для входящих — `Incoming::accept_with(ServerConfig)`. Router вызывает `accept()` с настройками по умолчанию (`protocol.rs:637`), поэтому проще задать фоновый контроллер всему worker'у.
- **Есть, но iroh не отдаёт:** `TransportConfig::max_outgoing_bytes_per_second` у noq-proto (`transport.rs:268`) — ограничение отправки через pacer на соединение. В `QuicTransportConfigBuilder` его нет — upstream-запрос.
- **Регуляторы, доступные во время работы:**
  - `Connection::set_receive_window` (`connection.rs:1139`) и паузы чтения потоков ограничивают **загрузку**: скорость раздающего ≤ окно / RTT;
  - отправку ограничивает наш token bucket на запись в `SendStream`.
- **Рекомендация для «раздача не мешает игре»:**
  1. Лаунчер знает, что игра запущена. В этом режиме отдача на паузе или ≤10–20 % от измеренного аплинка, загрузка ограничена окном.
  2. Без игры — общий token bucket ≈70–80 % аплинка и 4–8 слотов отдачи, как choking в BitTorrent.
  3. Потоки worker'а — с пониженным приоритетом (`BELOW_NORMAL`), ограниченный пул tokio.
  4. LEDBAT — второй этап, по результатам стенда RTT/джиттера игры.

  DSCP/LE (RFC 8622) в Windows без QoS-политики игнорируется — вывод, не полагаться.

## 6. Безопасность и лимиты

- **Фильтр до TLS:** `RouterBuilder::incoming_filter(Arc<dyn Fn(&Incoming) -> IncomingFilterOutcome>)` с ответами `Accept`, `Retry` (проверка адреса токеном), `Reject`, `Ignore` (`protocol.rs:170`, `:214`).

  В фильтре доступны `Incoming::remote_addr()`, `remote_addr_validated()` и `decrypt()` (ClientHello/ALPN без handshake, `connection.rs:204`–`227`). Фильтр синхронный, поэтому счётчики делаем атомарными.

  Политика:
  - неподтверждённый адрес при нагрузке → `Retry`;
  - IP сверх лимита → `Ignore`;
  - лимит на /24 и /56, общий лимит handshake в секунду, общий лимит одновременных handshakes.
- **Hooks** (`iroh/src/endpoint/hooks.rs`):

  ```rust
  fn before_connect<'a>(&'a self, remote_addr: &'a EndpointAddr, alpn: &'a [u8]) -> impl Future<Output = BeforeConnectOutcome> + Send + 'a;
  fn after_handshake<'a>(&'a self, conn: &'a Connection) -> impl Future<Output = AfterHandshakeOutcome> + Send + 'a;
  ```

  - `before_connect` видит весь `EndpointAddr` (`ip_addrs()`), поэтому подходит для запрета loopback, link-local и частных адресов и лимита на /24. Но он видит **только адреса, переданные в этот `connect`**. Кандидаты QNT от пира, пути прежних соединений и результаты lookup его не проходят.
  - `after_handshake` видит `remote_id()`, `alpn()`, `side()`, `paths()` (адрес). Вызывается для входящих и исходящих **после** регистрации соединения и старта QNT. Отказ → `close(code, reason)`.
- **Не настраивается:** `max_incoming` 65536 и буферы 10/100 MiB заданы в серверной конфигурации endpoint (`socket.rs:249`). `ServerConfigBuilder::set_max_incoming` действует только для `accept_with`, а для приёма учитывается конфигурация endpoint (`noq-proto/src/endpoint.rs:457`). Router создаёт задачу на каждое входящее без ограничения (`protocol.rs:601`). Лимиты делаем сами через фильтр.
- **Объявлены, но не работают:** `iroh_relay::server::Limits::accept_conn_limit` и `accept_conn_burst` — «TODO: not currently implemented» (`iroh-relay/src/server.rs:487`). На старте нас это не касается, но перед relay-режимом учесть.
- **Anti-amplification** QUIC (3× до подтверждения адреса) в noq есть (`noq-proto/src/connection/mod.rs:1964`). Retry стоит одного RTT и снимает подмену адреса.
- **Кандидаты QNT без проверки:** `add_remote_address` и `handle_reach_out` не проверяют класс IP, лимит — 32 адреса (`n0_nat_traversal.rs:556`, `:789`). Off-path PATH_CHALLENGE не учитываются в congestion control (`connection/mod.rs:2147`).

  Вывод: аутентифицированный злой клиент может заставить наш открытый узел слать до 32×9 малых проб на произвольные адреса за раунд и начинать раунды часто. Меры: лимиты соединений на IP/ID и upstream-запрос на фильтр и лимит раундов.
- **Стоимость handshake (вывод):** X25519 + подпись и проверка Ed25519 + TLS 1.3 — порядка десятков-сотен мкс CPU, тысячи в секунду на ядро. Атака на CPU реальна при неограниченном приёме, поэтому Retry и лимиты в фильтре.
- **Advisories** (GitHub, опубликованы 2026-10-05, исправлены в 1.1.0):
  - [GHSA-7cq4-mhxw-xw78](https://github.com/n0-computer/iroh/security/advisories/GHSA-7cq4-mhxw-xw78) (high): relay batch блокирует входящий трафик через relay;
  - [GHSA-jx4g-cg2x-jc35](https://github.com/n0-computer/iroh/security/advisories/GHSA-jx4g-cg2x-jc35) (medium, iroh-base): panic на `CustomAddr`;
  - [GHSA-vwh7-9883-83xj](https://github.com/n0-computer/iroh/security/advisories/GHSA-vwh7-9883-83xj) (low): кандидат QNT в ULA-префиксе `fd15:70a:510b::/48` попадает во внутреннюю таблицу.

  В v1.4.0 (2026-10-20) обновлён rustls по RUSTSEC-2026-0346…0349. У noq, iroh-blobs и iroh-gossip опубликованных GHSA нет. **Минимум — 1.4.0, закрепить 1.4.1**, `cargo deny`/`cargo audit` в CI, отслеживать GHSA репозитория iroh и RUSTSEC для rustls.

## 7. Что настраиваем, строим сверху, патчим и просим upstream

| Пробел | Класс | Комментарий |
| --- | --- | --- |
| Без relay, без n0 DNS, фиксированный порт с откатом, окна, ALPN | Настройка | §2 |
| Знакомство закрытых узлов (одновременный connect, дубли, роли, `t0`) | Сверху | `dodged/swarm/1`, (a) из §3 |
| Наблюдаемый адрес и тип NAT (EIM/EDM), обратная проверка доступности | Сверху | `paths()` + `add_external_addr` |
| Проброс портов со статусом и выбором протоколов | Сверху | Свой `portmapper::Client`, встроенный выключен |
| Лимиты на IP, /24, handshakes, Retry под нагрузкой | Сверху | `incoming_filter` + hooks |
| Запрет частных адресов в исходящих | Сверху (частично) | `before_connect` + фильтр PEX; кандидаты QNT не закрыть — см. upstream |
| Token bucket, слоты, пауза при игре, окна приёма | Сверху | §5 |
| LEDBAT | Сверху (`ControllerFactory`) | Второй этап |
| DHT-ответчик «IP:порт → EndpointId» | Сверху | Сокет iroh не принимает чужие датаграммы через публичный API; отдельный UDP-порт — отдельные правило брандмауэра и mapping |
| Фильтр и лимит кандидатов QNT (класс IP, частота раундов) | Upstream | Безопасность открытых узлов |
| Отдать `max_outgoing_bytes_per_second` и серверную конфигурацию endpoint (`max_incoming`) | Upstream | Мелкие изменения API |
| Наблюдаемый адрес от пиров: в direct addrs или как публичный API | Upstream | Сейчас `ObservedAddr` отбрасывается |
| Off-path «punch» без нового соединения; `PortmapperConfig` с протоколами и статусом | Upstream; патч — только если стенд потребует | — |

Политика n0: wire-протокол совместим внутри мажора и с предыдущим мажором (переход на 2.x — после обновления всех до последней 1.x); minor выходит не чаще раза в 4 недели, major — в 6 месяцев; полная поддержка minor — 3 месяца, затем maintenance до года; major — 1 год, затем maintenance 1–3 года; старее — платная Extended Support.

Форк означает: rebase на каждый minor (≈1–3 дня), собственный перенос security-patch, отказ от бесплатной поддержки старых minor и риск расхождения wire, если правка касается кадров. Поэтому только локальные правки поведения и только при доказанной необходимости.

## 8. Проверено по исходникам и выводы

**Проверено (исходники/документация 2026-11-01):** `Empty`/`Minimal` без relay и lookup; `N0DisableRelay` публикует в n0 DNS; рассылка Initial на все пути; idle 30 с и `initial_rtt` 333 мс; QNT только на клиентском соединении, relay не нужен; `ObservedAddr` игнорируется; net report пропускается без relay; `online()` вечен без relay; порядок вызова `procure_mapping`; PCP→PMP→UPnP, IPv4, 2 ч / 1 ч; сигнатуры hooks и место `after_handshake`; `incoming_filter` и его варианты; `max_incoming` не настраивается; кандидаты QNT без проверки класса IP; off-path пробы вне congestion control; `max_outgoing_bytes_per_second` не отдан; контроллеры noq и trait; `accept_conn_limit` не реализован; GHSA и RUSTSEC; release policy; FAQ: отключение relay «usually the wrong choice», ≈1 из 10 соединений.

**Выводы (не измерялись):** успех одновременного connect для EIM и неуспех для EDM, интервалы PTO; частота дубликатов; новое отображение после смены сети только по `Renew`/`Expired`; стоимость handshake; масштаб злоупотребления пробами QNT; поведение AppContainer и брандмауэра; игнорирование DSCP; эффект LEDBAT; достаточность окон 4/16 MiB.

## 9. Открытые вопросы для стенда

1. Одновременный connect между парами NAT: EIM+EIF, EIM+APDF, EDM, CGNAT, оба за одним NAT. Доля успеха, время до первого байта при `initial_rtt` 333 и 100 мс, число дубликатов.
2. Смена Wi-Fi/LTE и DHCP без relay: восстановление путей QNT, обновление `add_external_addr`, повторный проброс порта.
3. Проброс портов на 5–10 моделях роутеров: какой протокол сработал, внешний IP частный или 100.64, срабатывания SSDP в IDS и Windows Defender.
4. Связка AppContainer + Windows Firewall: какие capability и правила нужны для входящих UDP на фиксированный порт; занятость порта на IPv6 (`[::]:P` при занятом `0.0.0.0:P`).
5. 1 Гбит при RTT 20/80/150 мс: окна 1,25/4/8 MiB на поток, Cubic vs Bbr3; CPU и GSO на Windows.
6. Игра и раздача на общем аплинке: пинг и джиттер игры при паузе, при token bucket 20/50/80 % и при прототипе LEDBAT.
7. Нагрузка на открытый узел: поток Initial с одного или многих IP, `Retry`/`Ignore` в фильтре, CPU и память; злоупотребление `REACH_OUT` от модифицированного клиента.
8. Ответ n0 на upstream-запросы (фильтр QNT, rate-limit API, наблюдаемый адрес) — до заморозки протокола знакомства.
