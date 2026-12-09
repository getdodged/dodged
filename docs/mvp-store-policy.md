# StorePolicy: ограничение игр в плеере

> **История.** Описывает снятые решения и не действует; что действует — [карта документов](../README.md), что снято — [история](history.md).

1 ноября 2026 · **ПРОЕКТ, в работе.** Как плеер DODGED удерживает код чужой игры внутри её границ. Это первый из двух слоёв защиты; второй — изоляция процесса средствами Windows (AppContainer). Пока оба слоя не готовы, плеер запускает только наши тестовые проекты.

Основания: [плеер](../.archive/2026-11-12-godot/runtime/README.md), [карта API Godot](godot-runtime-security-review.md), [план MVP](mvp-plan.md) §9.

## Принцип

Игре разрешено ровно то, что нужно обычной игре, и ничего, что выводит за её границы:
- **файлы:** чтение `res://` (паки релиза), чтение и запись своей папки `user://`; всё остальное на диске — запрет;
- **код:** только из проверенных паков релиза; новые паки и скрипты во время игры — запрет;
- **процессы:** запуск программ, оболочки, перезапуск — запрет;
- **сеть:** мультиплеер работает — клиент и хост в интернет (выделенный сервер, игра-хост, P2P через relay/STUN); запрещены только `localhost` (где службы лаунчера) и по умолчанию домашняя сеть;
- **рабочий стол:** буфер обмена, снимки чужих окон, системные диалоги — запрет; своё окно, ввод и звук — можно;
- **устройства:** микрофон, камера, MIDI — запрет; клавиатура, мышь, геймпад — можно.

Разрешения проверяет сам плеер (слой StorePolicy). Это не заменяет изоляцию Windows: ошибка в движке всё равно требует второго слоя.

## Карта enforcement-точек

_Готово: файлы, процессы, загрузка кода, сеть, рабочий стол._

### Загрузка кода

**Нативные расширения — запрет полный** для шаблона: все загрузки идут через `load_extension_with_loader` (`gdextension_manager.cpp:132`, уже под нашим guard), включая `load_extension`, `load_extension_from_function`, `ensure_extensions_loaded`, `load("x.gdextension")` и стартовый `load_extensions` из `res://.godot/extension_list.cfg` (только лог, игра продолжается). `reload_extension` — только TOOLS, редакторные сборки патч запрещает. Усиление: продублировать запрет в `GDExtension::open_library` (`gdextension.cpp:804`) и `OS_Windows::open_dynamic_library` (`os_windows.cpp:477`). Других вызовов `open_dynamic_library` в сборке нет (Steam — editor-only, mono/openxr выключены).

**Паки — по месту вызова, не по токену:**
- игровой путь `load_resource_pack` (`project_settings.cpp:581`, бинд :1638) → `_load_resource_pack` → `PackedData::add_pack` открывает любой путь, в т.ч. `user://`. Запрет: бинд `load_resource_pack` → `ERR_FAIL_V_MSG(false)` под макросом (`_load_resource_pack` защищён и не привязан, им пользуется лаунчер);
- второй слой: `PackedData::seal()` рядом с флагом `disabled` (`file_access_pack.h:118`), вызвать сразу после успешного `globals->setup` (`main.cpp:2145`); после этого `add_pack` → `ERR_UNAUTHORIZED`;
- лаунчерный путь `--dodged-pack` → `globals->setup`; авто-поиск (:714) недостижим, штатный `--main-pack` отклонён. Сделать `--dodged-pack` повторяемым, монтировать по порядку (первый пак выигрывает, `replace_files=false`);
- опасности позднего монтирования: `replace_files` по умолчанию true, флаги delta/removal перекрывают и удаляют проверенные файлы мимо `replace_files`, регистрируются новые `class_name`;
- обход 1: `OS.create_instance(["--dodged-pack", evil.pck])` — движок доверяет argv; закрывается запретом запуска процессов и лимитом job-object;
- обход 2 (TOCTOU): `FileAccessPack` переоткрывает пак на каждом доступе — файлы пака должны быть недоступны игре на запись.

**Скрипты во время игры — сейчас возможны, нужно закрыть.** `load()`/`ResourceLoader` принимает `user://` и абсолютные пути; `res://` не доказывает происхождение (неразрешённый `res://x` маппится в CWD, запись минует пак — игра может записать `res://evil.gd` и загрузить). Поэтому файловый джейл обязан сделать `res://` только из пака. Встроенные в код пути: `GDScript::_set("script/source")`, `set_source_code`+`reload`, скрипт-сабресурсы в `.tres/.scn`, `str_to_var("Object(GDScript,...)")`, ConfigFile, `bytes_to_var_with_objects`.

Дизайн через один предикат `PackedData::is_trusted(path)` (запечатан и `has_path`):
- **Гейт A (путь):** `GDScript::load_source_code` и `get_binary_tokens` отвергают недоверенные пути — закрывает все файловые загрузки, включая ext_resource-скрипты и потоковую загрузку; обычные данные ResourceSaver/Loader работают;
- **Гейт B (компиляция):** `GDScript::reload` требует флаг `trusted_source`, который ставит Гейт A или `script/source` внутри `_load` доверенного пак-пути (thread-local, т.к. сцены релиза несут встроенные скрипты). Гейт B закрывает и динамические `GDScript.new()`, которые AGENTS.md сейчас разрешает, — **это решение владельца** (профиль `code_provenance`). Защитой от выхода B не является (у динамического скрипта те же песочница и права), это контроль происхождения кода.

### Файлы и каталоги

«Trusted I/O»-флага в движке нет (единственный флаг `SKIP_PACK` не про это). Выбранные точки:

**Главный choke — замена обоих `fix_path` на проверяющий резолвер** `resolve(path, access_type, Op)` в одном `#ifdef`-модуле, вызывать во всех местах `FileAccessWindows::fix_path` (`drivers/windows/file_access_windows.cpp`, ~14 мест) и `DirAccessWindows::fix_path` (`dir_access_windows.cpp`, ~18 мест). Операции: read, stat, list, write, mkdir, remove, rename (оба конца), copy (оба конца), link, chdir. Три пути мимо `fix_path` — закрыть отдельно: `list_dir_begin` (использует `current_dir`), конструктор DirAccess (берёт CWD процесса), `FileAccessWindowsPipe::open_internal`.

**Вторичный** — `create_for_path` (`file_access.cpp:68`, `dir_access.cpp:226`) возвращает не nullptr, а «запрещающую» заглушку для всего, что не `res://`/`user://` (фабрика выбирается до нормализации, а `open` зовёт `open_internal` без проверки на null). Снять регистрацию ACCESS_FILESYSTEM и ACCESS_PIPE, `get_drive_*` → 0. Обёртки `exists`/`get_size`/времена/xattr зовут `_get_*` мимо `open` — покрыть резолвером.

**Третичный** — UID-гейт в `ResourceUID::get_id_path`/`add_id`/`set_id`/`load_from_cache`: принимать только упрощённый `res://`-путь без ведущего `..` (иначе UID маппится на произвольный путь, в т.ч. из авторского `uid_cache.bin`).

**Политика:** `res://` только чтение и виртуальный (дисковый backend его не отдаёт — это убирает и утечку через CWD); `user://` чтение-запись от `OS::get_user_data_dir`; абсолютный путь разрешён только внутри user-корня или точно из RO-allowlist, заданного до `globals->setup` (паки и exe) — по образцу `_dodged_user_data_dir`. Запретить `create_link`, `read_link`, `pipe://`, `create_temp` (или в `user://tmp`), `load_resource_pack` вне лаунчера. Единственный доверенный обход — узкое thread-local чтение вокруг системных шрифтов (`font.cpp:3353`), без скриптовых callback внутри.

**Нормализация (обязательна против обхода):** `\`→`/`, принять только точный `res://`/`user://`/`uid://`; после снятия префикса упростить и отвергнуть, если остался `..` (не полагаться на `simplify_path`, он намеренно оставляет ведущий `..` под `res://`); отвергнуть `:` кроме `X:` в начале, игровые `//`, `\\?\`, `\\.\`, зарезервированные имена в любом компоненте и ADS `file:stream`; сравнивать итоговый `\\?\` с корнем без учёта регистра и по границе компонента. Подтверждённые в коде обходы, которые это закрывает: `user://../..`, `res://..`, `//?/`, `//./`, UNC `\\host\share`, относительные пути в CWD, `ProjectSettings.save()` в CWD.

**I/O самого движка** (должно работать): чтение лаунчер-пака и exe, `ensure_user_data_dir`, системные шрифты, конфиг wintab; запись только в `user://` (кэши пайплайна/шейдеров; файловые логи уже вырезаны патчем). `DirAccessPack` для `res://`-каталогов уже закрытый джейл. Усиление на потом: после открытия сверять `GetFinalPathNameByHandleW` (нужен `CreateFileW` вместо `_wfsopen`, т.к. `"wb"` усекает до проверки); ACL AppContainer — настоящий backstop.

### Процессы, оболочка, окружение

Скриптовая поверхность — синглтон `OS` (`CoreBind::OS`), он же инстанцируемый; проверки в телах методов, не в регистрации. Устаревшие compat-привязки зовут те же обёртки, значит покрыты. У `Engine` и `ProjectSettings` процессных методов нет.

**Запуск, kill, оболочка, корзина, перезапуск** — запрет безусловно в реализациях `OS_Windows` (единственные места `CreateProcessW`/`ShellExecuteW`/`SHFileOperationW`/`TerminateProcess` вне отдельного exe консоли); core_bind тогда сам вернёт -1/ошибку/пустой Dictionary. Методы: `execute` (`os_windows.cpp:1414`), `execute_with_pipe` (:1286), `create_process` (:1556), `create_instance`/`open_with_program` (→create_process), `kill` (:1602, терминирует любой PID — закрыть), `shell_open` (:2203), `shell_show_in_file_manager` (:2227), `move_to_trash` (:2552). Плюс невиртуальный `OS::set_restart_on_exit` (`os.cpp:657`) и вырезать `main.cpp:5413-5418`. Плееру эти вызовы не нужны, allowlist не требуется. Движок зовёт их мимо core_bind в `LinkButton`, `FileDialog`, при перезапуске — их запрет на уровне `OS_Windows` ловит. Self-spawn (`display_server.cpp:2118/2200`, `--test-rd-*`) в плеере недостижим (только Betsy с выключенным по умолчанию флагом и editor-only lightmapper); добавить build-assert, что `betsy_export_templates=no`.

**Окружение** — запрет только в core_bind (`core_bind.cpp:482-496`): `set`/`unset` → ошибка, `has`/`get` → false/пусто. Core остаётся живым: движок читает APPDATA/LOCALAPPDATA/USERPROFILE и пишет переменные Vulkan при старте. Это закрывает и подмену `VK_LAYER_PATH`/`VK_ICD_FILENAMES`/`PATH` перед поздним созданием устройства (путь загрузки чужой DLL). Чистку секретов из блока окружения всё равно делает лаунчер — это второй слой.

**Утечки и прочее** (запрет в core_bind): `get_executable_path`, `get_cmdline_args`/`get_cmdline_user_args` (раскрывают `--dodged-*` пути — вернуть пусто/фильтр), `read_string_from_stdin`/`read_buffer_from_stdin`, `alert` (нужен движку для фатальных ошибок старта — запрет только в core_bind), `crash` (сделать no-op), MIDI (`core/os/os.cpp:670-692` — запрет в core OS, выключение в shutdown не затронуто), `get_unique_id`, `get_config/data/cache/temp/system_dir` (возвращают реальные пути — запрет в core_bind, движок пользуется `get_temp_path` напрямую).

Для `LinkButton`/`FileDialog` политика пишет `StorePolicy denied: <api>` в stderr, а `player_compat.py` это проверяет.

### Сеть

Единая точка — фабрика сокетов `NetSocket::create()` (`core/io/net_socket.cpp`), реализация Windows `drivers/windows/net_socket_winsock.cpp`:
- `open` (:220) — главный выключатель: в режиме `none` возвращает `ERR_UNAVAILABLE`, но `create()` не null (конструктор ENet разыменовывает сокет без проверки);
- `connect_to_host` (:310), `sendto` (:480), `bind` (:279), `listen` (:297), `set_broadcasting_enabled` (:502), `join/leave_multicast` (:616/620), `recvfrom` (:421), `accept` (:592);
- проверка адреса — на том же `IPAddress`, что идёт в `_set_addr_storage`, иначе обход через DNS-rebinding;
- DNS — одна функция `IPWindows::_resolve_hostname` (`drivers/windows/ip_windows.cpp:54`), её зовут оба пути (`core/io/ip.cpp:93` и `:143`); `get_local_interfaces` (`ip_windows.cpp:101`) возвращает пусто, чтобы не раскрывать LAN.

Сокет-слой покрывает TCP/UDP/ENet/HTTP/WebSocket (список вызовов в отчёте). Мимо него: `modules/upnp` (свои сокеты — собирать с `module_upnp_enabled=no`), `modules/webrtc` (нужен native-extension, уже запрещён, но выключить), remote debugger (сокет-проверка ловит, плюс отклонять `--remote-debug`), и `OS.execute/create_process/shell_open` — это строка «процессы».

Классификатор приватных адресов (IPv4 хранится как v4-mapped, одна 16-байтная проверка ловит `::ffff:127.0.0.1`): запрет 0/8, 10/8, 100.64/10, 127/8, 169.254/16, 172.16/12, 192.168/16, 224/4, 240/4; IPv6 `::`, `::1`, fc00::/7, fe80::/10, fec0::/10, ff00::/8 и IPv4 внутри 64:ff9b::/96, 2002::/16, ::/96.

**Мультиплеер поддержан (решение владельца):** режим по умолчанию — `public_client`. Разрешены исходящие подключения в интернет (клиент выделенного сервера), а также `bind`+`listen` на внешнем интерфейсе, чтобы работали игра-хост и P2P через публичный relay/STUN. Запрещены всегда: `localhost` (127/8, ::1) — там службы лаунчера, игре они не нужны; по умолчанию — приватные диапазоны LAN (защита домашней сети и роутера), с возможным явным разрешением для LAN-кооператива в манифесте позже. Режим `none` остаётся для одиночных игр. Режим задаёт лаунчер: `--dodged-network=none|public_client`, разбор в `Main::setup` в неизменяемую статическую переменную.

Два уровня для сети совпадают с возможностями AppContainer, поэтому ОС enforce'ит ровно нужное: capability `internetClientServer` (клиент и хост в интернет) **без** `privateNetworkClientServer` (LAN) — тогда интернет-мультиплеер работает, а LAN и loopback закрыты самой Windows. Классификатор приватных адресов в сокет-слое — первый слой поверх этого. UPnP остаётся выключенным (это LAN-протокол SSDP к роутеру); игре-хосту за NAT нужен либо публичный relay/STUN, либо ручной проброс порта — как в любой игре.

### Рабочий стол и устройства

Всё в `platform/windows/display_server_windows.cpp` (в 4.7 сам сервер — `servers/display/display_server.cpp`), если не указано иное:
- **буфер обмена** (impl :1068/1109/1147/1222/1228): запрет в Windows-impl, но внутри процесса — поддельный буфер, иначе сломаются Ctrl+C/V в `LineEdit`/`TextEdit`/`RichTextLabel`/`ColorPicker`;
- **диалоги файлов и сообщений** (:450/454/875, :3741/3912): `ERR_UNAVAILABLE`; но `FileDialog` (`scene/gui/file_dialog.cpp`) при `has_feature=false` рисует свой диалог, который ходит по диску — это уже файловая политика;
- **снимок экрана** (:1524/1545/1603): пустое изображение; используется только пипеткой `color_picker.cpp`;
- **флаги окна** (`window_set_flag` :2869): запрет ALWAYS_ON_TOP, TRANSPARENT, NO_FOCUS, MOUSE_PASSTHROUGH, EXCLUDE_FROM_CAPTURE, POPUP; плюс разбор флагов при создании (:1866-1901) и `main/main.cpp:2755,2758,3336`; оставить borderless, resize, fullscreen;
- **оверлеи и ОС-вызовы:** passthrough, `create_status_indicator`, `show_emoji_and_symbol_picker` (шлёт Win+.), `enable_for_stealing_focus`, `set_native_icon`, `window_get_native_handle` (вернуть 0); спрятать соответствующие `has_feature` (:163);
- **микрофон:** `AudioServer.set_input_device_active` (`servers/audio/audio_server.cpp:1864`) — проектная настройка :1869 управляется игрой, не защита; запрет на :1864 и в `AudioDriverWASAPI::input_start`;
- **MIDI:** `OS.open_midi_inputs`/`get_connected_midi_inputs` — ранний выход в `core/os/os.cpp:670-695`;
- **камера:** Windows-камера — заглушка TODO; собирать с `module_camera_enabled=no`.

Оставить: сырой ввод мыши и клавиатуры (только при фокусе окна), TTS, звук на выход, borderless/resize/fullscreen, заголовок и иконку окна, DPI, геймпад.

## Общий дизайн

- **Один модуль политики** `core/dodged/store_policy.{h,cpp}` под новым флагом сборки `DODGED_POLICY_ENABLED` (по образцу `DODGED_BOOTSTRAP_ENABLED`, только export-шаблон). Хранит режимы (сеть `none`/`public_client`, профиль кода) в неизменяемых статиках, задаваемых лаунчером через аргументы до `globals->setup`.
- **Choke-точки, а не проверка строк в UI:** файловый резолвер вместо `fix_path`; запрет в реализациях `OS_Windows`; проверка в фабрике сокетов и DNS; политика в `DisplayServer`; `PackedData::seal()`; гейты GDScript. Каждая возвращает стандартный код ошибки и пишет `StorePolicy denied: <api>` в stderr.
- **Два слоя.** StorePolicy — внутри движка. Он не заменяет изоляцию процесса средствами Windows (AppContainer): её ACL — настоящий backstop против ошибок в самом движке. AppContainer — отдельный следующий этап.
- **Аргументы лаунчера:** `--dodged-network=none|public_client` (по умолчанию none), профиль кода, повторяемый `--dodged-pack`. Лаунчер также передаёт плееру вычищенный блок окружения, NUL на stdin и запускает его в job-object с лимитом процессов.

## Порядок работ

Отдельный профиль сборки (dev.3 с `DODGED_POLICY_ENABLED`), чтобы dev.2 оставался рабочим эталоном. Каждый слайс — патч, пересборка, прогон `player-escape-probe` и проверок совместимости.

1. **Файловый джейл** (ядро): резолвер, заглушка фабрики, UID-гейт, нормализация. Делает `res://` только из пака и `user://` единственной записью — от этого зависят и скрипты.
2. **Процессы, оболочка, окружение, утечки** — запреты в `OS_Windows` и core_bind.
3. **Паки:** `PackedData::seal()` и запрет игрового `load_resource_pack`; повторяемый `--dodged-pack`.
4. **Сеть:** классификатор адресов в сокет-слое и DNS (запрет loopback и по умолчанию LAN), `bind`/`listen` в интернет разрешены для хоста, режим из аргумента; `module_upnp_enabled=no`.
5. **Рабочий стол и устройства:** политика DisplayServer, микрофон/MIDI, `module_camera_enabled=no`.
6. **Скрипты:** Гейт A всегда; Гейт B по решению владельца.
7. **AppContainer** — отдельный этап, второй слой.

## Решения владельца

1. **Динамические скрипты `GDScript.new()` во время игры** (Гейт B). Закрыть — строже происхождение кода (весь код только из проверенного релиза), но ломает игры, собирающие скрипты на лету; оставить — такой код уже ограничен песочницей и сетью, но его происхождение не из релиза. Рекомендация: пока оставить (Гейт A достаточно против импорта чужого кода с диска), закрыть позже отдельным профилем. AGENTS.md сейчас разрешает.
2. **Сеть — мультиплеер поддержан (решено владельцем).** По умолчанию `public_client`: клиент и хост в интернет работают, закрыты только localhost и домашняя сеть. Изоляция Windows задаёт ровно это: `internetClientServer` без `privateNetworkClientServer`. LAN-кооператив — отдельное явное разрешение в манифесте позже.

## Проверка

Регрессионный тест — [`player-escape-probe`](../.archive/2026-11-12-godot/tests/fixtures/player-escape-probe/README.md): каждая граница проверяется безобидным действием, все должны стать «заблокировано». Проверки совместимости `player-compat`, `player-modules` и большой игры должны проходить как прежде.

## Что уже закрыто

- Нативные расширения (свои DLL разработчика) — загрузка отключена в плеере.
- C# (mono) — модуля нет в сборке.
