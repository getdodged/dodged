# Установка тестового iroh-пира на Netcup

Дата: 03.11.2026  
Этап: N0, внешний стенд  
Хост: `root@netcup` (`v2202603341893438333`, Tailscale `100.93.153.50`)

## Что установлено

- Скомпилирован release-бинарник `dodged_net_peer` из текущего `dodged-net`.
- Бинарник установлен в `/opt/dodged-net-peer/bin/dodged_net_peer`.
- Создан отдельный системный пользователь `dodged-net-peer` без shell-доступа.
- Состояние узла хранится только в `/var/lib/dodged-net-peer/state`.
- Создан и включён `systemd`-юнит `dodged-net-peer.service`.
- Endpoint работает с постоянным ключом узла, `RelayMode::Disabled`, без address lookup.
- Сервис слушает Tailscale IPv4 `100.93.153.50:33445`; публичные сервисы и firewall не изменялись.

Постоянный endpoint id:

```text
67a32e968c14de3fb3c9237c7488e668649352dff68ec0c4106395ed6b216d24
```

Зафиксированный SHA-256 release-бинарника:

```text
5014b0870cb7851db26d63c7d252bfa72e9d5ad4d04e6dcac7305e0e5d52b5a7
```

## Проверка

| Проверка | Результат |
|---|---:|
| `systemctl is-active dodged-net-peer.service` | `active` |
| `systemctl is-enabled dodged-net-peer.service` | `enabled` |
| UDP-сокет `100.93.153.50:33445` | слушает процесс `dodged_net_peer` |
| Локальный iroh QUIC/ALPN handshake к Netcup | успешно |
| Relay | выключен |
| Существующие сервисы Netcup | не изменялись |

В журнале systemd endpoint объявляет Tailscale IPv4 и IPv6-адрес интерфейса. Локальный probe подключился по Tailscale IPv4 и получил ожидаемый `remote_id`, поэтому подтверждено реальное прямое QUIC-соединение с установленным процессом.

## Границы этой установки

Это изолированный peer для N0 и проверки транспорта. Он не является relay, RPC, каталогом, казной или платёжным сервисом; кошелька и кода выплат в нём нет. На нём пока нет игрового pack, поэтому установка подтверждает запуск, identity, direct-only Router и handshake, но не заменяет LAN/NAT, Windows AppContainer и двухузловые измерения скорости.

Временные исходники и архив сборки после установки удалены из `/tmp`; в `/opt` и `/var/lib` оставлены только бинарник, systemd-юнит и состояние peer.
