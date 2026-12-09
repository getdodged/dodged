# Промежуточный срез N5: IPC и состояние раздачи

Дата: 03.11.2026

Это не закрывающий отчёт N5. Реализованы контракт сообщений, trusted `--role=net` внутри того же launcher executable и отображение состояния в лаунчере; Job Object/AppContainer и автоматический restart роли остаются следующими задачами.

## Что добавлено

- Новый crate `dodged-ipc` с типами main → net (`Start`, `SetMode`, `AddObject`, `RemoveObject`, `Validate`, `ImportPartial`, `SetLimits`, `GameRunning`, `Shutdown`) и net → main (`Status`, `Progress`, `ObjectComplete`, `ObjectFailed`, `Reachability`, `Error`).
- Каноническое кадрирование `u32 LE + postcard`; размер payload ограничен 1 MiB. Есть blocking `read_frame`/`write_frame` helpers для stdin/stdout или именованного pipe.
- Декодер отклоняет короткий заголовок, усечённый кадр, trailing bytes, payload больше лимита и неизвестный enum discriminant.
- В контракте нет пользовательских путей, URL или произвольных команд. `DirectorySlots` — непрозрачные идентификаторы выданных каталогов.
- `SharingState` принимает backend-состояние только из событий IPC. UI не может сам выставить `active` или `backend_ready`.
- Earn-панель показывает режим сети, reachability, число пиров и проверенный прогресс, если событие уже пришло от роли.
- Main запускает тот же executable с `--role=net`, отправляет типизированный `Start` через stdin и применяет только события роли через stdout reader; при выключении отправляется `Shutdown` и дочерний процесс закрывается.

## Проверки

- `cargo test -p dodged-ipc`: 5 тестов, 5 зелёных.
- `cargo check -p dodged`: зелёный.
- `npm run build`: TypeScript и Vite production build зелёные.

## Что остаётся

- Подключить реальный PackStore/iroh provider к `--role=net` вместо текущего endpoint/status skeleton.
- Добавить `toggle_10x_during_10gb`, `role_crash_restart` и отдельный тест oversized/unknown IPC на интеграционном канале.
- Добавить Job Object/AppContainer для дочерней роли.
