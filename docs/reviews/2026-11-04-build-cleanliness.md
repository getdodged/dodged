# Проверка чистоты сборки DODGED, 04.11.2026

Проверка после первого этапа AppContainer обнаружила дефекты в доказательстве чистоты runtime-сборки и в упаковке лаунчера. Они исправлены в инструментах; опубликованные bootstrap bytes и прежний `dist` не заменялись. Исходный рабочий `engine/` не очищался, его шесть существовавших патчей сохранены.

## Подтверждённые проблемы и изменения

| Проблема | Воспроизведение и исправление |
| --- | --- |
| Старые generated headers/objects могли участвовать в новом EXE | Минимальный собственный SCons-проект после подмены ignored `.gen.h` и удаления конечного результата использовал изменённый header. Свежий timestamp EXE этого не обнаруживал. Новый receipt schema 2 требует отдельные чистые checkout движка и модулей, без любых untracked/ignored outputs. Повторная команда с действительным receipt только проверяет прежний результат, не запускает SCons. Для пересборки или после неудачной попытки нужен новый кандидат. |
| Git мог проверять другие bytes | Собственные decoy repo с `GIT_DIR/GIT_WORK_TREE`, а также local clean filter скрывали изменение физического файла от прежнего `git diff`. Теперь Git environment изолирован, replacement objects выключены, local attributes override отклоняется. Реальные bytes сверяются с Git blobs ожидаемого дерева после патчей. Допускается только точное содержимое либо CRLF, прямо предписанный предварительно проверенной `.gitattributes`. |
| Пользовательский SCons startup оставался входом сборки | Без дополнительных флагов SCons исполнял собственный тестовый global `site_init.py`. Build/configure теперь используют Python `-I -m SCons --no-site-dir`; внешний PowerShell wrapper тоже запускает Python с `-I`. |
| Запись кандидата могла изменять hardlink-цель или идти через junction | Own-fixture hardlink из `<output>/package/godot-dev.gpd.zst` на фиктивный shipped asset изменял последний даже без `--publish`. Запись template/notices/package теперь использует проверенные пути и атомарную замену. Existing hardlink отвязывается, его другой файл не обнуляется; directory redirects отклоняются. Wrapper пишет уникальный временный log и затем заменяет конечный `build.log`: отдельная проверка сохранила hardlinked canary. |
| Template cache сам задавал свои контрольные суммы | Замена raw/deflate/source JSON с пересчитанными локальными SHA проходила старый check: archive SHA из metadata не проверял диапазон. Теперь reviewed raw/compressed SHA, размер и диапазон закреплены в `engine.lock.json`; fetch/check/package требуют точного совпадения. Полный TPZ по-прежнему не скачивается; SHA архива остаётся сведением о происхождении. |
| Старый PCK принимался после изменения fixture/exporter | Own-fixture smoke продолжал приниматься при изменении source/export helper. Теперь verify сам выполняет свежий export и связывает PCK с перечнем/hash исходников, exporter и pinned editor EXE. Package повторно сравнивает эти входы. |
| Portable editor использовал общий профиль | Официальный editor находится рядом с `._sc_` и игнорирует перенаправление APPDATA для editor data. Экспорт теперь использует временную копию проверенного EXE и отдельный portable profile. Реальный экспорт дал PCK 6888 bytes; inventory общего `editor_data` по размерам/mtime не изменился. То же исправление применено к общему research-exporter. |
| Preview packager мог переупаковать старый EXE и мусор | Ранее он только копировал имеющийся EXE/NSIS поверх `dist`; `.gitattributes` действительно попал в licenses. Теперь сначала выполняются установка npm по lock, проверка notices и Tauri build с `--locked`/явным Windows x64 target. Проверяются текущий embedded manifest, assets, source fingerprint до/после сборки и фиксированный inventory staging. При ошибке замены восстанавливается прежний комплект. Tauri и portable берут только семь явно перечисленных license files. |

Исправления находятся в `tools/runtime/`, `runtime/build-bootstrap.ps1`, `engine.lock.json`, `tools/package-preview.ps1`, `tools/package_preview.py`, `launcher/src-tauri/tauri.conf.json` и общем exporter `tools/research/player_compat.py`. Проверки выполнялись на собственных инертных файлах и fixtures, без сторонних игр, DLL, установщиков и финансовых операций.

## Что подтвердилось для текущих файлов

- В отдельном checkout `runtime-candidate-stage1` — закреплённый Godot commit и ожидаемые шесть патченных файлов. Новый `deps-clean` подготовлен без глобального `core.autocrlf`; старые module checkouts с неявным CRLF не переутверждались. Mesa проверена по архиву и manifest содержимого. Старый основной `runtime/deps` с legacy Mesa manifest сохранён; он не считается входом новой проверенной сборки.
- npm lock согласован с package.json: 119 записей, включая корневой проект; все registry packages имеют integrity и npmjs registry. `cargo metadata --locked --offline` проходит; registry entries Cargo.lock имеют checksums, git dependencies не обнаружены.
- TypeScript и сборка UI в памяти проходят. JS/CSS/HTML и public assets совпали с имеющимся frontend `launcher/dist`; test/fixture/mock modules в проверенной UI-компоновке не обнаружены.
- Native `dist/DODGED/dodged.exe` устарел: содержит runtime dev.1, текущие assets — dev.2. Его SHA-256 остался `2480286dc08e79925fa889d86c89c8d38e002ba901b31fd471c3816d5c74d179`. `package-preview.ps1 -Check` правильно отказал: `Packaged launcher does not embed the current runtime manifest; rebuild required`. Старые NSIS-файлы оставлены как история.
- Обновлены `THIRD-PARTY-NOTICES.txt` и `third-party-notices-report.json` по актуальным locks; повторный offline `--check` проходит. Inventory содержит 505 Cargo + 99 npm записей и 426 уникальных текстов, включая build/dev dependencies. 17 пунктов `missingOrReviewRequired` сохранены явно: актуальность списка не означает завершения проверки недостающих upstream-текстов.

## Проверки исправлений

| Проверка | Результат |
| --- | --- |
| `tools/runtime` | 69/69 passed, повторено независимым reviewer |
| Research export/report tools | 14/14 passed |
| Новый preview packager | 8/8 passed: inventory, manifest, source hash, rollback, сохранение старого installer, согласование target/build arguments |
| PowerShell wrappers | Синтаксис проверен; настоящий runtime-wrapper сохранил hardlinked canary и не исполнил injected `sitecustomize` |
| `cargo check -p dodged --locked --offline` | passed после изменения Tauri resources |
| Реальный fresh portable-editor export | passed, общий editor_data не изменился |
| AppContainer isolation после изменения exporter | 12/12 passed на прежнем dev.2 EXE; проверен editor SHA, ошибок импорта/экспорта нет |
| `package-preview.ps1 -Check` на существующем dist | ожидаемый отказ на stale dev.1 EXE; без записи |

## Реальная чистая сборка

Godot собран заново через `runtime/build-bootstrap.ps1 -Jobs 6` в `.engine-setup/runtime-candidate-stage1`, с отдельными модулями и Mesa в `runtime/build-output/runtime-candidate-stage1/deps-clean`. SCons завершился успешно за **00:05:52.43**. В итоговом журнале нет диагностик warning/error компилятора и ошибок SCons. Создан [receipt schema 2](../evidence/2026-11-04-clean-build-receipt.json) с результатом `scons-success-clean-output`.

| Артефакт / проверка | Результат |
| --- | --- |
| Новый player EXE | 82 167 808 bytes; SHA-256 `dbf5ccbc90d12b71f5b07015ce00a3bd13dcd49aca966725ee76d4378ea504bb` |
| [Свежий экспорт и smoke](../evidence/2026-11-04-clean-build-smoke.json) | 6/6 gates; отдельные saves записаны и прочитаны; PCK 6888 bytes |
| [LimboAI и Voxel](../evidence/2026-11-04-clean-build-modules.json) | 6/6 на новом EXE; headless, без ошибок импорта/экспорта и runtime |
| [Упаковка и обратное восстановление](../evidence/2026-11-04-clean-build-package.json) | Патч 23 887 016 bytes; восстановленный EXE побайтно совпал с новым player |
| [AppContainer после исправления exporter](../evidence/2026-11-04-clean-export-isolation.json) | 12/12 на историческом dev.2; это отдельная проверка прежнего EXE, а не нового кандидата |

Новый кандидат использует прежние pins движка и модулей, но имеет другие bytes. Он упакован только локально, без `--publish`: исторический dev.2 не подменён, его receipt, assets и hash сохранены. Release ID в локальном манифесте взят из текущего lock; для переноса нового EXE в assets нужен новый ID и оставшиеся проверки кандидата, включая AppContainer/графику. Прямые smoke/modules прогоны не подтверждают работу нового EXE внутри AppContainer.

## Границы результата

Receipt и `sourceSha256` предназначены для защиты от ошибок сопровождающего и смешивания входов. Они не являются независимой аттестацией машины сборки и не обещают побайтово идентичный результат на другой машине. У лаунчера fingerprint описывает выбранные локальные входы, а не весь глобальный Cargo/toolchain environment.

Полный Tauri release/NSIS и перенос нового лаунчера в `dist` в этой проверке не выполнялись. Старый dist нельзя объявлять сборкой последних исправлений. Сам StorePolicy в Godot по-прежнему не завершён; чистая сборка не является доказательством полной песочницы. [Порядок сборки runtime](../../runtime/README.md), [порядок упаковки лаунчера](../../launcher/README.md).
