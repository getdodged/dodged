# Повторный аудит Godot/runtime — первый независимый проход

Дата: 1 ноября 2026. Проверка ограничена `store/`. База Godot: `4.7.2-stable`, `ed1daf0bf001b61586d9930840f2f1394092c079`. Текущий профиль: `dodged-godot-4.7.2-dev.1-windows-x64`, `development_unrestricted`.

**Вывод: текущий bootstrap пригоден для закреплённой собственной сцены, но не для недоверенных игр.** Подтверждённые C++-ограничения существенно уже запланированной StorePolicy. Публичный запуск чужого PCK остаётся закрытым. Никакие проценты защиты или отсутствие всех уязвимостей этот отчёт не устанавливает.

Метод: статическое сопоставление документации, patch, pinned checkout, launcher boundary и maintainer tools; чтение официальных Microsoft/Godot материалов; повтор существующего безопасного headless-fixture; проверки хешей и сжатия в памяти. Чужие игры/DLL, exploit payloads и воспроизведения обходов не запускались. `engine/` не изменялся и не пересобирался. Этот проход не является полным аудитом всех native-парсеров, графических драйверов, кошелька или Tauri.

## Приоритетные выводы

| Приоритет | Вывод | Статус и решение |
| --- | --- | --- |
| P0 — рубеж публичного выпуска | Процесс игры не изолирован ОС, полная StorePolicy отсутствует | Это честно обозначенное ограничение разработки, а не найденный обход обещанной песочницы. Не открывать импорт/запуск чужих игр до отдельной приёмки supervisor/AppContainer и политики действий. |
| P1 — дефект процесса выпуска, исправлен в tooling | Сборка/упаковка не связывали текущий исходный patch, recipe, результат сборки и фактически проверенный PCK | Добавлены fail-closed guards и 23 безопасных теста. Новая реальная компиляция не выполнялась: старый EXE не получил нового receipt и новой упаковкой отклоняется. |
| P1 — рубеж публичного выпуска | Проверка хеша по пути заканчивается до открытия файла runtime; права записи не отделяют игру/worker от controller | Для trusted fixture текущий контроль полезен; для недоверенных игр нужны защищённые объекты/ACL и удержание проверенного объекта до запуска. Не объявлять hash-check решением гонок и разграничения доступа. |
| P2 | Дельта почти целиком переносит новый EXE и увеличивает cold-download | Измерено для одного конкретного артефакта; способ доставки в этом проходе не изменён. Выбирать full/delta по измеренным расходам при том же result hash. |
| P2 — исправлен в общем проходе | Часть ранних исследовательских документов описывала отсутствие player вообще | Главный агент уточнил исторический контекст: bootstrap уже существует, production policy/sandbox ещё нет. |

### P0: полномочия текущего player

Доказательство: [`process.rs`](../../launcher/crates/dodged-core/src/process.rs), строки 51–85: обычный `Command::new`/`spawn`, очистка environment и `CREATE_NO_WINDOW`. Здесь нет AppContainer token, списка ограниченных handles, job lifecycle или файловых/сетевых capabilities. [`runtime/build-bootstrap.ps1`](../../runtime/build-bootstrap.ps1) отключает отдельные модули, а [`0001-development-bootstrap.patch`](../../runtime/patches/0001-development-bootstrap.patch) меняет только шесть файлов и не вводит общей политики операций.

В закреплённых исходниках остаются обычные реализации:

- `engine/drivers/windows/file_access_windows.cpp:83,101` — файловые пути и открытие; `engine/drivers/windows/dir_access_windows.cpp:188,225,306,350,501` — directory/rename/remove/link.
- `engine/platform/windows/os_windows.cpp:1286,1414,1556,2203,2227` — pipe/process/shell. Это штатные функции upstream, который не заявляет данный Store sandbox.
- `engine/core/config/project_settings.cpp:581,604,1638` — дополнительный resource-pack mount; он ещё не ограничен утверждённым release-set.
- `engine/drivers/windows/net_socket_winsock.cpp` и `engine/core/io/ip.cpp` — обычные socket/DNS backend без Store-профиля `none/public_client`.
- `engine/core/io/file_access.cpp:363,1053`, `engine/core/io/packet_peer.cpp:81,140`, `engine/core/io/marshalls.cpp:718,778` — чтение/десериализация объектов может вести к игровому коду при явном разрешении объектов. Сами объекты не создают отдельную границу привилегий.

Влияние: GDScript, ресурсы и встроенные native-парсеры имеют права обычного процесса пользователя. Перенос `user://` — назначение сохранений, а не ограничение всех абсолютных путей. Запрет GDExtension не ограничивает process/file/socket API, а отключение автоматических логов не запрещает явную запись из игры.

Текущий ограничитель запуска подтверждён: [`lib.rs`](../../launcher/crates/dodged-core/src/lib.rs):31–43,96–110,476–494 использует встроенные manifest/patch/fixture, повторно проверяет установленный runtime, указатель и PCK; [`demo.rs`](../../launcher/crates/dodged-core/src/demo.rs):27–30 задаёт единственный пакет. Через этот API пользовательский путь/команда не поступают. Этот ограничитель необходимо сохранить до закрытия рубежей выпуска.

### P1: provenance сборки и проверки

Исходное доказательство до исправления:

- `runtime/build-bootstrap.ps1:14–30` запускал SCons без проверки фактического base commit, полного diff и связи результата с recipe.
- `tools/runtime/package_bootstrap.py:89–97` проверял HEAD и hash EXE в smoke-report, но не исходные входы сборки и не hash проверенного PCK.
- `tools/runtime/package_bootstrap.py:120–123` заново генерировал durable patch только из жёсткого списка шести путей и перезаписывал сохранённый patch при упаковке. Иные изменения исходников могли не попасть в доказательство.
- `tools/runtime/verify_bootstrap.py:45–51` сохранял hash EXE и результаты smoke, но не build-input fingerprint и не identity PCK.

Это позволяет ошибочно описать устаревший либо собранный с другими входами EXE как соответствующий текущему patch. В данном экземпляре дрейф не обнаружен: полный tracked diff точно совпал с patch, и EXE соответствует manifest. Статическое совпадение текущего дерева не является доказательством истории компиляции этого EXE.

Решение реализовано в [`provenance.py`](../../tools/runtime/provenance.py): preflight полного source state; запись build receipt только после успешного SCons со свежим результатом; повторная проверка входов после сборки; hash EXE в receipt; fingerprint receipt + hash/size fixture и hash проверяющей программы в smoke-report; упаковка читает исходный patch и отказывает при любом расхождении до записи assets. `ConfigureOnly` и старый smoke-report не удостоверяют сборку. No-op без прежнего валидного receipt отклоняется, no-op с ним сохраняет прежнюю identity реальной сборки. При сбое реальной сборки прежние receipt/smoke инвалидируются.

Preflight также отклоняет неожиданные tracked/untracked/ignored source changes, `assume-unchanged`/`skip-worktree`, SCons overrides и build-affecting environment overrides; сверяет Python/SCons и выбранный MSVC toolset, закрепляет SDK в compile arguments и хеширует выбранные cl/link. Это защита от ошибок процесса сопровождающего, **не криптографическая аттестация враждебного build-host**, не hermetic build и не независимое воспроизведение исторического EXE. Конфигурация реального compiler была проверена read-only, сама новая компиляция не выполнялась.

### P1: неизменяемость объекта между проверкой и использованием

[`lib.rs`](../../launcher/crates/dodged-core/src/lib.rs):310–350,476–494 проверяет файлы по пути и затем передаёт пути `Command::spawn`. `hash_file`, строки 526–538, закрывает read handle после hash. [`paths.rs`](../../launcher/crates/dodged-core/src/paths.rs):77–124 проверяет reparse points и тип файла, но не создаёт OS-границу доступа. В bootstrap нет отдельного недоверенного writer; собственный fixture не является атакующим. Поэтому это **не утверждение об обнаруженной эксплуатации текущего UI**.

До worker/чужих игр controller должен принимать кандидат после прекращения write access, защищать каталог runtime/PCK от игры и worker, проверять конечный объект и удерживать совместимый read handle/identity через запуск. Одной проверки строки пути и атрибута read-only недостаточно. Режимы sharing Windows управляют совместимыми последующими открытиями; конкретную схему следует испытать с Godot PCK reader. [Microsoft CreateFileW](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-createfilew).

### P2: стоимость runtime-дельты

Сравнение выполнено на одном и том же EXE, без записи нового distribution artifact. Python 3.12.10; `zstandard` 0.25.0; `ZstdCompressionParameters.from_level(12, window_log=23)`, как в текущем packager.

| Показатель | Байты |
| --- | ---: |
| EXE, SHA-256 `7826466d464df031546b78328736c12a04fad90df35c938f2a877cfb0021d711` | 66 213 888 |
| Официальная база в передаваемом deflate-диапазоне | 37 890 306 |
| Текущий `gpd1-zstd` | 20 655 035 |
| Полный тот же EXE, zstd с теми же параметрами | 20 658 918 |
| Cold: база + дельта, без общего размера launcher | 58 545 341 |
| Warm-экономия дельты против полного результата | 3 883 |

В данном артефакте дельта экономит около 0,019% относительно полного сжатого EXE при наличии базы; cold-путь передаёт в 2,83 раза больше. `runtime/bootstrap-build.json` также фиксирует только 45 056 скопированных bytes из 66 213 888. Это не универсальный benchmark и не оценка других алгоритмов, CPU/RAM/диска или будущих releases.

Простое сопровождаемое решение: один immutable runtime на точный профиль, переиспользование между играми, конечный result hash независимо от кодека, полный утверждённый объект как возможный способ доставки и дельта только когда она измеримо выгодна. Не вводить длинную обязательную цепочку патчей; держать ограниченное число версий для работающих процессов и отката. Изменение действующего bootstrap-транспорта требует отдельного согласованного изменения спецификации; здесь оно не выполнено.

## Что реально реализовано

| Контроль | Доказательство | Что этим не доказано |
| --- | --- | --- |
| Template-only bootstrap; два override-механизма отключены | Patch SConstruct; build flags | Полная политика ProjectSettings и всех запускаемых операций |
| PCK и save root назначаются до `globals->setup` | `engine/main/main.cpp:1227–1257,2138–2145` | Аутентифицированный production LaunchContext; CLI не является auth boundary |
| Save root недоступен как scripting setter | `engine/core/os/os.h:81–84`; `os.cpp:339–357` | Ограничение иных файловых путей |
| Штатная GDExtension-загрузка закрыта | `engine/core/extension/gdextension_manager.cpp:132–157` | Полный контроль системных DLL/драйверов/будущих middleware |
| Автозагрузка расширений и ResourceLoader сходятся в manager | `gdextension_manager.cpp:327–342`; `gdextension_resource_format.cpp:70–82` | Динамический тест native boundary — DLL не запускались |
| Старый compatibility `open_library` уже недоступен upstream | `engine/core/extension/gdextension.compat.inc:37–39` | Любой мыслимый native path во всей сборке |
| Файловые auto-логи и NVIDIA profile setup отключены | Patch main.cpp и gl_manager_windows_native.cpp | Отсутствие любых следов ОС, драйвера или явного game I/O |
| Окружение очищено; shell для player не используется | `process.rs:51–80` | Process sandbox и уничтожение дерева дочерних процессов |
| Hash/size, bounded patch parser, точные имена файлов, staging и блокировка | `manifest.rs`, `patch.rs:18–161`, `lib.rs:157–303,380–392` | TON-authorized release, безопасный произвольный PCK-inspector или OS-isolated decompressor |

## Native, parser и wallet boundary

Первый профиль без авторских DLL/C# остаётся разумным. Статически встроенные кодеки, шрифты, компрессия, physics и GPU-драйверы всё равно являются native-кодом. `OS_Windows::open_dynamic_library` (`engine/platform/windows/os_windows.cpp:477–567`) остаётся системным loader для доверенных подсистем. В дальнейшем нужны явные пути и контроль транзитивных зависимостей; абсолютный путь одной DLL не фиксирует поиск её зависимостей. [Microsoft DLL search order](https://learn.microsoft.com/en-us/windows/win32/dlls/dynamic-link-library-search-order).

Предыдущий [обзор семи библиотек](../native-library-source-review.md) остаётся планом адаптации, не разрешением binaries. Terrain3D/LimboAI нельзя включать на основании популярности; SQLite/Voxel имеют отдельные native I/O; FMOD/Wwise — свои plugin/config/network пути; Spine — parser/version/license boundary. Их исходники в этом проходе повторно целиком не аудировались, сборка/запуск не выполнялись. При добавлении утверждается весь фиксированный runtime-профиль, включая source/toolchain/dependencies/notices, а не любое сочетание «разрешённых DLL».

Обычный ResourceSaver/Loader, ConfigFile и динамический GDScript нужно сохранить внутри будущего sandbox. Лаунчер не должен открывать сцену/Resource ради проверки пакета в процессе с wallet. Будущий PCK/thumbnail inspector и delivery-worker требуют отдельного ограниченного процесса, лимитов и контролируемого staging. Текущий bootstrap получает закреплённые bytes из встроенного manifest и не реализует этот общий inspector.

Wallet сейчас является модулем основного launcher: `launcher/src-tauri/src/main.rs:343–365`, `launcher/crates/dodged-wallet/src/device.rs:342–358`. Из environment игроку wallet не передаётся, общего `sign(bytes)` у runtime нет; однако обычный процесс того же Windows-пользователя не становится изолированным благодаря DPAPI. DPAPI обычно связывает расшифрование с теми же logon credentials. Отдельный signer с ACL/typed IPC остаётся будущей границей, а отдельный процесс сам по себе её не создаёт. [Microsoft CryptProtectData](https://learn.microsoft.com/en-us/windows/win32/api/dpapi/nf-dpapi-cryptprotectdata).

## Минимальная архитектура и обязательные рубежи

Выбранный путь «маленький патч Godot + Windows sandbox» проще сопровождать, чем встраивание Godot в UI, универсальный broker всех игровых API либо произвольные native-профили. AppContainer ограничивает доступ к ресурсам и процессам; его права зависят от capabilities/ACL. Job Objects нужны для lifecycle и измеренных лимитов, но не заменяют security token и файловые/сетевые ограничения. [Microsoft AppContainer](https://learn.microsoft.com/en-us/windows/win32/secauthz/appcontainer-isolation), [Job Objects](https://learn.microsoft.com/en-us/windows/win32/procthread/job-objects).

До открытия чужих игр нужны:

1. Supervisor: собственный PCK с реальной графикой/звуком/input/fullscreen/save-restart в AppContainer, отдельная identity игры/профиля, минимальные handles/ACL/capabilities, fail-closed при невозможности запустить безопасно. Обычный Godot не становится fallback.
2. Ранний неизменяемый StorePolicy и контролируемый LaunchContext до settings/extensions/content. Матрица file/dir/stat/rename/delete/link, process/shell/pipe/restart, native, desktop/devices и mounts; одинаковые права для обычного и десериализованного объекта.
3. Разделение controller/wallet от game/delivery/package workers; typed services вместо общего доступа к signer. Изолированный bounded parser; защищённая передача и активация проверенного кандидата.
4. Отдельный профиль сети: offline по умолчанию; `public_client` сохраняет стандартные Godot клиенты, но реальный итог DNS/IP/IPv6/UDP проверяется политикой C++/ОС. Одно capability «интернет» не доказывает точное соблюдение продуктовой политики адресов.
5. Проверки на собственных безопасных fixtures: разрешённые операции сохраняются, запрещённые дают штатный отказ, игра A не получает данные B/controller; обычные save-resource/remap/UID/threaded-load; сбои установки, running-version repair, диск и большие PCK. GPU/VRAM и квоты файлов проверяются отдельно.
6. Проверяемый build receipt, обновление dependency inventory, отзыв несовместимых профилей, whole-result hash и measured cold/warm cost. Mainnet/TON/iroh-авторизация — отдельные обязательные рубежи продукта, bootstrap их не заменяет.

## Выполненные проверки и изменения этого прохода

- `git -C engine rev-parse HEAD` совпал с lock; `git status --short` показал только шесть ожидаемых modified paths. Полный `git diff --binary HEAD --` байт-в-байт совпал с durable patch, SHA-256 `46ea3d88dc670fd10be66cd18ed62c6b9c9cef2918064f5985c00e462c36a787`.
- Фактический EXE hash совпал с embedded manifest. Это проверка артефакта; новая компиляция не выполнялась.
- Перед изменением tooling повторён `tools/runtime/verify_bootstrap.py`: version, missing-context rejection, relative-path rejection, запись/чтение своей сцены, назначенный save root, игнорирование project-save override и отключение automatic logs прошли. Результат не проверяет OS sandbox, native loading, сеть или GPU.
- Полное сжатие EXE измерено в памяти с указанными выше параметрами. Ни source patch, ни manifest, ни runtime binary не менялись.
- Изменены [`runtime/build-bootstrap.ps1`](../../runtime/build-bootstrap.ps1), [`tools/runtime/provenance.py`](../../tools/runtime/provenance.py), [`verify_bootstrap.py`](../../tools/runtime/verify_bootstrap.py), [`package_bootstrap.py`](../../tools/runtime/package_bootstrap.py); добавлен [`test_provenance.py`](../../tools/runtime/test_provenance.py). Durable patch теперь является read-only входом упаковки.
- `.venv-engine/Scripts/python.exe -m unittest discover -s tools/runtime -p test_provenance.py -v`: **23 теста прошли**. Использованы только tiny Git-репозитории и неисполняемые собственные byte fixtures во временных каталогах внутри `runtime/build-output`; compiler/process execution замещён безопасным test runner. Проверены source drift, staged/hidden/ignored inputs, no-op/сбой/изменение входов, target/fixture/smoke identity и отказ до записи assets.
- `provenance.py check` прошёл на реальном checkout и установленной pinned toolchain; это read-only preflight, **не build receipt**. PowerShell parser и Python syntax checks прошли.
- Новая упаковка на текущем legacy EXE фактически вызвана и **отказала из-за отсутствия build receipt** до записи output. До/после совпали hashes manifest, binary delta, source patch, durable build report и EXE. Новый receipt не создан; новая компиляция Godot не выполнялась.

Следующая допустимая упаковка требует реального rebuild из проверенных входов, затем нового smoke. Нельзя «мигрировать» старый EXE простым созданием receipt. Выполненный до изменения tooling smoke остаётся историческим evidence о поведении текущего артефакта.

Расхождение первоначальных формулировок `docs/godot-compatibility-policy.md` и `docs/file-protection-architecture.md` передано главному агенту и исправлено в общем проходе. Исторические цитаты P1 выше относятся к исходному коду до исправления; новые строки следует сверять по именам функций.
