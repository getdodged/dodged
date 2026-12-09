# Уведомления о лицензиях зависимостей

`collect_notices.py` создаёт два файла для упаковки лаунчера:

- [`launcher/assets/licenses/THIRD-PARTY-NOTICES.txt`](../../launcher/assets/licenses/THIRD-PARTY-NOTICES.txt) — версии пакетов, заявленные лицензии, указатели на тексты и сами тексты; идентичный текст включается один раз.
- [`third-party-notices-report.json`](../../launcher/assets/licenses/third-party-notices-report.json) — машинный отчёт с SHA256 lockfiles/исходных файлов, перечнем пакетов и явными пропусками/вопросами для проверки.

Папка уже включена в resources установщика Tauri. Существующие `Lucide-LICENSE.txt`, `TON-GRAM-SOURCES.txt` и `WebView2-Setup-NOTICE.txt` (вшитый в `dodged.exe` установщик WebView2 Runtime от Microsoft: версия, SHA-256, условия Microsoft) сохраняются отдельно и не изменяются генератором. Лицензии Godot ушли вместе со встроенным Godot (шаг D3, 10.11.2026).

## Обычная сборка: полностью офлайн

Из папки `store` с Python 3.11+, после загрузки зависимостей сборки (`python -I tools/build_launcher.py --fetch` кладёт крейты в `.toolchain/cargo-home` и ставит `launcher/node_modules` по lock-файлу):

```powershell
python -I tools/licenses/collect_notices.py
python -I tools/licenses/collect_notices.py --check
```

Генератор читает зависимости закреплённым cargo из `store/.toolchain` (другая папка — `--toolchain`), а не тем, что стоит в системе: оба файла входят в релиз, и из чистой выгрузки исходников они получаются теми же байт в байт.

`--check` сравнивает результат с сохранёнными файлами, ничего не записывает и возвращает код 1 при устаревшем результате. `--strict` дополнительно возвращает код 2 при любом пункте `missingOrReviewRequired`; это сознательно включает случаи со стандартным SPDX supplement вместо собственного файла upstream-пакета.

Генератор:

1. Вызывает только `cargo metadata --offline --locked --filter-platform x86_64-pc-windows-gnullvm` (цель релиза — из `tools/launcher-toolchain.json`). Не запускает build scripts, сборку или `cargo fetch`. Собственные workspace crates исключаются. Включает граф зависимостей Windows, в том числе build/dev, поэтому перечень шире фактически включённых в EXE компонентов.
2. Если metadata недоступна (зависимости не загружены), останавливается с ошибкой: запасного перечня «весь `Cargo.lock`» больше нет.
3. Читает `launcher/package-lock.json` и локальные `node_modules`. Исключённые по `os/cpu` optional packages других платформ перечислены отдельно. Dev-фикстуры кошелька (`crates/dodged-wallet/tools/compat`) в перечень не входят: в сборке релиза они не участвуют, а их `node_modules` в чистой выгрузке нет.
4. Добавляет записи `toolchain` — код закреплённого toolchain, который линкер кладёт в EXE: стартовый код и часть CRT mingw-w64 и libunwind из LLVM. Версия записи — выпуск llvm-mingw из `tools/launcher-toolchain.json`; тексты — pinned overrides, поэтому смена toolchain требует новых закреплённых текстов (иначе запись попадёт в review).
5. Собирает `LICENSE`, `LICENCE`, `COPYING`, `NOTICE`, `COPYRIGHT`, ThirdPartyNotices и тексты в вложенных `licenses/`/`notices/`. Полный явно выделенный раздел лицензии README используется, если отдельного файла нет. Например, так распространяются `agent-base@6.0.2` и `https-proxy-agent@5.0.1`.
6. Добавляет только совпадающие по ecosystem/name/version локальные pinned overrides из [`overrides.json`](overrides.json), предварительно проверяя SHA256. Не переносит override на новую версию пакета.
7. Сохраняет файлы атомарно и в детерминированном порядке. В артефактах нет абсолютных путей компьютера, пользовательской конфигурации, credentials, runtime logs или содержимого кошелька. Тексты уведомлений сохраняют публичные copyright/author сведения upstream.

Неизвестный/отсутствующий текст не заменяется молча общим MIT boilerplate. SPDX metadata и собранные тексты не означают юридическую оценку совместимости или полноты обязательств.

## Откуда взяты недостающие тексты

Часть опубликованных пакетов не содержит standalone license file. Небольшие тексты сохранены в `overrides/`, а происхождение и SHA256 — в `overrides.json`:

| Пакет | Источник |
| --- | --- |
| `tonlib-core 0.26.11` | `ston-fi/tonlib-rs`, `LICENSE`, commit `04685e7666c5a45fe4a74fb2cb47fb80adaa5c6a`; commit взят из локального `.cargo_vcs_info.json` |
| `alloc-stdlib 0.3.0` | `dropbox/rust-alloc-no-stdlib`, `LICENSE`, commit `0a81fd6928ea3b33c8cd484aa4575d50ffb98012` из `.cargo_vcs_info.json` |
| `webview2-com 0.39.1`, `webview2-com-sys 0.39.1` | `wravery/webview2-rs`, `LICENSE`, commit `edc2caf886175ccaebe86078c9cfe1ae2a187328` из `.cargo_vcs_info.json` |
| `webview2-com-macros 0.8.1` | Тот же upstream, commit `dffa41a8a46d3f5565eefbff2de57d38d399f158` из `.cargo_vcs_info.json` |
| `@tauri-apps/cli-win32-x64-msvc 2.12.4` | Уже установленный основной пакет `@tauri-apps/cli 2.12.4`, `LICENSE-MIT` и `LICENSE-APACHE-2.0`, тот же release |
| `@rolldown/binding-win32-x64-msvc 1.2.16` | Уже установленный основной пакет `rolldown 1.2.16`, `LICENSE` и `THIRD-PARTY-LICENSE`, тот же release |
| `bitcoin_hashes 0.14.101` | Заявляет `CC0-1.0`; standalone upstream-файл отсутствует. Добавлен **стандартный текст SPDX**, исходный пропуск остаётся пунктом review |
| `selectors 0.38.0` | Заявляет `MPL-2.0`; standalone upstream-файл отсутствует. Добавлен **стандартный текст SPDX**, исходный пропуск остаётся пунктом review |
| `toolchain: mingw-w64-runtime` (llvm-mingw 20261104) | `mingw-w64/mingw-w64`, `COPYING.MinGW-w64-runtime/COPYING.MinGW-w64-runtime.txt`, commit `ee9bd87644156c41072a11ad957d1e11831a72df` — тот, из которого собран выпуск llvm-mingw (его `build-mingw-w64.sh`) |
| `toolchain: llvm-libunwind` (llvm-mingw 20261104) | `llvm/llvm-project`, `libunwind/LICENSE.TXT`, commit `392dfff97d29b59d77e5cac6d4b6ef2585fe7117` (LLVM 23.1.5, по `clang --version` выпуска) |

SPDX supplements взяты из `spdx/license-list-data` по commit `31846481de7ea17d92f2f46fad76abe58b2e9bb0`. Они не обозначаются как файлы соответствующего Rust-пакета.

Повторное получение этих небольших pinned текстов — отдельное явное maintainer-действие:

```powershell
python tools/licenses/fetch_pinned_notices.py --refresh
python tools/licenses/collect_notices.py
```

Helper получает только текстовые файлы по HTTPS, не пакеты или бинарники. При наличии ранее закреплённого SHA256 отвергает отличающийся текст. Обычный офлайн-сборщик его не вызывает. После смены версии зависимости нужно проверить новый upstream/source и обновить pin вручную.

## Проверенное состояние

10 ноября 2026 (шаг R0b, цель `x86_64-pc-windows-gnullvm`) собраны **497 Rust + 64 npm записи и 2 записи toolchain**, 391 уникальный текст; 54 записи других npm-платформ исключены. Файлы созданы в чистой выгрузке исходников, `--check` там же подтвердил воспроизводимость результата. (1 ноября 2026, цель MSVC: 339 Rust + 67 npm, 308 текстов.)

Проверены заявленные лицензии и наличие текста у основных компонентов: TON core — MIT; Argon2/ChaCha20Poly1305 и Tauri — MIT/Apache-2.0; **ed25519-dalek — BSD-3-Clause**; React/React DOM — MIT; Lucide — ISC с дополнительными уведомлениями в его LICENSE; WebView2 Rust wrappers — MIT. Уведомления оборачивающей библиотеки не подменяют условия отдельно поставляемого Microsoft WebView2 Runtime.

Review-пунктов 17 (полный список — `missingOrReviewRequired` отчёта): крейты без собственного файла лицензии, в том числе `bitcoin_hashes` и `selectors` со стандартными текстами SPDX. Это inventory из закреплённых metadata и исходных текстов, без юридической гарантии.

Не закрыто: `WebView2Loader.dll` (Microsoft, лежит в архиве крейта `webview2-com-sys`) теперь вшита в `dodged.exe` (релиз — один файл), а текста лицензии WebView2 SDK в крейте нет; запись крейта несёт только MIT-лицензию обёртки.
