# N5: роли и жизненный цикл процесса — прогресс

Дата: 2026-11-03

## Что сделано

Добавлен крейт `launcher/crates/dodged-roles` с переиспользуемым `RoleSupervisor`:

- запуск роли с типизированным `dodged-ipc` `Request::Start`;
- чтение только `Event` в отдельном потоке, без блокировки основного Tauri-потока;
- обнаружение EOF и завершения дочернего процесса;
- ограниченный экспоненциальный backoff и `restart_if_due`;
- корректный `Shutdown`, ожидание процесса и очистка stdin;
- на Windows — Job Object с `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, чтобы закрытие main не оставляло сетевую роль;
- AppContainer намеренно не имитируется: для него нужен пакет с идентичностью, capability и ACL.

`src-tauri` подключает supervisor к `SharingState`: события роли применяются только из IPC, а после аварийного завершения запускается ограниченный перезапуск.

## Проверки

`cargo test -p dodged-roles`: **3/3 зелёных**.

`cargo test -p dodged`: **7 зелёных, 1 ignored**.

Проверены монотонный ограниченный backoff, opaque role spec с `--role=net`, обнаружение аварийного завершения и повторный запуск после окна backoff, а также сборка интеграции Tauri.

## Граница с production

Реальная AppContainer acceptance-проверка ещё не выполнена: в workspace нет AppX/package identity. Нужны отдельный манифест capability, ACL на managed-каталоги и проверка сети на упакованной роли. Это не заменяется Job Object.
