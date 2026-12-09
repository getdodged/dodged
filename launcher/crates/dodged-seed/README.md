# `dodged-seed`

Кроссплатформенная консольная утилита и демон выборочной P2P-раздачи DODGED (Linux и Windows, без графического интерфейса и без ключей кошелька).

## Возможности

- Работает напрямую поверх `dodged-net` (`PublicNode`, iroh QUIC + relay, Mainline DHT, `DGWHO1`, `peers/1`) и `dodged-ton` (доказанные чтения записей семейства `dodged-open-1`).
- Выборочное управление раздачами: добавление конкретных записей (`GameKey`, ссылка `dodged://`, адрес записи в TON) с автоматическим отслеживанием новых `releaseId`, либо закрепление конкретного `manifestHash` / локальной сборки (`stage package`, `stage list`) без остановки демона.
- Немедленная остановка раздачи и очистка неиспользуемых паков (`remove`): общие паки других активных раздач сохраняются.
- Локальный канал управления: эксклюзивная блокировка `daemon.lock` на обеих платформах; на Linux/Unix — каталог `0700` и Unix domain socket `control.sock` (`0600`) с проверкой `uid`, на Windows — защищённый DACL только для владельца и loopback TCP с одноразовым токеном `control.addr`.
- Опциональная квота диска (`--max-bytes` / `DODGED_SEED_MAX_BYTES`, включая суффиксы `G`/`T`), лимиты скорости и слотов, опциональный публичный адрес выплат для `DGWHO1` (`--wallet` / `DODGED_SEED_WALLET`, без приватных ключей).

## Команды

```bash
# Запуск демона раздачи (передний план; SIGINT/SIGTERM и `stop` завершают чисто)
dodged-seed serve --state ~/.dodged-seed --quic-port 41500 --dht-port 41501 --max-bytes 1T

# Состояние узла (endpoint, адреса, reachability, DHT, объём, трафик)
dodged-seed status --state ~/.dodged-seed

# Список отслеживаемых записей и закреплённых манифестов
dodged-seed list --state ~/.dodged-seed

# Начать раздачу конкретной игры по GameKey / ссылке dodged:// / адресу в TON
dodged-seed add dodged://-239/<GameKey> --state ~/.dodged-seed

# Или закрепить конкретный manifestHash напрямую (до публикации в TON)
dodged-seed add --manifest <manifestHash> --state ~/.dodged-seed

# Загрузить локально упакованный релиз (работает на лету без перезапуска демона)
dodged-seed package-native ./build ./out --game-key <GameKey> --entrypoint Game.exe --version 1.0 --title "Game"
dodged-seed stage package ./out/manifest.json ./out/content.json ./build --state ~/.dodged-seed

# Остановить раздачу и освободить место (общие паки других раздач не трогаются; `--manifest` снимает только pin)
dodged-seed remove <GameKey | manifestHash> --state ~/.dodged-seed

# Принудительно проверить обновления в TON и докачать незавершённое
dodged-seed sync --state ~/.dodged-seed

# Вывести или установить фоновый запуск на Linux без root (`cron` или `systemd`)
dodged-seed service --mode cron --state ~/.dodged-seed --quic-port 41500 --dht-port 41501
dodged-seed service --mode systemd --install --state ~/.dodged-seed --quic-port 41500 --dht-port 41501

# Остановить запущенный демон
dodged-seed stop --state ~/.dodged-seed
```

Для скриптов и автоматизации все команды управления принимают `--json`, а для тестовой сети TON — `--testnet` (или `DODGED_SEED_NETWORK=testnet`).

## Сборка и проверка

```bash
cargo build --release -p dodged-seed
cargo test -p dodged-seed
```
