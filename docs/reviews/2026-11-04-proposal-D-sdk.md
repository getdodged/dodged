# Предложение D: архитектура DODGED SDK (друзья, статусы, приглашения, сообщения, сообщество)

Дата: 04.11.2026. Статус: предложение независимого проверяющего, нормативные документы не меняет. Вводные: решения владельца 04.11 (сетевые функции в играх платные; только Godot сейчас, нативные позже; дружба взаимная; сообщения без ссылок; всё внесетевое — от подписи кошелька `signData` или доверенности ключу устройства; ключи только в main; игра — недоверенный процесс без ключей и свободной сети) и уточнение того же дня: **право на функции SDK в игре X = лицензия X (платная игра) ИЛИ активная подписка платформы (бесплатная игра)**.

Опора: [друзья и сообщения](../friends-messaging-design.md) (`rec/1`, §5, §8), [личность и подписи](../identity-and-signatures.md), [подписки](../monetization-subscriptions.md) §2–4, [граница Godot и лаунчера](../godot-launcher-boundary-review.md) (контекст запуска уже содержит `sdkAbi`, §«bootstrap-канал»), [безопасность runtime](../godot-runtime-security-review.md), `launcher/crates/dodged-ipc` (кадр u32 + полезная нагрузка ≤ 1 MiB), `dodged-roles` (анонимные pipes, Job Object, `env_clear`).

## 1. Главное решение

1. SDK — **тонкий клиент брокера в main**. Игра ничего не подписывает, не шифрует и не ходит в сеть: она шлёт намерения («поставь статус», «пригласи»), main проверяет право, лимиты и согласие, сам подписывает ключом устройства и отдаёт записи роли `net` уже существующими `RecPut`/`RecGet`.
2. **Канал игра ↔ main отдельный от канала ролей.** Роли доверенные (наш код), игра — нет. Отдельный крейт `dodged-sdk-proto` со своей схемой; `dodged-ipc::Request/Event` игре не видны. Нет пути игра → `net`, игра → signer, игра → WebView.
3. **Личность игры задаётся каналом, а не сообщением.** Main создаёт pipe под конкретный запуск `(gameId, releaseId, AppContainer SID)`. Любое поле `gameId` в запросе игнорируется. Подделать «во что играю» нельзя: `game_id` в слоте статуса пишет main из контекста запуска (как сейчас в §5.4), игра задаёт только свой rich-статус.
4. **UI, где игрок выбирает людей или платит, — окно лаунчера**, а не оверлей и не игра. Игра получает только результат выбора. Отображающие виджеты рисует игра из данных SDK.

## 2. Канал и процессы

```text
dodged.exe (main)  кошелёк, ключ устройства, social/db.redb, фильтр ссылок, SDK-брокер
  ├─ --role=net       rec/1 (как сейчас)
  └─ player.exe       AppContainer игры, Job Object; SDK = static module в нашем плеере
        ▲  анонимный дуплекс-pipe (2 handles), унаследованы через PROC_THREAD_ATTRIBUTE_HANDLE_LIST
        └─ номера handles — в ограниченном bootstrap-контексте запуска (не имя pipe, не env игры)
```

- **Транспорт:** анонимные pipes, как у ролей, но с явным списком наследуемых handles (иначе игре утекут лишние). Именованный pipe отклонён: его имя ищется, нужен ACL на SID AppContainer и защита от подмены сервера. Общая память не нужна: данные мелкие, а разделяемая память добавляет гонки и разбор недоверенного состояния.
- **Кадр:** u32 длина + сообщение, **≤ 64 KiB** (а не 1 MiB ролей). Кодирование — детерминированный CBOR (RFC 8949 §4.2) со схемой в `protocols/sdk/1`: язык-нейтрально для C ABI, неизвестные поля игнорируются.
- **Рукопожатие:** игра `Hello{abi_min, abi_max, engine, sdk_build}` → main `Welcome{abi, features[], access, limits, local_player}`. Main поддерживает текущую и предыдущую ABI; `sdkAbi` из подписанного манифеста релиза — верхняя граница. До `Welcome` любой другой кадр закрывает канал.
- **Модель вызовов:** асинхронно. Запрос `{rid u32, method u16, args}` → ответ `{rid, ok|err{code}}`; события `{event u16, data}` без `rid`. Коды ошибок фиксированы: `NO_ACCESS`, `NO_CONSENT`, `RATE_LIMITED`, `NOT_FRIEND`, `UNAVAILABLE`, `BAD_ARGS`, `UNSUPPORTED`.
- **Лимиты в main (token bucket на метод и на канал):** ≤ 16 запросов в полёте; 20 запросов/с всего; статус — 1 раз в 5 с (склеивается, в сеть уходит по обычному ритму слота 5 мин/смена состояния); приглашения — 1 на друга в 60 с, 10 в минуту, 1 ожидающее на пару; окна лаунчера — одно открытое на игру, только при фокусе игры, пауза 30 с с ростом после отказа (как у `Invoice`). 3 нарушения протокола → канал закрыт до перезапуска; игра продолжает работать без SDK. Main никогда не ждёт игру; очередь событий ограничена, присутствие склеивается до последнего значения.

## 3. Доступ и честная деградация

- `access = paid_game ? license(X) : platform_subscription_active`. Main вычисляет по `Receipt` (лицензия — `key = 0`, подписка — служебный GameSale и ключ периода, [подписки](../monetization-subscriptions.md) §2), игре отдаёт `{access, basis: license|subscription|none, valid_until}` и событие `access_changed`. Игра не может «доказать» доступ — решает только main.
- **Платная игра:** без лицензии она не запускается, поэтому `access` всегда истинно; деградации нет, `prompt_access` — пустая операция.
- **Бесплатная игра без подписки:** вызовы платных методов возвращают `NO_ACCESS` сразу, без сети. Работает то, что бесплатно в самом лаунчере: базовый статус «в игре X» (пишет лаунчер), `open_friends/open_chat/open_community`. Игра показывает «Доступно с подпиской DODGED» и по действию игрока зовёт `prompt_access()` — окно подписки лаунчера.
- **Деление денег:** учёт ведёт main (активные минуты SDK-сессий бесплатных игр у подписчиков), игра ничего не сообщает. Правило деления — отдельное решение (§7, риск сговора).

## 4. Приватность и согласие

- Игра **не видит** адрес кошелька, `IK`, ключ устройства, `friends_key`. Друг виден как **хэндл на игру** `fh = BLAKE3-keyed(account_secret, "dodged/v1/sdk-fh" ‖ gameId ‖ IK_друга)[..16]`: стабилен внутри игры, не связывается между играми.
- Разрешения (окно лаунчера при первом запросе, отзыв в настройках игры): `friends.read` — только друзья, у которых **есть эта игра**, с именем, статусом и rich-статусом в этой игре; полного списка друзей игре нет вовсе. `presence.write`, `invites` — по умолчанию разрешены вместе с доступом (видимы игроку в настройках). Невидимка и «Не показывать, во что играю» переопределяют любой вызов игры.
- Приглашение без `friends.read`: `open_invite_picker` — список рисует лаунчер, игра узнаёт только число отправленных.

## 5. Минимальный API MVP (Godot: singleton `DODGED`)

| Вызов / сигнал | Данные | Разрешение | Доступ (лицензия/подписка) |
|---|---|---|---|
| `get_status()` (синхронно, локально) | `{connected, abi, access, basis, valid_until}` | — | нет |
| сигнал `access_changed(info)` | то же | — | нет |
| `get_local_player()` | `{fh_self, display_name}` | — | нет |
| `request_friends()` → `friends_updated(list)` | `[{fh, name, state, rich}]`, только владельцы игры, ≤ 200 | `friends.read` | да |
| сигнал `friend_presence_changed(fh, state, rich)` | склеено, ≤ 1/с на друга | `friends.read` | да |
| `set_rich_presence(token, params)` / `clear_rich_presence()` | `token` из таблицы локализации в подписанном пакете игры, ≤ 8 параметров-чисел/токенов; свободного текста нет | `presence.write` | да |
| `set_joinable(connect)` / `clear_joinable()` | непрозрачная строка ≤ 256 B, без схем URL; видна только друзьям с этой игрой | `presence.write` | да |
| `invite_friend(fh, connect)` | шифрованный `Inbox`-тип `Invite`, подписан ключом устройства в main | `invites` + `friends.read` | да |
| `open_invite_picker(connect)` → `invite_picker_closed(sent)` | окно лаунчера | `invites` | да |
| сигнал `join_requested(connect, from_fh)` | после принятия приглашения/«присоединиться» в лаунчере; лаунчер запускает или фокусирует игру | — | да |
| `open_friends()`, `open_chat(fh)`, `open_community()` | окно лаунчера | — | нет (функции лаунчера бесплатны) |
| `prompt_access()` → `access_changed` | окно подписки лаунчера; только бесплатные игры | — | нет |
| `request_permissions(scopes)` → `permissions_changed(granted)` | окно лаунчера | — | нет |

Этап 2 (после MVP): `send_message(fh, text)` (≤ 500 символов, фильтр ссылок main §5.6, лимит 1/2 с, только в существующий диалог) и `message_received` — только для диалогов, открытых из этой игры, разрешение `messages`; лобби/группы; рейтинги. Free-text статусов не будет: таблица токенов закрывает и спам, и ссылки (так же устроен Steam localized rich presence).

## 6. Godot сейчас и нативные игры потом

- **Godot:** static module `modules/dodged` в нашем плеере (не GDExtension автора: DLL автора в песочнице не грузим, а SDK — часть доверенного runtime с хэшем). `Engine.register_singleton("DODGED")`; методы возвращают `rid`, итог — сигналы (`request_completed(rid, ok, data)` + именованные выше). Читатель pipe — поток C++, разбор и `emit_signal` — на главном потоке в `process`. При отсутствии канала (dev-редактор) — тот же API, `get_status().connected = false`, все методы `UNAVAILABLE`; плюс заглушка для редактора с фиктивными друзьями. Опционально MIT-аддон с готовыми сценами «список друзей», «значок статуса».
- **Ядро одно:** клиент протокола пишется один раз как библиотека с C ABI (`dodged_sdk_core`, Rust `staticlib`/`cdylib` или C) и статически линкуется в Godot-модуль; нативный SDK — та же библиотека как DLL. Не две реализации протокола.
- **C ABI сразу заложить:** `gp_init(const gp_init_args*)` (handle берётся из аргумента/командной строки, которую ставит лаунчер), `gp_run_callbacks()` — насос событий в потоке игры (как Steam `RunCallbacks`, EOS `Platform_Tick`), `gp_*_async(..., gp_rid* out)`, структуры с полем `struct_size`, UTF-8, буферы вызывающего, без исключений и без выделений через границу. Unity — P/Invoke + `MonoBehaviour`-насос; Unreal — плагин с `FTSTicker` и, позже, адаптер `OnlineServices` (Friends/Presence).
- **В протоколе сейчас:** поле `engine`, переговоры ABI, битовая карта `features`, `rid`-модель, фиксированные коды ошибок, хэндлы `fh` вместо ключей, лимиты в `Welcome` — тогда нативный SDK не потребует новой версии протокола.

## 7. Модель угроз

| Угроза | Мера |
|---|---|
| Игра крадёт список друзей | Нет полного списка; только владельцы этой игры, по согласию; `fh` per-game, без адресов и ключей; пикер приглашений в лаунчере |
| Корреляция игрока между играми | `fh` ключуется `gameId`; `display_name` — единственное общее, его можно скрыть |
| Спам приглашениями/окнами | Только взаимные друзья с этой игрой; token bucket в main; окна только при фокусе с паузой; получатель может заглушить игру |
| Спам/ссылки в статусе и сообщениях | Rich-статус — токены из подписанного пакета; `connect` не URL и виден только друзьям в той же игре; сообщения (этап 2) — через фильтр ссылок main |
| Игра выдаёт себя за другую | `gameId` берётся из канала запуска; приглашение несёт `gameId` из main; принять можно только в игру с тем же `gameId` |
| Подделка «во что играет» | `game_id` в слоте пишет main; запись подписана ключом устройства по `Delegation`; друзья проверяют цепочку |
| DoS main через канал | Кадр ≤ 64 KiB, ≤ 16 в полёте, разбор схемы до логики, закрытие канала при нарушениях |
| Фиктивный доступ | `access` решает main по `Receipt`; игра не передаёт доказательств |
| Накрутка доли подписки | Учёт в main; правило деления должно ограничивать вклад одного аккаунта и самоигру разработчика (решить вместе с пулом активности) |

## 8. Риски и открытые вопросы

1. Противоречие формулировок: `store/AGENTS.md` — «друзья, сообщения и голосование подпиской не ограничиваются». Предлагаемое прочтение: бесплатны функции **лаунчера**; платны функции **в игре через SDK**. Нужна одна строка подтверждения владельца в нормативных документах.
2. Окно лаунчера поверх полноэкранной игры: в exclusive fullscreen Windows свернёт игру. Плееру ставить borderless fullscreen по умолчанию; проверить в прототипе вместе с фокусом и вводом контроллера.
3. Наследование handles в AppContainer и `HANDLE_LIST` — подтвердить прототипом (тот же этап, что проверка изоляции в [безопасности runtime](../godot-runtime-security-review.md)).
4. Новый вид `Invite` в `rec/1` (строка таблицы §3.2: `Inbox`, срок 10 мин) и таблица токенов rich-статуса в формате пакета ([game-package-v1](../game-package-v1.md)) — изменения нормативных документов, требуют решения.
5. Правило деления подписки между разработчиками не определено; от него зависит устойчивость к накрутке.

## 9. Источники (проверено 04.11.2026)

- Steamworks ISteamFriends (rich presence ≤ 20 ключей, ≤ 64 символа; `connect`, `InviteUserToGame`, `GameRichPresenceJoinRequested_t`): https://partner.steamgames.com/doc/api/ISteamFriends ; https://partner.steamgames.com/doc/features/enhancedrichpresence ; обёртки с выдержками: https://docs.unity3d.com/Packages/com.unity.steamworks-api@1.0/api/Unity.Steamworks.Interop.GameRichPresenceJoinRequested_t.html , https://luasteam.readthedocs.io/en/v3.0.0docs/friends.html
- Discord Social SDK (сырые данные без готового UI, presence/rich presence, приглашения и «присоединиться», лобби, друзья игры и платформы): https://docs.discord.com/developers/discord-social-sdk/core-concepts/core-features ; https://docs.discord.com/developers/discord-social-sdk/core-concepts/communication-features ; https://docs.discord.com/developers/platform/social-layer
- Epic Online Services / UE Online Services (joinability Public/FriendsOnly/InviteOnly/Private, приглашения в лобби, Social): https://dev.epicgames.com/documentation/unreal-engine/API/Plugins/OnlineServicesInterface/ILobbies ; https://dev.epicgames.com/documentation/unreal-engine/social-interface-in-unreal-engine ; https://docs.redpoint.games/docs/ossv1/
- Nakama (друзья, статус, in-app уведомления, чат после взаимного добавления): https://heroiclabs.com/docs/nakama/concepts/friends/llm.md ; https://heroiclabs.com/docs/nakama/
- PlayFab Friends (по документации Microsoft, страница не перепроверялась в этой сессии): https://learn.microsoft.com/en-us/gaming/playfab/features/social/friends/
- GodotSteam (модуль и GDExtension несовместимы между собой; singleton `Steam`; сигналы): https://store.godotengine.org/asset/godotsteam/godotsteam-gdextension/ ; https://godotsteam.com/blog/2025/04/28/godotsteam-415-out-now/
- Windows: наследование выбранных handles — https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-updateprocthreadattribute ; AppContainer — https://learn.microsoft.com/en-us/windows/win32/secauthz/appcontainer-isolation
- CBOR, детерминированное кодирование: https://www.rfc-editor.org/rfc/rfc8949#section-4.2
