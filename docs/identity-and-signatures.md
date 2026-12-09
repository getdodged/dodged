# Личность и подписи: кошелёк TON, signData и доверенность устройству

> **История.** Описывает снятые решения и не действует; что действует — [карта документов](../README.md), что снято — [история](history.md).

**Статус (13.11.2026): реализованы доверенность устройству `dodged_delegation` и билет входа `ticket/3`** — [`ticket.rs`](../launcher/crates/dodged-sdk-proto/src/ticket.rs), [протокол](open-protocol-v1.md) §8; там норма, и при расхождении прав код. Всё остальное здесь (голоса, отзывы, ответ лицензии, записи устройства, §5.2 и далее) — черновик, кода нет.

Документ 4 ноября 2026; **уточнено 04.11: адресация по формуле** (§5, [проект друзей](friends-messaging-design.md) §3.1–§3.6). **Единственный источник** по подписям вне сети TON: онлайн-проверка лицензии (MVP), позже друзья, сообщения, голоса и отзывы. Другие документы ссылаются сюда и форматы подписей не повторяют.

Связанные документы: [проект друзей и сообщений](friends-messaging-design.md), [спецификация сети](network-iroh-spec.md) §16, [конфиденциальность](privacy-and-identity.md), [контракты MVP](mvp-contracts.md) §3а, §4, [план MVP](mvp-plan.md).

## 1. Решения (приняты проверяющим и владельцем 04.11.2026)

| № | Решение | Почему |
| --- | --- | --- |
| 1 | **Корень личности — аккаунт TON**: ed25519-ключ кошелька и его адрес. Кошелёк — `launcher/crates/dodged-wallet`, версии V4R2 и V5R1. Любое внесетевое утверждение DODGED сводится к подписи этого кошелька | Аккаунт у нас и так один — кошелёк, без регистрации; лицензии и квитанции привязаны к тому же адресу |
| 2 | **Единый стандарт подписи кошелька — `signData` TON Connect**, тип `cell`. Совместимость с Tonkeeper и другими внешними кошельками — позже | Домен приложения и тип данных входят в подписанное, поэтому подпись нельзя выдать за транзакцию или за подпись другого приложения; формат публичный, есть эталонная реализация |
| 3 | **Два уровня.** Кошелёк напрямую подписывает `Delegation`, `Vote`, `Review`, `LicenseChallengeResponse`. Ключ устройства по доверенности подписывает частое: сообщения, статусы, подтверждения доставки, заявки и записи дружбы | Частые подписи без кошелька: ключ кошелька не трогается на каждое сообщение, отзыв устройства не требует смены сид-фразы |
| 4 | **Проверка без сети.** Адрес = f(версия кошелька, workchain, `wallet_id`, ключ); утверждение несёт эти параметры. Цепочка «запись → ключ устройства → `Delegation` → кошелёк → адрес» проверяется локально. Голос дополнительно — по `Receipt` `PAID` с доказательствами liteserver (пакет L1), с кэшем | Узлы и друзья проверяют записи без TON и без доверия узлу-хранителю |
| 5 | **Основной процесс подписывает только типизированные утверждения** (enum). WebView, роли и игра получают готовые записи. Подпись денег — как сейчас, с нативным подтверждением | Скомпрометированный WebView или игра не может подсунуть кошельку произвольные байты |
| 6 | **Форматы.** Подписанное кошельком — ячейки TON (TL-B) в `signData` `cell`. Частое — детерминированный двоичный формат с подписью ключа устройства и префиксом `dodged/rec/1/<kind>` | Ячейку позже может проверить контракт; частые записи короткие и дешёвые в проверке |
| 7 | **Ключ шифрования аккаунта** X25519 выводится из сид-фразы по отдельному пути, общий для всех устройств, указывается в `Delegation` | Друзья шифруют аккаунту, а не устройству; новое устройство читает почту без пересылки ключей |
| 8 | **Голос — «рекомендую / не рекомендую»** (±1). Голосует владелец любой оплаченной квитанции этой игры: платная — лицензия (ключ 0), бесплатная — донат или покупка. Голос публично связывает адрес TON с мнением (владелец согласен 04.11) | Накрутка стоит денег; один голос на адрес |

## 2. Модель

### 2.1 Корень и уровни

```text
адрес TON = hash(StateInit(code(версия), data(версия, wallet_id, ключ))), workchain
   └─ ключ кошелька (ed25519, только main)
        ├─ напрямую, signData cell: Delegation, Vote, Review, LicenseChallengeResponse
        └─ Delegation → ключ устройства (ed25519, случайный, DPAPI, только main)
                           └─ частые записи: сообщения, статусы, ack, дружба
   └─ ключ шифрования аккаунта (X25519, из сид-фразы, §6), объявлен в Delegation
```

### 2.2 Права доверенности

`rights:uint32`, битовая маска. Устройство подписывает запись вида, только если её бит выставлен.

**Действует сейчас (протокол v1, `spec/registry.json`, `delegation.rights`):** определены два бита — **4, `GAME_LOGIN`** (вход на серверы игр по билету) и **6, `PROPOSE`** (заявки предложений изменений, протокол §5.5). Биты 0–3 таблицы ниже — проект соцслоя: в v1 они в резерве и не выдаются (бит 2 отложен под `FRIEND`, бит 5 — под `PUBLIC_RECORD`; биты 0, 1, 3 не выдаются никогда — сообщений нет). Подписывающий ставит только определённые биты, проверяющий незнакомые пропускает.

| Бит | Право | Виды записей (§5.2) |
| --- | --- | --- |
| 0 | `MSG` | `msg`, `ack` |
| 1 | `PRESENCE` | `status` |
| 2 | `FRIEND` | `friend-req`, `friend-accept`, `friend-confirm`, `friendship`, `block` |
| 3 | `QUEUE` | `queue-cert` (сертификат `QK` очередей), `backup` |
| 4 | `GAME_LOGIN` | билет входа на сервер игры (`ticket/3`, протокол §8) |
| 5 | резерв | отложен под `PUBLIC_RECORD` |
| 6 | `PROPOSE` | заявка предложения изменений (`change/1`, протокол §5.5) |
| 7–31 | резерв | подписывающий не ставит; проверяющий пропускает |

Никогда не делегируются: деньги, `Vote`, `Review`, `LicenseChallengeResponse`, новая `Delegation`. Это не биты маски, а запрет в проверяющем: такие утверждения принимаются только с подписью кошелька.

### 2.3 Сроки и продление

- `expires − not_before` ≤ 30 суток. Основной процесс продлевает доверенность, когда осталось ≤ 7 суток, пока лаунчер запущен.
- **Продление** — новая `Delegation` с тем же ключом устройства и большим `seq`, без окон: деньги не затрагиваются, права не расширяются.
- **Первое включение соцфункций** и любое расширение `rights` — с нативным подтверждением (то же окно, что у подписи денег, без суммы).
- Часы: проверяющий билета входа принимает `not_before` и `signData.timestamp` не позже своих часов плюс сутки, `expires` — без допуска (протокол §8: свежесть билета даёт одноразовое число сервера, а не часы игрока). Для записей соцслоя (проект) — `not_before − 10 мин ≤ ts ≤ expires`.

### 2.4 Отзыв

- Отзыв — новая `Delegation` с большим `seq` и словарём `revoked` (ключи устройств, до 16: каждый — 32 байта билета).
- Правило: доверенность ключа `K` недействительна, если у того же аккаунта известна любая `Delegation` с большим `seq`, где `K ∈ revoked`. Отзыв монотонен: увиденный однажды, он действует всегда.
- Основной процесс держит ключ в `revoked`, пока не истекла самая поздняя доверенность этого ключа (≤ 30 суток).
- «Отозвать все устройства» — `Delegation` с `device_key = 0`, `rights = 0` и полным `revoked`.
- Каждая доверенность лежит в своей ячейке `BLAKE3("dodged/v1/deleg" ‖ ключ кошелька ‖ seq)` (§16 спецификации сети); свежие ищут запросом адресов `seq + 1 … seq + 8`, списков нет; проверяющий без сети пользуется кэшем. **Остаточный риск:** проверяющий без сети не узнает об отзыве до истечения доверенности (≤ 30 суток).

## 3. signData TON Connect: точная схема

Проверено 04.11.2026 по первоисточникам:
- спецификация: https://github.com/ton-blockchain/ton-connect/blob/main/spec/rpc.md, раздел `signData` (сырой файл — `raw.githubusercontent.com/ton-blockchain/ton-connect/main/spec/rpc.md`; путь `requests-responses.md` из старых ссылок отдаёт 404);
- эталонная проверка: https://github.com/ton-connect/demo-dapp-with-react-ui — `src/server/services/sign-data-service.ts`, `src/server/wrappers/wallets-data.ts`, `src/server/dto/check-sign-data-request-dto.ts`;
- кошелёк W5: https://github.com/ton-blockchain/wallet-contract-v5 — `contracts/wallet_v5.fc`, `README.md`, `Specification.md`.

### 3.1 Запрос и ответ

- Запрос: `{type: "text", text}`, `{type: "binary", bytes (base64)}`, `{type: "cell", schema (TL-B, UTF-8), cell (base64 BoC)}`; необязательные `network`, `from`. Если `schema` объявляет несколько типов, корень — **последний** объявленный.
- Ответ: `{signature (base64), address (raw), timestamp (unix, с), domain, payload}`. Публичного ключа и StateInit в ответе нет: dApp берёт их из подключения (`walletStateInit`).

### 3.2 Типы `text` и `binary`

```text
message   = 0xffff
          ‖ utf8("ton-connect/sign-data/")
          ‖ workchain: int32 BE ‖ hash адреса: 32 B
          ‖ len(domain): uint32 BE ‖ utf8(domain)          домен без схемы
          ‖ timestamp: uint64 BE
          ‖ ("txt" | "bin") ‖ len(payload): uint32 BE ‖ payload
signature = Ed25519(privkey, sha256(message))
```

Эталон совпадает байт в байт: `writeInt32BE(workChain)`, `writeUInt32BE(domain.length)`, `writeBigUInt64BE(timestamp)`, `"txt"`/`"bin"`, `writeUInt32BE(payload.length)`, `nacl.sign.detached.verify(sha256(message), sig, pubkey)`.

DODGED эти типы **не использует** для утверждений; они нужны только в векторах совместимости (§11).

### 3.3 Тип `cell` — наш формат

```text
message#75569022 schema_hash:uint32 timestamp:uint64 userAddress:MsgAddress
                 {n:#} appDomain:^(SnakeData ~n) payload:^Cell = Message;

payload  = beginCell().storeUint(0x75569022, 32).storeUint(crc32(schema), 32)
           .storeUint(timestamp, 64).storeAddress(userWalletAddress)
           .storeStringRefTail(appDomain).storeRef(cell)
signature = Ed25519Sign(payload.hash(), privkey)        подписывается hash ячейки
```

- `appDomain` — в DNS-формате TEP-81: метки в обратном порядке, каждая с `\0` (`stonfi.com` → `com\0stonfi\0`). Эталон: `encodeDomainDnsLike`.
- Для контракта спецификация перечисляет 6 проверок: подпись, префикс `0x75569022`, `schema_hash`, срок, адрес пользователя, домен.
- **Не подтверждено первоисточником:** вариант CRC-32 для `crc32(schema)` спецификация не называет. Эталон использует npm `crc-32` (`crc32.buf(utf8(schema)) >>> 0`); это стандартный CRC-32 (IEEE, полином `0xEDB88320`) — наш вывод, фиксируется векторами из эталона (§11).
- **Наш домен:** `appDomain = "dodged"` (одна метка, без TLD; в ячейке `dodged\0`). Веб-приложение с настоящим доменом не может получить у внешнего кошелька подпись с этим доменом. Для внешних кошельков позже добавится домен манифеста TON Connect — список допустимых доменов в проверяющем (§13).
- **Сеть** в подписанное `signData` не входит. Поэтому каждое наше утверждение несёт `network:int32` (`-239` mainnet, `-3` testnet), а `wallet_id` V5R1 сам различает сети.

### 3.4 Ключ и адрес в эталоне

- Ключ: сначала разбор `walletStateInit` (код сверяется с известными кодами кошельков, ключ читается из data), иначе get-метод `get_public_key`. Затем `contractAddress(workchain, stateInit) == address`.
- Срок в эталоне: отклоняется `timestamp < now − 15 мин`; будущее время не отклоняется. У нас — §2.3.
- Эталон **не проверяет** `is_signature_allowed` и расширения W5 (наблюдение по коду).

## 4. Адрес и версии кошелька

```text
wallet_ref$_ version:uint8 workchain:int8 wallet_id:int32 public_key:bits256 = WalletRef;
  version: 1 = V4R2, 2 = V5R1; прочие отклоняются
address = workchain : hash(StateInit{code: code(version), data: data0(version, wallet_id, public_key)})
```

| | V4R2 | V5R1 |
| --- | --- | --- |
| data | `seqno:uint32 wallet_id:uint32 public_key:uint256 plugins:dict` | `is_signature_allowed:int1 seqno:uint32 wallet_id:uint32 public_key:uint256 extensions:dict` |
| начальная data | `0, wallet_id, key, пусто` | `1, 0, wallet_id, key, пусто` |
| `wallet_id` у нас | `0x29a9a317` (698983191) | mainnet `0x7FFFFF11`, testnet `0x7FFFFFFD` |
| code hash | `feb5ff6820e2ff0d9483e7e0d62c817d846789fb4ae580c878866d959dabd5c0` (тест `check_code_hash` tonlib-core 0.26.11) | из кода tonlib-core 0.26.11; фиксируется вектором |

- Константы `wallet_id` — `tonlib-core` 0.26.11 (`wallet/versioned/mod.rs`: `DEFAULT_WALLET_ID`, `DEFAULT_WALLET_ID_V5R1`, `DEFAULT_WALLET_ID_V5R1_TESTNET`). Наш `TonWallet::new` для V5R1 берёт mainnet-значение и в testnet-отправке; утверждение несёт фактический `wallet_id`, так что проверка не зависит от этой особенности.
- Адрес считается от **начального** StateInit и не меняется после развёртывания. Поэтому офлайн-проверка доказывает, что ключ был начальным ключом этого адреса, но не что он действует сейчас.
- **V5R1 (из `wallet_v5.fc`):** get-методы `is_signature_allowed`, `seqno`, `get_subwallet_id`, `get_public_key`, `get_extensions`. Расширение может выключить подпись (2FA, восстановление). Подпись запрещается только при `~is_signature_allowed & extensions не пусто`. Меняют ли расширения ключ или код — мы не проверяли; поэтому онлайн-сверка читает фактическую data.
- **Онлайн-сверка (когда TON доступен, пакет L1):** прочитать состояние аккаунта кошелька с доказательством liteserver и разобрать data без get-метода: `public_key` должен совпасть; у V5R1 — `is_signature_allowed = 1` или расширений нет. Не развёрнут — верна только офлайн-проверка. Результат кэшируется на 24 ч. Обязательна для `LicenseChallengeResponse` и при приёме голосов хранителем; для частых записей — по возможности.

## 5. Форматы

### 5.1 TL-B утверждений кошелька (черновик)

Каждое утверждение — `payload:^Cell` сообщения §3.3; `schema` — точный текст ниже вместе с общими типами, корень последним. Префиксы — наши: у доверенности `0x6467xxxx` (буквы `dg`; с 11.11.2026, код — `DELEGATION_SCHEMA` в `dodged-sdk-proto`), у черновиков ниже, которых в коде нет, — прежние `0x6770xxxx`. Имена `gp_…` черновиков — прежние (GhostPlay): при реализации они станут `dg_…` с префиксом `0x6467xxxx`.

```text
wallet_ref$_ version:uint8 workchain:int8 wallet_id:int32 public_key:bits256 = WalletRef;

dodged_delegation#64670101 cell:bits256 network:int32 seq:uint32
    not_before:uint32 expires:uint32
    device_key:bits256 enc_key:bits256 rights:uint32
    revoked:(HashmapE 256 True) = DodgedDelegation;

gp_vote#67700201 cell:bits256 network:int32 game_id:uint64
    receipt_key:(Maybe uint256) value:int8 = GpVote;

gp_review#67700202 cell:bits256 network:int32 game_id:uint64
    receipt_key:(Maybe uint256) value:int8 lang:uint16 text:^Cell = GpReview;

gp_lic_challenge$_ server_key:bits256 nonce:bits256 channel:bits256 = GpLicChallenge;
gp_lic_resp#67700301 wallet:^WalletRef network:int32 game_id:uint64 sale:MsgAddressInt
    receipt_key:uint256 challenge:^GpLicChallenge = GpLicenseResponse;
```

| Поле | Смысл и ограничения |
| --- | --- |
| `cell` | Адрес ячейки базы записей: `BLAKE3("dodged/v1/<вид>" ‖ область ‖ субъект)` (проект друзей §3.2). Связывает подпись с видом, игрой (или `seq`) и ключом кошелька; сам не хранится |
| `seq` | Счётчик доверенностей аккаунта, растёт на 1; хранится в main; входит в адрес ячейки `deleg` |
| `not_before`, `expires` | unix, с; §2.3 |
| `device_key` | ed25519 ключ устройства; `0` — только отзыв |
| `enc_key` | X25519 ключ шифрования аккаунта (§6) |
| `revoked` | Словарь ключей устройств, ≤ 16 |
| `game_id` | `gameId:uint64` каталога. Адрес GameSale вычисляется из StoreRoot сети и `gameId`, адрес `Receipt(GameSale, адрес, receipt_key)` — формулой; `sale` в утверждении не нужен (уточнено 04.11) |
| `receipt_key` | `uint256`, как в `receiptAddress(owner, key)`; отсутствует (`nothing`) — 0, лицензия |
| `value` | `+1` рекомендую, `−1` не рекомендую, `0` голос снят |
| `ts` | Поля в payload нет: время утверждения — `signData.timestamp` (секунды), хранится как `u48`; LWW по `(ts, id)` (§3.1 проекта друзей) |
| `lang` | Код языка ISO 639-1 двумя буквами ASCII |
| `text` | UTF-8 snake, ≤ 4000 символов, ячейка ≤ 16 KiB BoC |
| `server_key` | Ключ игрового сервера (EndpointId или ключ, объявленный игрой) |
| `nonce` | 32 B от сервера, одноразовый, действует 60 с |
| `channel` | Привязка к соединению: `BLAKE3("dodged/chan/1" ‖ EndpointId клиента ‖ EndpointId сервера)` для iroh или TLS exporter для иного транспорта |

Подписанное утверждение вне базы записей (ответ лицензии) передаётся как `SignedClaim { message_boc, signature: 64 B }`; `message_boc` — BoC ячейки `Message` §3.3, `id = BLAKE3(message_boc)`.

**В базе записей** (`Vote`, `Review`, `Delegation`) BoC и `WalletRef` не хранятся — только компактные поля (проект друзей §3.3): ключ кошелька 32, `wref` 5 (версия u8, бит 7 — есть `receipt_key`; `wallet_id` u32), значимые поля, `ts` u48 6, подпись 64. Голос — 108 B (было ≈ 460 B). Workchain — только 0. Проверяющий восстанавливает `Message`: префикс и `schema_hash` по виду, `timestamp = ts`, `userAddress` из ключа, версии и `wallet_id` (§4), домен `dodged`, `payload` из адреса ячейки, своей `network`, `gameId` и хранимых полей; затем проверяет подпись над hash ячейки. Вид, область и субъект входят в подписанное через `schema_hash`, `userAddress` и `cell`, хотя не хранятся.

### 5.2 Частые записи ключа устройства

Детерминированная раскладка: целые — big-endian фиксированной ширины, байты — `len ‖ data`, порядок полей фиксирован, лишних байтов нет. Не postcard: там varint и правила, которые мы не контролируем.

```text
DevRecord {                      уточнено 04.11: адресация по формуле; 109 B + тело (было 175 B)
  v_kind: u8                     версия 1 (старшие 3 бита) ‖ номер вида (младшие 5), таблица ниже
  author: [u8; 32]               ключ кошелька автора; адрес TON — из wref доверенности
  seq: u32                       seq доверенности; сама Delegation — в ячейке deleg(author, seq)
  ts: u48                        миллисекунды UTC
  body_len: u16 ‖ body           ≤ 8 KiB
  sig: [u8; 64]
}
sig = Ed25519(device_sk, "dodged/rec/1/" ‖ kind_name ‖ 0x00 ‖ адрес ‖ все поля до sig)
адрес — ячейка или очередь, где лежит запись (для записи внутри конверта — адрес очереди Inbox/Requests);
ключ устройства не передаётся: это device_key доверенности (author, seq)
```

| `kind` | `kind_name` | Право | Где лежит |
| --- | --- | --- | --- |
| 1 | `msg` | `MSG` | внутри HPKE-конверта `Inbox` |
| 2 | `ack` | `MSG` | внутри конверта; подтверждение доставки `{msg_ids ≤ 64}` |
| 3 | `status` | `PRESENCE` | шифрованный `Slot` статуса |
| 4 | `friend-req` | `FRIEND` | внутри конверта `Requests` |
| 5 | `friend-accept` | `FRIEND` | внутри конверта |
| 6 | `friend-confirm` | `FRIEND` | внутри конверта |
| 7 | `friendship` | `FRIEND` | `{acct_A, acct_B, nonce, since}`; две записи — по одной от устройства каждой стороны |
| 8 | `block` | `FRIEND` | резервная копия |
| 9 | `queue-cert` | `QUEUE` | `{QK_pub, valid_until ≤ +30 суток}` |
| 10 | `backup` | `QUEUE` | `Slot` резервной копии |

Общей оболочки `Record` больше нет (уточнено 04.11): `ns`, `key`, `expires` вычисляются из адреса и вида, у конверта остаются только `ts` и `pow` (проект друзей §3.3). Подписанный `DevRecord` — внутри шифротекста. Записи кошелька (`GameVotes`, `GameReviews`, `deleg`) хранятся в компактной форме §5.1, отдельной подписи оболочки нет. `QK` подписывает `auth` и `Delete` доменом `dodged/rec/1/auth`.

## 6. Пути вывода ключей

| Ключ | BIP39 12/24 | TON 24 | Статус |
| --- | --- | --- | --- |
| Кошелёк ed25519 | SLIP-0010 `m/44'/607'/0'` | `PBKDF2-SHA512(entropy, "TON default seed", 100000)[0..32]` | Действует (`mnemonic.rs`), не менять |
| DODGED, индекс `n` | SLIP-0010 `m/44'/607'/0'/18256'/n'` (`18256` = `0x4750`, «GP») | `PBKDF2-SHA512(entropy, "DODGED seed/" ‖ n, 100000)[0..32]` | Зарезервировано |
| `n = 0` | X25519 ключ шифрования аккаунта: 32 B как секрет X25519 (clamping по RFC 7748) | то же | Вне MVP |
| `n = 1` | Ключ адреса резервной копии друзей | то же | Вне MVP |
| `n = 2…15` | Резерв | то же | — |

- Ключ устройства **не выводится**: случайный ed25519 при первом включении соцфункций, хранится под DPAPI в `social/device.key`. Иначе отзыв устройства ничего бы не значил.
- Компрометация выведенного ключа не раскрывает ключ кошелька: оба пути односторонние (HMAC-SHA512 / PBKDF2).
- Внешний кошелёк (Tonkeeper) сид-фразу не отдаёт; ключ шифрования для него — открытый вопрос (§13).

## 7. API основного процесса

Только main держит ключи кошелька и устройства. Вызывающий передаёт поля, main сам собирает ячейку, адрес ячейки `cell`, `network`, `timestamp` и домен и отдаёт запись в компактной форме §5.1.

```text
enum WalletClaim {                                     подпись кошелька, signData cell
  EnableSocial   { rights }                            нативное подтверждение; создаёт ключ устройства
  RenewDelegation                                      без окна; те же rights
  RevokeDevices  { device_keys ≤ 64 }                  нативное подтверждение
  Vote           { game_id, value }                    без окна; receipt_key выбирает main по своим Receipt
  Review         { game_id, value, lang, text }        без окна; текст проходит фильтр ссылок
  LicenseResponse{ server_key, nonce, channel }        без окна; game_id — запущенной игры, не из запроса
}
enum DeviceRecord { Msg, Ack, Status, FriendReq, FriendAccept, FriendConfirm, Friendship, Block, QueueCert, Backup }
```

| Кто вызывает | Что может |
| --- | --- |
| WebView | `Vote`, `Review`, `EnableSocial`, `RevokeDevices` по действию пользователя; `Msg` с текстом; результаты — готовые записи |
| Игровой процесс | Только `LicenseResponse` для своего `game_id`; `channel` main считает сам по соединению, которое видит роль сети, если оно идёт через iroh |
| Роль `net` | Ничего не подписывает кошельком; получает `QK` и готовые записи |
| Деньги | Отдельный путь, как сейчас: нативное подтверждение суммы и адреса |

Произвольных байтов, `signData text/binary` и сырых ячеек API не принимает.

**Распределение подписки платформы — не `signData`.** `Purchase(Period)` и `AddDeviceKey` — транзакции кошелька (путь «Деньги» выше), а не утверждения; отметки `Played` и отчёты `Served` подписывает ключ устройства, раздачу месяца запускает любой внешним `Distribute` ([контракт игрока](player-profile-spec.md), [контракты](mvp-contracts.md) §8а).

## 8. Проверка цепочки

Частая запись, без сети:
1. Разбор `DevRecord`, лимиты, известный `kind`.
2. `sig` ключом `device` с доменом `dodged/rec/1/<kind_name>`.
3. Найти `Delegation` по `(author, seq)`: в кэше, вложенную (первый контакт) или в ячейке `deleg` по формуле.
4. Проверить подпись кошелька под доверенностью (шаги 6–9).
5. Подпись шага 2 — ключом `device_key` этой доверенности; бит права для `kind`; `not_before − 10 мин ≤ ts ≤ expires`; `network` свой; ключ не в `revoked` известных `Delegation` с большим `seq`; `author` — ключ доверенности.

`SignedClaim` или компактная запись кошелька, без сети:

6. Префикс `0x75569022`; `schema_hash = crc32(schema)` ожидаемого типа; домен в списке допустимых; `timestamp ≤ сейчас + 10 мин`.
7. Префикс `payload` совпадает с типом; `cell` равен адресу ячейки, где лежит запись; `wref.version ∈ {1, 2}`.
8. Адрес из ключа и `wref` (§4) равен `userAddress`; в компактной форме `userAddress` собирается из них, и проверка входит в шаг 9.
9. Ed25519 `public_key` над hash ячейки `Message`.

Дополнительно:
- **`Vote`/`Review`:** `Receipt(GameSale(gameId), адрес, receipt_key)`, адрес по формуле, в состоянии `PAID` (или замороженная с хешем оплаченного состояния) с доказательством liteserver; доказательство в записи не хранится. `PAID` кэшируется у проверившего без срока (непередаваемая, возвратов нет), отказ — 24 ч. Плюс онлайн-сверка кошелька §4.
- **`LicenseChallengeResponse`** (сервер разработчика или игровой сервер): `nonce` выдан им и не использован, моложе 60 с; `server_key` — его ключ; `channel` совпадает с текущим соединением; `receipt_key = 0` для лицензии; `Receipt` `PAID` и онлайн-сверка кошелька. Ответ сервера — `{ok, valid_until ≤ 24 ч}`; повтор — новым вызовом.

## 9. Модель угроз

| Угроза | Мера | Остаточный риск |
| --- | --- | --- |
| Подпись выдана за транзакцию | Префикс `0x75569022` / `0xffff`, домен в подписи | Нет |
| Чужой сайт получает подпись для DODGED у внешнего кошелька | Домен `dodged` без TLD | Нет, пока список доменов не расширен |
| WebView или игра подписывают лишнее | Только типизированные утверждения, сборка в main | Ложный голос/отзыв своим аккаунтом; его можно снять |
| Пересылка ответа лицензии чужому серверу | `server_key`, `nonce` 60 с, `channel` | Для не-iroh транспорта — только если сервер даёт TLS exporter |
| Повтор утверждения | `seq`, `ts`, LWW, одноразовый `nonce` | Нет |
| Подпись в testnet принята в mainnet | `network` в утверждении, `wallet_id` | Нет |
| Украден ключ устройства | Срок ≤ 30 суток, права без денег и голосов, отзыв | До распространения отзыва: офлайн — до `expires` |
| W5 выключил подпись расширением | Онлайн-сверка data (§4) для голосов и лицензии | Офлайн-проверка частых записей этого не видит |
| Сид-фраза украдена | — | Полная потеря аккаунта, как у кошелька |
| Публичная связь адрес ↔ устройства ↔ мнения | Решение 8; ключ устройства публичен только в `Delegation` | См. [конфиденциальность](privacy-and-identity.md) |
| Вредонос под тем же пользователем Windows | DPAPI | Читает ключи, как и кошелёк |

## 10. MVP и позже

| Что | MVP | Позже |
| --- | --- | --- |
| `signData` `cell` в main, `WalletClaim::LicenseResponse` | ✓ | |
| Проверяющий: адрес из `WalletRef`, `SignedClaim`, `Delegation`, `DevRecord` (библиотека и тесты) | ✓ | |
| Векторы §11 | ✓ | |
| Онлайн-сверка кошелька в пакете L1 | ✓ (для лицензии) | |
| Выдача `Delegation`, ключ устройства, путь `n = 0` | | ✓ (друзья) |
| Друзья, сообщения, статусы | | ✓ |
| Голоса, затем отзывы | | ✓ (L1, L2 проекта друзей) |
| Внешние кошельки через TON Connect | | ✓ |
| Проверка утверждений контрактом | | ✓ |

## 11. Тестовые векторы

Получить из эталона TON Connect, не из нашего кода:
1. Ключ — публичный вектор из `launcher/crates/dodged-wallet/tests/public-vectors.json` (V4R2 и V5R1). Секретов проекта не использовать.
2. Скрипт Node (план: `tools/vectors/signdata.mjs`) повторяет `sign-data-service.ts` эталона: `@ton/core` (`beginCell`, `storeStringRefTail`, `contractAddress`), `tweetnacl`, `crc-32`. Версии закрепить в lock-файле.
3. Положительные векторы: `text` и `binary` (байты `message`, sha256, подпись), `cell` для каждого утверждения §5.1 (BoC, `schema_hash`, hash ячейки, подпись), адреса из `WalletRef` для V4R2 и V5R1 mainnet/testnet, `DevRecord` каждого вида; компактные голос, отзыв и `Delegation` (байты, восстановленная `Message`, `id`), адреса ячеек по формулам.
4. Отрицательные: чужой домен, неверный `schema_hash`, адрес не от этого ключа, перепутанный `wallet_id`, `network` другой сети, просроченная и отозванная `Delegation`, запись без нужного бита, `timestamp` +11 мин.
5. Файл (план): `launcher/crates/dodged-wallet/tests/vectors/signdata-v1.json`. Rust-тест сверяет байты и подписей, и ячеек.

В демо-репозитории тестов и фикстур нет (дерево проверено 04.11.2026); есть компонент `SignDataTester.tsx` и руководство `guides/sign-data.md` спецификации — не прочитаны.

## 12. Источники (проверено 04.11.2026)

- TON Connect `signData`: https://github.com/ton-blockchain/ton-connect/blob/main/spec/rpc.md
- Эталонная проверка: https://github.com/ton-connect/demo-dapp-with-react-ui/blob/master/src/server/services/sign-data-service.ts, https://github.com/ton-connect/demo-dapp-with-react-ui/blob/master/src/server/wrappers/wallets-data.ts
- W5: https://github.com/ton-blockchain/wallet-contract-v5/blob/main/contracts/wallet_v5.fc, https://github.com/ton-blockchain/wallet-contract-v5/blob/main/Specification.md
- `tonlib-core` 0.26.11 (локальный реестр cargo): `wallet/versioned/mod.rs`, `cell/test_boc.rs`
- Наш кошелёк: `launcher/crates/dodged-wallet/src/mnemonic.rs`, `lib.rs`; контракты: `contracts/src/model.tolk`, `game-sale.tolk` (`receiptAddress(owner, key: uint256)`, `gameId: uint64`)

## 13. Открытые вопросы

1. **Домен для внешних кошельков.** Нужен реальный домен манифеста TON Connect; до этого принимается только `dodged`. Кандидат — домен TON DNS (например, `dodged.ton`) со статическим манифестом; решить вместе с поддержкой внешних кошельков (вне MVP).
2. **CRC-32 схемы** — вариант не назван в спецификации; закрывается векторами из эталона.
3. **Ключ шифрования при внешнем кошельке — решено 04.11:** случайный ключ аккаунта X25519, созданный на первом устройстве и указанный в `Delegation`. На новое устройство он переносится зашифрованным при сопряжении устройств; при потере всех устройств ключ меняется новой `Delegation`, недоставленные конверты теряются. Вывод ключа из подписи кошелька отклонён: подпись `signData` содержит timestamp и не обязана быть воспроизводимой у внешнего кошелька.
4. **Смена ключа/кода расширениями W5** не исследована; пока — онлайн-сверка data.
