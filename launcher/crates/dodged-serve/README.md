# dodged-serve

Серверная сторона игры DODGED: библиотека Rust рядом с выделенным сервером. Руководство — [SDK для игры](../../../docs/sdk-for-games.md), раздел 6; норма — [протокол](../../../docs/open-protocol-v1.md) §3.6, §3.10, §8, §9.

- `Server::new(Config::new(сеть, gameKey, папка))` — ключ сервера в `server.key`, `fingerprint()`.
- `announce(game_port, Status)` — объявление в Mainline DHT и ответ на маяк `DGSRV1` на одном UDP-порту; `set_status` меняет число игроков.
- `server_hello(client_nonce)`, `nonce(адрес игры)` (предел на источник — SDK §6, шаг 3; сверх — `None`), `admit(ticket, nonce)` → `Player` или причина отказа `Refusal`.
- `licensed(&player)`, `paid(&player, &receipt_key)`, `vip(&player)` — чтение TON с доказательствами liteserver. Оплаченный ключ оплачен навсегда: выданные ключи сервер помнит сам (SDK §6 «Товары»).
- `invoice(&Invoice)` и `sign_invoice` — квитанция для `pay_invoice`; `invoice_usd(&Invoice, micro_usd)` — цена в $, GRAM по курсу при подписи, срок — минуты. **Ключ квитанций не кладут в EXE игры.**
- Примеры: `examples/minimal_server.rs` (сервер целиком), `examples/price_list.rs` (прайс-лист для игры без сервера).

Серверов и адресов оператора в коде нет; ключи кошелька игрока серверу не нужны. Проверка: `cargo test -p dodged-serve` (без сети; тест настоящего testnet помечен `#[ignore]`).
