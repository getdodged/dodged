# UI product slice 2 — 03.11.2026

Срез связывает пользовательские переходы каталога, библиотеки, загрузок и Earn $PLAY с уже существующими Tauri-командами.

- В Downloads добавлена явная пустая ветка с переходом в каталог. Завершённая сетевая загрузка теперь открывает связанную карточку игры; переход больше не теряется при смене страницы.
- Библиотека показывает игру, пока её проверенный сетевой пакет ещё загружается, и ведёт в карточку с текущим состоянием. Completed hash переводится в локальный `networkReadyGames` только после статуса native backend.
- Повторная постановка того же hash блокируется для active/completed записи. Signed manifest по-прежнему проходит `validate_network_download_plan`; UI не строит peers или hash самостоятельно.
- В Earn dialog ошибка `net` role получила bounded action «Перезапустить сетевую роль», переиспользующую `set_sharing_enabled(true)`. Она доступна только при сохранённом consent; backend failure не превращается в active/reward claim.
- Disabled purchase/download actions в демонстрационном каталоге получили `title`/`aria-describedby` с причиной; произвольный launch и платежи не добавлялись.

Проверки: `npm run build` и два bounded Playwright сценария для completed download details и retry role error проходят. Полный UI suite в текущем рабочем дереве содержит старые mojibake selectors и не является чистым сигналом этого среза; native packaged acceptance и реальные manifest fixtures остаются отдельными проверками.

Ограничения: demo catalog намеренно не содержит signed manifests, поэтому production network download появляется только после verified catalog/TON-native слоя. `networkReadyGames` — локальный UI mapping hash→game id, а истина о доставке остаётся в `SharingStatus.downloads`.
