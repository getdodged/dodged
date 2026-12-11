// Curators, profile, settings, formats (English).
export default {
  // CuratorBar
  Поблагодарить: "Say thanks",
  "Поблагодарить:": "Thank:",
  "Своя сумма": "Custom amount",
  "заявок {n}": "{n} offers",
  "принято {n}": "{n} accepted",
  "автор записи": "record author",
  "Перевод отправлен. Сообщение:": "Transfer sent. Message:",
  "список не получен": "list not received",
  "список не обновился": "list not updated",
  "Нет связи с сетью · показаны сохранённые данные.":
    "No network connection · showing saved data.",
  "Обновляем…": "Refreshing…",
  "Не удалось запустить игру.": "Could not launch the game.",
  "{picks} в списке, {labels} меток": "{picks} in the list, {labels} labels",
  "загружается…": "loading…",
  "запись куратора {tag}": "curator record {tag}",
  Поделиться: "Share",
  Отписаться: "Unsubscribe",
  "по умолчанию": "by default",
  Кураторы: "Curators",
  "· {n} из 20": "· {n} of 20",
  "Адрес куратора или текст QR-кода": "Curator address or QR code text",
  Подписаться: "Subscribe",
  "Из файла…": "From file…",
  "Файл больше 64 КиБ": "File is larger than 64 KiB",
  "Подпишитесь на куратора — его игры появятся здесь.":
    "Subscribe to a curator — their games will show up here.",
  "Подпишитесь на куратора — его игры появятся на «Главной».":
    "Subscribe to a curator — their games will appear on Home.",
  "На доске пока нет кураторов.": "No curators on the board yet.",
  "Скачивает, проверяет исходники и перезапускает лаунчер, когда не запущена игра.":
    "Downloads, verifies sources, and restarts the launcher when no game is running.",
  "Ссылка на куратора: отсканируйте или скопируйте":
    "Curator link: scan or copy",
  "Справка: {title}": "Help: {title}",
  "В DODGED нет встроенного каталога и модератора — игры на «Главной» приходят из подборок кураторов. Здесь показаны активные кураторы сети и 10 платных мест доски (занятые места стоят первыми). Место платное ради защиты от спама: средства идут в казну и на поддержку узлов сети.":
    "DODGED has no built-in catalog or moderator — games on Home come from curators' lists. Shown here are active curators from the network and 10 paid Board slots (paid slots come first). Slots are paid to prevent spam; proceeds go to the treasury and network node upkeep.",
  "Свежие игры за последние 14 дней, которые ещё не попали в подборки ваших кураторов. Их никто не проверял — будьте осторожны при запуске и оплате.":
    "Recent games from the last 14 days that are not yet in your curators' lists. Nobody has reviewed them — be careful before launching or paying.",
  "В подборку входят опубликованные вами игры, отметки и те игры из избранного, которые вы запускали. Поделитесь её адресом или займите место на «Доске кураторов», чтобы подписчики видели ваш выбор.":
    "Your list includes the games you published, your marks, and the favorites you have launched. Share its address or take a slot on the Curator Board so subscribers can see your picks.",
  "Запись игры хранится в контракте TON. Владелец может менять цену, снимать игру с продажи, настраивать квитанции и адрес выплат без повторной публикации файлов.":
    "A game record lives in a TON smart contract. Its owner can change the price, unlist the game, configure receipts, and update the payout address without republishing files.",
  "Игры передаются напрямую между игроками (P2P). Пока раздача включена, вы помогаете другим скачивать ваши игры и получаете долю до 15 % с покупок и {seeder} % с VIP бесплатных игр. Для игр с обязательной раздачей она должна быть включена.":
    "Games transfer directly between players (P2P). While seeding is on, you help others download your games and earn up to 15% of purchases and {seeder}% of VIP from free games. Games with mandatory seeding require it to be on.",
  "Игры передаются напрямую между игроками (P2P). Пока раздача включена, вы помогаете другим скачивать ваши игры и получаете долю до 15 % с покупок. Для игр с обязательной раздачей она должна быть включена.":
    "Games transfer directly between players (P2P). While seeding is on, you help others download your games and earn up to 15% of purchases. Games with mandatory seeding require it to be on.",
  "Если включить, игроки смогут скачать и запускать игру только при включённой раздаче — это помогает поддерживать скорость загрузки без серверов.":
    "When enabled, players can only download and run the game while seeding is turned on — helping keep download speeds up without servers.",

  // CuratorListEditor
  "Подборка куратора": "Curator list",
  "Адрес подборки": "List address",
  "Поделитесь этим адресом в канале или описании — кто добавит его как куратора, увидит все ваши игры и отметки.":
    "Share this address in your channel or description — anyone who adds it as a curator will see all your games and marks.",
  "Подборка публикуется в TON…": "Publishing list to TON…",
  "Есть неопубликованные изменения ({n}) — нажмите «Опубликовать подборку».":
    "Unpublished changes ({n}) — click “Publish list”.",
  "Имя подборки": "List name",
  "Состав подборки": "List contents",
  "В подборке": "In the list",
  "Чтобы одобрить игру в подборке, сначала запустите её. Ещё не запускались: {n}.":
    "Launch a game before approving it in your list. Not launched yet: {n}.",
  "Ещё не вошли в подборку (нужно запустить игру): {n}.":
    "Not in the list yet (launch the game first): {n}.",
  меток: "labels",
  игр: "game|games",
  "Опубликовать подборку": "Publish list",
  "запись подборки": "list record",
  "Готово: подборка отправлена в TON. Подписчики увидят её, как только транзакция пройдёт; список раздаётся с этого компьютера, пока включено «Раздавать».":
    "Done: the list has been sent to TON. Subscribers will see it once the transaction goes through; the list is seeded from this computer while “Share” is on.",
  "Запись подборки создаётся в TON: обычно до минуты. Затем подборка опубликуется автоматически.":
    "The list record is being created in TON: usually under a minute. Then the list will be published automatically.",
  "Запись подборки создаётся в TON. Нажмите «Опубликовать подборку», чтобы продолжить: вторая запись не создаётся.":
    "The list record is being created in TON. Press “Publish list” to continue: a second record is not created.",

  // pageImage
  Скриншот: "Screenshot",
  Аватар: "Avatar",
  "Лаунчер не смог сжать картинку.":
    "The launcher could not compress the picture.",
  "Файл больше 64 МиБ: возьмите картинку поменьше.":
    "The file is larger than 64 MiB: choose a smaller picture.",
  "Нужна картинка PNG, JPEG или WebP: GIF и другие форматы лаунчер не берёт.":
    "A PNG, JPEG or WebP picture is needed: the launcher does not take GIF or other formats.",
  "Файл не открылся как картинка: он повреждён или слишком велик.":
    "The file did not open as a picture: it is damaged or too large.",
  "Картинка «{name}» не уложилась в {kib} КиБ даже после сжатия: возьмите картинку попроще.":
    "The picture “{name}” did not fit into {kib} KiB even after compression: choose a simpler picture.",

  // PlayerProfileAndServers
  "Поиск серверов занял слишком много времени.":
    "The server search took too long.",
  "Игра запускается и подключится к {name} ({address}).":
    "The game is starting and will connect to {name} ({address}).",
  "Профиль сохранён на этом компьютере.": "Profile saved on this computer.",
  "Игровой профиль DODGED": "DODGED player profile",
  "Ваш никнейм": "Your nickname",
  Сбросить: "Reset",
  Сохранить: "Save",
  "Браузер серверов DODGED": "DODGED server browser",
  "Нет игр в библиотеке": "No games in the library",
  "IP:порт опроса сервера": "Server query IP:port",
  "Опрос…": "Querying…",
  "Не удалось обновить список серверов.": "Could not refresh the server list.",
  "Ищем доступные серверы…": "Looking for available servers…",
  "{ms} мс": "{ms} ms",
  "Запустить {title}": "Launch {title}",
  "Игры нет в библиотеке": "Game is not in the library",
  "Запуск…": "Launching…",
  Подключиться: "Connect",

  // SettingsPage
  Содержание: "Contents",
  "Язык интерфейса": "Interface language",
  "Расположение файлов": "File locations",
  Сохранения: "Saves",
  "Папка определяется в приложении DODGED":
    "The folder is set in the DODGED app",
  Открыть: "Open",
  Сеть: "Network",
  "Ограничить загрузку до": "Limit download to",
  "Пока идёт игра — вдвое меньше.": "Halved while a game is running.",
  "Ограничить раздачу до": "Limit seeding to",
  "Не ниже 10 МиБ/с. Обычные игры ставят раздачу на паузу; игры с обязательной раздачей продолжают раздавать.":
    "At least 10 MiB/s. Regular games pause seeding while running; games with mandatory seeding keep seeding.",
  "Обязательная раздача": "Mandatory seeding",
  "Для скачивания и запуска нужна включённая раздача":
    "Seeding must be on to download and play",
  "Для скачивания и запуска нужна включённая раздача. При скачивании раздача включится сама.":
    "Seeding must be on to download and play. Downloading turns seeding on automatically.",
  "Не удалось сохранить настройки сети": "Could not save network settings",
  "{mb} МиБ/с": "{mb} MiB/s",
  "Без ограничений": "No limit",
  "Свои узлы DHT": "Own DHT nodes",
  "Не удалось сохранить узлы DHT": "Could not save DHT nodes",
  "Свои relay": "Own relays",
  "Не удалось сохранить relay": "Could not save relays",
  "О ранней сборке": "About this early build",
  "О программе": "About",

  // GamesPage
  Установлена: "Installed",
  Подробнее: "Details",
  "Убрать из избранного": "Remove from favorites",
  "Добавить в избранное": "Add to favorites",
  Удалить: "Delete",
  Результаты: "Search",
  поиска: "results",
  "На витрине пока нет игр: ни в подборках кураторов, ни в отборочных.":
    "The showcase has no games yet: none in the curators' lists or in the qualifiers.",
  "Каталог TON недоступен:": "TON catalog unavailable:",
  "В этой категории кураторы пока ничего не выбрали.":
    "Curators have picked nothing in this category yet.",
  "Выбор кураторов": "Curators' picks",
  "Показать все": "Show all",
  "Здесь пока тихо": "Quiet here for now",
  "Ничего не нашлось": "Nothing found",
  "Добавьте карточку в избранное с помощью закладки.":
    "Add a card to favorites with the bookmark.",
  "Попробуйте другое название.": "Try a different name.",
  "Вернуться к играм": "Back to games",

  // format.ts, text.ts
  Б: "B",
  КиБ: "KiB",
  МиБ: "MiB",
  ГиБ: "GiB",
  "{size}/с": "{size}/s",
  "{s} с": "{s} s",
  "{d} дн": "{d} d",
  "{d} дн {h} ч": "{d} d {h} h",
  "осталось {left}": "{left} left",
  "Никнейм не должен содержать управляющих и невидимых символов.":
    "The nickname must not contain control or invisible characters.",
  "Никнейм — от 1 до 32 символов.": "The nickname must be 1 to 32 characters.",
} as Record<string, string>;
