Независимый отчёт агента, 2026-11-01. Область: как Rust/Tauri-лаунчер читает и проверяет состояние TON (лицензии, релизы, grants), отправляет и отслеживает транзакции. Только чтение репозитория; vault/seed не открывались; сборки и установки не выполнялись.

# Глубокая проверка: TON-клиент лаунчера

## 1. Краткий вывод

- Требование спецификации («проверка относительно доверенного masterchain, а не согласие нескольких RPC») верное, но **ни одна часть текущего кода и выбранного стека его не выполняет**: кошелёк читает баланс через TON Center/TONAPI (`rpc.rs:111–115` (файл удалён 04.11, L1 этап 4)), а `tonlib-core` в зависимостях — только cells/адреса, без проверки proofs.
- Pure-Rust lite-клиенты для TON (ton_liteapi, ton_lc, tonutils-rs) на 2026-11-01 **не проверяют** цепочку блоков и подписи валидаторов. Своя реализация на Rust — отдельный криптографический проект.
- С 9 апреля 2026 mainnet работает на новом консенсусе (~400 мс между блоками). Формат подписей блоков сменился: появился `signatureSet.simplex`. Старый или самописный код проверки без поддержки этого формата неработоспособен.
- **Рекомендация:** отдельный процесс-sidecar `dodged-ton` без ключей, на Go [tonutils-go](https://github.com/xssnick/tonutils-go) v1.19.x (MIT, активен, умеет `ProofCheckPolicySecure`, `VerifyProofChain` и подписи Simplex). Доверенный key block закрепляется в утверждённом релизе лаунчера; запросы идут к нескольким liteservers; данные контрактов разбираются из **доказанного account state**, а не из ответа `runGetMethod`. Подписание остаётся в Rust signer, sidecar только рассылает готовый BOC. Эталоном для дифференциальных тестов служит `tonlibjson.dll` из официального релиза; в продукт его не включать.
- Главные риски:
  - неверно заданная точка доверия (по умолчанию tonutils-go доверяет первому полученному блоку);
  - «свежесть» не определена числом, поэтому eclipse одним liteserver может скрыть отзыв релиза;
  - результат getter без локального исполнения не доказан;
  - нет клиентского протокола «неизвестный результат отправки» (риск двойной оплаты и путаницы в UI);
  - liteserver видит адрес кошелька, адреса AccountLibrary и интерес к играм; проверка чужих лицензий раскрывает социальный граф;
  - LGPL у tonlib при статической линковке.
- Уверенность: высокая по фактам библиотек и протокола (исходники и документация проверены), средняя по оценкам размера и производительности (не измерялись).

## 2. Находки

| ID | Серьёзность | Место | Суть | Рекомендация | Уверенность |
|---|---|---|---|---|---|
| TC-01 | P0 | [спецификация:110](../../Децентрализованный%20магазин%20игр%20—%20iroh.md), [transport:127](../transport-architecture.md), `rpc.rs:111` (файл удалён 04.11, L1 этап 4) | Проверяющий клиент не выбран и отсутствует. Pure-Rust crates не проверяют proofs: [tonutils-rs](https://lapismyt.github.io/tonutils-rs/) прямо пишет «not yet … proof-verifying»; [ton_liteapi](https://docs.rs/crate/ton_liteapi/latest) 0.2.0 не менялся с 2024-11-29 (crates.io, 2026-11-01). | Принять решение §3 до кода EntitlementProvider; до этого mock не заменять «доверенным RPC» молча. | Высокая |
| TC-02 | P0 | [tonutils-go api.go](https://github.com/xssnick/tonutils-go/blob/master/ton/api.go) (`NewAPIClient`; `GetMasterchainInfo`, block.go:514–534), 2026-11-01 | По умолчанию политика `Fast` («without master block checks»). `Secure` без `SetTrustedBlock` доверяет **первому** блоку от сервера (печатает только WARNING). tonlib тоже стартует от `init_block` конфига ([LastBlock.cpp](https://github.com/ton-blockchain/ton/blob/master/tonlib/tonlib/LastBlock.cpp)). `global.config.json`, скачанный по HTTPS, сам не является корнем доверия. | Закрепить key block (`seqno`, `root_hash`, `file_hash`) внутри манифеста релиза лаунчера, утверждённого UpdateRegistry/multisig. Хранить последний проверенный key block локально, монотонно. Явно запретить `Fast`/`Unsafe` (тест на конфигурацию). | Высокая |
| TC-03 | P1 | [спецификация:111, 183](../../Децентрализованный%20магазин%20игр%20—%20iroh.md) | Proof chain доказывает **подлинность** блока, но не то, что он последний. Один liteserver может отдавать старый валидный блок и тем скрыть отзыв или новый релиз. «Свежее подтверждённое состояние» не задано числом. | Опрашивать ≥3 liteservers минимум 2 разных операторов. Брать максимальный `seqno` с валидной цепочкой: подделать более новый блок нельзя. Для активации исполняемого релиза требовать `now − gen_utime ≤ Δ` (предложение: 120 с) и `seqno ≥` последнего сохранённого. Время активации считать по `gen_utime` доказанного блока, не по локальным часам. Расхождение часов > Δ показывать как ошибку, не как «нет обновлений». | Высокая |
| TC-04 | P1 | [ton-contract §8](../ton-contract-architecture.md), [спецификация:168](../../Децентрализованный%20магазин%20игр%20—%20iroh.md); [runmethod.go](https://github.com/xssnick/tonutils-go/blob/master/ton/runmethod.go) (стр. 95–138) | `runSmcMethod` с proof доказывает состояние аккаунта, но стек результата приходит от сервера: tonutils-go сверяет только state proof и затем разбирает `t.Result`. Getter `license()`/`licensePage()` через удалённый вызов не доказан. | В EntitlementProvider/ReleaseProvider разбирать `data` доказанного аккаунта собственным Rust-парсером по закреплённой схеме Tolk-storage. Дополнительно сверять `code hash` с закреплённым. Дифференциальный тест «Rust-парсер == getter в Sandbox/эмуляторе» на каждую версию кода. Локальный TVM ([libemulator.dll](https://github.com/ton-blockchain/ton/releases/tag/v2026.10) 9,4 МБ или пакет `tvm` в tonutils-go) — только при необходимости и для тестов. | Высокая |
| TC-05 | P1 | [ton-contract §5–6, :117, :277](../ton-contract-architecture.md) | Контрактная часть recovery описана, клиентская нет. Не определено: что делать, если external message разослан, а результат неизвестен; когда разрешён повторный Buy. Новый Buy с новым nonce при живом старом дал бы двойной escrow (по §6 вернётся как `AlreadyOwned`, но газ потерян, а UI запутан). | Протокол клиента в §4.4 ниже: `valid_until` ≤ 60–120 с, ожидание по доказанному `seqno` кошелька, TEP-467 normalized hash, запрет нового Buy для той же игры до terminal-ответа, далее `activeOperation(owner)`. | Высокая |
| TC-06 | P1 | [docs.ton.org/subsecond](https://docs.ton.org/subsecond) (2026-11-01); [Streaming API](https://docs.ton.org/ecosystem/api/toncenter/streaming/overview) | Streaming v2 даёт `pending → confirmed → finalized` и `trace_invalidated`; pending — спекулятивная эмуляция. В liteserver появился API `liteServer.nonfinal.*`. | Pending/streaming и nonfinal использовать только для индикатора «обрабатывается». Entitlement и активацию — только по финализированному блоку с proof. Записать это в спецификацию. | Высокая |
| TC-07 | P1 | [privacy:57, 62](../privacy-and-identity.md), [спецификация:500](../../Децентрализованный%20магазин%20игр%20—%20iroh.md) | Liteserver видит IP плюс адреса кошелька, своей AccountLibrary, GameSale интересующих игр, а при проверке чужих оценок — адреса библиотек авторов, то есть интересы и социальный круг. TON docs: публичные liteservers «suitable for testing only». | Свой liteserver (минимум 2) **плюс** публичные **плюс** пользовательский список. Запросы чужих лицензий распределять случайно между серверами и группировать страницей. Кэшировать. Предпочитать доказательства, приложенные автором (TC-10). Tor/SOCKS: ADNL-TCP — обычный TCP, технически осуществимо, но поддержка dialer в tonutils-go не проверена; это отдельная функция. В privacy-документ добавить строку «проверка лицензий/релизов». | Средняя |
| TC-08 | P1 | [LICENSE.LGPL монорепо TON](https://github.com/ton-blockchain/ton/blob/master/LICENSE.LGPL); [tonlib-sys build.rs](https://docs.rs/crate/tonlib-sys/latest/source/build.rs) 2026.10.0 | tonlib/emulator распространяются под LGPL v2. tonlib-sys по умолчанию собирает **статически** (`TONLIBJSON_STATIC ON`, `EMULATOR_STATIC ON`). Для закрытого лаунчера это обязательство обеспечить перелинковку. | Если tonlib в продукте — только динамическая `tonlibjson.dll` и уведомление LGPL. Лучше держать tonlib только в тестах. Владельцу решить вопрос лицензии лаунчера. | Высокая (факт), юр. вывод не консультация |
| TC-09 | P2 | [tonlib-rs README](https://github.com/ston-fi/tonlib-rs) (2026-11-01) | Prerequisites только Linux/macOS. tonlib-sys клонирует и собирает весь C++-монорепо (форк STON.fi) через CMake. docs.rs сообщает о сбое сборки 2026.4–2026.5. Последний push в tonlib-rs — 2026-08-12, `tonlib-client` 0.26.11 от 2026-06-03. | Не брать tonlib-rs/tonlib-client для Windows-продукта. `tonlib-core` оставить для cells/адресов/V5R1 в signer. | Высокая |
| TC-10 | P2 | [спецификация:104](../../Децентрализованный%20магазин%20игр%20—%20iroh.md), [transport:112](../transport-architecture.md) | Проверка лицензий авторов оценок требует одного запроса на автора; на масштабе это нагрузка на liteserver и утечка интересов. Не определено, как «проверяемое разрешение» связывает social key и TON-адрес. | (а) Положительный кэш `(owner, gameId, family) → Paid` с id блока: в v1 paid state не удаляется ([ton-contract §11](../ton-contract-architecture.md)), до введения refund-политики кэш монотонен. (б) Отрицательный кэш с TTL. (в) **Самодоказывающая запись**: автор прикладывает account+shard proof к mc-блоку; получатель проверяет только принадлежность блока своей цепочке через `prev_blocks` (`OldMcBlocksInfo`) или backward link. Нужен прототип. (г) Социальный ключ делегируется подписью ed25519 ключа кошелька; pubkey берётся из StateInit (адрес = hash StateInit стандартного V5R1) или доказанных data кошелька. (д) Лимиты IPC на запросы проверки от worker. | Средняя |
| TC-11 | P2 | [ton-contract §3, §14](../ton-contract-architecture.md) | Адреса вычисляются из закреплённого code, но в документах нет проверки **code hash доказанного аккаунта** и закрепления адресов StoreRoot/UpdateRegistry в релизе. | Закрепить в манифесте лаунчера: адреса Root/Registry, hashes code families, доверенный key block. Перед разбором data проверять `code_hash` и `status=active`. Frozen/uninit — отдельное состояние «неизвестно», не «нет лицензии». | Высокая |
| TC-12 | P2 | [network-payments:197–200](../network-payments.md), [launcher-architecture:124](../launcher-architecture.md) | Компонент «TON adapter: отправка, наблюдение trace» описан рядом с signer без явного размещения по процессам. Риск: проверяющий код окажется в worker или получит signer API. | Зафиксировать процессы: signer (Rust, ключи) → готовый BOC → `dodged-ton` (без ключей, только сеть и проверка) → core (политика). Worker получает только ограниченный запрос «проверить лицензию X» с квотой. | Высокая |
| TC-13 | P2 | [спецификация:111, 274](../../Децентрализованный%20магазин%20игр%20—%20iroh.md) | Офлайн-политика задана для запуска; не задано для **установки платной игры из локального кэша офлайн** и для отображения возраста проверки. | Хранить `(seqno, gen_utime, root_hash)` последней проверки и показывать «проверено N назад». Решение владельца — в §5. | Средняя |
| TC-14 | P2 | `global.config.json` (2026-11-01: 18 liteservers, `init_block` 46894135, 1 hardfork) | При hardfork прежняя цепочка доказательств обрывается; длительный офлайн означает длинную forward chain по key blocks. | Обновление доверенного key block — обычный утверждённый релиз лаунчера; ручной путь восстановления описать. Тест «офлайн 6 месяцев» на testnet/archive. | Средняя |
| TC-15 | P3 | [спецификация:183](../../Децентрализованный%20магазин%20игр%20—%20iroh.md), [ton-contract:279](../ton-contract-architecture.md) | Ссылка «Проверка состояния TON» ведёт на страницу ADNL-TCP; правильный первоисточник — [verifying liteserver proofs](https://docs.ton.org/foundations/proofs/verifying-liteserver-proofs). Network-audit уже ссылается верно. | Заменить ссылки. | Высокая |
| TC-16 | P3 | [wallet README «Сеть»](../../launcher/crates/dodged-wallet/README.md) | Баланс останется на HTTP RPC с `verified=false`. После появления sidecar это будет второй, непроверенный путь. | Перевести баланс на тот же провайдер. HTTP-путь удалить, а не держать режимом (правило «без переходных режимов»). | Высокая |

## 3. Сравнение библиотек и рекомендация

Что нужно доказать для утверждения «аккаунт X имеет состояние S в mc-блоке B» ([TON docs](https://docs.ton.org/foundations/proofs/verifying-liteserver-proofs), 2026-11-01):

1. Доверенный старт: закреплённый key block.
2. Forward/backward block links до B. Каждый forward-шаг проверяется подписями валидаторов (≥2/3 веса) текущего набора из config доказанного key block; при смене набора идёт переход через key block. С 2026-04 подписи бывают ordinary и simplex.
3. Header proof блока B даёт `state_hash` masterchain.
4. `shard_proof`: блок шарда B' входит в `shard_hashes` McStateExtra блока B.
5. Account proof: `ShardAccounts` в state шарда B' содержит аккаунт X с hash S; state BoC совпадает с этим hash.
6. Свежесть: `gen_utime(B)` относительно часов плюс максимум `seqno` по нескольким серверам (TC-03).

| Вариант | Проверка proofs | Поддержка / дата | Windows / размер | Лицензия | Вывод |
|---|---|---|---|---|---|
| **tonutils-go** (Go sidecar) | Да: `ProofCheckPolicySecure`, `VerifyProofChain`, `CheckAccountStateProof*`, `CheckBlockSignaturesSimplex` ([proof.go](https://github.com/xssnick/tonutils-go/blob/master/ton/proof.go)). Результат getter не доказан (TC-04). | v1.19.1, 2026-10-14; 685★; по сути один основной автор (риск bus factor) | Pure Go, кросс-сборка без cgo — предположение. Размер не измерен (оценка 15–30 МБ). | MIT | **Рекомендуется** как sidecar Tauri (`externalBin`) с узким stdio JSON-RPC. |
| tonlibjson через FFI: [tonlib-rs](https://github.com/ston-fi/tonlib-rs)/tonlib-sys или прямой `tonlibjson.dll` | Да: эталон core-команды; BlockProofChain validate, init_block → last key block ([LastBlock.cpp](https://github.com/ton-blockchain/ton/blob/master/tonlib/tonlib/LastBlock.cpp)) | Монорепо v2026.10 от 2026-10-19; tonlib-rs — 2026-08-12 | tonlib-rs: Windows не документирован, полная C++-сборка. Готовый `tonlibjson.dll` 16,1 МБ в [релизе v2026.10](https://github.com/ton-blockchain/ton/releases/tag/v2026.10). | LGPL v2 (TC-08); tonlib-rs — MIT | Запасной вариант и **оракул для тестов**. В продукт — только динамически. JSON API непрозрачен для «самодоказывающих» записей. |
| Pure-Rust: ton_liteapi 0.2.0, ton_lc 0.1, tonutils 1.1.0, adnl 2.0 | **Нет** (только транспорт/TL) | ton_liteapi/adnl — 2024; tonutils-rs активен, 4★ | Да | MIT | Только транспорт. Порт proof.go на Rust — фаза 2, с дифференциальными тестами против tonutils-go и tonlib. |
| tycho-types / tycho-vm (Broxus) | Типы и VM для Tycho/Everscale; совместимость с TON-proofs не проверена | 2026-10-08 | Rust | Apache-2.0 | Не для v1; возможен источник TL-B/VM при Rust-порте. |
| tongo (Tonkeeper, Go) | Проверка proofs в README liteapi не описана; не проверено | push 2026-10-19 | Go | MIT | Альтернатива tonutils-go только после проверки исходников. |
| JS [ton-lite-client](https://github.com/ton-core/ton-lite-client) | README не описывает проверку proofs | push 2025-09-24 | JS в WebView | — | Не подходит: неверный домен доверия (UI) и нет подтверждённой проверки. |
| TON Center v2/v3, TONAPI, Streaming | Нет, доверие оператору | без ключа 1 rps ([rate limit](https://docs.ton.org/ecosystem/api/toncenter/rate-limit)) | HTTP | — | Только ускорение: подсказки, streaming-статус, резервный `sendBoc`. Права не определяют. |
| Свой liteserver | Сервер не заменяет проверку на клиенте | — | Linux-сервер, затраты | — | Нужен для доступности (публичные — «testing only»). Клиент всё равно проверяет proofs. |

Почему не tonlib в продукте: C++-поверхность атаки, LGPL, тяжёлая сборка, а самое главное — JSON API не отдаёт сырые proofs для переиспользования в социальном слое. Почему не свой Rust сразу: консенсус Simplex и TL-B блоков меняются (GlobalVersions), а ошибка в проверке подписи даёт полный обход модели доверия.

## 4. Рекомендуемая архитектура

### 4.1 Процессы
- **signer** (Rust, dodged-wallet): единственный держатель ключей. Строит V5R1 external (tonlib-core) только для разрешённых шаблонов Buy/Cancel/Resume/ClaimCredit/SettleBatch и отдаёт BOC.
- **dodged-ton** (sidecar, tonutils-go): без ключей. Операции: `verifiedMasterchain()`, `verifiedAccount(addr, minSeqno)` → `{mcBlockId, genUtime, codeHash, dataBoc, proofBundle}`, `broadcast(boc)` на ≥3 liteservers и опционально TON Center, `findTx(wallet, seqno | normHash)`. Пул liteservers: закреплённые и пользовательские. Хранит состояние только кэша блоков.
- **core** (Rust): EntitlementProvider, ReleaseProvider, GrantReader. Разбор data по закреплённым схемам, политика свежести, кэш, офлайн. Worker обращается к core через квотируемый IPC, напрямую к sidecar — никогда.

### 4.2 Провайдеры
- **EntitlementProvider:** библиотека = вычисленный адрес AccountLibrary(root, owner, family) для всех разрешённых families. Paid по доказанной data плюс проверенный `code_hash`. Положительный результат кэшируется постоянно (с блоком), отрицательный — TTL 10 мин. Для запуска установленной игры офлайн достаточно кэша.
- **ReleaseProvider:** UpdateRegistry и ReleaseRecord. Активация по `gen_utime ≥ activationAt` доказанного блока, свежесть Δ. Хранится монотонно: `sequence`, revoked, `sourcesRevision`. Без свежести новые исполняемые файлы не активируются. Старый отозванный релиз блокируется по последнему известному состоянию.
- **GrantReader:** тот же механизм для NetworkGrant (nonce/cursor из доказанного state) — до отправки SettleBatch и после неё.

### 4.3 Чужие лицензии (социальный слой)
Порядок проверки:
1. Подпись записи и делегирование social key.
2. Приложенный proof bundle, если блок старше текущего — через доказательство в `prev_blocks`.
3. Иначе собственный запрос через случайный liteserver, с квотой на автора и тему.
4. Без ответа — `unknown`, в рейтинг не идёт.

На одну тему нужен один запрос на автора за всё время (монотонность Paid).

### 4.4 Отправка и отслеживание покупки
Состояния UI: `Подписано → Разослано (normHash) → Включено (tx в доказанном блоке) → Preparing/SettledAwaitAck → Активно` | `Отклонено` | `Неизвестно`.

1. Перед подписью доказанно прочитать `seqno` кошелька и `activeOperation(owner)` выбранной GameSale. Если есть активная операция — предлагать Resume/Cancel, не Buy.
2. External: `valid_until = now + 90 с`, фиксированный `seqno`. Сохранить на диск `{normHash (TEP-467), seqno, valid_until, gameId, purchaseNonce}` **до** рассылки.
3. Рассылать на несколько liteservers; повторная рассылка того же BOC безопасна, потому что seqno защищает от повтора.
4. Успех: доказанный `seqno > N` и tx кошелька с этим normHash. Дальше следить за trace GameSale → AccountLibrary по доказанным state, а не по индексатору.
5. Отказ: `valid_until` прошёл по `gen_utime` доказанного блока, а `seqno` = N. Только тогда разрешена новая подпись.
6. После перезапуска: восстановление по сохранённой записи и `activeOperation`. Новый Buy той же игры заблокирован до терминального ответа.

### 4.5 Тест-план
1. Unit/векторы: проверка цепочки на записанных mainnet и testnet ответах, включая ordinary и simplex подписи, смену набора валидаторов и hardfork. Подмены: блок, подпись, shard proof, account proof, `code_hash`. Каждая подмена должна давать отказ.
2. Дифференциальный тест: tonutils-go ↔ `tonlibjson.dll` ↔ Sandbox getter для одних и тех же аккаунтов. Rust-парсер data ↔ getter на каждой версии Tolk-кода.
3. Eclipse: 1 из 3 серверов отдаёт старый валидный блок → выбран максимум. Все серверы старые → «нет свежести», активация запрещена. Смещение часов ±10 мин.
4. Политика: `Fast`/`Unsafe` или пустой trusted block → ошибка старта (тест конфигурации).
5. Отправка (testnet): потеря ответа liteserver, двойная рассылка, истечение `valid_until`, перезапуск между шагами, bounce Prepare, `AlreadyOwned`. Двойного списания principal нет.
6. Офлайн: запуск разрешённой версии без сети; новый релиз без свежести не активируется; офлайн 6 месяцев → forward chain.
7. Приватность: журнал запросов sidecar; worker не может запрашивать без квоты; seed/ключи отсутствуют в процессе sidecar (проверка аргументов, environment, IPC).
8. Нагрузка: 10 тыс. авторов оценок → число запросов и кэш-попадания; самодоказывающие записи (прототип).

## 5. Проверено по первоисточникам и предположения

**Проверено 2026-11-01:**
- tonutils-go: MIT, релизы v1.19.0/1 (2026-10-08/14); `ProofCheckPolicy` Unsafe/Fast/Secure, умолчание Fast, доверие первому блоку без `SetTrustedBlock` (api.go, block.go); подписи simplex (proof.go); runmethod проверяет только state proof.
- tonlib-sys 2026.10.0: статическая сборка, форк STON.fi.
- tonlib-rs: README только Linux/macOS, MIT.
- Релиз монорепо v2026.10: `tonlibjson.dll` 16,1 МБ, `libemulator.dll` 9,4 МБ; LICENSE.LGPL v2.
- tonlib LastBlock: init_block → key block chain.
- crates.io: ton_liteapi 0.2.0 (2024-11-29), tonutils 1.1.0, tycho-vm 0.3.7, tonlib-core 0.26.11.
- docs.ton.org/subsecond: ~400 мс с 2026-04-09; публичные liteservers «for testing only»; Streaming v2 pending/invalidated.
- TEP-467 Active.
- global.config: 18 liteservers.
- TON Center: без ключа 1 rps.
- Локальный код: `rpc.rs`, Cargo.toml (tonlib-core =0.26.11, reqwest).

**Предположения (не проверены):**
- размер Go-sidecar и время синхронизации;
- поддержка SOCKS/кастомного dialer в tonutils-go;
- наличие проверки proofs в tongo и ton-lite-client;
- совместимость tycho-* с TON;
- осуществимость доказательства через `prev_blocks` для самодоказывающих записей;
- tonlib-core способен собрать V5R1 external с нужными шаблонами;
- лимиты собственных и публичных liteservers при масштабе.

## 6. Вопросы владельцу

1. Лаунчер будет закрытым или открытым? От ответа зависит допустимость LGPL-компонентов (TC-08).
2. Согласны ли вы на Go-sidecar внутри Rust/Tauri-продукта (второй toolchain, второй язык аудита) ради готовой проверки proofs? Или выделить бюджет на Rust-порт с внешним аудитом?
3. Бюджет на собственные liteservers (минимум 2, разные площадки)? Допустим ли список серверов, редактируемый пользователем?
4. Порог свежести Δ для активации исполняемых релизов (предложение 120 с) и для покупки?
5. Разрешать ли офлайн-установку платной игры из локального кэша при положительной кэшированной лицензии?
6. Нужен ли Tor/прокси для TON-запросов в первом выпуске, или это будущая функция?
7. Будет ли refund с отзывом лицензии? От этого зависит монотонный кэш «Paid» (TC-10).
