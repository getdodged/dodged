# Явная политика iroh portmapper

Дата: 03.11.2026

## Решение

В `iroh 1.4.1` `Endpoint::builder` по умолчанию включает `PortmapperConfig::Enabled`, то есть может пробовать UPnP, PCP и NAT-PMP. DODGED теперь задаёт это значение явно через `portmapper_config`, сохраняя текущую доступность прямого соединения.

Переменная `DODGED_PORTMAPPER` принимает `enabled`/`on`/`1` или `disabled`/`off`/`0`. При отсутствии переменной используется `enabled`, чтобы не ухудшать прямой путь за NAT незаметным изменением поведения после обновления iroh. Значение `disabled` полностью запрещает gateway probing и предназначено для сетей с жёсткой политикой приватности.

Политика применяется одинаково к Windows-роли `net` и headless Linux peer. Она не является доказательством доставки: результат port mapping не попадает в ActivityReceipt, on-chain proof или тариф раздачи. Payload всё равно проходит существующий direct-IP barrier и закрывается при миграции на relay.

`unstable-net-report` в production worker не включался: его probes относятся к диагностике и требуют отдельной privacy-политики. Для N6 остаётся отдельный агрегированный тест доступности.

## Проверка

- `cargo fmt --all -- --check` — зелёный;
- `cargo test -p dodged-net --lib relay --quiet` — 7/7;
- `cargo check -p dodged-net --bins --quiet` — зелёный после согласования с Observe-срезом;
- `cargo test --workspace --quiet` — workspace зелёный, включая 71 тест `dodged-net`;
- `cargo fmt --all -- --check` — зелёный; `python -I tools/check_docs.py` — 128 документов и 1027 локальных ссылок.

