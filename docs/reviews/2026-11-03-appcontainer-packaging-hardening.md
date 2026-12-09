# AppContainer/AppX граница роли net

Дата: 03.11.2026  
Срез: N5, упаковка и права роли `net`

## Реализовано

- Добавлен отдельный Cargo entry point `dodged_net_role.exe`. Он вызывает
  `dodged_net::run_net_role` напрямую и не зависит от передачи аргумента
  `--role=net` пакетом.
- `build_net_appx.ps1` по умолчанию пакует этот бинарник и сохраняет прежний
  `-LauncherExe` как переходной alias.
- `package-plan.json` теперь явно содержит entry point, ACL principal и три
  managed root:
  - `cache\downloads\packs` — `M` для частичных и проверенных паков;
  - `state` — `M` для node identity и durable состояния;
  - `library` — только `RX` для уже установленных паков.
- Все managed roots проверяются на нахождение внутри `%LOCALAPPDATA%\DODGED`;
  существующий reparse point отклоняется.
- Реальный ACL требует явный `-PackageSid`. В dry-run можно увидеть план с
  `ALL APPLICATION PACKAGES`, но широкое разрешение не применяется автоматически.
- `icacls` выдаёт только `M` cache/state и `RX` library.

## Проверка

```text
cargo check -p dodged --bin dodged_net_role --quiet    PASS
cargo build -p dodged --bin dodged_net_role --release  PASS
build_net_appx.ps1 -DryRun -ApplyAcl                         PASS
package-plan.json contains entryPoint + 3 bounded roots      PASS
build_net_appx.ps1 -ApplyAcl without -PackageSid             REJECTED
```

Dry-run создал `target/net-appx/DODGED.Net/` с manifest, dedicated role
binary и тремя package assets. Реальный подписанный MSIX, установка и запуск
с AppContainer token требуют Windows SDK, сертификат и отдельный Windows
acceptance; они этим срезом не объявляются пройденными.
