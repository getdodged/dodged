# Runtime packaging: quarantine policy

Дата: 03.11.2026

Срез продолжает runtime/AppContainer работу только в `launcher/crates/dodged-core`. Внешний AppContainer proof и запуск чужих игр не выполнялись.

## Что изменено

- Cleanup карантина вызывается перед install/repair только когда DODGED demo не запущен.
- Обрабатываются только каталоги с именем `replaced-*` внутри `library/runtimes/.quarantine`; посторонние файлы сохраняются.
- Политика удерживает два самых новых rollback-каталога и все записи младше 7 дней. Старые записи сверх двух удаляются; будущая дата изменения считается свежей после коррекции часов.
- Скан ограничен 64 верхнеуровневыми записями, глубиной 16 и 4096 файлов. Symlink/reparse point, не каталог или не файл дают fail-closed ошибку. Ошибка удаления из-за занятого каталога оставляется до следующего запуска.
- Добавлены bounded tests для политики возраста/rollback-бюджета, будущих часов, сохранения свежих записей/чужих файлов и отказа на symlink.

## Точные результаты (§14)

- `cargo test -p dodged-core --lib`: **37/37 passed**.
- `cargo test -p dodged-roles --lib`: **4/4 passed**.
- `launcher/tools/test_net_appx.ps1`: **PASS** (dry-run package plan and invalid SID rejection).
- Новые проверки: `quarantine_policy_reaps_expired_entries_beyond_rollback_budget`, `quarantine_retention_treats_future_clock_as_recent`, `quarantine_cleanup_rejects_unbounded_entry_count`.
- Существующая проверка `quarantine_cleanup_keeps_recent_entries_and_unowned_files` и Unix symlink rejection также проходят.
- Реальный AppContainer package install/signature, ACL на установленный SID и внешний Windows acceptance не заявляются.

## Ограничения

Политика не доказывает изоляцию процесса ОС. Она защищает только управляемое хранилище откатов и не заменяет AppContainer/Job Object acceptance.
