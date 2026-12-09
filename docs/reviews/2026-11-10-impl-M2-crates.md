# Шаг M2 (крейты): нарезка больших файлов по темам

10 ноября 2026 · исполнитель — агент Claude; файл отчёта записал оркестратор по тексту исполнителя (исполнителю запись файла не удалась) · основание — [анализ архитектуры](2026-11-10-architecture-review.md), слабое место 4 и раздел «M2». Пути — от `store/launcher/crates/`. Транзакций, живых тестов и запусков раздатчика не было. Вне `store/` ничего не менялось.

## Статус

**Сделано.** Десять больших файлов трёх крейтов разложены по темам. Это чистый перенос: тела функций, типы, константы и тесты не правились.

- **Размер.** Было 10 файлов по 1 033–2 783 строки. Стало 9 корней модулей и 43 новых файла. Самый большой файл с кодом — `dodged-net/src/net_role.rs`, 763 строки; самый большой файл тестов — 804 строки.
- **Тесты.** Числа те же: 279 прошли, 11 пропущены; имена всех 290 тестов совпали.
- **Сборка.** Бинарники и примеры собраны, `cargo check -p dodged` проходит, предупреждений 0, `rustfmt --check` чист (кроме `prepare`, см. ниже).
- **Публичные пути** крейтов не изменились.

## Что решил исполнитель

1. **Корень модуля — прежний файл, подмодули — в папке рядом** (`game.rs` и `game/…`). Так уже лежали `game/process_paths.rs` и `sandbox/acl.rs`; файлов `mod.rs` нет.
2. **`bin/prepare.rs` стал `bin/prepare/main.rs`:** каждый файл прямо в `src/bin/` Cargo считает отдельной программой. Имя `prepare.exe` прежнее.
3. **Тесты разделены по темам только там, где их больше ≈ 1 000 строк:** `pack_swarm` и `net_role`. У остальных модулей один `tests.rs`.
4. **Видимость.** Добавлено 205 слов `pub(super)` — только там, где этого потребовал компилятор. `pub` и `pub(crate)` не добавлялись.
5. **Два `impl` разрезаны между файлами:** `impl PackLibrary` и `impl PackSwarmDownloader`. Тип один, методы лежат по темам.
6. **`prepare` не переформатирован:** он и до шага не проходил `rustfmt --check` в 13 местах; места и строки те же.
7. **`pack_swarm::PeerPenalty` больше не переэкспортируется из корня:** модуль закрытый, снаружи крейта тип не был виден.

## Было → стало

### `dodged-net`

| Было | Стало | Строк | Тема |
| --- | --- | ---: | --- |
| `src/pack_swarm.rs`, 2 783 | `src/pack_swarm.rs` | 263 | числа роя, типы отчёта и прогресса, загрузчик и его настройки |
| | `src/pack_swarm/download.rs` | 648 | цикл загрузки одного объекта и запрос куска у пира |
| | `src/pack_swarm/health.rs` | 150 | здоровье пиров: отсрочка, бан, расписание переподключения |
| | `src/pack_swarm/pieces.rs` | 119 | выбор кусков: rarest-first, доступность, endgame |
| | `src/pack_swarm/tests.rs` и `tests/{download,health,pieces}.rs` | 201 + 624 + 335 + 529 | тесты роя по тем же темам |
| `src/net_role.rs`, 2 574 | `src/net_role.rs` | 763 | вход роли и цикл запросов IPC |
| | `src/net_role/session.rs` | 420 | сеанс: невидимый и публичный endpoint, DHT, ключ узла |
| | `src/net_role/downloads.rs` | 223 | конец загрузки, её события и отмена |
| | `src/net_role/status.rs` | 140 | статус и лимиты |
| | `src/net_role/seed.rs` | 107 | публичный раздатчик без IPC (`serve_public`) |
| | `src/net_role/tests.rs` и `tests/{downloads,session,status}.rs` | 265 + 359 + 259 + 142 | тесты роли |
| `src/packstore.rs`, 1 614 | `src/packstore.rs` | 656 | `PackStore`: таблица объектов и открытые операции |
| | `src/packstore/object.rs` | 513 | один объект на диске: файлы, карта групп, WAL, запечатывание, восстановление |
| | `src/packstore/tests.rs` | 487 | тесты хранилища |
| `src/package.rs`, 1 604 | `src/package.rs` | 27 | описание упаковщика и переэкспорт |
| | `src/package/authoring.rs` | 432 | опись папки игры, план паков, корневой манифест |
| | `src/package/staging.rs` | 331 | постановка пакета в PackStore после всех проверок |
| | `src/package/folder.rs` | 222 | безопасное чтение папки издателя |
| | `src/package/tests.rs` | 638 | тесты упаковщика |

### `dodged-core`

| Было | Стало | Строк | Тема |
| --- | --- | ---: | --- |
| `src/game.rs`, 2 505 | `src/game.rs` | 757 | типы, чтение пакета, подготовка и запуск, общие проверки путей |
| | `src/game/generation.rs` | 390 | файлы поколения: материализация из паков и сверка с манифестом |
| | `src/game/spawn.rs` | 323 | процесс подготовителя или игры: песочница, канал брокера, ожидание, журналы |
| | `src/game/cleanup.rs` | 311 | удаление поколений |
| | `src/game/tests.rs` | 804 | тесты |
| `src/library.rs`, 1 855 | `src/library.rs` | 425 | журнал и `PackLibrary` |
| | `src/library/releases.rs` | 266 | цепочка релизов: обновление, фиксация, откат |
| | `src/library/verified_pack.rs` | 243 | перенос проверенного пака в библиотеку |
| | `src/library/byoa.rs` | 159 | BYOA в журнале |
| | `src/library/tests.rs` | 804 | тесты журнала |
| `src/originals.rs`, 1 401 | `src/originals.rs` | 550 | проверка и повторное открытие оригиналов |
| | `src/originals/keyvalues.rs` | 203 | ограниченный разбор KeyValues Steam |
| | `src/originals/steam.rs` | 155 | поиск кандидатов по метаданным Steam |
| | `src/originals/tests.rs` | 527 | тесты |
| `src/bin/prepare.rs`, 1 349 | `src/bin/prepare/main.rs` | 366 | вход, формат рецепта, режим подготовки |
| | `src/bin/prepare/{bundle,paa,decompression,inputs}.rs` | 474 + 219 + 203 + 132 | сборка бандла; текстуры PAA; распаковка LZO1X и LZSS; оригинальные PBO |

### `dodged-roles`

| Было | Стало | Строк | Тема |
| --- | --- | ---: | --- |
| `src/lib.rs`, 1 282 | `src/lib.rs` | 434 | типы роли и супервизор |
| | `src/process.rs` | 386 | дочерний процесс роли: запуск, Job Object, каналы, журнал stderr |
| | `src/tests.rs` | 495 | тесты супервизора |
| `src/sandbox.rs`, 1 033 | `src/sandbox.rs` | 517 | политика (сеть, процессы, UI), `SandboxSpec`, запуск |
| | `src/sandbox/startup.rs` | 268 | что получает `CreateProcessW` |
| | `src/sandbox/token.rs` | 178 | SID контейнера и возможностей, проверка токена |
| | `src/sandbox/validation.rs` | 117 | проверка `SandboxSpec` до запуска |
| | `src/sandbox/tests.rs` | 22 | тест таблицы возможностей |

Сумма: 18 000 строк в десяти файлах → 18 581 строка в 52 файлах. Прирост — заголовки `//!` и строки `use`.

## Доказательство «только перенос»

Запуск без аргументов:

```text
python store/.archive/2026-11-10-m2-crates/check_moves.py
python store/.archive/2026-11-10-m2-crates/check_strings.py
```

- `check_moves.py` сравнивает мультимножества строк старого файла и его новых файлов без отступов, слов видимости и строк `use`/`mod`. Итог: 252 строки есть только с одной стороны, ни в одной группе нет отличий в словах и знаках (`DIFFER IN TOKENS` — 0). Состав:
  - 114 — новые заголовки `//!`;
  - 11 — скобки прежних `mod tests { … }` и заголовки разрезанных `impl`;
  - 127 — переносы `rustfmt` в 34 местах: тесты потеряли один отступ (29 мест), сигнатура получила `pub(super)` и перестала помещаться в строку (5 мест).
- `check_strings.py` сравнивает побайтно все строковые литералы: 1 916, отличий 0.
- Файлов `.rs` вне групп и списка нетронутых — 0.

## Тесты до → после

| Набор | До | После |
| --- | --- | --- |
| `dodged-net` | 122 (+2 пропущены) | 122 (+2) |
| `dodged-core` | 66 (+3) | 66 (+3) |
| `dodged-roles` | 18 | 18 |
| `dodged-roles`, `sandbox_windows` | 6 (+1) | 6 (+1) |
| `dodged-package` | 15 (+1) | 15 (+1) |
| `dodged-sdk-proto` | 32 | 32 |
| `dodged-wallet` | 20 (+1) | 20 (+1) |

У тестов `pack_swarm` и `net_role` изменился только путь модуля. `downloads_look_up_the_roots_of_their_release` прошёл во всех прогонах.

## Публичные пути

- **Вне `store/`:** папки `game\SERVER` нет; вне `store/` нет ни одного `Cargo.toml` и ни одного `.rs`. Сервер — на C# (`game/tools/simserver/`); он читает только файл векторов `dodged-sdk-proto/tests/ticket-vectors.json`, который не менялся.
- **Внутри `store/`:** из 91 открытого имени девяти корней не на месте одно — `PeerPenalty` (решение 7). Переехавшее возвращают строки `pub use` в корнях. Проверено сборкой приложения и сверкой списков имён.
- В отчётах прежних шагов упоминается `bin/prepare.rs` — теперь это `bin/prepare/main.rs`.

## Файлы больше ≈ 800 строк

Файлов с кодом длиннее 800 строк нет. Ближе всего: `net_role.rs` (763; из них 559 — одна функция `run`), `game.rs` (757), `packstore.rs` (656), `pack_swarm/download.rs` (648; 445 — одна функция `download`). Резать функции — уже переделка, а не перенос.

## Что замечено, но не тронуто

1. **Три очень длинные функции:** `net_role::run` (559 строк), `PackSwarmDownloader::download` (445), `build_bundle` в `prepare` (362).
2. **Три реализации «открыть файл, не идя по ссылкам, и проверить число жёстких ссылок»:** `game.rs` (`open_read_mode`), `originals.rs` (`open_pinned`), `dodged-net/src/package/folder.rs` (`open_publisher_file`); похожая — в `sandbox/acl.rs`.
3. **Два типа `DirectoryPins`** с одной задачей: в `originals.rs` и в `package/folder.rs`.
4. **Свой hex в `packstore.rs`,** хотя `dodged-core` берёт крейт `hex`.
5. **Тесты ходят во внутренности** — отсюда большая часть из 205 `pub(super)`; тесты `net_role` зовут заготовки тестов `pack_swarm` и `discovery`.
6. **`prepare` — подготовитель одной игры (Dzmp) внутри общего крейта `dodged-core`;** не проходит `rustfmt --check` в 13 местах.
7. **`println!` в библиотечном коде:** `net_role/seed.rs` и `package/staging.rs`.
8. **`RateMeter` в `net_role/status.rs`** делает две вещи: мерит скорости и прореживает события прогресса.
9. **Опечатка** в `dodged-roles/src/lib.rs`, строка 3: «Крейt» с латинской `t`.

## Файлы

- **Изменены (9 корней):** `dodged-net/src/{pack_swarm,net_role,packstore,package}.rs`, `dodged-core/src/{game,library,originals}.rs`, `dodged-roles/src/{lib,sandbox}.rs`.
- **Удалён:** `dodged-core/src/bin/prepare.rs` — содержимое в `bin/prepare/`.
- **Новые:** 43 файла из таблиц выше.
- **Архив:** `store/.archive/2026-11-10-m2-crates/` — десять прежних файлов и оба скрипта проверки.

## После шага (10.11)

Пункт 6 списка «замечено» закрыт оркестратором: подготовщик `prepare` вынесен из `dodged-core` в `store/games/cherno-preparer/` (отдельный workspace, `cargo fmt` применён — прежние 13 мест исправлены), зависимость `zstd` и признак `Win32_System_Memory` из `dodged-core` убраны. `cargo test -p dodged-core` — 66 (+3), приложение — 158.
