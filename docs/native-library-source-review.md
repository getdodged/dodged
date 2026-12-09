# Адаптация сторонних библиотек: результаты просмотра исходников

> **История.** Описывает снятые решения и не действует; что действует — [карта документов](../README.md), что снято — [история](history.md).

Дата: 1 ноября 2026. Дополнение к [матрице библиотек и безопасности](godot-runtime-security-review.md). Карта проекта — [README](../README.md); требования к раннему запуску и загрузке системных зависимостей — [Godot и границы лаунчера](godot-launcher-boundary-review.md).

**Библиотеки можно адаптировать под наш runtime.** Оценивать следует конкретные системные операции и доступный игре API. Пригодная для обычного Godot функция может не подходить профилю Store; это само по себе не означает уязвимость upstream-проекта.

Метод: неглубокие checkout официальных репозиториев без submodules, поиск поверхностей доступа и чтение найденных реализаций/вызовов/условий компиляции. Ни сборка, ни запуск, ни воспроизведение уязвимостей не выполнялись. Это целевой статический обзор, не полный аудит памяти, всех зависимостей или готовых binaries. Снимки находятся в `store/.engine-setup/library-review/` и исключены из Git Store.

Изменения ниже — **план собственного варианта библиотеки**, они ещё не внесены. Применять патчи и компилировать будем у сопровождающего; игрок получает утверждённые готовые файлы или бинарную дельту через общий механизм обновлений. Игровой автор не компилирует и не подменяет эти DLL у игрока.

## Решение по включению и размещению

Первый Core сохраняет штатные возможности Godot без дополнительных игровых native-библиотек. Terrain3D и LimboAI — первые кандидаты по необходимости конкретных игр; SQLite, Voxel Tools, Spine и аудио middleware добавляются отдельными проверенными профилями. Это выбор направления, не разрешение уже проверенных готовых DLL.

Игровые библиотеки входят в пакет runtime и загружаются **в процесс игры**. Лаунчер скачивает и проверяет этот пакет, но не загружает игровую DLL в свой UI, установщик или signer. Общие профили кешируются и переиспользуются играми; все необязательные библиотеки в первоначальный установщик включать не нужно.

Для самого лаунчера выбран другой набор компонентов: iroh P2P-worker, ограниченные Zstandard/пакетные readers, проверка хешей/манифестов и управление установкой. SQLite для локальной БД доверенного launcher, если будет выбран, не равен предоставлению godot-sqlite игровым скриптам.

Модифицировать только то, что необходимо для конкретной границы: прямой native I/O, загрузка дополнительных DLL, служебный remote/debug API, опасные настройки и обработка отказов. Если штатная функция уже работает через ограниченные Godot API, сохранять её. Для обновлённой [политики совместимости](godot-compatibility-policy.md) собственные ResourceSaver/Loader, динамические scripts и [обычные серверные соединения](multiplayer-architecture.md) допустимы; ранние рекомендации о полном запрете сети не переносятся на новые профили автоматически.

## godot-sqlite

Изучен commit [`1e432b3b03eac186351a8f482226654e1ccd0ce3`](https://github.com/2shady4u/godot-sqlite/tree/1e432b3b03eac186351a8f482226654e1ccd0ce3).

**Подтверждено исходниками:**

- `src/gdsqlite.cpp:36–37, 1353–1394`: wrapper открывает скриптам управление загрузкой native extensions. Следовательно, разрешение только основного файла godot-sqlite не ограничивает все пути native-загрузки.
- `src/gdsqlite.cpp:171–186`: read-only режим выбирает Godot VFS, а read/write — default SQLite VFS; `:640–665` backup/restore также открывают через default VFS. Проверки одного Godot FileAccess на них не распространяются.
- `src/gdsqlite.cpp:922–979`: JSON import/export использует `std::ifstream`/`std::ofstream` после преобразования пути. Это ещё один самостоятельный файловый путь.
- В просмотренном wrapper не найдено настройки authorizer, progress handler или SQL limits. Это вывод по данному wrapper, не утверждение об отсутствии внутренних ограничений SQLite. [Реализация wrapper](https://github.com/2shady4u/godot-sqlite/blob/1e432b3b03eac186351a8f482226654e1ccd0ce3/src/gdsqlite.cpp)

Существующий Godot VFS полезен для read-only ресурсов, но не является готовой полноценной заменой дискового SQLite для записи: `truncate`, `sync` и блокировки имеют упрощённые/no-op реализации. Переключить read/write на него одной строкой и обещать надёжность сохранений нельзя. [VFS file operations](https://github.com/2shady4u/godot-sqlite/blob/1e432b3b03eac186351a8f482226654e1ccd0ce3/src/vfs/gdsqlite_file.cpp), [VFS open](https://github.com/2shady4u/godot-sqlite/blob/1e432b3b03eac186351a8f482226654e1ccd0ce3/src/vfs/gdsqlite_vfs.cpp)

**Что изменить:**

1. Собрать SQLite без внешних loadable extensions (`SQLITE_OMIT_LOAD_EXTENSION`); одновременно убрать/закрыть соответствующие declarations, bindings и реализации wrapper, чтобы сборка не ссылалась на исключённые функции. Запрета только одного GDScript-метода недостаточно. [Параметры компиляции SQLite](https://sqlite.org/compile.html)
2. Перевести JSON import/export на ограниченный Godot FileAccess либо оставить только buffer API и чтение/запись средствами игры через разрешённый FileAccess. Добавить предел объёма и корректные отказы.
3. Для дисковой БД выбрать управляемый VFS, который ограничивает все файловые операции собственным каталогом игры, включая journal/WAL/temp/backup. Нельзя позволять игровому URI или SQL выбирать альтернативный неограниченный VFS. В первой ограниченной версии исключить ненужные операции с внешними БД, сохранить необходимые транзакции и запросы. Данные `res://` доступны только для чтения. [Модель VFS](https://sqlite.org/vfs.html)
4. Применить defensive mode, authorizer и ограничения SQL/памяти/времени; значения измерить на реальном проекте. Количество строк и объём результатов wrapper тоже ограничить. [Рекомендации SQLite](https://sqlite.org/security.html)
5. Проверить ошибки чтения/записи, блокировки и сохранность после прерывания процесса. Это работа над надёжностью данных вместе с контролем доступа; только hash-check её не заменяет.

Более простой отдельный режим для небольших БД: база в памяти, загрузка/снимок через ограниченный FileAccess. При этом нужны запрет файловых побочных операций SQL, memory-only temp, лимит размера и атомарная запись снимка. Он упрощает I/O, но увеличивает RAM/копирование и не заменяет большую дисковую БД спортивного менеджера автоматически. SQLite поддерживает [сериализацию БД](https://sqlite.org/c3ref/serialize.html); готового Store buffer/snapshot API в этом wrapper сейчас нет.

**Вывод:** адаптировать возможно; основная работа — I/O и сохранность БД, а не удаление двух методов. Не выбирать SQLite для первой сборки, если игра обходится обычными сохранениями. Если нужна настоящая дисковая БД, это самостоятельная задача профиля, без обещания «пара строк».

## LimboAI

Изучен commit [`d25f87629b9332f54b7c929b7ace71e4dd99854d`](https://github.com/limbonaut/limboai/tree/d25f87629b9332f54b7c929b7ace71e4dd99854d).

**Подтверждено исходниками:**

- Runtime-задачи вызывают обычные методы/выражения Godot: `BTCallMethod` использует `callp/callv`, `BTEvaluateExpression` — Expression. Это не отдельная модель привилегий: решающее значение имеют ограничения вызываемых API. [BTCallMethod](https://github.com/limbonaut/limboai/blob/d25f87629b9332f54b7c929b7ace71e4dd99854d/bt/tasks/utility/bt_call_method.cpp#L118), [Expression task](https://github.com/limbonaut/limboai/blob/d25f87629b9332f54b7c929b7ace71e4dd99854d/bt/tasks/utility/bt_evaluate_expression.cpp#L128)
- `LimboDebugger` подключается к EngineDebugger под `DEBUG_ENABLED`, а editor UI — под `TOOLS_ENABLED`. Объект debugger при этом ещё создаётся в общей инициализации, поэтому «файл находится в editor/» не означает, что он исключён из player build. [Debugger](https://github.com/limbonaut/limboai/blob/d25f87629b9332f54b7c929b7ace71e4dd99854d/editor/debugger/limbo_debugger.cpp#L28), [инициализация](https://github.com/limbonaut/limboai/blob/d25f87629b9332f54b7c929b7ace71e4dd99854d/register_types.cpp#L136)
- Найденный `shell_open` документации находится под `TOOLS_ENABLED`. Сканирование пользовательских задач использует DirAccess; найденный вызывающий код — editor task palette. Это не подтверждённый системный shell в release-игре. [Utility](https://github.com/limbonaut/limboai/blob/d25f87629b9332f54b7c929b7ace71e4dd99854d/util/limbo_utility.cpp#L549), [Task DB](https://github.com/limbonaut/limboai/blob/d25f87629b9332f54b7c929b7ace71e4dd99854d/util/limbo_task_db.cpp#L90)

В просмотренных runtime-каталогах не найден самостоятельный socket/OS-file/native-loader путь. Поиск не является доказательством отсутствия всех подобных путей во всей сборке и транзитивных зависимостях.

**Что изменить/закрепить:**

1. Player-вариант `template_release` без editor/debug возможностей; добавить отдельное жёсткое отключение Limbo debugger в профиле Store, охватывающее регистрацию, init/deinit и обращения к нему. Не удалять файлы из build list вслепую.
2. Сохранить BT/HSM/blackboard, GDScript tasks, обычные callbacks и Expression: они нужны игре и должны опираться на ограничения самого Godot. Нативные привилегированные объекты launcher/signer в runtime не передаются.
3. Согласовать resource paths и metadata при выносе native-библиотеки из авторского PCK. Проверить большие деревья, рекурсию/циклы пользовательской логики и ошибки ресурсов в пределах общих лимитов процесса.
4. Закрепить godot-cpp и сборочный рецепт. В `SConstruct` есть автоматическое получение godot-cpp при его отсутствии: это действие сборочной среды сопровождающего, не функция игры. Для воспроизводимости зависимости подготавливаются заранее с точными ревизиями. [Сборка](https://github.com/limbonaut/limboai/blob/d25f87629b9332f54b7c929b7ace71e4dd99854d/SConstruct)

**Вывод:** по найденной поверхности доступа это один из наиболее простых кандидатов адаптации. Не требуется переписывать AI-систему; нужны контролируемая release-сборка, небольшой профильный патч и общий sandbox Godot. Это предварительная оценка объёма, не измеренный срок и не одобрение готовой DLL.

## Terrain3D

Изучен tag `v1.1.0-stable`, commit [`2351ec62103a68a38bcf22b014cffaf2f025b7e6`](https://github.com/TokisanGames/Terrain3D/tree/2351ec62103a68a38bcf22b014cffaf2f025b7e6).

**Подтверждено исходниками:** загрузка регионов/данных использует Godot `ResourceLoader`/`DirAccess`, сохранение — `ResourceSaver`, удаление регионов — `DirAccess::remove`. RAW/R16 и экспорт изображений также проходят через Godot FileAccess/Image/ResourceSaver. Значит, основной найденный I/O уже можно ограничить общим патчем движка. [Terrain data](https://github.com/TokisanGames/Terrain3D/blob/2351ec62103a68a38bcf22b014cffaf2f025b7e6/src/terrain_3d_data.cpp#L379), [сохранение региона](https://github.com/TokisanGames/Terrain3D/blob/2351ec62103a68a38bcf22b014cffaf2f025b7e6/src/terrain_3d_region.cpp#L357), [импорт](https://github.com/TokisanGames/Terrain3D/blob/2351ec62103a68a38bcf22b014cffaf2f025b7e6/src/terrain_3d_util.cpp#L330)

`template_release` не исключает весь C++ editor-код: сборка берёт `src/*.cpp`, `Terrain3DEditor` регистрируется на уровне SCENE. При этом класс содержит кисти/деформацию и связан с Terrain3DInstancer; название класса не делает все его функции ненужными игре. [Сборка](https://github.com/TokisanGames/Terrain3D/blob/2351ec62103a68a38bcf22b014cffaf2f025b7e6/SConstruct#L11), [регистрация](https://github.com/TokisanGames/Terrain3D/blob/2351ec62103a68a38bcf22b014cffaf2f025b7e6/src/register_types.cpp#L21), [связь с instancer](https://github.com/TokisanGames/Terrain3D/blob/2351ec62103a68a38bcf22b014cffaf2f025b7e6/src/terrain_3d_instancer.cpp#L471)

В просмотренном `src` не найдены собственные sockets, запуск процессов, C/C++ file streams или отдельный native loader. Локальный `LOG` уже отключается без `DEBUG_ENABLED`; не нужно придумывать патч «удаления телеметрии», которую обзор не обнаружил. [Logger](https://github.com/TokisanGames/Terrain3D/blob/2351ec62103a68a38bcf22b014cffaf2f025b7e6/src/logger.h#L24)

**Чистая адаптация:**

1. Сохранить renderer, terrain data, материалы, instancing и нужные игре операции изменения высот/карт.
2. Разделить инструменты автора и runtime-деформацию. Не поставлять editor menu/plugin/undo integration игрокам. Runtime brushes/деформацию сохранять, если они остаются в общих границах; отсутствие использования первой игрой само по себе не является причиной запрещать API.
3. Основные terrain-ресурсы импортировать у автора. Runtime import/export сохранять внутри разрешённых каталогов с проверками путей/размеров и отказов; ограничивать конкретную неподдержанную операцию, а не всё семейство по названию.
4. Читать игровые данные из `res://`, изменённое состояние сохранять в собственный `user://`; предусмотреть модель наложения изменений на исходный terrain. Нельзя требовать запись в установленный PCK ради удобства плагина.
5. Проверить отказы FileAccess/DirAccess/ResourceSaver и все асинхронные операции. Обработчик callback остаётся обычным недоверенным кодом игры.

В выбранном descriptor minimum — Godot 4.5; godot-cpp submodule закреплён upstream на `60b5a4196de8442b43b32ba68ebe1e79cfcb762f`. Это входные данные для нашей сборки, не доказательство совместимости с патчем 4.7.2.

**Вывод:** реалистичный кандидат для своего профиля. Основная работа — совместимость с общим sandbox и аккуратное отделение editor-функций; собственную terrain-систему писать не требуется. Сохранять GDExtension под управляемым loader допустимо; преобразование всего проекта в static module заранее не нужно.

## Zylann Voxel Tools

Изучен commit [`045ff9326a32fd10ac6fdac6357b5a098aaf2093`](https://github.com/Zylann/godot_voxel/tree/045ff9326a32fd10ac6fdac6357b5a098aaf2093).

**Подтверждено исходниками:**

- Region stream использует обёртку Godot FileAccess. Однако `region_file.cpp:207` открывает регионы read/write и прямо не поддерживает read-only режим. Готовый baked world нельзя без доработки считать читаемым прямо из неизменяемого PCK. [Region I/O](https://github.com/Zylann/godot_voxel/blob/045ff9326a32fd10ac6fdac6357b5a098aaf2093/streams/region/region_file.cpp#L201)
- SQLite stream включён по умолчанию; globalized path передаётся в SQLite с default VFS, отдельно от Godot FileAccess. В проекте уже есть флаг, позволяющий исключить этот модуль. [Build options](https://github.com/Zylann/godot_voxel/blob/045ff9326a32fd10ac6fdac6357b5a098aaf2093/common.py#L9), [SQLite connection](https://github.com/Zylann/godot_voxel/blob/045ff9326a32fd10ac6fdac6357b5a098aaf2093/streams/sqlite/connection.cpp#L206)
- Editor sources/registration имеют настоящие guards. Собственный debug file logger существует, но `ZN_DEBUG_LOG_FILE_ENABLED` по умолчанию не включён. [Editor build](https://github.com/Zylann/godot_voxel/blob/045ff9326a32fd10ac6fdac6357b5a098aaf2093/common.py#L157), [логирование](https://github.com/Zylann/godot_voxel/blob/045ff9326a32fd10ac6fdac6357b5a098aaf2093/util/io/log.h#L45)
- Script generator/stream callbacks могут работать из других потоков. Multiplayer synchronizer использует Godot MultiplayerAPI; сам по себе iroh-совместимым он не становится. [Script stream](https://github.com/Zylann/godot_voxel/blob/045ff9326a32fd10ac6fdac6357b5a098aaf2093/streams/voxel_stream_script.cpp#L14), [multiplayer](https://github.com/Zylann/godot_voxel/blob/045ff9326a32fd10ac6fdac6357b5a098aaf2093/terrain/fixed_lod/voxel_terrain_multiplayer_synchronizer.cpp#L22)

**Простой первый voxel-профиль:** `template_release`, `voxel_sqlite=no`, `voxel_tests=no`, без debug file logger и Tracy; procedural мир с region-файлами в собственном `user://`. GPU/modifiers/VOX-import отключать только если они не нужны игре. Это реальные build choices проекта, а не необходимость переписать всю библиотеку.

Для поставляемого готового мира выбрать отдельное решение: read-only base + writable overlay либо начальное копирование мира в сохранения с учётом размера. Для SQLite stream потребуется контролируемый writable VFS и проверка целостности сохранений. Политика Godot должна работать и в worker threads, а очереди/кэш/сохранения должны укладываться в лимиты игры.

Найденный `ProgramGraph::debug_print_dot_file` использует native output stream, но вызова/скриптового binding обзор не обнаружил. Его можно исключить из production для простоты состава; это не подтверждённая возможность записи из GDScript. [Debug helper](https://github.com/Zylann/godot_voxel/blob/045ff9326a32fd10ac6fdac6357b5a098aaf2093/generators/graph/program_graph.cpp#L329)

**Вывод:** возможен компактный функциональный профиль, но не обещание поддержки всех вариантов voxel-хранилища и мультиплеера сразу. При использовании официального module-варианта можно встроить код в наш runtime; отдельная DLL не обязательна. Собственный release descriptor/toolchain и проверка 4.7.2 всё равно нужны.

## FMOD: Utopia-Rise integration

Изучен commit [`b74dd111eeaa62fd583f37578af5cc02f61c8fbb`](https://github.com/utopia-rise/fmod-gdextension/tree/b74dd111eeaa62fd583f37578af5cc02f61c8fbb).

**Подтверждено исходниками:**

- Есть доступный игре `load_plugin`, который доходит до native SDK `loadPlugin`; есть и отдельная автоматическая загрузка списка из настроек проекта. Один запрет GDExtension не охватывает этот механизм. [Cache/plugin load](https://github.com/utopia-rise/fmod-gdextension/blob/b74dd111eeaa62fd583f37578af5cc02f61c8fbb/src/fmod_cache.cpp#L80), [startup](https://github.com/utopia-rise/fmod-gdextension/blob/b74dd111eeaa62fd583f37578af5cc02f61c8fbb/src/register_types.cpp#L35)
- Live Update управляется настройкой проекта/ресурса, её default — `true`. [Settings](https://github.com/utopia-rise/fmod-gdextension/blob/b74dd111eeaa62fd583f37578af5cc02f61c8fbb/src/resources/fmod_settings.h#L41), [инициализация](https://github.com/utopia-rise/fmod-gdextension/blob/b74dd111eeaa62fd583f37578af5cc02f61c8fbb/src/fmod_server.cpp#L189)
- Wrapper устанавливает файловые callbacks с Godot FileAccess, что подходит нашей модели. Но отдельное FMOD file logging получает глобальный путь напрямую в SDK. [Файловый callback](https://github.com/utopia-rise/fmod-gdextension/blob/b74dd111eeaa62fd583f37578af5cc02f61c8fbb/src/callback/file_callbacks.cpp#L104), [logging](https://github.com/utopia-rise/fmod-gdextension/blob/b74dd111eeaa62fd583f37578af5cc02f61c8fbb/src/fmod_logging.cpp#L33)
- CMake-путь безусловно задаёт `TOOLS_ENABLED` и `DEBUG_ENABLED`; одной оптимизации CMake Release недостаточно для нашего состава. В SCons различаются editor/debug/release targets. [CMake](https://github.com/utopia-rise/fmod-gdextension/blob/b74dd111eeaa62fd583f37578af5cc02f61c8fbb/CMakeLists.txt#L20)

Wrapper передаёт `file_path` в SDK `createSound`. Документация FMOD описывает собственный internet streaming: нельзя полагаться только на закрытие Godot sockets. Это вывод из wrapper и документации, а не результат сетевого теста конкретной DLL. [Передача пути](https://github.com/utopia-rise/fmod-gdextension/blob/b74dd111eeaa62fd583f37578af5cc02f61c8fbb/src/fmod_cache.cpp#L115), [FMOD streaming](https://www.fmod.com/docs/2.03/api/loading-and-playing-sounds-in-the-core-api.html#internet-streaming)

**Что изменить:**

1. Убрать произвольную загрузку плагинов из публичного API и startup-настроек. Если нужны DSP — фиксированный набор, загружаемый только доверенным bootstrap профиля.
2. Жёстко отключить live update, файловое логирование и ненужные debug/editor функции в player-конфигурации, включая повторную инициализацию; игра не возвращает их ProjectSettings.
3. Оставить banks и локальные поддерживаемые звуки. Streaming URL/плейлисты требуют отдельного подтверждения тех же сетевых границ, что public_client: FMOD может обращаться к сети вне NetSocket Godot. Если эту границу не удаётся обеспечить в выбранном профиле, отключается именно неподдержанный streaming-путь, а не вся игровая сеть. Офлайн-профиль не выдаёт сеть никакому SDK.
4. Сделать файловые callbacks устойчивыми к отказу доступа; если их регистрация не удалась, не продолжать запуск с неограниченным альтернативным I/O.
5. Проверить конечный список SDK/DSP DLL, callbacks streaming и поведение при повреждённых/слишком больших банках в OS sandbox.

**Вывод:** воспроизведение, события и пространственный звук можно сохранить, ограничив открытую обвязку. Переписывать аудиодвижок для этого не обязательно. Внутренности закрытого SDK данным обзором не проверены. MIT-лицензия wrapper не даёт автоматически права изменять/распространять весь FMOD SDK; условия для распространения в движках и B2B требуют отдельной проверки. [FMOD licensing](https://www.fmod.com/licensing)

## Wwise integration

Изучен commit [`007a8ba93563047564e3556612125f2c7ec5f062`](https://github.com/alessandrofama/wwise-godot-integration/tree/007a8ba93563047564e3556612125f2c7ec5f062).

**Подтверждено исходниками:**

- Схема SDK options читается из `res://addons/Wwise/metadata/Options.*.json`; по ней строятся ключи/типы, затем значения проекта передаются через generic `AK::Option::SetI/SetF/SetS` до SoundEngine Init. Это данные, влияющие на полномочия/поведение SDK: им нельзя доверять только потому, что сама DLL одобрена. [Settings parsing/application](https://github.com/alessandrofama/wwise-godot-integration/blob/007a8ba93563047564e3556612125f2c7ec5f062/addons/Wwise/native/src/core/wwise_settings.cpp#L175)
- Banks I/O использует Godot FileAccess, но callback поддерживает режимы чтения и записи; путь зависит от bank path/language/filename. [I/O hook](https://github.com/alessandrofama/wwise-godot-integration/blob/007a8ba93563047564e3556612125f2c7ec5f062/addons/Wwise/native/src/core/wwise_io_hook.cpp#L13)
- Экспортёр может добавлять DSP DLL. В Store эти зависимости должны приходить из утверждённого runtime-пакета, а не игрового PCK. [Export plugin](https://github.com/alessandrofama/wwise-godot-integration/blob/007a8ba93563047564e3556612125f2c7ec5f062/addons/Wwise/native/src/editor/plugins/ak_editor_export_plugin.cpp#L63)
- WAAPI регистрируется на уровне EDITOR; release-ветка Windows задаёт `AK_OPTIMIZED`, а CommunicationCentral добавляется для editor/template_debug. Наличие authoring-интерфейса в репозитории не доказывает его доступность в player release. [Регистрация](https://github.com/alessandrofama/wwise-godot-integration/blob/007a8ba93563047564e3556612125f2c7ec5f062/addons/Wwise/native/src/wwise_gdextension_main.cpp#L144), [сборка](https://github.com/alessandrofama/wwise-godot-integration/blob/007a8ba93563047564e3556612125f2c7ec5f062/addons/Wwise/native/SConstruct#L438)

**Что изменить:** встроить схему SDK options в наш native runtime либо отдельный неизменяемый доверенный пакет; разрешить игре только проверенные параметры с диапазонами значений. Это конкретный случай, когда защищённые metadata нужны: обычные companion scripts/текстуры других плагинов не становятся от этого привилегированными.

Ограничить banks read-only ресурсами игры; сохранить полезные `set_banks_path`, language и load bank только с проверкой итогового ресурса и отказов внутри реализации. Зафиксировать release SDK/DSP-набор, исключить authoring-компоненты. Любая действительно необходимая запись — отдельный ограниченный сценарий в собственном хранилище, не общий режим записи банков.

**Вывод:** адаптация осуществима, но конфигурацию SDK нужно контролировать столь же внимательно, как DLL. Полный SDK и сторонние DSP в данном checkout не проверены; условия их поставки не следуют автоматически из MIT integration. Предпочесть один реально нужный аудиопрофиль, а не сразу поддерживать FMOD и Wwise для всех.

## Spine

Изучен commit [`175a1e05073a406f305bde2621c065b8c2256c42`](https://github.com/EsotericSoftware/spine-runtimes/tree/175a1e05073a406f305bde2621c065b8c2256c42).

**Подтверждено исходниками:** стандартный spine-cpp имеет файловую реализацию, но Godot-интеграция устанавливает `GodotSpineExtension`, у которого `_readFile` возвращает NULL. Нельзя по одному найденному `fopen` в общем spine-cpp объявлять его реально используемым путём Godot-wrapper. [Godot adapter](https://github.com/EsotericSoftware/spine-runtimes/blob/175a1e05073a406f305bde2621c065b8c2256c42/spine-godot/spine_godot/GodotSpineExtension.cpp#L39)

Skeleton loader читает через Godot FileAccess, atlas/texture — через ResourceLoader или Godot Image. Производные пути текстур из atlas также должны попадать под общую политику. Затем данные передаются native JSON/binary parsers; предварительный экспорт не убирает этот разбор. [Skeleton file](https://github.com/EsotericSoftware/spine-runtimes/blob/175a1e05073a406f305bde2621c065b8c2256c42/spine-godot/spine_godot/SpineSkeletonFileResource.cpp#L128), [atlas](https://github.com/EsotericSoftware/spine-runtimes/blob/175a1e05073a406f305bde2621c065b8c2256c42/spine-godot/spine_godot/SpineAtlasResource.cpp#L99), [парсеры](https://github.com/EsotericSoftware/spine-runtimes/blob/175a1e05073a406f305bde2621c065b8c2256c42/spine-godot/spine_godot/SpineSkeletonDataResource.cpp#L303)

**Чистая адаптация:** собственная release-сборка wrapper + spine-cpp, сохранение Godot I/O adapter, общая политика путей, пределы ресурсов и корректные ошибки. Версии runtime и авторского экспорта должны совпадать в поддерживаемом диапазоне; этот checkout ориентирован на Spine 4.3.xx. В просмотренных участках wrapper не найден отдельный сетевой клиент или загрузчик произвольных native-библиотек.

**Вывод:** технически относительно близко к нашей модели, но это source-available runtime с отдельной лицензией. Нельзя обещать универсальное покрытие всех авторов одной лицензией Store или требовать от каждого игрока купить редактор. Условия модификации, поставки в SDK/toolkit и использования авторами нужно проверить до включения. [Spine runtime license](https://esotericsoftware.com/spine-runtimes-license), [Editor license, section 2](https://esotericsoftware.com/spine-editor-license#s2)

## Итоговый план собственных вариантов

| Кандидат | Наименьшая разумная адаптация | Что остаётся проверить |
|---|---|---|
| LimboAI | Release-профиль, отключение debugger/editor, общий Godot API policy; module-вариант уже существует | AI-сцены, callbacks, metadata и лимиты |
| Terrain3D | Общий Godot I/O policy, отделение инструментов автора, сохранение нужной runtime-деформации | Работа из PCK, изменённый terrain, GPU/память, ошибки записи |
| Spine | Сохранить Godot I/O adapter, закрепить parser/export версии и release-состав | Лицензия SDK/toolkit, ресурсы и парсеры |
| SQLite | Исключить native extension loading, ограничить все I/O и SQL; выбрать snapshot или полноценный дисковый режим | Надёжность VFS/блокировок/сохранений, RAM и большие базы |
| Voxel Tools | Минимальный procedural профиль без SQLite/debug extras; сохранения в user:// | Read-only baked world/overlay, потоки, объём мира; multiplayer отдельно |
| FMOD | Ограничить plugin load, streaming sources, live update/logging и настройки, сохранить file callbacks | SDK/DSP состав и условия, границы сети выбранного профиля, banks и нагрузка |
| Wwise | Доверенная схема SDK options, banks policy, фиксированный release SDK/DSP | Конфигурация, зависимости и условия, ошибки I/O |

Каждая модифицированная библиотека получает свою Store-ревизию и точный хеш результата. Авторские ресурсы остаются в PCK; native-файлы — только в защищённом runtime-пакете. Одобряется весь профиль, совместно с ограничениями ОС. Необязательно делать каждую библиотеку отдельной DLL: можно использовать её поддерживаемый module-вариант, если это уменьшает сложность сборки; общий native-код всё равно требует тех же ограничений.

Следующий инженерный шаг после этого исследования — собрать один выбранный профиль с небольшой своей игрой и проверить нужный ей функционал внутри AppContainer. Прежде чем считать библиотеку разрешённой, нужны фактические сборка, функциональные проверки, отказы доступа и проверка состава/поведения итоговых binaries. Из данного статического обзора нельзя вывести срок в строках патча, отсутствие всех уязвимостей или гарантированную совместимость.
