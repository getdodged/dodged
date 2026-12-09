# Godot и обновления: первый этап реализации, 04.11.2026

Реализованы отдельная подготовка кандидата сборки и настоящий запуск собственного player-fixture в Windows AppContainer. Это изменения исходников лаунчера и инструментов сопровождающего. C++-бинарник Godot не пересобирался: проверялся прежний `dodged-godot-4.7.2-dev.2-windows-x64`, SHA-256 `8e1c59d295799e3c547f61ba3e46646a82f760f4c25dc0018a1d475faa742f57`, размер 82 153 984 байта. Его исторические receipt, manifest и assets сохранены.

Последующая [проверка чистоты сборки](2026-11-04-build-cleanliness.md) обнаружила и закрыла дополнительные обходы source/receipt/export/output checks. Новая упаковка требует clean-start receipt schema 2. Результаты AppContainer ниже относятся к указанному историческому EXE и не переименовываются в результаты новой сборки.

## Решение о выпуске

Пользователь получает один выпуск DODGED по хешу вместе с лаунчером. В него входят выбранный Godot, наши патчи, все встроенные модули и необходимые DLL. Установщик не подбирает комбинации библиотек; отдельного RuntimeIndex и независимых каналов обновления DLL нет. Совместимость, активация и откат относятся к целому комплекту. Это закреплено в [активной спецификации](../../Децентрализованный%20магазин%20игр%20—%20iroh.md); продуктовый updater через TON/iroh ещё предстоит реализовать.

## Что изменилось

### Подготовка сборки

- `tools/runtime/build_context.py` задаёт engine/output/locks/deps для всех операций кандидата. `prepare_candidate.py` создаёт отдельный checkout из локального источника и последовательно применяет `runtime/patches/series.json`.
- Проверка исходников сведена в `source_tree.py`: полный diff, неизвестные исходники/config, ignored files, `assume-unchanged` и `skip-worktree`. Сгенерированные файлы разрешены адресно. Проверяются также модули, подключаемые к SCons.
- Зависимости кандидата загружаются в отдельное дерево по закреплённым commits/размеру/SHA. Существующие изменённые модули не удаляются автоматически. Для Mesa проверяется архив и manifest извлечённого содержимого.
- Экспорт/проверка/упаковка используют один контекст. Кандидат пишет в `runtime/build-output`; перенос в `launcher/assets` требует явного `package_bootstrap.py --publish`, успешного build receipt и связанного smoke. Повторное использование release ID с другими bytes запрещено.
- Параметры официального template берутся из выбранного lock; notices формируются по выбранным зависимостям. Обновление Mesa требует согласованных reviewed notice pins.

На старых dev.2 pins реально подготовлены `.engine-setup/runtime-candidate-stage1` и `runtime/build-output/runtime-candidate-stage1/deps`; полный preflight прошёл. Старый Mesa tree имел legacy marker без полного manifest, поэтому его не объявляли проверенным: новый каталог получен заново из закреплённого архива. Реальный экспорт fixture тоже прошёл. Подготовка кандидата не является новой сборкой движка.

### Запуск и права

Общий механизм находится в `launcher/crates/dodged-roles/src/sandbox.rs` и `sandbox/acl.rs`; `dodged-core/src/process.rs` использует его вместо обычного `Command::spawn`.

1. Проверяются выделенные локальные пути, отсутствие reparse points/hardlinks и пересечений read-only/writable roots.
2. Создаётся профиль конкретной игры. Ему временно разрешаются runtime/PCK на чтение, собственные saves/temp на запись. Ключи и state лаунчера не получают разрешений для игры.
3. `CreateProcessW` создаёт приостановленный AppContainer-процесс с явным списком трёх стандартных дескрипторов и минимальным окружением. `LOCALAPPDATA` получается через Known Folders, а не из произвольного родительского override.
4. До исполнения проверяются `TokenIsAppContainer`, SID профиля и capabilities; процесс включается в Job с лимитом одного процесса и завершением при закрытии Job. Ошибка изоляции завершает запуск, fallback отсутствует.
5. Объект процесса удерживает Job, файлы и ACL до завершения. Очистка редактирует текущий DACL, удаляя только свои точные ACE; чужие разрешения не восстанавливаются из устаревшего снимка. Сохранившаяся после сбоя собственная ACE очищается следующим lease. Тестовые профили удаляются при завершении probe.

Доступ к каталогам сохранений потребовал отдельной `FILE_TRAVERSE` ACE, наследуемой только каталогами. Файлам не выдаётся `FILE_EXECUTE` через writable grant. Это не заменяет ограничения загрузки нативного кода.

Старый `AppContainerRequired` в универсальном запуске ролей больше не принимает package identity за изоляцию процесса: без полной конфигурации он отказывает. Сетевая роль не переведена на новую песочницу автоматически.

### Проверки без ложных успехов

`player_compat.py` требует точный набор boolean-проверок, единственный отчёт, корректные metadata и отсутствие неожиданных ошибок. Отсутствующий descriptor расширения не считается доказательством native guard. Создание нового PCK проверяется отдельно от запрета его подключения; динамический GDScript остаётся положительной проверкой.

Новый `player-isolation` работает только с созданными стендом canary-файлами. `player_sandbox.py` экспортирует собственный проект и запускает его через Rust `sandbox_probe`, дополнительно проверяет token report, реальный renderer, save path и сохранённый JSON. Код выхода 0 без полного отчёта не засчитывается.

## Приёмка

| Проверка | Результат |
| --- | --- |
| `dodged-core` unit tests | 46 passed |
| Сборочные инструменты Python | 53 passed; реальный candidate preflight, template cache и notices проверены |
| Проверка структуры отчётов fixtures | 13 passed |
| `dodged-roles` | 15 unit + 3 native integration passed; ignored helper запускается родителями внутри AppContainer |
| `dodged-roles` clippy, все targets, `-D warnings` | passed |
| `cargo check -p dodged --offline` | passed, включая Tauri integration |
| `bootstrap_probe smoke` через обычный Bootstrap | passed; сохранённый результат прочитан родителем |
| Godot `player-isolation`, headless | 12/12, token проверен, неожиданных ошибок нет ([JSON](../evidence/2026-11-04-sandbox-player-isolation.json)) |
| Godot `player-compat`, Vulkan/D3D12/OpenGL | 10/10 на каждом драйвере, без ошибок ([JSON](../evidence/2026-11-04-sandbox-player-compat.json)) |
| Godot `player-modules`, headless/Vulkan/D3D12/OpenGL | 6/6 на каждом режиме, LimboAI/Voxel работают ([JSON](../evidence/2026-11-04-sandbox-player-modules.json)) |
| Тот же isolation fixture без контейнера | положительные операции работают, семь запретов не выполняются: отрицательный контроль подтверждает доступность canaries ([JSON](../evidence/2026-11-04-sandbox-negative-control.json)) |

Native-проверки дополнительно подтверждают запрет loopback при `None` и `InternetClientServer`, лимит дочерних процессов, очистку окружения, отсутствие постороннего унаследованного handle, nested mkdir/chdir/list/write, совместную работу ACL разных профилей и восстановление очистки оставшейся ACE. Handle проверяется при ещё живом дочернем процессе.

Графика проверена на NVIDIA GeForce RTX 5070 Ti; это не матрица всех GPU/Windows. Аудиопроверка подтверждает импорт ресурса и вызов воспроизведения, но не измеряет слышимый звук. Реальный пользовательский ввод, микрофон, capture, системные диалоги и выход/хостинг в интернете не проверялись этим набором. Headless renderer metadata не считается доказательством графического запуска.

Команды воспроизведения из `store/` (сначала собрать examples из `launcher/`):

```powershell
launcher/target/debug/examples/bootstrap_probe.exe --root .engine-setup/launcher-e2e-dev2 smoke
.venv-engine/Scripts/python.exe -I tools/research/player_sandbox.py --fixture player-isolation
.venv-engine/Scripts/python.exe -I tools/research/player_sandbox.py --fixture player-compat --drivers vulkan,d3d12,opengl3
.venv-engine/Scripts/python.exe -I tools/research/player_sandbox.py --fixture player-modules --drivers headless,vulkan,d3d12,opengl3
.venv-engine/Scripts/python.exe -I tools/runtime/provenance.py check --engine-dir .engine-setup/runtime-candidate-stage1 --output runtime/build-output/runtime-candidate-stage1 --deps-dir runtime/build-output/runtime-candidate-stage1/deps
```

Каталоги стендов выше локальные и не поставляются в свежем клоне; рецепт их создания — в [runtime README](../../runtime/README.md). Исходники fixtures и runners входят в проект, JSON доказательств сохранены отдельно от временных логов.

## Что реализовать дальше

1. **StorePolicy в C++.** Один доверенный launch context до загрузки PCK; единые проверки реальных файловых путей/операций и разрешённого набора пакетов. Сохранить ResourceSaver/Loader, JSON/ConfigFile и динамический GDScript внутри своих каталогов. Закрыть внешние процессы, shell/clipboard/capture и неконтролируемые механизмы загрузки.
2. **Прямой native I/O и сеть.** Проверить все встроенные модули: `VoxelStreamSQLite` вызывает `sqlite3_open_v2` через native VFS, минуя FileAccess. Адаптировать этот путь либо явно выключить неподдержанный stream. Для public_client — фильтрация адресов/редиректов/DNS и проверка TCP/UDP/ENet, localhost/LAN/IPv6. Наличие internet capability не выполняет эти проверки.
3. **Общая проверенная сборка.** Настоящий rebuild с новым release ID/receipt, положительные и отрицательные fixtures, GPU/звук/ввод на целевой матрице, notices и полный состав файлов. Затем публикация assets и сборка лаунчера.
4. **Updater всего комплекта.** Получение утверждённого hash через TON, доставка iroh, проверка полного набора, переключение после завершения старых процессов, откат комплекта без отката сохранений. Не вводить отдельный runtime updater.

AppContainer допускает доступ к некоторым общим системным объектам; он не заменяет файловую политику Godot. Координация ACL/profile внутри модуля пока process-local: приложение использует single-instance и Bootstrap lock/проверку работающего player. Несколько независимых supervisor-процессов с общим набором путей требуют межпроцессной синхронизации. Проверка хеша предшествует удержанию read-only handles; защита от одновременной модификации сторонним процессом того же пользователя этим этапом не заявляется. До полной приёмки разрешены только собственные fixtures.
