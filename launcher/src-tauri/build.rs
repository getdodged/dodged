/// `WebView2Loader.dll` of the locked `webview2-com-sys` crate into `OUT_DIR`:
/// `runtime.rs` embeds it in the EXE, so the release is one file. The crate
/// is found by `cargo metadata` over the lock file (no path of the machine,
/// no second copy of the DLL in the sources); a target that has no such DLL
/// gets an empty file.
fn embed_webview_loader() {
    use std::{env, path::PathBuf, process::Command};
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR")).join("WebView2Loader.dll");
    let arch = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("x86_64") => Some("x64"),
        Ok("x86") => Some("x86"),
        Ok("aarch64") => Some("arm64"),
        _ => None,
    };
    let bytes = match arch {
        Some(arch) if env::var_os("CARGO_CFG_WINDOWS").is_some() => {
            let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("manifest"));
            let cargo = env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
            let listing = Command::new(cargo)
                .args(["metadata", "--format-version=1", "--locked", "--offline"])
                // Only the packages of this target: the sources of the others
                // are not downloaded for an offline build.
                .args(["--filter-platform", &env::var("TARGET").expect("TARGET")])
                .arg("--manifest-path")
                .arg(manifest.join("Cargo.toml"))
                .output()
                .expect("cargo metadata did not start");
            assert!(
                listing.status.success(),
                "cargo metadata: {}",
                String::from_utf8_lossy(&listing.stderr)
            );
            let listing: serde_json::Value =
                serde_json::from_slice(&listing.stdout).expect("cargo metadata is JSON");
            let crate_manifest = listing["packages"]
                .as_array()
                .and_then(|packages| {
                    packages
                        .iter()
                        .find(|package| package["name"] == "webview2-com-sys")
                })
                .and_then(|package| package["manifest_path"].as_str())
                .expect("webview2-com-sys is not in the lock file");
            let dll = PathBuf::from(crate_manifest)
                .with_file_name(arch)
                .join("WebView2Loader.dll");
            println!("cargo:rerun-if-changed={}", dll.display());
            std::fs::read(&dll).unwrap_or_else(|error| panic!("{}: {error}", dll.display()))
        }
        _ => Vec::new(),
    };
    std::fs::write(out, bytes).expect("write WebView2Loader.dll to OUT_DIR");
    println!("cargo:rerun-if-changed=../Cargo.lock");
}

/// SHA-256 of the Evergreen Bootstrapper of the WebView2 Runtime that
/// `runtime.rs` embeds, as Microsoft publishes it (1.3.315.17, signed by
/// Microsoft Corporation): the one pin of the file in the build; another
/// file stops it. The export of the sources pins the same number
/// (`KNOWN_PE` of tools/export_launcher_source.py; a test holds the two
/// equal).
const WEBVIEW_SETUP_SHA256: &str =
    "cf2f2445fef0c5c14e372045f84998771eeb8bb01d59be4afd00692fa160082e";

fn check_webview_setup() {
    use sha2::Digest;
    let path = "assets/MicrosoftEdgeWebview2Setup.exe";
    println!("cargo:rerun-if-changed={path}");
    let bytes = std::fs::read(path).unwrap_or_else(|error| panic!("{path}: {error}"));
    let found = format!("{:x}", sha2::Sha256::digest(&bytes));
    assert_eq!(
        found, WEBVIEW_SETUP_SHA256,
        "{path} is not the pinned setup of Microsoft"
    );
}

fn main() {
    embed_webview_loader();
    check_webview_setup();
    let commands = tauri_build::AppManifest::new().commands(&[
        "app_status",
        "app_open_folder",
        "app_open_explorer",
        "app_open_buy_ton",
        "app_promo_seen",
        "set_referral",
        "set_own_referral_code",
        "autostart_status",
        "set_autostart",
        "link_take",
        "wallet_status",
        "wallet_create",
        "wallet_import",
        "wallet_paste_phrase",
        "wallet_export",
        "wallet_begin_backup",
        "wallet_confirm_backup",
        "wallet_balance",
        "wallet_open_profile",
        "set_profile",
        "preferences_status",
        "set_game_favorite",
        "set_game_mark",
        "set_network_limits",
        "set_dht_nodes",
        "set_relays",
        "preferences_libraries",
        "preferences_add_library",
        "preferences_remove_library",
        "set_install_library",
        "sharing_status",
        "set_sharing_enabled",
        "set_launcher_auto_update",
        "game_status",
        "game_check_update",
        "game_download",
        "game_update",
        "game_find_sources",
        "game_choose_source",
        "game_choose_dep_folder",
        "game_clear_dep_folder",
        "game_prepare",
        "game_cancel_prepare",
        "game_launch",
        "game_stop",
        "game_uninstall",
        "game_license",
        "game_buy",
        "game_vote",
        "game_pause_download",
        "download_cancel",
        "release_status",
        "release_choose",
        "release_guardian_link",
        "catalog_status",
        "catalog_refresh",
        "catalog_more",
        "catalog_count_seeders",
        "catalog_subscribe",
        "catalog_unsubscribe",
        "catalog_image",
        "catalog_open_page",
        "catalog_linked",
        "sources_tree",
        "sources_file",
        "sources_save",
        "sources_folder",
        "sources_changes",
        "sources_pull",
        "sources_history",
        "sources_diff",
        "sources_file_history",
        "change_propose",
        "change_withdraw",
        "change_status",
        "change_offers",
        "change_offer",
        "change_accept",
        "change_mark",
        "thank",
        "support_status",
        "rate_status",
        "support_pay",
        "servers_query",
        "payment_status",
        "payment_income",
        "set_seeder_wallet",
        "launcher_update_status",
        "launcher_versions",
        "launcher_history",
        "launcher_refresh",
        "launcher_install",
        "launcher_restart",
        "launcher_rollback",
        "launcher_diff",
        "launcher_compare_build",
        "launcher_check_file",
        "publish_drafts",
        "publish_choose",
        "publish_source",
        "publish_pack",
        "publish_register",
        "publish_bind",
        "publish_release",
        "publish_reuse_previous",
        "publish_forget",
        "publish_image",
        "publish_image_data",
        "publish_records",
        "publish_deposit",
        "publish_record_status",
        "publish_record_change",
        "publish_collection_status",
        "publish_collection",
        "publish_board_place",
    ]);
    // The manifest of the EXE: `asInvoker` (policy §9: no UAC), Windows 10/11.
    println!("cargo:rerun-if-changed=windows-app-manifest.xml");
    let windows = tauri_build::WindowsAttributes::new()
        .app_manifest(include_str!("windows-app-manifest.xml"));
    let attributes = tauri_build::Attributes::new()
        .app_manifest(commands)
        .windows_attributes(windows);
    tauri_build::try_build(attributes)
        .expect("DODGED build configuration is invalid");
}
