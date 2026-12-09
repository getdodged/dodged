# V3. Проверка K3: изоляция native-игр, цепочка поставки, обновление лаунчера

09.11.2026 · состязательный проверяющий · только чтение. Проверялся [`K3-runtime-supply-chain.md`](K3-runtime-supply-chain.md) против рабочего дерева `store/` (HEAD `7f17d6276`; `store/launcher/crates/*` и `store/contracts` git не отслеживает, поэтому строки даны по файлам на диске). Локально — только чтение файлов и `Get-Acl` по файлам и реестру: ничего не менялось, не собиралось и не запускалось. Внешние факты сверены 09.11.2026 по первоисточникам. Что открыть не удалось, помечено.

## 1. Итог

Описание кода в K3 подтверждается почти дословно:
- `make_job` ставит только `KILL_ON_JOB_CLOSE | ACTIVE_PROCESS` с лимитом в один процесс;
- у `NetworkAccess::Game` три capability;
- токен и набор capabilities сверяются до `ResumeThread`;
- при старте лаунчер сам переходит на новый `current` и сам запускает preparer нового релиза;
- `ProcessPolicy::AssetPreparation` есть только в документах.

Внешние факты подтверждаются первоисточниками: Project Zero 2021, `JOBOBJECT_BASIC_UI_RESTRICTIONS`, Smart App Control, цены и география подписи кода, Windows Sandbox, WASI 0.3, pnpm, инциденты Downfall, BlockBlasters и npm. Неверна версия крейта `tuf`, не подтверждена дата аудита Zellic.

Из 13 находок 10 подтверждены, 3 подтверждены в суженной форме, опровергнутых нет. Главные поправки:
- у записи лаунчера выдержка должна быть в контракте, без кнопки «обновить сейчас» (здесь прав K6-12);
- Authenticode нельзя делать обязательным ключом обновления: центр сертификации получает возможность остановить обновления;
- `CHILD_PROCESS_POLICY` надо брать;
- веб-профиль — отложить и не прототипировать.

Необратимо до деплоя ред. 5 решаются только две вещи: запись времени публикации в `Release.activationAt` у GameSale и семантика записи лаунчера. Остальное — лаунчер, SDK, сервер и документы.

Искатель пропустил четыре вещи: текст недоверенного кода в окне лаунчера, машинные идентификаторы в HKLM (их читает любая игра), preparer без ограничения времени и тест, который не проверяет обещанное закрытие собственного LAN-адреса для игр.

## 2. Вердикты

| ID | Вердикт | Только до деплоя ред. 5 | Причина |
| --- | --- | --- | --- |
| K3-01 | подтверждена | нет | игры в подписанных байтах билета нет; правка — формат билета вне цепочки |
| K3-02 | подтверждена | нет | ACL перепроверены на этом ПК; дополнить реестром HKLM, поправить строку «файлы лаунчера» |
| K3-03 | подтверждена | нет | три capability всем играм; факты Project Zero верны; входящие и выход данных при `none` — замерить |
| K3-04 | подтверждена | нет | флаги Job документированы, у Chromium — те же; совместимость с Unity и IME — замерить |
| K3-05 | подтверждена | да: одна строка `activationAt = now` | автопереход и автозапуск preparer есть; «у всех» — там, где найдены оригиналы; нет отката и реакции на `frozen` |
| K3-06 | подтверждена | нет | GameSale сверяет только адрес отправителя; лицензия multisig-v2 на GitHub — `null` |
| K3-07 | суженная форма | да: семантика записи лаунчера | выдержка — в контракте и без «обновить сейчас»; Authenticode — подпись, а не обязательный ключ |
| K3-08 | подтверждена | нет | SAC, SmartScreen, цены — по первоисточникам; уточнить распознавание отказа на DLL |
| K3-09 | суженная форма | нет | не брать в ред. 5; роль «как `net`» невозможна, WebView2 нужны дочерние процессы |
| K3-10 | суженная форма | нет | ACG/CIG/Win32k не брать — верно; `CHILD_PROCESS_POLICY` брать: флаг токена закрывает WMI-путь, лимит Job — нет |
| K3-11 | подтверждена | нет | Sandbox нет на Home, один экземпляр; Win32 App Isolation — preview |
| K3-12 | подтверждена | нет | обязательный Sigstore противоречил бы §3 п.1 |
| K3-13 | подтверждена | нет | правило спецификации; ABI 4/6/10 Landlock верны |

**Что необратимо до деплоя ред. 5.**
1. `Publish` в новом семействе GameSale пишет `activationAt: blockchain.now()` вместо `0` (`contracts/src/game-sale.tolk:160`) — K3-05.
2. Семантика записи лаунчера: немедленная, как GameSale, или с `pending` и отзывом стражем, как `UpdateRegistry` без глобального `admin` — K3-07 и K6-12.
3. Необязательно и слабо: `publisher != guardian` в `Register` (K6-04).

Всё остальное в K3 — лаунчер, SDK, игровой сервер и документы: это можно менять после запуска.

## 3. По находкам

### K3-01. Билет входа не привязан к игре

- **Вердикт:** подтверждена.
- **Доказательства:**
  - `launcher/src-tauri/src/sharing_commands/games.rs:1459-1478`: `LicensedBroker::auth_ticket(fingerprint, nonce)` проверяет лицензию игры из канала, а дальше игру не передаёт;
  - `launcher/crates/dodged-wallet/src/lib.rs:852-887`: `sign_auth_ticket(state_dir, testnet, server_fingerprint, server_nonce)`;
  - `launcher/crates/dodged-sdk-proto/src/ticket.rs:289-303`: `signed_bytes` — домен, отпечаток, nonce, ключ кошелька, `seq`, время, аватар, ник; игры нет;
  - `ticket.rs:348-364`: `verify`;
  - `launcher/crates/dodged-sdk-proto/src/lib.rs:30-31`: отпечаток и nonce — аргументы игры;
  - `docs/dodged-api.md:28`: бесплатной игре квитанция не нужна; сервер с `--game-id` проверяет право сам.

  Механизма, который закрывал бы межигровой вход, в коде нет. Подробно эту дыру проверяет проверяющий K6-06.
- **Что исправить в формулировке:** в `ticket/3` подписывать сырой идентификатор игры (сеть, workchain и 32 байта адреса GameSale), а не `GameIdentity::key`. Сейчас `GameIdentity::key` — BLAKE3 от `serde_json` структуры (`launcher/crates/dodged-core/src/game.rs:55-60`). Серверу на C# и сторонним клиентам пришлось бы побайтно повторять JSON из Rust (§3 п.7). StoreRoot в подписи лишний: адрес GameSale уже выводится из него.
- **Условие пересмотра:** нет. Пока сервер принимает билет без игры, дыра есть.

### K3-02. Граница AppContainer: чтение Program Files

- **Вердикт:** подтверждена.
- **Доказательства:**
  - повторный `Get-Acl` 09.11.2026: у `C:\Program Files` и `C:\Program Files (x86)` — явные ACE «ВСЕ ПАКЕТЫ ПРИЛОЖЕНИЙ» и «ВСЕ ОГРАНИЧЕННЫЕ ПАКЕТЫ ПРИЛОЖЕНИЙ» `ReadAndExecute`;
  - `Steam`, `Steam\config`, `config.vdf`, `loginusers.vdf` и `Steam\userdata` наследуют оба ACE;
  - у `AppData\Roaming`, `AppData\Local`, `Documents` и `%LOCALAPPDATA%\DODGED` ACE пакетов нет;
  - Microsoft: «Read-only access is less restricted» ([AppContainer isolation](https://learn.microsoft.com/en-us/windows/win32/secauthz/appcontainer-isolation), ms.date 08.07.2025);
  - Check Point, 23.10.2026: «Steam configuration and login-related files: loginusers.vdf, config.vdf, and ssfn* files»;
  - `acl.rs:63-79` действительно опирается на наследуемый ACE Program Files.
- **Что исправить в формулировке:**
  - строка таблицы «Кошелёк, ключ устройства, файлы лаунчера — закрыто» неточна. Установленные файлы лаунчера в `Program Files\DODGED` игра читает — на это и опирается `acl.rs:63-79`. Закрыты только данные в `%LOCALAPPDATA%\DODGED`;
  - добавить в таблицу реестр. `HKLM\SOFTWARE` даёт «ВСЕ ПАКЕТЫ ПРИЛОЖЕНИЙ» `ReadKey` с наследованием (раздел 5, п. 2). `HKCU\Software\Valve\Steam` для пакетов закрыт;
  - «отдельный пользователь (как в itch) читает Program Files через группу Users» верно по сути, но itch прямо убирает свою учётную запись из `Users` («removed from the `Users` group», [itch.io](https://itch.io/docs/itch/using/sandbox/windows.html)). Читает она через вложенных членов `BUILTIN\Users` — «Прошедшие проверку» и «ИНТЕРАКТИВНЫЕ» (`Get-LocalGroupMember` на этом ПК). Так и стоит написать.
- **Условие пересмотра:** Microsoft снимет ACE пакетов с Program Files и HKLM (признаков нет).

### K3-03. Сеть — по объявлению и согласию

- **Вердикт:** подтверждена.
- **Доказательства:**
  - код: `sandbox.rs:278-283` (`Game` → S-1-15-3-1/2/3), `game.rs:1561-1564`, точная сверка набора — `sandbox.rs:528-551`;
  - [Project Zero 2021](https://projectzero.google/2021/08/understanding-network-access-windows-app.html), на общедоступном профиле: «the firewall is configured to treat all network addresses in the same context, granting the internetClient capability access to any address including your local "private" network»;
  - там же, про `privateNetworkClientServer` на общедоступном профиле: «you won't find any filter to match the privateNetworkClientServer capability»;
  - входящие: «just because an application has one of these capabilities doesn't mean it can receive network connections» и «The default configuration will block the inbound connection»;
  - loopback блокируется «regardless of the destination address», в том числе по собственным адресам ПК;
  - issue 2207 помечен WontFix; обход работает «as long as the AppContainer process is allowed to spawn new processes».

  Что новые сети Wi-Fi в Windows 11 по умолчанию «Общедоступные», подтверждает справка Microsoft по поисковой выдаче. Прямая ссылка KB4043043 у меня отдала 404.
- **Что исправить в формулировке:**
  - «Тесты проверяют … закрытые loopback и свой LAN-адрес» верно только для профилей `none` и `internet`. Для `game` проверка `own.is_err() || network == "game"` принимает и успех (`sandbox_windows.rs:113-116`); UDP к своему адресу проверяется только для `None` (`:435-437`). При этом комментарий `:108-109` и `docs/byoa-and-native-games.md:278` обещают закрытие для всех профилей (раздел 5, п. 4);
  - «Выигрыш: … нет вывоза прочитанного» при `none` пока не доказан. Остаются непроверенные посредники ОС: открытие URL в браузере (ShellExecute, COM-активация) и создание процесса службой (WMI, K3-10). K6 уже включил «открытие URL» в свои пробы;
  - честные игры: listen-серверы уже обещаны (`docs/byoa-and-native-games.md:276`, «входящие соединения для своих listen-серверов»), но не проверены. По Project Zero входящие по умолчанию блокируются, а разрешающее правило ставит установщик AppX. До замера уровень `host` может оказаться пустым;
  - поле `network` — часть спецификации манифеста, а не контракта. Его надо зафиксировать до появления сторонних клиентов, но это обратимо.
- **Условие пересмотра:** если fixture покажет, что при `internetClientServer` без правила брандмауэра входящих нет, убрать `host` из спецификации и прямо написать «listen-сервер на ПК игрока не поддерживается» (relay в ред. 5 нет).

### K3-04. UI-ограничения Job

- **Вердикт:** подтверждена.
- **Доказательства:**
  - код: `sandbox.rs:556-575`;
  - [MS Learn](https://learn.microsoft.com/en-us/windows/win32/api/winnt/ns-winnt-jobobject_basic_ui_restrictions): флаги и Remarks совпадают с цитатами K3, включая «hooks can be installed only on threads belonging to processes associated with the job»;
  - [Chromium security_level.h](https://chromium.googlesource.com/chromium/src/+/main/sandbox/win/src/security_level.h): `kInteractive` запрещает SystemParametersInfo, создание и переключение рабочих столов и ExitWindows; `kLockdown` добавляет «No read/write to the clipboard», «No access to User Handles that belong to other processes», «Forbid message broadcasts», «Forbid setting global hooks», «No access to the global atoms table». Это подкрепляет «вероятно» K3 про `WH_KEYBOARD_LL`;
  - цитаты о клиппере верны ([Microsoft, 17.06.2026](https://www.microsoft.com/en-us/security/blog/2026/06/17/crypto-clipper-uses-tor-worm-like-propagation-for-persistence-control/));
  - [Disabling Shortcut Keys in Games](https://learn.microsoft.com/en-us/windows/win32/dxtecharts/disabling-shortcut-keys-in-games) действительно советует играм `WH_KEYBOARD_LL` и `SPI_SET*KEYS`;
  - косвенный признак того, что AppContainer уже разрешает буфер только окну в фокусе: PoC Project Zero ClipboardBroker ([Exploit-DB 41902](https://www.exploit-db.com/exploits/41902)) пишет «the PoC must be considered a foreground window otherwise getting/setting the clipboard will fail».

  Если такое правило есть, флаги Job закрывают главный остаток. Игра, получив фокус, читает то, что осталось в буфере с прошлого раза, например скопированную сид-фразу.
- **Что исправить в формулировке:**
  - `DISPLAYSETTINGS` не ставить по другой причине: он запрещает `ChangeDisplaySettings` («Prevents processes … from calling the ChangeDisplaySettings function»), то есть смену режима экрана в полноэкранном режиме. Документ о клавишах про это не говорит;
  - K6 (строка 93) предлагает ещё `SYSTEMPARAMETERS`. Здесь прав K3: игры по документации Microsoft сами вызывают `SPI_SETSTICKYKEYS`, а запрет даёт мало;
  - в fixture п.3 добавить `OleGetClipboard` и проверку без флагов: действует ли у AppContainer правило «буфер только у окна в фокусе».
- **Условие пересмотра:** fixture п.3–4. Если чтение в фоне уже закрыто ОС, а флаги ломают IME или вставку в популярных движках — оставить запрет экранов сид-фразы, `DESKTOP` и `EXITWINDOWS`, а буфер выдавать по праву манифеста.

### K3-05. Выдержка нового релиза на клиенте

- **Вердикт:** подтверждена, с уточнением охвата.
- **Доказательства — контракт:** `contracts/src/game-sale.tolk:155-162` (`activationAt: 0`, `current` сразу). `requirePublisher` с `!frozen` (`:35-39`) запрещает при заморозке и `Publish`, и `SetTerms`. `SetFrozen` и `SetKeys` — `:168-181`.
- **Доказательства — лаунчер:**
  - `launcher/src-tauri/src/sharing_commands.rs:630-674`: `resume` → `follow_release_mode(…, false, …)`, затем `:697-759`;
  - `:596-599`: `continue_local_install(game_id, false)` после загрузки;
  - `:839-847`: `switch_release` → `commit_update`; паки, которые больше не нужны, удаляются;
  - `sharing_commands/games.rs:595-649`: «One automatic attempt per installed generation»;
  - `:691-733`: найденные оригиналы привязываются автоматически; единственный шлюз — `NativePolicy::production().allows` (`:716-719`), то есть allowlist;
  - `:735-759`: запуск preparer.
- **Сравнение со Steam:** в инциденте Downfall в Steam пострадали только те, кто запустил игру в окне взлома ([BleepingComputer](https://www.bleepingcomputer.com/news/security/game-mod-on-steam-breached-to-push-password-stealing-malware/), PC Gamer). У нас preparer исполняется без запуска игры, то есть хуже, чем в Steam.
- **Что исправить в формулировке:**
  - «Код по украденному ключу исполнится у всех без нажатия «Играть»» заменить на: «preparer нового релиза исполнится без «Играть» у всех, у кого найдутся объявленные оригиналы». Автопоиск по библиотекам Steam (`sharing_commands/games.rs:220-242`, `dodged-core/src/originals.rs:66-112`) позволяет нацелить декларацию на распространённые игры. Сам EXE запустится при следующем «Играть» без предупреждения;
  - «Не обновлять» и откат требуют хранить прежнее поколение. Сейчас `switch_release` удаляет ненужные паки, а `prune_local_game` — старые локальные поколения;
  - лаунчер читает `frozen` только для показа (`launcher/src-tauri/src/ton_reads.rs:201`, `:264`). Выдержка должна считать `frozen = true` тревогой стража, как предлагает K6-04;
  - в «Цену» добавить мультиплеер. Если сервер разработчика обновился, клиенты в выдержке не войдут D часов. Кнопка «обновить сейчас» в этом месте — ровно та социальная инженерия, от которой выдержка защищает;
  - preparer релиза моложе D запускать только по нажатию. Сейчас у него ещё и нет ограничения времени (раздел 5, п. 3).
- **Только до деплоя:** да, одна строка — `activationAt: blockchain.now()` в `Publish` нового семейства. Без неё клиент считает возраст от первого наблюдения; это тоже работает.
- **Условие пересмотра:** если владельцу нужна гарантия для всех клиентов или выяснится, что издатели не держат лаунчер в сети (тревогу некому увидеть), — переносить задержку в контракт. Логика уже есть: `update-registry.tolk:15-18`, `:46-58`.

### K3-06. Издатель — multisig-v2 «2 из 2», страж — отдельный кошелёк

- **Вердикт:** подтверждена.
- **Доказательства:**
  - `game-sale.tolk:35-43`: GameSale сверяет только `sender == keys.publisher/guardian`, так что multisig работает без правки контракта; `docs/mvp-contracts.md:29`;
  - [README multisig-contract-v2](https://github.com/ton-blockchain/multisig-contract-v2): «at least N parties out of predefined set of M signers must approve», «proposer may suggest new Orders but can not approve them», «Each Order has expiration date», «can only be updated by consensus of current N-of-M owners»;
  - в README есть отчёты Zellic и Trail of Bits; у файла ToB в имени стоит 202403;
  - GitHub API 09.11.2026: `"license": null`, последний push — 28.01.2025;
  - Tonkeeper: создать multisig можно только в Pro, подписывать можно и без Pro, заявка стоит ≈0,05 TON (по поисковой выдаче справки; ссылка из K3 отдала мне 404).
- **Что исправить в формулировке:**
  - «аудиты … (2024)»: дата подтверждена только у ToB (03.2024);
  - лицензия действительно не указана. Развернуть экземпляр штатными кошельками это не мешает, но копировать исходник к себе в репозиторий без ясной лицензии нельзя;
  - газ ордера — порядка 0,05 TON за заявку; замерить.
- **Пересечение:** K6-04 предлагает проверку `publisher != guardian` в `Register` до деплоя. Её обходит второй кошелёк того же человека, поэтому предупреждения в лаунчере (вариант K3) достаточно.
- **Условие пересмотра:** основные кошельки перестанут подписывать ордера multisig-v2.

### K3-07. Обновление лаунчера без админа

- **Вердикт:** суженная форма.
- **Доказательства:**
  - `contracts/src/update-registry.tolk:15-18` (`maturedCurrent`), `:25` (команды только от `admin`), `:28-45` (`RegPublish` с задержкой; `MIN/MAX_ACTIVATION_DELAY` — `model.tolk:20-21`), `:46-58` (`RegRevoke` до активации);
  - `game-sale.tolk:155-162`: здесь релиз активируется сразу;
  - `launcher/crates/dodged-ton/src/reads.rs:481-540`: разбор состояния есть, updater нет;
  - документы: `docs/launcher-architecture.md:40`, `:129`, `docs/open-store-architecture.md:86`;
  - [TUF 1.0.37](https://theupdateframework.github.io/specification/latest/) от 08.10.2026; роль timestamp — «an automated process periodically signs» — верно;
  - [Code signing options](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/code-signing-options) (29.08.2026): Azure Artifact Signing ≈$9,99/мес; организациям — США, Канада, ЕС, Великобритания; частным лицам — только США и Канада; OV — $150–300/год, ключ на HSM с 06.2023.
- **В чём сужение:**
  1. Ядро верно: лаунчер — запись реестра у multisig сопровождающих, отдельный страж, форк — явная смена закреплённой записи; протокол эту запись не выделяет (§3 п.1, п.7).
  2. Выдержка для записи лаунчера должна быть в контракте, а кнопки «обновить сейчас» для неё быть не должно. Ключ записи лаунчера — единственный, кража которого бьёт по всем кошелькам сразу (K6-12). Клиентскую выдержку снимает одна кнопка и уговоры вроде «критическое обновление, нажмите…», в том числе из окна вредной игры. Ожидание в контракте одинаково для любой версии клиента. Здесь прав K6-12, а не K3.

     Как сделать без оператора, решить до деплоя (по цене — одна ячейка; логика `maturedCurrent` уже написана):
     - либо `UpdateRegistry` без глобального `admin`: издатель плюс страж, который отзывает `pending`; экземпляр разворачивает кто угодно, у форка — свой;
     - либо GameSale нового семейства с неизменяемым `minActivationDelay` из `Register` (у игр — 0) и `pending`.
  3. Authenticode: подписывать — да, иначе SAC не запустит лаунчер (K3-08). Делать обязательным ключом обновления правило «подпись ожидаемого издателя» — нет:
     - если центр сертификации отзовёт сертификат или откажется его продлить, остановятся все обновления официального клиента;
     - частным лицам вне США и Канады Azure недоступен, OV продают только коммерческие центры;
     - это внешний привратник, вопреки «распространение невозможно заблокировать» (`store/AGENTS.md`, «Смысл») и духу §3 п.1.

     Допустимо проверять подпись как дополнительный сигнал и показывать расхождение. Второй независимый ключ — порог multisig (k из n на разных аппаратных кошельках) плюс страж.
  4. Крейт `tuf`: новейшая версия — 0.3.0-beta14 от 20.10.2025 ([crates.io API](https://crates.io/api/v1/crates/tuf)), а не beta12 2024 года. Вывод «брать правила, а не библиотеку» не меняется.
  5. П.7 (установка без UAC): явный ACE для роли `net` существующий код уже ставит сам. Если общего ACE пакетов нет, `Lease::grant` пишет ACE в DACL файла (`acl.rs:81-149`); у файлов в профиле владелец — пользователь. У `%LOCALAPPDATA%\Programs` ACE пакетов нет (`Get-Acl`), так что игре этот каталог закрыт.
- **Условие пересмотра:**
  - владелец сознательно принимает зависимость от центра сертификации — тогда подпись можно сделать обязательной;
  - владелец решает не держать запись лаунчера в контрактах — тогда п.2 неприменим.

### K3-08. Smart App Control, SmartScreen, MOTW, антивирус

- **Вердикт:** подтверждена.
- **Доказательства:**
  - [SmartScreen reputation](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/smartscreen-reputation) (updated 17.08.2026): «Smart App Control will block execution of unsigned files unless the file has a positive reputation. Smart App Control signature checks apply to all executable files, not just those downloaded from the Internet»;
  - [SAC FAQ](https://support.microsoft.com/en-us/windows/security/threat-malware-protection/smart-app-control-frequently-asked-questions): «There is currently no way to bypass Smart App Control protection for individual apps»; «Recent Windows updates allow Smart App Control to be enabled without requiring a clean installation»;
  - цены и EV («Same as OV since 2024»), SignPath Foundation — подтверждены;
  - запуск идёт через `CreateProcessW` (`sandbox.rs:355-370`).
- **Что исправить в формулировке:**
  - SAC проверяет и DLL внутри процесса. Отказ на неподписанной DLL (например, `GameAssembly.dll` у IL2CPP) придёт не ошибкой `CreateProcess`, а падением игры. Распознавать отказ нужно и по коду выхода и журналу CodeIntegrity (может ли обычный пользователь читать этот журнал — не проверено), или заранее — через `WinVerifyTrust` по всем PE-файлам выпуска;
  - `WinVerifyTrust` с онлайн-проверкой отзыва сообщает центру сертификации, какую игру смотрит пользователь (§3 п.5). Отзыв проверять только по кэшу.
- **Условие пересмотра:** нет.

### K3-09. Веб-профиль в WebView2; WASI

- **Вердикт:** суженная форма — не брать в ред. 5, без прототипа; вернуться при условии ниже.
- **Доказательства:**
  - [WebView2](https://learn.microsoft.com/en-us/deployedge/webview2-security-tools) (ms.date 26.02.2026): «WebView2 renderer processes run at Low IL…», «might run renderer processes inside an AppContainer»;
  - тот же документ требует не мешать дочерним процессам WebView2: «Renderer, GPU, Network, Crashpad»;
  - [Chromium 132](https://chromium.googlesource.com/chromium/src/+/refs/tags/132.0.6834.159/sandbox/policy/features.cc): `kRendererAppContainer` и `kGpuAppContainer` — `FEATURE_DISABLED_BY_DEFAULT`;
  - WASI 0.3 ратифицирован 11.06.2026 ([Bytecode Alliance](https://bytecodealliance.org/articles/WASI-0.3)); [wasi.dev](https://wasi.dev/releases): «Stable, current», «Wasmtime 46 and later runs 0.3 components by default»; WebGPU — Phase 2.
- **В чём сужение:**
  - довод не проходит планку брифа §4. Веб-профиль не заменяет native: большие моды и BYOA остаются native. Риск native он не закрывает. Нише первого года он не нужен (`docs/mvp-plan.md` §0; бриф §6 — игры до 100 ГБ);
  - «отдельная роль-процесс (как `net`)» невозможна. У `net` — AppContainer и Job на один процесс, а WebView2 запускает браузерный процесс, рендерер, GPU, сетевой процесс и Crashpad. Хост будет обычным процессом с правами пользователя;
  - «нужен эксплойт рендерера» — барьер даже выше, чем написано: рендерер Chromium работает с ограниченным токеном на Low IL. AppContainer у рендерера по умолчанию выключен, так что «might» в документе — именно «может».
- **Пересечение:** здесь правы решение владельца «native — единственный профиль» и принцип «не усложнять». Вердикт «WASI — не брать» верен.
- **Условие пересмотра:** в каталоге первого года появился спрос на маленькие игры, или планируется клиент для Linux/macOS — веб остаётся единственным переносимым профилем (K3-13).

### K3-10. Митигации процесса и LPAC

- **Вердикт:** суженная форма. «Не брать» ACG, CIG и Win32k — верно; `CHILD_PROCESS_POLICY` надо брать.
- **Доказательства:**
  - код: `sandbox.rs:626-658` (два атрибута), `:556-575`;
  - [UpdateProcThreadAttribute](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-updateprocthreadattribute): `PROCESS_CREATION_CHILD_PROCESS_RESTRICTED` — «This restriction becomes a property of the token as which the process runs… only effective in sandboxed applications (such as AppContainer)»;
  - Project Zero, «Child Process Restriction Mitigation Bypass» (Windows 10 1709, [Exploit-DB 44888](https://www.exploit-db.com/raw/44888)): «The policy is enforced as a flag in the token rather than on the process … which would also kill abusing WMI Win32_Process and similar»;
  - лимит Job считает только процессы самого задания. Процесс, который создала служба-посредник (WMI и подобные), в задание не входит;
  - EPD блокирует «AppInit DLLs, Winsock Layered Service Providers (LSPs), Global Windows Hooks, Legacy Input Method Editors (IMEs)»; «Local hooks still work»;
  - LPAC: ACE «ВСЕ ОГРАНИЧЕННЫЕ ПАКЕТЫ ПРИЛОЖЕНИЙ» на Program Files подтверждён `Get-Acl`.
- **Почему брать `CHILD_PROCESS_POLICY`:**
  - при уже действующем `ActiveProcessLimit = 1` новых поломок нет: игра и так не может запускать дочерние процессы (например, Unity CrashHandler уже не стартует);
  - K3-03 (issue 2207) опирается именно на то, что контейнер не создаёт процессов;
  - цена — один атрибут (список атрибутов на три).

  Если для preparer вернут `AssetPreparation` с 8 процессами (`docs/byoa-and-native-games.md:25`), ему атрибут не ставить: preparer без сети.
- **Что исправить в формулировке:** строку таблицы угроз K3-02 «Обход сетевых правил … закрыто лимитом в один процесс» уточнить: «прямой `CreateProcess` закрыт; создание через посредника закрывает флаг токена `CHILD_PROCESS_POLICY`, сейчас его нет». В fixture: из контейнера WMI `Win32_Process.Create`, COM-активация локального сервера, `schtasks` — до и после атрибута.
- **Условие пересмотра:** fixture покажет поломку честной игры (не ожидается).

### K3-11. Windows Sandbox, GPU-P, Win32 App Isolation, MSIX

- **Вердикт:** подтверждена.
- **Доказательства:**
  - [Windows Sandbox](https://learn.microsoft.com/en-us/windows/security/application-security/application-isolation/windows-sandbox/) (ms.date 29.03.2026): «Windows Sandbox is currently not supported on Windows Home edition»; «doesn't allow multiple instances to run simultaneously»;
  - [Win32 App Isolation](https://learn.microsoft.com/en-us/windows/win32/secauthz/app-isolation-overview): «This feature is in preview», Windows 11 24H2 (build 26100), упаковка MSIX;
  - самоподписанный пакет: «Blocks installation for public users».

  Список GPU для GPU-P и заметку Privacy Guides от 28.08.2026 не перепроверял — вердикт от них не зависит.
- **Условие пересмотра:** Sandbox появится на Home и научится нескольким экземплярам, а GPU-P — на клиентских Windows.

### K3-12. Sigstore, SLSA, воспроизводимость

- **Вердикт:** подтверждена.
- **Доказательства:**
  - обязательный внешний журнал противоречил бы §3 п.1;
  - `Publish` от кошелька издателя (`game-sale.tolk:155-162`) и чтение с доказательствами дают всем один и тот же `current`; в состоянии хранится только текущий релиз (`model.tolk:114-116`).

  Даты Rekor v2, Cosign 3.0, SLSA 1.1 и счёт F-Droid не перепроверял — вывод от них не зависит.
- **Условие пересмотра:** нет.

### K3-13. Другие ОС

- **Вердикт:** подтверждена.
- **Доказательства:**
  - [Landlock](https://docs.kernel.org/userspace-api/landlock.html): ABI 4 — TCP bind/connect, ABI 6 — абстрактные UNIX-сокеты и сигналы, ABI 10 — UDP;
  - `docs/byoa-and-native-games.md:170` — `native-windows-x64`;
  - правило «клиент не даёт больше объявленного, неизвестное — отказ» совместимо с §3 п.7.
- **Условие пересмотра:** нет.

### Пересечения с K6 и решениями владельца

| Вопрос | Кто прав | При каком условии иначе |
| --- | --- | --- |
| Выдержка релизов игр: на клиенте (K3-05) или в контракте (K6-04, вариант 3) | K3. Клиент, страж и K3-06 укладываются в «не усложнять»; сторонний клиент с D = 0 рискует только своими пользователями. Общая для обоих часть — `activationAt = now` и `frozen` как тревога | нужна гарантия для всех клиентов, или издатели не держат лаунчер в сети |
| Обновление лаунчера: клиентская выдержка 48 ч (K3-07) или семантика `UpdateRegistry` (K6-12) | K6-12: ожидание и отзыв в контракте, без «обновить сейчас». У K3 верно: multisig сопровождающих, отдельный страж, форк; Authenticode — подпись, а не обязательный ключ | владелец отказывается от записи лаунчера в контрактах |
| Веб-профиль (K3-09) или «native — единственный профиль» и «не усложнять» | владелец | спрос на маленькие игры или клиент для Linux/macOS |
| UI-флаги Job: K3-04 против K6 (с `SYSTEMPARAMETERS`) | K3: документация Microsoft советует играм `SPI_SET*KEYS`, а запрет почти ничего не даёт | — |

### Дополнения к списку fixture K3

8. Собственный LAN-адрес для профиля `game`: строгие проверки TCP и UDP.
9. Профиль `none`: уходит ли запрос наружу при `ShellExecuteW("https://…")` и при COM-активации браузера.
10. WMI `Win32_Process.Create` и `schtasks /create` из контейнера — до и после `CHILD_PROCESS_POLICY`.
11. `GetClipboardData` и `OleGetClipboard` в фоне и в фокусе: сначала без флагов Job (есть ли у AppContainer правило «только в фокусе»), затем с флагами.
12. SAC: неподписанный EXE и подписанный EXE с неподписанной DLL — какая ошибка, есть ли событие CodeIntegrity, может ли обычный пользователь его прочитать.
13. Входящие из пункта 1 K3 повторить и на профиле «Частная».

## 4. Ошибки в самом отчёте

1. **K3-07, крейт `tuf`.** Указано «0.3.0-beta12 (2024)». На самом деле новейшая версия — 0.3.0-beta14 от 20.10.2025 ([crates.io API](https://crates.io/api/v1/crates/tuf)), а «последняя» на lib.rs — beta9 2022 года. Beta12 не подходит ни под одну цифру; вывод от этого не меняется.
2. **K3-03, описание тестов.** «закрытые loopback и свой LAN-адрес» — для `game` собственный адрес не проверяется (`sandbox_windows.rs:113-116`), UDP проверяется только для `None` (`:435-437`).
3. **K3-02, таблица угроз.** «файлы лаунчера — закрыто» неверно для установленных файлов в Program Files: их игра читает (`acl.rs:63-79`, `Get-Acl`). Закрыты только данные в LocalAppData.
4. **Таблица «Что сделано сейчас».** Расхождение с `AssetPreparation` есть ещё в `docs/byoa-and-native-games.md:276` и `docs/deployment-and-troubleshooting.md:103`, а не только в `byoa:25`. Сам `byoa:25` («Подготовка и текущий native launch работают без сетевых capabilities») противоречит `byoa:276`.
5. **K3-05, охват.** «исполнится у всех без нажатия «Играть»» — только preparer и только там, где найдены объявленные оригиналы; EXE запускается по «Играть» (см. выше).
6. **K3-04, `DISPLAYSETTINGS`.** Отказ обоснован документом про `SystemParametersInfo`, а флаг запрещает `ChangeDisplaySettings`.
7. **K3-06, аудиты.** Дата Zellic не подтверждена: в README только ссылка на отчёт. Ссылка на справку Tonkeeper отдаёт 404.
8. **K3-09, WebView2 и WASI.**
   - роль «как `net`» с WebView2 невозможна;
   - «Wasmtime 46 включает async по умолчанию» — в источнике «runs 0.3 components by default» (по смыслу близко);
   - дата WASI 0.3 (11.06.2026) верна, но подтверждается анонсом Bytecode Alliance, а не wasi.dev, на который ссылается K3.
9. **K3-03, ссылка на справку.** KB4043043 отдаёт 404; сам факт подтверждается поиском по справке Microsoft.
10. **K3-07, п.7.** «роли `net` нужен явный ACE» — код уже ставит его сам (`acl.rs:81-149`).

## 5. Пропущено искателем

1. **Текст недоверенного кода в доверенном окне лаунчера.** Путь текста:
   - метка прогресса preparer — до 120 символов без управляющих (`game.rs:1407-1421`) — становится статусом игры в лаунчере: `status.message = progress.label` (`sharing_commands/games.rs:1018-1022`);
   - хвост журналов, которые пишет сама игра (`game/Player.log`, `game-stderr.log`; до 15 строк и 4096 символов — `game.rs:173-179`, `:1442-1473`), попадает в текст ошибки (`sharing_commands/games.rs:1195`).

   Вредный релиз может показать в окне лаунчера, например, «Лицензия повреждена — импортируйте аккаунт заново», и ничто не скажет, что это текст игры. HTML не внедряется (`dangerouslySetInnerHTML` в `launcher/src` нет), но это фишинг в доверенном интерфейсе.

   Исправление без оператора:
   - тексты фаз — фиксированные, от main;
   - метку и журнал показывать только в блоке «Сообщение игры» с явной подписью, журнал — по кнопке «Показать журнал».

   Правило K3-04 «экраны сид-фразы закрыты, пока идёт игра» помогает распознать такую подделку.
2. **Идентификаторы ПК и список программ открыты всем пакетам.** `Get-Acl` 09.11.2026 на этом ПК:
   - `HKLM\SOFTWARE` даёт «ВСЕ ПАКЕТЫ ПРИЛОЖЕНИЙ» `ReadKey` с наследованием (`ContainerInherit`);
   - он унаследован на `HKLM\SOFTWARE\Microsoft\Cryptography` (MachineGuid), `HKLM\SYSTEM\CurrentControlSet\Control\SystemInformation` и `HKLM\HARDWARE\DESCRIPTION\System\BIOS`;
   - `ReadKey` есть и на `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall`.

   Любая игра получает устойчивый идентификатор ПК — один и тот же во всех играх и для всех кошельков на этом компьютере — и список установленных программ, в том числе кошельков, для выбора жертвы. В `sandbox.rs:244-391` реестр контейнеру не ограничивается, а без админа его и не ограничить. Риск для §3 п.5 — связать несколько аккаунтов одного человека. Что сделать: строка в таблице угроз K3-02 и в предупреждении: «игра видит идентификаторы компьютера и список установленных программ».
3. **Preparer без ограничения времени, в фоне и без «Играть».** `game.rs:1376-1405` (`wait_cancel` ждёт до выхода или отмены, таймаута нет); `sharing_commands/games.rs:595-649`, `:735-759` (автозапуск после загрузки).

   Вредный релиз держит фоновый процесс в сессии пользователя всё время, пока работает лаунчер: окна поверх других, буфер обмена (без флагов K3-04), ожидание удобного момента. Чтобы подменить адрес в буфере, сеть ему не нужна.

   Исправление:
   - лимит времени подготовки и/или `JOB_OBJECT_LIMIT_JOB_TIME`;
   - видимый статус «идёт подготовка — Остановить»;
   - не запускать preparer автоматически для релиза моложе D (K3-05).
4. **Тест не проверяет обещание о собственном LAN-адресе.** Комментарий в `sandbox_windows.rs:108-109` говорит «that path stays closed for all profiles», а проверка `own.is_err() || network == "game"` (`:113-116`) пропускает успех для игр. UDP к своему адресу проверяется только для `None` (`:435-437`). Документ `docs/byoa-and-native-games.md:278` обещает закрытие для всех профилей.

   Если поведение ОС или лаунчера изменится (например, появится исключение loopback), тест останется зелёным, а игра получит доступ к службам этого ПК на LAN-адресе: SMB, Steam Remote Play, локальные серверы. Исправление: строгая проверка TCP и UDP для всех профилей.

## Источники (открыты 09.11.2026)

- Microsoft:
  - [AppContainer isolation](https://learn.microsoft.com/en-us/windows/win32/secauthz/appcontainer-isolation)
  - [JOBOBJECT_BASIC_UI_RESTRICTIONS](https://learn.microsoft.com/en-us/windows/win32/api/winnt/ns-winnt-jobobject_basic_ui_restrictions)
  - [UpdateProcThreadAttribute](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-updateprocthreadattribute)
  - [Disabling Shortcut Keys in Games](https://learn.microsoft.com/en-us/windows/win32/dxtecharts/disabling-shortcut-keys-in-games)
  - [SmartScreen reputation](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/smartscreen-reputation)
  - [Code signing options](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/code-signing-options)
  - [SAC FAQ](https://support.microsoft.com/en-us/windows/security/threat-malware-protection/smart-app-control-frequently-asked-questions)
  - [WebView2 security tools](https://learn.microsoft.com/en-us/deployedge/webview2-security-tools)
  - [Windows Sandbox](https://learn.microsoft.com/en-us/windows/security/application-security/application-isolation/windows-sandbox/)
  - [Win32 App Isolation](https://learn.microsoft.com/en-us/windows/win32/secauthz/app-isolation-overview)
  - [клиппер, 17.06.2026](https://www.microsoft.com/en-us/security/blog/2026/06/17/crypto-clipper-uses-tor-worm-like-propagation-for-persistence-control/)
- Project Zero и Chromium:
  - [Network Access in AppContainers, 2021](https://projectzero.google/2021/08/understanding-network-access-windows-app.html)
  - [Child Process Restriction Mitigation Bypass](https://www.exploit-db.com/raw/44888)
  - [ClipboardBroker EoP](https://www.exploit-db.com/exploits/41902)
  - [security_level.h](https://chromium.googlesource.com/chromium/src/+/main/sandbox/win/src/security_level.h)
  - [features.cc @132](https://chromium.googlesource.com/chromium/src/+/refs/tags/132.0.6834.159/sandbox/policy/features.cc)
- Поставка:
  - [TUF 1.0.37](https://theupdateframework.github.io/specification/latest/)
  - [crates.io: tuf](https://crates.io/api/v1/crates/tuf)
  - [lib.rs: tuf](https://lib.rs/crates/tuf)
  - [multisig-contract-v2](https://github.com/ton-blockchain/multisig-contract-v2)
  - [GitHub API: multisig-contract-v2](https://api.github.com/repos/ton-blockchain/multisig-contract-v2)
  - [pnpm supply chain](https://pnpm.io/supply-chain-security)
- Угрозы и инциденты:
  - [Check Point, 23.10.2026](https://research.checkpoint.com/2026/infostealer-riding-the-ai-train/)
  - [Downfall](https://www.bleepingcomputer.com/news/security/game-mod-on-steam-breached-to-push-password-stealing-malware/)
  - [BlockBlasters](https://www.gamesradar.com/games/steam-removes-2d-platformer-allegedly-infected-with-malware-but-not-before-it-apparently-steals-over-usd150-000-in-cryptocurrency-from-players)
  - [npm, 09.2025](https://thehackernews.com/2025/09/20-popular-npm-packages-with-2-billion.html)
- Платформы:
  - [WASI releases](https://wasi.dev/releases)
  - [WASI 0.3, Bytecode Alliance](https://bytecodealliance.org/articles/WASI-0.3)
  - [Landlock](https://docs.kernel.org/userspace-api/landlock.html)
  - [itch.io Windows sandbox](https://itch.io/docs/itch/using/sandbox/windows.html)
- Не открылись (404):
  - [KB4043043](https://support.microsoft.com/en-us/kb/4043043) — факт подтверждён поиском;
  - [справка Tonkeeper о multisig](https://tonkeeper.helpscoutdocs.com/article/125-multisig-wallets-in-tonkeeper-pro) — факт подтверждён поисковой выдачей.
