# DODGED Launcher

Эталонный клиент [открытого протокола v1](../docs/open-protocol-v1.md) для Windows: Rust + Tauri 2, локальный React-интерфейс и системный WebView2. Имя одно — DODGED: `dodged.exe`, крейты `dodged-*`, единая папка установки и данных `C:\Program Files\DODGED` (при отказе UAC — запасная `%LOCALAPPDATA%\Programs\DODGED` и `%LOCALAPPDATA%\DODGED`).

> Правила клиента — [политика эталонного лаунчера](../docs/reference-launcher-policy.md); что готово, чем проверено и что мешает выпуску — [готовность к выпуску](../docs/release-readiness.md).

## Состояние

**Development preview.** Продукт собирается для mainnet; testnet — только для тестов и стендов разработчика; семейство mainnet развёрнуто и обновлено до редакции 15 29.11.2026 ([состояние mainnet](../docs/mainnet-state.md)), `src-tauri/config/support.json` заполнен (с пустым файлом сборка mainnet не запускается — до самоустановки показывает `core::NOT_READY` и выходит). Метки ранней сборки («PREVIEW», «Ранняя сборка») снимаются одной константой `EARLY_BUILD` (`src/channel.ts`) — по слову владельца. Контракты и кошелёк не прошли внешний аудит. Лаунчер поставляется одним файлом `dodged.exe`: при запуске он сам ставит себя в `C:\Program Files\DODGED` (или `%LOCALAPPDATA%\Programs\DODGED` при отказе UAC; `src-tauri/src/setup.rs`; удаление — «Установленные приложения» или `dodged.exe --uninstall`; без установки — `--portable`). Нужны Windows 10 или 11 x64; на более старой Windows лаунчер говорит об этом одной фразой. Нет WebView2 Runtime — до окна вопрос, и после «Да» его ставит вшитый в EXE установщик Microsoft (политика §9). Собранные поставки — `../dist*/`, их не трогать. Одиночный файл на чистом ПК не проверялся.

Что работает в исходниках (подробно — [политика](../docs/reference-launcher-policy.md)):

- **Аккаунт** — адрес TON, без регистрации; кошелёк под DPAPI текущего пользователя Windows.
- **Витрина** — записи семейства `dodged-open-1`, прочитанные с доказательствами liteserver: игры из подборок кураторов, на которых подписался пользователь (встроенного каталога и куратора по умолчанию нет); «Отборочные» — новые записи, 14 дней. Чужой текст проходит фильтр `dodged_sdk_proto::text::spam` (§6, §8).
- **Доставка** — паки по BLAKE3 через iroh (с relay) и Mainline DHT, блоки `blocks/1` (zstd). На игре в несколько ГБ и между двумя машинами не проверено (§5, §7).
- **Игры** — собственный EXE разработчика в AppContainer с Job Object; оригиналы игрока (BYOA) — только на чтение; новый релиз — только по кнопке «Обновить», без выдержки (§1, §2).
- **Оплата** — одно нативное окно с точной суммой и разбивкой, отчёт о скачке; квитанции из игры — `pay_invoice` канала [SDK](../docs/sdk-for-games.md); VIP — 30-дневный эскроу через спутник `VipPass` с настраиваемым сплитом `VIP_SPLIT` и безразрешительным `Distribute` (§3, §4).
- **Публикация** — мастер: «Создать запись» (`Register`) и «Опубликовать релиз» (`Publish`), «Мои записи», «Управление записью», подборка куратора (§8).
- **Версии лаунчера** — страница «Лаунчер»: своя запись `ownRecord` из `src-tauri/config/support.json`, сверка вшитых ключей и исходников, история, diff, сверка своей сборки (§2; код — `src-tauri/src/core/updater/`).

Чего в лаунчере нет: подписки платформы, токена PLAY, сообщений между людьми, знаний о конкретных играх.

## Модули

| Каталог | Ответственность |
| --- | --- |
| `src/` | Интерфейс; `api/` — типизированные команды IPC по семействам (список — [команды лаунчера](../docs/launcher-commands.md)), без произвольного shell, URL или пути игры |
| `src-tauri/src/` | Приложение: окно, команды, политика. Модули лежат слоями и называют только нижние: `registry` → листья (`freshness`, `folder_dialog`, `startup`, `webview_*` …) → `setup` → `tray` → `releases` → `ton_reads` → `delivery` → `catalog` → `sources` (исходники на странице игры) → `core` → `games`, `income`, `preferences_commands`, `publish`, `rate`, `servers` → `main`. Список и тест `layers_hold` — `core/tests.rs` |
| `src-tauri/src/core/` | Ядро доверия: кошелёк, оплата, канал SDK, обновление лаунчера. Подписывает одна функция — `sign.rs::send_after_window`; границы держит тест `trust_boundaries_hold` |
| `crates/dodged-core/` | Пути, библиотека и её журнал, релизы игры, проверка дерева файлов перед запуском |
| `crates/dodged-package/` | Пакет v3 (`manifest.json`, `content.json` — файлы, блоки, паки; распаковка блока `decode_block`; страница, список куратора, правила путей) и декларации оригинальных ассетов; без файлового ввода-вывода, кроме общей атомарной записи файла `replace_file` и её проверки ссылки `link_free` (их зовут `dodged-core`, `dodged-net` и приложение) |
| `crates/dodged-net/` | Роль `net`: iroh, Mainline DHT, рой, отдача, хранилище паков; упаковщик (`package`) — [README](crates/dodged-net/README.md) |
| `crates/dodged-ipc/`, `crates/dodged-roles/` | IPC основного процесса и ролей; запуск ролей и игр в AppContainer (`sandbox`) |
| `crates/dodged-sdk-proto/` | Форматы протокола вне цепи, без ввода-вывода: идентификаторы, правило текста, канонический CBOR, ключи DHT, запись «кто ты» `DGWHO1`, справочная `peers/1`, биты прав, контекст запуска, канал SDK игры (кадры ≤ 64 KiB), билет входа, маяк сервера `DGSRV1` |
| `crates/dodged-seed/` | Консольная утилита и демон выборочной P2P-раздачи без GUI и ключей кошелька (`serve`, `status`, `list`, `add`, `remove`, `sync`, `stage`, `service`, `stop`) — [README](crates/dodged-seed/README.md) |
| `crates/dodged-serve/` | Библиотека сервера игры: объявление в DHT и маяк `DGSRV1`, проверка билета, лицензия и квитанции чтением TON с доказательствами, подпись квитанций ([руководство](../docs/sdk-for-games.md), §6). От приложения и `dodged-net` не зависит |
| `crates/dodged-ton/` | Семейство `dodged-open-1`: адреса, тела сообщений, сплит, разбор состояний; чтения с доказательствами liteserver ([L1](../docs/ton-liteserver-proofs.md)). Описание семейства встраивается из `../spec/families/` |
| `crates/dodged-wallet/` | Форматы кошелька TON, зашифрованный vault, подпись; в сеть не ходит — [README](crates/dodged-wallet/README.md) |
| `vendor/` | Форки `iroh-blobs` и `librqbit-dht` (слой Mainline DHT); правки — [PATCHES.md](vendor/PATCHES.md) |
| `tests/ui/` | Сценарии интерфейса в headless Edge на mock IPC |

Core и wallet не зависят от WebView. Ключи не передаются сетевой роли и игровому процессу. Интерфейс загружается из приложения, и окно не уходит со своего origin (`devUrl` в разработке, `tauri.localhost` в сборке; `on_navigation` в `main.rs`); удалённых скриптов и универсального API подписи нет. Кто видит IP — [политика](../docs/reference-launcher-policy.md) §10.

## Файлы пользователя

```text
C:\Program Files\DODGED\  (при отказе UAC: данные в %LOCALAPPDATA%\DODGED\, EXE в %LOCALAPPDATA%\Programs\DODGED\)
  dodged.exe            исполняемый файл лаунчера; launcher.json и versions/ — версии обновителя
  cache/downloads/      проверяемый кэш и частичные загрузки (игр библиотеки по умолчанию)
  library/              библиотека по умолчанию: common/<папка игры>/ — файлы игры, подготовленные
                        данные и журналы запуска; packs/ — проверенные паки (сжатые блоки и карты
                        `.slices` на несжатые файлы в common/), сетевая роль имеет только чтение
  local-games/          игры, поставленные до папок библиотек (24.11)
  saves/                сохранения игр (новые установки)
  publish/<id>/         черновики мастера публикации (паки упаковки кладутся в выбранную библиотеку)
  state/                настройки и журналы: preferences.json, payment.json (кошелёк
                        раздающего), payment-providers.json (кто сколько байтов прислал),
                        income.json (поступления), keeper.json (открытые VIP-эскроу сети для keeper),
                        releases.json, curators.json (подписки), builds.json (свои сборки версий лаунчера), launcher-sources.json
                        (исходники версий лаунчера на диске), launcher-history.json (журнал установок
                        и последний виденный издатель своей записи: переживает удаление лаунчера)
  state/net/, temp/net/ состояние и временные файлы сетевой роли
  wallet/               зашифрованный vault и ключ устройства (защищённый DACL, без доступа AppContainer)
  webview/              служебные файлы приватного сеанса WebView2
<папка библиотеки>/      добавленная в «Настройках» (в корне диска — DODGEDLibrary/):
  common/<папка игры>/  как в library/
  packs/                паки её игр; сетевая роль имеет только чтение
  downloads/            кэш загрузки её игр; сетевая роль пишет
```

Папка `Documents\DODGED\saves`, созданная прежней сборкой, остаётся в работе: сохранения не переносятся. Кошелёк не хранится в «Документах», каталоге игры или кэше загрузок. Повреждённый файл состояния сохраняется рядом с суффиксом `.bad`.

## Разработка и сборка

Для разработки и тестов нужны Node/npm, Rust stable с MSVC toolchain, C++ Build Tools Windows и WebView2 (релиз собирается иначе — открытым toolchain `gnullvm` одним скриптом, ниже). Версии зависимостей закреплены в `package-lock.json` и `Cargo.lock`.

```powershell
cd store/launcher
npm ci
npm run desktop:dev      # приложение
npm run dev              # только интерфейс
```

Проверки — командами из [`AGENTS.md`](../AGENTS.md) («Как проверить»): `cargo test -p dodged --bin dodged`, крейты по одному, `npm run build`, `npx playwright test`, сборка с `CARGO_INCREMENTAL=0`.

**Сборка релиза** — один способ, из `store/` ([отчёт R0b](../docs/reviews/2026-11-10-impl-R0b.md)):

```powershell
python -I tools/launcher_toolchain.py                   # сеть: закреплённый toolchain в store/.toolchain, сверка SHA-256
python -I tools/build_launcher.py --fetch               # сеть: зависимости по lock-файлам
python -I tools/build_launcher.py --offline --jobs 8    # cargo и npm без сети: сборка
```

- Toolchain — Rust с хостом и целью `x86_64-pc-windows-gnullvm`, llvm-mingw и node по списку [`tools/launcher-toolchain.json`](../tools/launcher-toolchain.json); MSVC и Windows SDK в сборке релиза не участвуют.
- Перед сборкой релиза обновить снимок узлов DHT (`crates/dodged-net/config/dht-snapshot.json`; заполнен 11.11.2026): два-три раза `DODGED_DHT_CONTACTS=<папка> cargo test -p dodged-net real_mainline_contacts -- --ignored --nocapture` — невидимый узел входит в настоящую сеть и сохраняет контакты, — затем `python -I tools/dht_snapshot.py <файлы контактов>` ([политика](../docs/reference-launcher-policy.md) §5). После этого проверить, что снимок один, без имён, вводит узел в сеть: `cargo test -p dodged-net real_mainline_is_entered_by_the_snapshot -- --ignored --nocapture` (11.11.2026: первый узел через 1 с, 192 узла через 5 с).
- Релиз — один файл `launcher/target/release-files/dodged.exe`: загрузчик WebView2, установщик WebView2 Runtime от Microsoft (`src-tauri/assets/MicrosoftEdgeWebview2Setup.exe`, SHA-256 закреплён тестом) и лицензии вшиты в него (`src-tauri/build.rs`, `src/runtime.rs`) и раскладываются в `%LOCALAPPDATA%\DODGED\runtime\<хеш>\` (установщик — только когда он нужен) и `licenses\<хеш>\` («Настройки» → «Лицензии»). При локальной сборке (`tools/build_launcher.py` / `tools/package_preview.py`, кроме `DODGED_REBUILD=1` и CI) в ту же папку `launcher/target/release-files/` автоматически добавляется готовый пакет для GitHub (`tools/stage_github_release.py`): `build.json`, `RELEASE-NOTES-v<версия>.md` (хеши и ссылка VirusTotal) и очищенный репозиторий `github-repo/` (`README.md`, `.gitignore`, `LICENSE-APACHE`, `LICENSE-MIT`) с fail-closed проверкой `verify_clean_repo` на отсутствие секретов, `.deploy/`, сборочного мусора и посторонних PE-файлов. Однофайловые сборки gnullvm есть (`dist-0.1.16`…`0.1.21`); что проверено о повторе байт — строка «Воспроизводимая сборка с вшитым загрузчиком» [готовности](../docs/release-readiness.md).
- Исходники версии — `python -I tools/export_launcher_source.py <новая папка>`; проверка чужого релиза — `python -I tools/rebuild_launcher.py <папка исходников> <папка релиза или content.json>`.
- Зеркало на GitHub (решение владельца 13.11): корень репозитория — выгрузка исходников и [`tools/github/release.yml`](../tools/github/release.yml) как `.github/workflows/release.yml`. Выложить версию: `python -I tools/export_launcher_source.py <новая папка>`, скопировать туда workflow, закоммитить поверх прежнего содержимого зеркала, поставить тег `v<версия>` и отправить. CI собирает тем же `build_launcher.py` на `windows-2022` и кладёт в релиз тега `dodged.exe` и `DIGESTS.txt`; хеши сверяются с локальной сборкой. `.gitattributes` корня выгрузки держит LF при любом `core.autocrlf`. Клон зеркала проверяют копией без `.github`; из релиза тега `rebuild_launcher.py` сверяет только `dodged.exe`. Подпись (SignPath) — после одобрения проекта. [workflow написан; на GitHub не запускался]
- Сборка для стендов testnet — `cargo build -p dodged --features testnet`: сеть testnet (`ton_reads::NETWORK`; тесты — тоже testnet), файл поддержки `src-tauri/config/support-testnet.json`, без установки (как `--portable`) и со своей папкой данных `%LOCALAPPDATA%\DODGED-testnet`, чтобы не смешиваться с mainnet. Релиз с этой фичей не собирается: `tools/build_launcher.py` отказывает, если исходники включают её сами.
- Поставка — `python -I tools/package_preview.py`: `dist/dodged.exe`, `build.json`, `README.txt` (`--check` проверяет имеющийся `dist` без сборки; `--output dist-<версия>` кладёт в другую папку). Отпечаток поставки считается по тому же списку файлов, что выгрузка исходников (`export_launcher_source.sources`).

## Проверки

- Сколько тестов прошло и что ими проверено — [готовность к выпуску](../docs/release-readiness.md). Тесты на записанных ответах liteserver (`crates/dodged-ton/tests/vectors/`) читают состояние нынешнего развёртывания testnet.
- Стенды в настоящем testnet помечены `#[ignore]` и запускаются по одному, из копии файла тестов и с профилем стендов — [состояние testnet](../docs/testnet-state.md) («Как запускать стенды», порядок после развёртывания). Стенды с оплатой берут тестовые GRAM из своего кошелька в `%TEMP%` и при нехватке называют адрес для пополнения.
- Публикация игры и подборки куратора в testnet — три стенда в `src-tauri/src/publish/tests.rs`, по порядку: `testnet_p2_publishes` (мастер публикации), `testnet_b19_record` («Управление записью»), `testnet_b19_curator` («Список куратора»). Изменения стража подписывает кошелёк развёртывания по ссылке лаунчера — стенд сам вызывает `node ../tools/testnet-fixtures/send-link.mjs` (нужны `node` и зависимости `contracts/`). Черновики и итоги стендов — `%TEMP%\dodged-p2-fixture\publish`; после нового развёртывания testnet эту папку нужно убрать в сторону.
- Сеть в настоящей сети с одной машины (`#[ignore]`): `real_relays_carry_a_download`, `real_relays_carry_a_download_from_the_sandboxed_role` (перед ним `cargo build -p dodged-net --bin dodged_net_role`), `real_mainline_is_entered_by_the_snapshot`.
- Автозапуск — значение `DODGED` в `HKCU\...\Run` (`--background`: старт в трей), выключатель в «Настройках» (`src-tauri/src/autostart.rs`, [политика](../docs/reference-launcher-policy.md) §9). Тесты пишут только во временный ключ `HKCU\Software\DODGEDTest-<pid>`.

Не проверено: запуск одного файла на чистом ПК (и установка WebView2 Runtime на ПК без него), автозапуск после настоящей перезагрузки, передача между двумя машинами в разных сетях, реальные игры на Unity в текущей песочнице.

Лицензии шрифтов, значков и WebView2 — `assets/licenses/`; сводный список лицензий библиотек убран по решению владельца 24.11 (`.archive/third-party-notices-2026-11-24/`). Слои и границы доверия — [анализ архитектуры](../docs/reviews/2026-11-10-architecture-review.md); первый прототип 0.1 — [история](../docs/launcher-architecture.md).
