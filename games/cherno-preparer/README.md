# Подготовщик игры cherno

Программа `prepare.exe` из пакета игры cherno (`preparer/prepare.exe`, протокол §4, `byoa/1`). Она собирает ресурсы игры из собственных файлов Dzmp игрока и работает в песочнице лаунчера без сети.

Это код одной игры, а не лаунчера: до 10.11.2026 он лежал в `launcher/crates/dodged-core/src/bin/prepare/` и вынесен оттуда, чтобы в исходниках лаунчера не было кода конкретных игр. Лаунчер его не собирает и от него не зависит.

## Сборка

```text
cd store/games/cherno-preparer
cargo build --release          # target/release/prepare.exe
```

Прежняя команда `cargo build -p dodged-core --bin prepare` больше не работает.

## Файлы

| Файл | Что в нём |
| --- | --- |
| `src/main.rs` | вход, формат рецепта, режим подготовки (`--dodged-context`) |
| `src/bundle.rs` | режим автора: сборка бандла (`--build-bundle`) |
| `src/paa.rs` | текстуры PAA: DZTX и атлас местности |
| `src/decompression.rs` | распаковка LZO1X и LZSS |
| `src/inputs.rs` | оригинальные PBO в памяти, ключ и поток ключа |
