# Межмашинная проверка PackSwarm на Netcup

Дата: 03.11.2026  
Этап: N0, межмашинный smoke  
Клиент: Windows launcher workspace  
Провайдер: `root@netcup`, Tailscale `100.93.153.50`

## Сценарий

На клиенте создан временный PackStore с детерминированным объектом:

```text
hash: c7edab5d456ae6438803f8e9265239a36dda55431274a3195c2093c5f5a5b9ef
size: 2097883 bytes
```

PackStore провайдера был временно размещён в `/var/lib/dodged-net-peer/state/packs`. Клиент использовал один direct peer, `RelayMode::Disabled`, BLAKE3-хеши групп по 16 KiB и `PackSwarmDownloader` с кусками 256 KiB.

## Результат

```text
remote_fetch=ok bytes=2097883 providers=1 downloaded_bytes=2097883
```

Полученные байты полностью совпали с исходным детерминированным fixture. После проверки временный pack удалён, каталог состояния peer очищен, systemd-сервис перезапущен и снова работает с пустым PackStore. Установленный endpoint сохранил тот же identity.

Это подтверждает межмашинный direct-only transfer и проверку групп до записи. Это smoke-проверка одного провайдера; NAT-матрица, LAN throughput и Windows AppContainer остаются отдельными gate N0.
