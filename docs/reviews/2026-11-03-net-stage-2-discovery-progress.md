# Прогресс N2: слой обнаружения

Дата: 03.11.2026

Это промежуточный срез N2. Реальный UDP Mainline backend и стенд IPv6 пока не подключены; добавлен bounded dual-stack adapter boundary, который фиксирует требования BEP 32 и не позволяет незаметно перейти на IPv4-only.

## Реализовано

- `DhtKey`, `content_key` и `peer_key` используют канонический SHA-1-префикс DODGED из §4.3.
- `NodeRecord` хранит EndpointId, все прямые IPv4/IPv6-адреса, флаги public/relay и срок действия.
- `SignedNodeRecord` подписывается EndpointId-ключом iroh и проверяется до публикации или выдачи.
- `WhoAmIRequest` и `encode_whoami_response` ограничивают ответ размером запроса и 1200 байт, чтобы запись не стала amplification-вектором.
- `DhtBackend` отделяет политику клиента от конкретного Mainline/pkarr адаптера; `MemoryDht` используется для deterministic-тестов.
- `MainlineBootstrap` требует IPv4- и IPv6-узлы, сортирует и ограничивает snapshot 64 узлами; `MainlineQuery` имеет bounded postcard envelope 1200 байт.
- `MainlineBackend` принимает только dual-stack local/bootstrap capabilities и делегирует deterministic storage `MemoryDht` до подключения отдельного UDP worker.
- Добавлены TTL-кэш, PEX только публичных узлов и `SeedOfferGate`. SeedOffer содержит только хеш/размер/идентификаторы; передача выполняется обычным Get после локального разрешения main.
- `DodgedLink` разбирает `dodged://game/<id>` и отладочную `dodged://object/<blake3>?size=<n>` без адресов пиров.

## Тесты

Добавлены `whoami_signature_and_amplification`, `invisible_not_discoverable`, `ipv6_dual_stack_discovery`, `seed_offer_requires_local_order`, `discovery_backend_mode_consistency`, `lookup_time`, `mainline_bootstrap_is_bounded_dual_stack_and_deterministic` и `mainline_backend_rejects_ipv4_only_capabilities`. Discovery-поднабор: **8/8 зелёных**.

`cargo check -p dodged-net --lib` проходит. Полный общий прогон после этого среза требуется повторить после завершения параллельных изменений.

## Что остаётся для закрытия N2

- Подключить UDP worker к dual-stack Mainline backend; текущий adapter не делает сетевых запросов сам.
- Добавить read-only pkarr/BEP 44 адаптер и bootstrap-снимок с реальными IPv4/IPv6 узлами.
- Выполнить `lookup_time`, `reverse_get_from_closed_publisher` и IPv6-only acceptance на стенде.
- После интеграции backend обновить §14 численными результатами и создать закрывающий отчёт этапа.
