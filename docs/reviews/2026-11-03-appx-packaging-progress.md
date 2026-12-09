# AppX/MSIX packaging slice — 3 ноября 2026

Добавлен воспроизводимый `launcher/tools/build_net_appx.ps1`. Он валидирует
manifest роли, копирует `DodgedNet.exe` и иконки в staging, пишет
`package-plan.json`, а при наличии Windows SDK создаёт unsigned `.msix` через
`makeappx.exe`. Подпись сертификатом намеренно вынесена в release-процесс.

Обычный NSIS не объявляется AppContainer: `dodged-roles` требует package
identity только при `RoleIsolation::AppContainerRequired`, иначе используется
Job Object. Опциональный `-ApplyAcl` ограничен managed cache/state и не
открывает библиотеку игр.

Ограничение: packaged installation и реальный AppContainer token требуют
Windows SDK/сертификат и не выполняются в текущем headless стенде.

Проверен вызов без явного `-OutputRoot`: скрипт корректно вычисляет staging
относительно собственного каталога после разбора параметров PowerShell. Dry-run
с fixture `cmd.exe` завершился с `aclApplied=false` и без изменения ACL.
