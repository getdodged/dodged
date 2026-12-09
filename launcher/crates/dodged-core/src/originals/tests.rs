//! Tests of original inputs: the KeyValues reader, Steam discovery, exact
//! validation of a manual root, cancellation, fingerprints and pinned inputs.

use super::keyvalues::{
    object, parse_keyvalues, text_value, MAX_METADATA_BYTES, MAX_METADATA_DEPTH,
    MAX_METADATA_STRING, MAX_METADATA_TOKENS,
};
use super::*;
use crate::tests::junction;
use dodged_package::{AssetVariant, Discovery, PackageFile, Product};
use std::io::Write;

fn requirement() -> AssetSource {
    AssetSource {
        id: "orig".into(),
        product: Product::Steam { app_id: 480 },
        discovery: None,
        variants: vec![AssetVariant {
            id: "supported".into(),
            files: vec![required("Addons/world.pbo", b"original world")],
        }],
    }
}

fn required(path: &str, bytes: &[u8]) -> PackageFile {
    PackageFile {
        path: path.into(),
        size: bytes.len() as u64,
        blake3: *blake3::hash(bytes).as_bytes(),
    }
}

fn write(path: &Path, bytes: impl AsRef<[u8]>) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn fixture_source(root: &Path) {
    write(&root.join("Addons/world.pbo"), b"original world");
}

fn quoted(path: &Path) -> String {
    path.to_str()
        .unwrap()
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
}

fn manifest(library: &Path, app: u32, declared: u32, directory: &str) {
    write(&library.join(format!("steamapps/appmanifest_{app}.acf")), format!(
            "// local hint\n\"AppState\" {{ \"appid\" \"{declared}\" \"installdir\" \"{directory}\" \"buildid\" \"12345\" }}"
        ));
}

#[test]
fn keyvalues_supports_steam_escapes_comments_and_literal_braces() {
    let parsed = parse_keyvalues(
        r#"
            // Steam comments may contain { } "
            "libraryfolders" {
                "0" { "path" "C:\\Program Files (x86)\\Steam" "apps" { "480" "123" } }
                "1" "D:\\Игры\\Steam Library"
                "annotation" "// braces { } and \"quotes\" stay text"
            }
        "#,
    )
    .unwrap();
    let folders = object(&parsed, "libraryfolders").unwrap();
    assert_eq!(
        text_value(object(folders, "0").unwrap(), "path"),
        Some(r"C:\Program Files (x86)\Steam")
    );
    assert_eq!(text_value(folders, "1"), Some(r"D:\Игры\Steam Library"));
    assert_eq!(
        text_value(folders, "annotation"),
        Some("// braces { } and \"quotes\" stay text")
    );
    let parsed = parse_keyvalues("AppState { appid 480 installdir Orig }").unwrap();
    assert_eq!(
        text_value(object(&parsed, "APPSTATE").unwrap(), "appid"),
        Some("480")
    );
}

#[test]
fn keyvalues_rejects_malformed_ambiguous_and_unbounded_metadata() {
    for malformed in [
        "\"AppState\" {",
        "\"AppState\" { \"appid\" }",
        "\"AppState\" { } }",
        "\"AppState\" { \"appid\" \"1\" \"AppID\" \"2\" }",
        "\"unterminated",
        "#include \"other.vdf\"",
        "\"a\" \"\0\"",
        "\"a\" \"{\" \"b\"",
    ] {
        assert!(
            parse_keyvalues(malformed).is_err(),
            "accepted {malformed:?}"
        );
    }
    assert!(parse_keyvalues(&format!(
        "\"a\" \"{}\"",
        "x".repeat(MAX_METADATA_STRING + 1)
    ))
    .is_err());
    assert!(parse_keyvalues(&format!(
        "{} {}",
        "x {".repeat(MAX_METADATA_DEPTH + 1),
        "}".repeat(MAX_METADATA_DEPTH + 1)
    ))
    .is_err());
    assert!(parse_keyvalues(&" ".repeat(MAX_METADATA_BYTES as usize + 1)).is_err());
    // A bare sequence can fit the byte limit and still exceed the token limit.
    let tokens = (0..=MAX_METADATA_TOKENS / 2)
        .map(|i| format!("{i} x "))
        .collect::<String>();
    assert!(parse_keyvalues(&tokens).is_err());
}

#[test]
fn discovers_later_library_after_stale_entry_and_deduplicates_roots() {
    let temp = tempfile::tempdir().unwrap();
    let steam = temp.path().join("Steam original");
    let stale = temp.path().join("Stale library");
    let live = temp.path().join("Игры Steam library");
    let live_root = live.join("steamapps/common/Orig Лицензия");
    fixture_source(&live_root);
    manifest(&steam, 480, 480, "Removed game");
    manifest(&stale, 480, 480, "Also removed");
    manifest(&live, 480, 480, "Orig Лицензия");
    write(&steam.join("steamapps/libraryfolders.vdf"), format!(
            "\"libraryfolders\" {{ \"0\" {{ \"path\" \"{}\" }} \"1\" \"{}\" \"2\" {{ \"path\" \"{}\" }} }}",
            quoted(&stale), quoted(&live), quoted(&live),
        ));
    let candidates = discover_source_in(&requirement(), &[steam.clone(), live]).unwrap();
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].root, fs::canonicalize(live_root).unwrap());
    assert_eq!(candidates[0].build_id.as_deref(), Some("12345"));
    assert!(validate_source(&requirement(), &candidates[0].root).is_ok());
}

#[cfg(any(unix, windows))]
#[test]
fn discovery_resolves_linked_steam_libraries_and_installations() {
    let temp = tempfile::tempdir().unwrap();
    let steam = temp.path().join("Steam");
    let steam_alias = temp.path().join("Steam alias");
    fs::create_dir_all(&steam).unwrap();
    junction(&steam_alias, &steam);
    let library = temp.path().join("Library");
    let library_alias = temp.path().join("Library alias");
    let apps = temp.path().join("Moved steamapps");
    let original = temp.path().join("Original game");
    fixture_source(&original);
    fs::create_dir_all(apps.join("common")).unwrap();
    fs::create_dir_all(apps.join("workshop/content/480")).unwrap();
    fs::create_dir_all(&library).unwrap();
    junction(&library_alias, &library);
    junction(&library.join("steamapps"), &apps);
    junction(&apps.join("common/Orig"), &original);
    junction(&apps.join("workshop/content/480/1000000001"), &original);
    manifest(&library, 480, 480, "Orig");
    write(
        &steam.join("steamapps/libraryfolders.vdf"),
        format!(
            "\"libraryfolders\" {{ \"0\" {{ \"path\" \"{}\" }} }}",
            quoted(&library_alias)
        ),
    );

    let mut source = requirement();
    for product in [
        Product::Steam { app_id: 480 },
        Product::SteamWorkshop {
            app_id: 480,
            item_id: "1000000001".into(),
        },
    ] {
        source.product = product;
        let candidates = discover_source_in(&source, &[steam_alias.clone()]).unwrap();
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].root, fs::canonicalize(&original).unwrap());
        assert!(validate_source(&source, &candidates[0].root).is_ok());
    }
}

#[test]
fn discovery_rejects_wrong_appid_traversal_and_malformed_manifest() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("steamapps/common/Orig");
    fixture_source(&root);
    for (declared, directory) in [
        (1, "Orig"),
        (480, "../Orig"),
        (480, "/Orig"),
        (480, "C:/Orig"),
        (480, "Orig:stream"),
    ] {
        manifest(temp.path(), 480, declared, directory);
        assert!(discover_source_in(&requirement(), &[temp.path().into()])
            .unwrap()
            .is_empty());
    }
    write(
        &temp.path().join("steamapps/appmanifest_480.acf"),
        b"\"AppState\" { \"appid\" \"480\"",
    );
    assert!(discover_source_in(&requirement(), &[temp.path().into()])
        .unwrap()
        .is_empty());
    // A damaged libraryfolders file cannot hide the root library itself.
    write(
        &temp.path().join("steamapps/libraryfolders.vdf"),
        b"damaged",
    );
    manifest(temp.path(), 480, 480, "Orig");
    assert_eq!(
        discover_source_in(&requirement(), &[temp.path().into()])
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn discovery_uses_install_appid_only_as_a_locator_and_workshop_item_identity() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("steamapps/common/Orig");
    fixture_source(&root);
    manifest(temp.path(), 480, 480, "Orig");
    let mut dlc = requirement();
    dlc.id = "dlc".into();
    dlc.product = Product::Steam { app_id: 1024020 };
    dlc.discovery = Some(Discovery {
        install_app_id: 480,
    });
    let candidates = discover_source_in(&dlc, &[temp.path().into()]).unwrap();
    assert_eq!(candidates.len(), 1);
    assert_eq!(
        validate_source(&dlc, &candidates[0].root)
            .unwrap()
            .binding
            .product_key,
        "steam:1024020"
    );
    let mut workshop = requirement();
    workshop.product = Product::SteamWorkshop {
        app_id: 480,
        item_id: "1559212036".into(),
    };
    let item = temp
        .path()
        .join("steamapps/workshop/content/480/1559212036");
    fixture_source(&item);
    let candidates = discover_source_in(&workshop, &[temp.path().into()]).unwrap();
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].root, fs::canonicalize(item).unwrap());
    assert_eq!(
        validate_source(&workshop, &candidates[0].root)
            .unwrap()
            .binding
            .product_key,
        "steam-workshop:480:1559212036"
    );
}

#[test]
fn manual_root_selects_exact_supported_variant_and_returns_verified_bytes_at_zero() {
    let temp = tempfile::tempdir().unwrap();
    fixture_source(temp.path());
    let mut source = requirement();
    let mut unsupported = source.variants[0].clone();
    unsupported.id = "older".into();
    unsupported.files[0] = required("Addons/world.pbo", b"outdated world"); // same size
    source.variants.insert(0, unsupported);
    let mut validated = validate_source(&source, temp.path()).unwrap();
    assert_eq!(validated.binding.variant, "supported");
    assert_eq!(validated.inputs.len(), 1);
    assert_eq!(validated.inputs[0].path, "Addons/world.pbo");
    let mut bytes = Vec::new();
    validated.inputs[0].file.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, b"original world");
    assert!(validated.inputs[0].file.write_all(b"tamper").is_err());
    assert_eq!(validated.binding.fingerprint.len(), 64);
    assert_eq!(
        fs::read(temp.path().join("Addons/world.pbo")).unwrap(),
        b"original world"
    );
    assert!(!fs::metadata(temp.path().join("Addons/world.pbo"))
        .unwrap()
        .permissions()
        .readonly());
}

#[test]
fn manual_root_needs_every_declared_file_and_exact_size_hash() {
    let temp = tempfile::tempdir().unwrap();
    fixture_source(temp.path());
    let mut source = requirement();
    source.variants[0]
        .files
        .push(required("missing.pbo", b"missing"));
    assert!(validate_source(&source, temp.path())
        .unwrap_err()
        .to_string()
        .contains("missing.pbo"));
    let source = requirement();
    write(&temp.path().join("Addons/world.pbo"), b"truncated");
    assert!(validate_source(&source, temp.path()).is_err());
    write(&temp.path().join("Addons/world.pbo"), b"outdated world");
    assert!(validate_source(&source, temp.path()).is_err());
    assert!(validate_source(&source, Path::new("relative")).is_err());
    fixture_source(temp.path());
    assert!(validate_source(&source, &temp.path().join("Addons/..")).is_err());
}

#[test]
fn cancellation_stops_before_open_and_hash_then_releases_original_pins() {
    let temp = tempfile::tempdir().unwrap();
    fixture_source(temp.path());
    let source = requirement();
    let cancel = AtomicBool::new(true);
    let error =
        validate_source_with_cancel(&source, &temp.path().join("missing"), &cancel).unwrap_err();
    assert!(error.to_string().contains("cancelled"));
    let mut directories = DirectoryPins::root(temp.path()).unwrap();
    let mut input = open_input(temp.path(), "Addons/world.pbo", &mut directories).unwrap();
    let expected = &source.variants[0].files[0];
    assert!(input
        .matches(expected.size, &expected.blake3, Some(&cancel))
        .is_err());
    assert!(input.hash.is_none());
    cancel.store(false, Ordering::Release);
    input
        .matches(expected.size, &expected.blake3, Some(&cancel))
        .unwrap();
    assert_eq!(input.file.stream_position().unwrap(), 0);
    drop(input);
    drop(directories);
    let binding = validate_source_with_cancel(&source, temp.path(), &cancel)
        .unwrap()
        .binding;
    cancel.store(true, Ordering::Release);
    assert!(reopen_source_with_cancel(&source, &binding, &cancel)
        .unwrap_err()
        .to_string()
        .contains("cancelled"));
    // No partial validation has left a file lock behind.
    OpenOptions::new()
        .write(true)
        .open(temp.path().join("Addons/world.pbo"))
        .unwrap();
}

#[test]
fn rejects_manifest_path_escape_before_opening_any_original() {
    let temp = tempfile::tempdir().unwrap();
    fixture_source(temp.path());
    for escape in [
        "../world.pbo",
        "C:/world.pbo",
        "Addons\\world.pbo",
        "Addons/world.pbo:other",
    ] {
        let mut source = requirement();
        source.variants[0].files[0].path = escape.into();
        assert!(validate_source(&source, temp.path()).is_err());
    }
}

#[test]
fn content_identity_ignores_local_root_but_reopen_rechecks_bytes_and_product() {
    let temp = tempfile::tempdir().unwrap();
    let first = temp.path().join("first");
    let second = temp.path().join("Другая папка");
    fixture_source(&first);
    fixture_source(&second);
    let source = requirement();
    let binding = validate_source(&source, &first).unwrap().binding;
    let another = validate_source(&source, &second).unwrap().binding;
    assert_eq!(binding.fingerprint, another.fingerprint);
    assert_ne!(binding.root, another.root);
    assert!(reopen_source(&source, &binding).is_ok());
    let mut moved = binding.clone();
    moved.root = second;
    assert!(reopen_source(&source, &moved).is_ok());
    write(&first.join("Addons/world.pbo"), b"outdated world");
    assert!(reopen_source(&source, &binding).is_err());
    let mut updated_source = source.clone();
    updated_source.variants[0].files[0] = required("Addons/world.pbo", b"outdated world");
    assert!(reopen_source(&updated_source, &binding).is_err());
    let mut wrong = source.clone();
    wrong.product = Product::Steam { app_id: 1 };
    assert!(reopen_source(&wrong, &moved).is_err());
    let mut wrong = source;
    wrong.id = "different".into();
    assert!(reopen_source(&wrong, &moved).is_err());
    let encoded = serde_json::to_string(&moved).unwrap();
    assert_eq!(
        serde_json::from_str::<SourceBinding>(&encoded).unwrap(),
        moved
    );
}

#[test]
fn fingerprint_is_order_independent_and_binds_product_and_relative_file_path() {
    let temp = tempfile::tempdir().unwrap();
    fixture_source(temp.path());
    write(&temp.path().join("data.bin"), b"data");
    let mut source = requirement();
    source.variants[0].files.push(required("data.bin", b"data"));
    let fingerprint = validate_source(&source, temp.path())
        .unwrap()
        .binding
        .fingerprint;
    source.variants[0].files.reverse();
    assert_eq!(
        validate_source(&source, temp.path())
            .unwrap()
            .binding
            .fingerprint,
        fingerprint
    );
    source.product = Product::Steam { app_id: 1 };
    assert_ne!(
        validate_source(&source, temp.path())
            .unwrap()
            .binding
            .fingerprint,
        fingerprint
    );
}

#[test]
fn windows_inputs_deny_write_delete_and_parent_rename_until_released() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("original");
    fixture_source(&root);
    let original = root.join("Addons/world.pbo");
    let renamed = root.join("Addons/renamed.pbo");
    let alias = temp.path().join("alias.pbo");
    fs::hard_link(&original, &alias).unwrap();
    let validated = validate_source(&requirement(), &root).unwrap();
    assert!(OpenOptions::new().write(true).open(&original).is_err());
    assert!(fs::rename(&original, &renamed).is_err());
    assert!(fs::remove_file(&original).is_err());
    assert!(fs::rename(root.join("Addons"), root.join("Moved")).is_err());
    assert!(fs::rename(&root, temp.path().join("moved-root")).is_err());
    // Data files may already have a hard link, but sharing applies to every
    // alias of the same pinned file; no separate ownership/ACL is assumed.
    assert!(OpenOptions::new().write(true).open(&alias).is_err());
    drop(validated);
    fs::rename(&original, &renamed).unwrap();
    OpenOptions::new().write(true).open(&renamed).unwrap();
    fs::rename(root.join("Addons"), root.join("Moved")).unwrap();
}

#[test]
fn windows_rejects_unc_and_device_roots_without_accessing_them() {
    for root in [
        r"\\server\share\game",
        r"\\?\UNC\server\share\game",
        r"\\.\C:\game",
    ] {
        assert!(validate_local_root(Path::new(root)).is_err());
    }
    assert!(validate_local_root(Path::new(r"D:\Игры\Orig")).is_ok());
    assert!(validate_local_root(Path::new(r"\\?\D:\Игры\Orig")).is_ok());
}

#[test]
fn rejects_linked_source_roots() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("original");
    fixture_source(&root);
    let linked_root = temp.path().join("linked-root");
    junction(&linked_root, &root);
    assert!(validate_source(&requirement(), &linked_root).is_err());
    let resolved_root = resolve_source_root(&linked_root).unwrap();
    assert!(validate_source(&requirement(), &resolved_root).is_ok());
}

/// A file of the original that is a symbolic link is refused. A link to a
/// file needs Developer Mode or the symlink privilege on Windows: without
/// it the skip is said on stderr.
#[test]
fn rejects_linked_source_inputs() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("original");
    fixture_source(&root);
    let alternate = temp.path().join("alternate.pbo");
    write(&alternate, b"original world");
    let world = root.join("Addons/world.pbo");
    fs::remove_file(&world).unwrap();
    if let Err(error) = std::os::windows::fs::symlink_file(&alternate, &world) {
        assert_eq!(error.raw_os_error(), Some(1314), "create symlink fixture: {error}");
        eprintln!("пропуск: ссылка на файл оригинала — {error}");
        return;
    }
    assert!(validate_source(&requirement(), &root).is_err());
}
