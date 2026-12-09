# Godot для DODGED: установка и development runtime

> **История.** Описывает снятые решения и не действует; что действует — [карта документов](../README.md), что снято — [история](history.md).

На 1 ноября 2026 работают официальный редактор и отдельно собранный DODGED player `dodged-godot-4.7.2-dev.1-windows-x64`. Лаунчер скачивает закреплённый официальный export template и восстанавливает этот player встроенным бинарным патчем. Статус player — **`development_unrestricted`**: он предназначен только для нашего bootstrap-fixture, полноценные StorePolicy и изоляция ОС ещё не реализованы. [Архитектура лаунчера](launcher-architecture.md).

## Версия и расположение

Установлен официальный Godot **4.7.2-stable** для Windows x64.
Исходники находятся в `store/engine`, локальная ветка — `store-runtime`.
Upstream: https://github.com/godotengine/godot.git
Базовый commit: `ed1daf0bf001b61586d9930840f2f1394092c079`.
Git-клон содержит историю глубиной один commit; при необходимости история догружается отдельно.

Официальный редактор: `engine/bin/official/Godot_v4.7.2-stable_win64.exe`.
Запуск из папки `store`: `START_GODOT.cmd`.
Маркер `._sc_` включает self-contained режим настроек редактора.
Этот режим не ограничивает права запускаемых игр и не гарантирует отсутствие системных следов.

Архив загружен из официального GitHub Releases. Проверены SHA-256 из API релиза
и SHA-512 из опубликованного `SHA512-SUMS.txt`. Версии бинарника и исходников совпадают.
Параметры установки и собственной сборки сохранены в [`engine.lock.json`](../.archive/2026-11-12-godot/engine.lock.json).

## Подготовка сборки

В `store/.venv-engine` установлен SCons 4.11.1 под Python 3.12.10.
Конфигурация SCons обнаруживает MSVC 14.50 и Windows SDK 10.0.26100.0.

Из PowerShell в папке `store`:

```powershell
# Проверка конфигурации, без компиляции C++.
.\BUILD_ENGINE.ps1 -ConfigureOnly

# Исследовательская сборка без режима DODGED bootstrap.
.\BUILD_ENGINE.ps1 -Target template_debug -Jobs 4

# Редактор или релизный runtime собираются отдельно.
.\BUILD_ENGINE.ps1 -Target editor -Jobs 4
.\BUILD_ENGINE.ps1 -Target template_release -Jobs 4
```

Профиль сохраняет Vulkan/OpenGL и отключает D3D12, ANGLE и AccessKit, чтобы
первый стенд не требовал дополнительных SDK. Также отключён модуль Mono/C#.
Это исходная конфигурация для исследования, параметры релизной сборки определяются отдельно.
GDExtension и системные API от этого не становятся заблокированными.
Полная C++-сборка собственного release player выполнена отдельным рецептом:

```powershell
.\runtime\build-bootstrap.ps1 -Jobs 6
```

Этот рецепт включает `dodged_bootstrap=yes`, отключает project/path overrides и фиксирует параметры dev-player. Исходный patch series находится в [`runtime/patches/0001-development-bootstrap.patch`](../.archive/2026-11-12-godot/runtime/patches/0001-development-bootstrap.patch); порядок подготовки базы, fixture и дельты — в [`runtime/README.md`](../.archive/2026-11-12-godot/runtime/README.md). Нельзя заменять этот рецепт обычной сборкой upstream или применять source patch повторно к уже изменённому checkout.

## Карта исходников

| Область | Где смотреть | Для чего нужна |
| --- | --- | --- |
| Запуск движка | `engine/main/main.cpp` | Аргументы, загрузка проекта/PCK, настройка логирования |
| Файловые операции | `engine/core/io/file_access.cpp`, `dir_access.cpp` | Будущая политика доступа к ресурсам и сохранениям |
| PCK | `engine/core/io/file_access_pack.cpp`, `pck_packer.cpp` | Чтение и создание пакетов |
| Подключение PCK/patch | `engine/core/config/project_settings.cpp` | `load_resource_pack`, загрузка основной игры |
| Экспорт | `engine/editor/export/` | Экспорт и упаковка проекта |
| Windows API | `engine/platform/windows/os_windows.cpp` | Процессы, окружение, открытие внешних ресурсов |
| Буфер/экран | `engine/platform/windows/display_server_windows.cpp` | Clipboard и захват экрана |
| Скриптовые привязки | `engine/core/core_bind.cpp` | Связь GDScript с системными API |
| Нативные расширения | `engine/core/extension/gdextension_manager.cpp` | Загрузка GDExtension |
| C# | `engine/modules/mono/` | Отключаемый модуль .NET |
| Логи | `engine/core/io/logger.cpp`, `engine/main/main.cpp` | Файловые и консольные logger-ы |
| Сборка Windows | `engine/SConstruct`, `engine/platform/windows/detect.py` | Опции и определение toolchain |

## Что уже проверено

- Официальный бинарник запускается в headless и сообщает `4.7.2.stable.official.ed1daf0bf`.
- Через GDScript создан PCK, подключён через `ProjectSettings.load_resource_pack`,
  содержимое успешно прочитано через `FileAccess`. Проверка завершилась с кодом 0.
- `BUILD_ENGINE.ps1 -ConfigureOnly` завершился с кодом 0 и обнаружил C++ toolchain.
- Собран собственный `template_release` с ранними `--dodged-pack` и `--dodged-user-dir`. Перед загрузкой проекта player требует абсолютные пути; `user://` получает заданный лаунчером каталог и игнорирует авторский `custom_user_dir_name`.
- В dev-режиме запрещена загрузка GDExtension, отключены автоматическое файловое логирование Godot и запись NVIDIA driver profile из OpenGL startup. Это отдельные ограничения, не полная файловая/сетевая песочница.
- Проверены отказ без launch context, отказ относительных путей, запись/чтение собственного fixture и выбор save root вне настроек проекта.
- Построена `gpd1-zstd`-дельта; независимое восстановление побайтово совпало с собранным player. В Rust bootstrap прошли 18 тестов, реальная HTTP-range установка и repair повреждённого EXE с сохранением пользовательских данных; повторный headless-smoke успешен.

Численные результаты текущего релиза:

| Объект | Размер |
| --- | --- |
| Скачиваемый сжатый диапазон официального template | 37 890 306 bytes |
| Распакованная официальная база | 109 268 480 bytes |
| Встроенный patch `gpd1-zstd` | 20 655 035 bytes |
| Итоговый player | 66 213 888 bytes |
| Собственный demo-PCK | 6 888 bytes |

Hashes, версия и результаты сборки: [`runtime/bootstrap-build.json`](../.archive/2026-11-12-godot/runtime/bootstrap-build.json), `launcher/assets/bootstrap-manifest.json` (удалён из лаунчера 10.11 вместе с Godot-bootstrap). Размер дельты не является доказательством превосходства над полным сжатым runtime; сравнение RAM, времени и cold/warm поставки ещё требуется.

Временный стенд и архив находятся в `.engine-setup`, редактор — в игнорируемом
`engine/bin/official`. Исходники Godot имеют отдельный Git-репозиторий; `.gitignore`
в `store` исключает его и локальное Python-окружение из родительского проекта.

## Доставка текущего player и следующий этап

Согласованная схема доставки описана в [активной спецификации iroh + TON](../Децентрализованный%20магазин%20игр%20—%20iroh.md):
лаунчер получает точный официальный release template и локально применяет утверждённую бинарную дельту.
Первый патч входит в установщик; следующие патчи, правила и версии лаунчера раздаются обычными peers
и становятся разрешёнными после публикации хеша манифеста в TON `UpdateRegistry`.
Собственный сервер готовых рантаймов не требуется. Текущий код реализует один встроенный mock-релиз: официальный HTTPS-range → SHA-256/размер базы → ограниченный `gpd1-zstd` → проверка результата → staging и атомарный указатель. Полный TPZ не скачивается; archive hash сохраняется как происхождение, а клиент проверяет закреплённые хеши диапазона и извлечённого EXE. Имена и пути берутся из проверенного встроенного формата, произвольный удалённый ZIP не распаковывается.

Формат patch содержит bounded-команды COPY/DATA в одном zstd-frame; это не прежний проектный `zstd-reference-v1`. Клиент не компилирует C++ и не выполняет patch как скрипт. Состояния, resume, resource limits и проверки описаны в [`dodged-core`](../launcher/crates/dodged-core/README.md). TON `UpdateRegistry`, iroh и продуктовый автообновлятор остаются следующим этапом; работающий dev-bootstrap не выдаёт разрешение запускать чужие игры.

1. Проверить AppContainer с GPU, вводом, звуком, сохранениями и штатной сетью на собственных проектах.
2. Реализовать полную C++ StorePolicy и защиту launch context вместе с OS-границей. Текущие CLI-флаги не аутентифицируют вызывающий процесс.
3. Проверить файловые/сетевые/процессные границы и совместимость штатных игровых API, включая обновления и сохранения.
4. Подключить утверждение релизов/лицензий TON и доставку iroh к уже отделённым слоям установки и запуска.
5. Сравнить размеры, память, время и временный диск полного runtime и дельты на реальных cold/warm установках. Локальный MSVC-профиль не объявлен воспроизведением официального toolchain.

Редактор — инструмент доверенного разработчика; покупателям нужен отдельный runtime
без редактора. Официальный редактор сохраняет обычные возможности Godot. Собственный
dev-player также не подходит для запуска непроверенных игр магазина до завершения
OS sandbox и StorePolicy.

В обычном upstream `main/main.cpp` для PC включает файловый лог `user://logs/godot.log`
по умолчанию. В DODGED dev-player автоматическое файловое логирование отключено в C++
и проверено собственным fixture. Это не запрещает скрипту произвольные операции записи
и не означает отсутствие следов Windows; полноценная файловая политика ещё нужна.

## Политика Store и подготовка игр

Выбор библиотек, форумные сигналы спроса и карта ограничений описаны в
[исследовании runtime](godot-runtime-security-review.md). Первый профиль Core
планируется без дополнительных игровых native-библиотек. Опциональные расширения
принимаются только в составе целиком проверенного профиля.

[Правила пакета v1](../.archive/2026-11-13-sdk-docs/game-package-v1.md) описывают экспорт полного PCK v4 и preflight.
SDK, preset, inspector и песочница пока не реализованы. При `disable_path_overrides`
Windows template не принимает обычный `--main-pack`; текущий патч добавляет узкие
`--dodged-pack`/`--dodged-user-dir`. Лаунчер передаёт только закреплённый собственный
fixture; production-контекст с OS-границей и аутентификацией ещё предстоит реализовать.

[Разбор исходников семи расширений](native-library-source-review.md) фиксирует
commits и план собственных изменений библиотек. Эти checkout используются только
для чтения; готовые проверенные runtime-профили ещё не собраны.

[Продолжение разбора Godot и лаунчера](godot-launcher-boundary-review.md) уточняет
ранний запуск до чтения проекта, два независимых флага overrides, системные DLL,
шрифты, процессы лаунчера и план патча. Общая карта проекта — в [README](../README.md).

## Источники

Дополнительная проверка сохранений: собственный экспортированный PCK записал custom
Resource, JSON и ConfigFile; второй процесс восстановил тип/значения. Пройдены 8
проверок записи/чтения и 5 повторного чтения. [Fixture](../.archive/2026-11-12-godot/tests/fixtures/save-resources-smoke/README.md),
[полный результат](evidence/save-resources-smoke.json). Это официальный бинарник,
не проверка AppContainer. Новые выводы по pipe, loaders, Variant и установке:
[файловая архитектура](file-protection-architecture.md), [совместимость](godot-compatibility-policy.md).

Дополнительная проверка 1 ноября: собственный проект экспортирован в PCK v4 и запущен
из отдельного рабочего каталога официальным бинарником. Пройдены 8 проверок загрузки,
исследованы состав/перенаправления и selected-export. [Отчёт](godot-export-pipeline-review.md).
Это не сборка нашего player EXE и не проверка его ограничений.

- [Исходники и лицензия Godot](https://github.com/godotengine/godot)
- [Официальный релиз](https://github.com/godotengine/godot/releases/tag/4.7.2-stable)
- [Сборка для Windows](https://docs.godotengine.org/en/stable/engine_details/development/compiling/compiling_for_windows.html)
