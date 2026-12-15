//! The boundaries of the application, read from its sources: who reaches the
//! keys, who signs, and which module may name which.

/// The trust boundaries, read from the sources and the manifests. A
/// failure names the boundary and the place that breaks it.
#[test]
fn trust_boundaries_hold() {
    let app = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    // Not written whole, so that this test is not a place that signs.
    let sign = ["sign", "_transfer"].concat();
    let offer = ["sign", "_change"].concat();
    // The one network: only `ton_reads::NETWORK`/`TESTNET` name it, and only
    // there the feature `testnet` of a developer's build chooses it.
    let networks = [
        ["ton_", "network("].concat(),
        ["Network::", "Testnet"].concat(),
        ["Network::", "Mainnet"].concat(),
        ["feature = \"", "testnet\""].concat(),
    ];
    let (mut dirs, mut signs) = (vec![app.join("src")], Vec::new());
    while let Some(dir) = dirs.pop() {
        for path in std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()) {
            if path.is_dir() {
                dirs.push(path);
                continue;
            } else if path.extension().is_none_or(|extension| extension != "rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            let name = path.strip_prefix(app).unwrap().display().to_string();
            let name = name.replace('\\', "/");
            for word in ["dodged_wallet", "WalletStore"] {
                assert!(
                    name.starts_with("src/core/") || !text.contains(word),
                    "Граница ключей: {name} называет {word}. Кошелёк доступен только файлам src/core/."
                );
            }
            assert!(
                name == "src/core/propose.rs" || !text.contains(&offer),
                "Граница подписи заявок: {name} называет {offer}. Заявку подписывает только src/core/propose.rs."
            );
            for word in &networks {
                assert!(
                    name == "src/ton_reads.rs" || !text.contains(word.as_str()),
                    "Одна сеть: {name} называет {word}. Сеть лаунчера задают только ton_reads::NETWORK и TESTNET."
                );
            }
            for (at, _) in text.match_indices(&sign) {
                let function = text[..at].lines().rev().find(|line| line.contains("fn "));
                signs.push(format!("{name}: {}", function.unwrap_or("").trim()));
            }
        }
    }
    assert!(
        signs.len() == 1
            && signs[0].starts_with("src/core/sign.rs: pub(crate) fn send_after_window("),
        "Граница подписи: {sign} зовётся один раз — в src/core/sign.rs, в функции send_after_window, которая сама показывает окно. Найдено: {signs:#?}"
    );
    let manifest = |name: &str| {
        let path = app.join(format!("../crates/dodged-{name}/Cargo.toml"));
        std::fs::read_to_string(path).unwrap()
    };
    assert!(
        !manifest("wallet").contains("reqwest"),
        "Граница сети: в crates/dodged-wallet/Cargo.toml появился reqwest. Крейт ключей не ходит в сеть."
    );
    // Every crate of the workspace but the key crate itself: a new one is
    // checked without being named here.
    let crates = std::fs::read_dir(app.join("../crates")).unwrap();
    let names: Vec<String> = crates
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter_map(|dir| dir.strip_prefix("dodged-").map(str::to_owned))
        .filter(|name| name != "wallet")
        .collect();
    assert!(
        names.iter().any(|n| n == "serve") && names.len() >= 8,
        "Граница ключей: в crates/ не найдены крейты: {names:?}"
    );
    for name in &names {
        for section in manifest(name.as_str()).split("\n[") {
            let header = section.lines().next().unwrap_or("");
            assert!(
                header.contains("dev-dependencies") || !section.contains("dodged-wallet"),
                "Граница ключей: crates/dodged-{name}/Cargo.toml зависит от dodged-wallet в секции [{header}. Разрешено только в dev-dependencies."
            );
        }
    }
}

/// The layers of the application, bottom-up. A file names (`crate::…`) only
/// modules of the rows above its own row here, that is, of the lower layers;
/// modules of one row do not name each other. What a lower layer needs from
/// an upper one comes down: a listener, a value put from above, a parameter.
/// A path from the crate root is written whole, `crate::module::…`: a
/// grouped import (`crate::{…}`), a glob (`crate::*`) or a name the root
/// re-exports (`crate::Name`) would hide the module from the test.
const LAYERS: [&[&str]; 12] = [
    // The registry of Windows, under the leaves that write to it.
    &["registry"],
    // Leaves.
    &[
        "authenticode",
        "autostart",
        "folder_dialog",
        "freshness",
        "links",
        "runtime",
        "startup",
        "webview_memory",
        "webview_privacy",
        "work",
    ],
    // The self-install and one-shot elevated host helpers over `links`.
    &["setup", "nvidia_profile"],
    &["tray"],
    // The release rules and their book; then the proven reads of TON.
    &["releases"],
    &["ton_reads"],
    // How releases reach the library.
    &["delivery"],
    // The showcase.
    &["catalog"],
    // Sources: their store, history, diff and flags, the page «Код».
    &["sources"],
    // The trusted core: keys, payments, the launcher's own updates.
    &["core"],
    // What the pages do.
    &[
        "games",
        "income",
        "preferences_commands",
        "publish",
        "rate",
        "servers",
    ],
    // The one place where the modules meet.
    &["main"],
];

/// Reads the sources outside the test files. A failure names the file and
/// what it wrote after `crate::`: not a module, or a module of its own or an
/// upper layer.
#[test]
fn layers_hold() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut dirs = vec![src.clone()];
    while let Some(dir) = dirs.pop() {
        for path in std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()) {
            let name = path.strip_prefix(&src).unwrap().display().to_string();
            let name = name.replace('\\', "/");
            let last = name.rsplit('/').next().unwrap();
            // Tests and their fixtures are not layered.
            if matches!(last, "tests" | "tests.rs" | "testnet") {
                continue;
            } else if path.is_dir() {
                dirs.push(path);
                continue;
            } else if !name.ends_with(".rs") {
                continue;
            }
            let module = name.split('/').next().unwrap().trim_end_matches(".rs");
            let Some(row) = LAYERS.iter().position(|row| row.contains(&module)) else {
                panic!("Слои: модуль {module} ({name}) не записан в LAYERS.");
            };
            let text = std::fs::read_to_string(&path).unwrap();
            for (at, _) in text.match_indices("crate::") {
                let named = &text[at + "crate::".len()..];
                let end = named.find(|c: char| !c.is_ascii_alphanumeric() && c != '_');
                let named = &named[..end.unwrap_or(named.len())];
                let Some(below) = LAYERS.iter().position(|row| row.contains(&named)) else {
                    panic!("Слои: {name} пишет «crate::{named}…», а после crate:: должно стоять имя модуля из LAYERS. Вне тестов путь пишется целиком, crate::модуль::…: сгруппированный импорт crate::{{…}}, crate::* и имя, ввезённое в корень крейта, прячут модуль от этого теста.");
                };
                assert!(
                    named == module || below < row,
                    "Слои: {name} (модуль {module}) называет crate::{named} — модуль своего или верхнего слоя. Называть можно только нижние слои (строки LAYERS выше строки модуля); связь вверх — слушатель, значение, положенное сверху, или параметр."
                );
            }
        }
    }
}
