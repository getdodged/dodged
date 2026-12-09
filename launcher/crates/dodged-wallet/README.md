# DODGED wallet: development preview

Отдельный локальный модуль кошелька. Первый запуск: создать 12 слов или импортировать свою фразу. Windows защищает локальное хранилище через DPAPI текущего пользователя; пароль приложения, серверный аккаунт и логин не требуются. Модуль вычисляет адрес стандартного TON-кошелька, подписывает переводы, которые собрал основной процесс, и держит ключ устройства лаунчера (доверенность, билет входа на сервер), ключ узлов доски (`SetNodes`) и ключ плана VIP (`UpdatePlan`), выводимые из фразы. В сеть крейт не ходит: подписанное отправляет лаунчер, баланс и историю читает `dodged-ton`. Jetton и TON Connect нет. Это development preview без аудита для хранения денег.

## Форматы и совместимость

- Новая фраза: **12 английских слов BIP39**, 128 бит энтропии от системного CSPRNG, штатный checksum. BIP39 seed с пустой mnemonic passphrase → SLIP-0010 Ed25519 по фиксированному пути `m/44'/607'/0'`.
- Импорт: 12 слов BIP39; 24 слова BIP39 или отдельный классический **TON mnemonic**. Для TON используются HMAC-SHA512 и PBKDF2-SHA512 с TON salts/version check, а не BIP39 derivation. Если 24 слова проходят обе проверки, автоматический выбор запрещён: пользователь должен указать исходный формат.
- Пароля приложения нет. Дополнительные BIP39 passphrase и TON mnemonic password не поддерживаются. Иной derivation path, subwallet index или wallet ID тоже не поддерживается.
- Контракты: V4R2 (`wallet_id=0x29a9a317`) и V5R1 (`wallet_id=0x7fffff11`), workchain 0, mainnet. Публичный адрес — URL-safe non-bounceable; raw address тоже возвращается. Одинаковая фраза в разных схемах или версиях контракта может дать разные адреса. При восстановлении в другом приложении нужен тот же формат/путь/контракт.

В [действующей документации TON](https://docs.ton.org/contracts/standard/wallets/mnemonics) новые 12-word multichain фразы рекомендованы отдельно от 24-word TON. Реализация TON mnemonic сверена с [исходником @ton/crypto](https://github.com/ton-org/ton-crypto/blob/master/src/mnemonic/mnemonic.ts), SLIP-0010 — с [официальным SDK helper](https://github.com/ton-org/ton-crypto/blob/master/src/hd/ed25519.ts) и [спецификацией SLIP-0010](https://github.com/satoshilabs/slips/blob/master/slip-0010.md).

`tonlib-core = 0.26.11` используется только для стандартных StateInit/address из **публичного** ключа. Его mnemonic/signing helpers не вызываются; секретный ключ ему не передаётся. Это pure Rust crate, не C++ tonlib, не full node. Криптографические примитивы — RustCrypto; derivation фиксирован, без самодельных алгоритмов шифрования.

## API интеграции

`WalletStore::new(app_data)` принимает доверенный абсолютный `%LOCALAPPDATA%/DODGED`. Он управляет только `app_data/wallet/`, отдельно от игр, runtime и сохранений. `WalletStore` можно клонировать; клон разделяет pending challenge, но не содержит seed или ключей между операциями.

| Вызов | Результат / побочные эффекты |
| --- | --- |
| `status()` | Локально открыть DPAPI blob, проверить integrity/identity, вернуть только public status; без сети |
| `create_local(version)` | Создать один кошелёк с 12 словами; `backupConfirmed=false`; фраза не возвращается |
| `import_local(phrase, version, scheme: Option<MnemonicScheme>)` | Импортировать один кошелёк; `backupConfirmed=true`; `None` разрешён только при однозначной схеме |
| `export_local()` | Явно получить `SecretString`; backup flag не меняется |
| `begin_backup_local()` | Создать challenge с 3 уникальными one-based позициями; фразы в challenge нет |
| `confirm_backup_local(challenge_id, [answer; 3])` | Проверить слова и атомарно записать `backupConfirmed=true` |
| `chain_address(testnet)`, `default_wallet_id(testnet)` | Адрес и `wallet_id` для чтений цепи основным процессом; только после подтверждённой резервной копии |
| `sign_transfer_until(messages, seqno, wallet_id, valid_until)` | Подписанное внешнее сообщение (BoC) с переводами, которые собрал вызывающий; ключ выводится внутри крейта и его не покидает; отправляет лаунчер |
| `device_public_key()` | Открытый ключ устройства лаунчера; создаётся при первом обращении, хранится под DPAPI рядом с vault, у каждого аккаунта свой |
| `nodes_public_key()`, `nodes_signer()` | Ключ узлов доски, выводимый из фразы (`Propose.nodeKey`, `SetNodes`, домен `DODGED.nodes.v1`) |
| `vip_public_key()`, `vip_signer()` | Ключ плана VIP, выводимый из фразы (`BuyVip.vipKey`, `UpdatePlan`, домен `DODGED.vip.v1`) |
| `export_sdk_session(state_dir, testnet, …)` | Обновить `state/sdk-session.json` (атомарно: временный файл, `sync_all`, переименование): ник и доверенность кошелька ключу устройства (`signData`); секретов в файле нет, игре он не передаётся |
| `sign_auth_ticket(state_dir, testnet, game_key, …)` | Билет `ticket/3` для сервера игры, подписанный ключом устройства (протокол §8) |
| `sign_change(kind, seq, payload)` | Подписать обновление подборки куратора или профиля ключом кошелька |

`SecretString::new(String)` принимает владение секретом; `expose()` — явный доступ к строке. Нет `Clone`, `Display` или `Serialize`; `Debug` скрывает содержимое. Обёртки IPC оборачивают входные строки сразу, выполняют криптографию через `spawn_blocking`, не записывают аргументы/результаты в логи. **`status()` тоже выполняет DPAPI и derivation**; он должен проходить через тот же readiness/privacy gate WebView2. Только команда явного экспорта копирует фразу в IPC-ответ. UI требует отдельного осознанного действия экспорта и очищает показанную строку по таймеру, blur и уходу с экрана; JavaScript/Tauri не обеспечивают гарантированного стирания всех копий из памяти.

`PublicWalletStatus`: `exists`, `authenticated`, optional `version/address/rawAddress/mnemonicScheme/wordCount/derivationPath`, `network` (`status()` — mainnet, `status_for_network(testnet)` — выбранная сеть), `backupConfirmed`. DPAPI-файл автоматически проверяется при локальном чтении и возвращает `authenticated=true`. Файл другого формата, в том числе парольный файл первого preview (формат 1), — ошибка: он не читается и не заменяется. Фраза и приватный ключ в status не попадают. Ошибка DPAPI или integrity возвращается как ошибка, а не как пустой кошелёк.

## Хранилище и резервная копия

`wallet/vault.json`: **формат 2**. Снаружи только `formatVersion`, `protection="windows-dpapi-current-user"` и base64 `blob`. Фраза, public key, оба адреса, схема/версия, backup flag, идентификатор и время создания находятся внутри защищённого blob. Максимальный файл — 16 KiB, encoded blob — 12 000 байт, payload — 4096 байт; неизвестные поля отвергаются.

`CryptProtectData`/`CryptUnprotectData` вызываются с `CRYPTPROTECT_UI_FORBIDDEN`, NULL prompt/description и фиксированным публичным domain entropy. `CRYPTPROTECT_LOCAL_MACHINE` и `CRYPTPROTECT_AUDIT` не устанавливаются. Режим защищает данные в контексте текущего Windows-пользователя; Microsoft описывает исключения для roaming profile. Название `device` в API означает эту защиту Windows-профиля. [Microsoft CryptProtectData](https://learn.microsoft.com/en-us/windows/win32/api/dpapi/nf-dpapi-cryptprotectdata).

Внутри DPAPI находится envelope `magic + length + JSON + SHA256`, после проверки которого заново выводятся и сверяются public key и адреса. Дополнительная integrity-проверка учитывает оговорку Microsoft о некоторых повреждениях blob, при которых Unprotect может вернуть success с испорченным output. Это дополнение к DPAPI MAC. [Microsoft CryptUnprotectData](https://learn.microsoft.com/en-us/windows/win32/api/dpapi/nf-dpapi-cryptunprotectdata).

OS-owned output обёрнут в RAII: содержимое очищается `zeroize` **до `LocalFree`**, в том числе при последующей ошибке проверки. Rust-owned phrase, derived seed/key и plaintext envelope — `Zeroizing`; serde разбирает секретную строку как borrow из очищаемого буфера. Ed25519 key очищается библиотекой. Это best effort для owned buffers; память WebView2, swap, Windows/crash dumps и копии внутренних библиотек полностью не контролируются. [Microsoft LocalFree](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-localfree).

Для Windows выставляется защищённый DACL папки с доступом текущему пользователю и SYSTEM; новые файлы наследуют его. Пути с symlink/reparse отклоняются; операции сериализуются межпроцессным файловым lock. Новое хранилище проходит DPAPI round-trip verification, затем записывается через временный ciphertext-файл + `sync_all` + atomic no-overwrite commit. Существующий, повреждённый или неизвестный vault не заменяется автоматически. Замена разрешена только для подтверждения backup, атомарно в том же каталоге. Удаление и замена другим кошельком отсутствуют. На других ОС default device API возвращает явную ошибку, без plaintext fallback.

Challenge живёт только в RAM 10 минут, максимум 5 попыток; ID случайный, три позиции выбираются равномерно и без повторов. Новая проверка заменяет предыдущую. После перезапуска кошелёк сохраняет `backupConfirmed=false`, а challenge создаётся заново без пароля приложения. Временный файл содержит только ciphertext; фраза никогда не сохраняется отдельно.

Другие приложения и malware того же Windows-пользователя могут обращаться к DPAPI. Этот вариант не создаёт изоляцию от них, не является Windows Hello/TPM approval и не заменяет sandbox игр. Зашифрованный vault и служебные файлы остаются на диске; отсутствие любых следов не обещается. Для переносимого восстановления нужна записанная фраза вместе с корректными scheme/path/contract; копия DPAPI-файла сама по себе не является переносимой резервной копией.

## Сеть

Сетевого кода в крейте нет. Статус, создание, импорт, экспорт, резервная копия и подпись локальны. Чтения TON (баланс, `seqno`, история) с доказательствами liteserver и отправку подписанного делает основной процесс через `dodged-ton`. Транзакцию подписывает одна функция приложения — `core::sign::send_after_window`: она сама показывает нативное окно с суммой и адресом каждого сообщения.

## Проверка и воспроизведение

```powershell
cargo test -p dodged-wallet --locked -- --test-threads=2
```

Обычные тесты офлайн, не открывают пользовательский vault. Все сохраняемые vault-фразы — явно публичные fixture в временных каталогах. Windows-тесты вызывают настоящий DPAPI: round-trip/restart, отсутствие plaintext phrase/address/pubkey в файле, backup resume, повреждение blob/формата и no-overwrite; файл неизвестного формата (в том числе парольный формат 1) остаётся нетронутым. Также проверяются публичные SDK vectors, неоднозначный импорт и межпроцессный lock. Фразы/приватные ключи не выводятся. Проверка генератора 12 слов создаёт только временную строку в памяти и не сохраняет её.

Для независимой сверки адресов: `tools/compat/package-lock.json` закрепляет `@ton/crypto 3.3.0`, `@ton/ton 16.3.0`, `@ton/core 0.63.1`. В этой папке выполнить `npm ci --ignore-scripts --no-audit --no-fund`, затем `npm run verify`. Скрипт читает только собственные публичные константы, генерирует [public-vectors.json](tests/public-vectors.json), не читает пользовательский vault и не печатает secret values. Rust сверяет 12/24 BIP39 и 24 TON public keys и адреса обеих версий контракта. Публичные фразы **нельзя использовать для средств**.

Полного аудита кошелька, песочницы и цепочки поставки не проводилось.
