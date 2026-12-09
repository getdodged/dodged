//! Journal regressions for local source binding and managed activation.
use super::*;

fn identity() -> GameIdentity {
    GameIdentity {
        network: "ton-testnet".into(),
        store_root: format!("0:{}", "a".repeat(64)),
        game_sale: format!("0:{}", g(7)),
    }
}

fn binding(root: &Path, variant: &str) -> SourceBinding {
    SourceBinding {
        source_id: "orig".into(),
        product_key: "steam:480".into(),
        root: root.to_path_buf(),
        variant: variant.into(),
        fingerprint: blake3::hash(variant.as_bytes()).to_hex().to_string(),
    }
}

fn payload(library: &mut PackLibrary, game: GameKey, bytes: &[u8]) -> Result<PackHash> {
    let hash = *blake3::hash(bytes).as_bytes();
    fs::write(library.pack_path(&hash), bytes)?;
    library.set_packs(game, vec![(hash, bytes.len() as u64)])?;
    Ok(hash)
}

#[test]
fn unbinding_stale_candidate_original_keeps_the_active_release_usable() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let paths = Paths::for_test(temp.path());
    let mut library = PackLibrary::open(&paths)?;
    library.bind_identity(g(7), identity())?;
    library.start_release(g(7), [1; 32], 1)?;
    payload(&mut library, g(7), b"active payload")?;
    library.bind_source(
        g(7),
        [1; 32],
        binding(&temp.path().join("original"), "supported"),
    )?;
    library.mark_prepared(g(7), [1; 32], "1".repeat(64))?;
    library.start_release(g(7), [2; 32], 2)?;
    payload(&mut library, g(7), b"candidate payload")?;
    assert!(library.unbind_source(g(7), [1; 32], "orig").is_err());
    library.unbind_source(g(7), [2; 32], "orig")?;
    assert!(library.bindings(g(7), false).is_empty());
    assert_eq!(library.bindings(g(7), true).len(), 1);
    assert!(library.releases()[&g(7)].installed);
    drop(library);
    let library = PackLibrary::open(&paths)?;
    assert!(library.bindings(g(7), false).is_empty());
    assert_eq!(library.bindings(g(7), true).len(), 1);
    Ok(())
}

#[test]
fn downloaded_managed_release_stays_uninstalled_across_restart_until_prepared() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let paths = Paths::for_test(temp.path());
    let mut library = PackLibrary::open(&paths)?;
    library.bind_identity(g(7), identity())?;
    library.start_release(g(7), [1; 32], 1)?;
    payload(&mut library, g(7), b"own payload")?;
    assert!(library.missing_packs(g(7)).is_empty());
    assert!(!library.releases()[&g(7)].installed);
    library.commit_update(g(7))?;
    assert!(!library.releases()[&g(7)].installed);
    drop(library);
    let mut library = PackLibrary::open(&paths)?;
    assert!(!library.releases()[&g(7)].installed);
    library.mark_prepared(g(7), [1; 32], "1".repeat(64))?;
    library.commit_update(g(7))?;
    assert!(library.releases()[&g(7)].installed);
    drop(library);
    assert!(PackLibrary::open(&paths)?.releases()[&g(7)].installed);
    Ok(())
}

#[test]
fn pending_release_binding_does_not_replace_the_active_installation() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let paths = Paths::for_test(temp.path());
    let mut library = PackLibrary::open(&paths)?;
    library.bind_identity(g(7), identity())?;
    library.start_release(g(7), [1; 32], 1)?;
    payload(&mut library, g(7), b"old payload")?;
    let old = binding(&temp.path().join("old original"), "old");
    library.bind_source(g(7), [1; 32], old.clone())?;
    library.mark_prepared(g(7), [1; 32], "1".repeat(64))?;
    library.commit_update(g(7))?;
    library.start_release(g(7), [2; 32], 2)?;
    payload(&mut library, g(7), b"new payload")?;
    let new = binding(&temp.path().join("new original"), "new");
    library.bind_source(g(7), [2; 32], new.clone())?;
    assert_eq!(library.bindings(g(7), true).get("orig"), Some(&old));
    assert_eq!(library.bindings(g(7), false).get("orig"), Some(&new));
    library.commit_update(g(7))?;
    assert_eq!(library.releases()[&g(7)].manifest, [1; 32]);
    assert!(library.releases()[&g(7)].installed);
    drop(library);
    let mut library = PackLibrary::open(&paths)?;
    assert_eq!(library.bindings(g(7), true).get("orig"), Some(&old));
    assert_eq!(library.bindings(g(7), false).get("orig"), Some(&new));
    library.mark_prepared(g(7), [2; 32], "2".repeat(64))?;
    library.commit_update(g(7))?;
    assert_eq!(library.releases()[&g(7)].manifest, [2; 32]);
    assert_eq!(library.bindings(g(7), true).get("orig"), Some(&new));
    assert!(library.updates().is_empty());
    Ok(())
}

#[test]
fn stale_source_picker_and_preparation_cannot_commit_to_a_new_manifest() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut library = PackLibrary::open(&Paths::for_test(temp.path()))?;
    library.bind_identity(g(7), identity())?;
    library.start_release(g(7), [1; 32], 1)?;
    library.start_release(g(7), [2; 32], 2)?;
    payload(&mut library, g(7), b"new payload")?;
    let current = binding(&temp.path().join("current"), "current");
    library.bind_source(g(7), [2; 32], current.clone())?;
    let persisted = fs::read(&library.journal_path)?;
    assert!(library
        .bind_source(g(7), [1; 32], binding(&temp.path().join("stale"), "stale"))
        .is_err());
    assert!(library
        .mark_prepared(g(7), [1; 32], "1".repeat(64))
        .is_err());
    assert_eq!(library.bindings(g(7), false).get("orig"), Some(&current));
    assert!(library.chain(g(7)).unwrap().preparation.is_none());
    assert_eq!(fs::read(&library.journal_path)?, persisted);
    Ok(())
}

#[test]
fn failed_local_binding_and_preparation_writes_do_not_change_memory_or_restart_state() -> Result<()>
{
    let temp = tempfile::tempdir()?;
    let paths = Paths::for_test(temp.path());
    let mut library = PackLibrary::open(&paths)?;
    library.bind_identity(g(7), identity())?;
    library.start_release(g(7), [1; 32], 1)?;
    payload(&mut library, g(7), b"payload")?;
    let old = binding(&temp.path().join("old"), "old");
    library.bind_source(g(7), [1; 32], old.clone())?;
    let journal_path = library.journal_path.clone();
    let persisted = fs::read(&journal_path)?;
    let blocked = temp.path().join("file-not-directory");
    fs::write(&blocked, b"fixture")?;
    library.journal_path = blocked.join("journal.json");
    assert!(library
        .bind_source(g(7), [1; 32], binding(&temp.path().join("new"), "new"))
        .is_err());
    assert!(library
        .mark_prepared(g(7), [1; 32], "1".repeat(64))
        .is_err());
    assert_eq!(library.bindings(g(7), false).get("orig"), Some(&old));
    assert!(library.chain(g(7)).unwrap().preparation.is_none());
    assert!(!library.releases()[&g(7)].installed);
    assert_eq!(fs::read(&journal_path)?, persisted);
    drop(library);
    let library = PackLibrary::open(&paths)?;
    assert_eq!(library.bindings(g(7), false).get("orig"), Some(&old));
    assert!(!library.releases()[&g(7)].installed);
    Ok(())
}

#[test]
fn game_id_cannot_be_reused_under_a_different_authority_without_removal() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let paths = Paths::for_test(temp.path());
    let mut library = PackLibrary::open(&paths)?;
    let original = identity();
    library.bind_identity(g(7), original.clone())?;
    library.start_release(g(7), [1; 32], 1)?;
    let persisted = fs::read(&library.journal_path)?;
    let mut identities = vec![original.clone(); 3];
    identities[0].network = "ton-mainnet".into();
    identities[1].store_root = format!("0:{}", "c".repeat(64));
    identities[2].game_sale = format!("0:{}", "d".repeat(64));
    for other in &identities {
        assert!(library.bind_identity(g(7), other.clone()).is_err());
        assert_eq!(library.identity(g(7)), Some(&original));
    }
    assert_eq!(fs::read(&library.journal_path)?, persisted);
    drop(library);
    let mut library = PackLibrary::open(&paths)?;
    assert!(library.bind_identity(g(7), identities[0].clone()).is_err());
    library.remove_release(g(7))?;
    library.bind_identity(g(7), identities.remove(0))?;
    Ok(())
}

#[test]
fn changed_payload_plan_invalidates_preparation_but_same_plan_can_resume() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut library = PackLibrary::open(&Paths::for_test(temp.path()))?;
    library.bind_identity(g(7), identity())?;
    library.start_release(g(7), [1; 32], 1)?;
    let first = payload(&mut library, g(7), b"first")?;
    library.mark_prepared(g(7), [1; 32], "1".repeat(64))?;
    library.set_packs(g(7), vec![(first, 5)])?;
    assert!(library.chain(g(7)).unwrap().preparation.is_some());
    payload(&mut library, g(7), b"second")?;
    assert!(library.chain(g(7)).unwrap().preparation.is_none());
    assert!(!library.releases()[&g(7)].installed);
    Ok(())
}

#[test]
fn moving_the_same_original_bytes_preserves_prepared_data_across_restart() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let paths = Paths::for_test(temp.path());
    let mut library = PackLibrary::open(&paths)?;
    library.bind_identity(g(7), identity())?;
    library.start_release(g(7), [1; 32], 1)?;
    payload(&mut library, g(7), b"payload")?;
    let old = binding(&temp.path().join("first installation"), "supported");
    library.bind_source(g(7), [1; 32], old.clone())?;
    let key = "1".repeat(64);
    library.mark_prepared(g(7), [1; 32], key.clone())?;
    let mut moved = old;
    moved.root = temp.path().join("moved installation");
    library.bind_source(g(7), [1; 32], moved.clone())?;
    assert_eq!(
        library.chain(g(7)).unwrap().preparation.as_ref(),
        Some(&key)
    );
    assert!(library.releases()[&g(7)].installed);
    drop(library);
    let library = PackLibrary::open(&paths)?;
    assert_eq!(
        library.chain(g(7)).unwrap().preparation.as_ref(),
        Some(&key)
    );
    assert_eq!(library.bindings(g(7), true).get("orig"), Some(&moved));
    assert!(library.releases()[&g(7)].installed);
    Ok(())
}

#[test]
fn changed_original_fingerprint_or_variant_invalidates_prepared_data() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let paths = Paths::for_test(temp.path());
    let mut library = PackLibrary::open(&paths)?;
    library.bind_identity(g(7), identity())?;
    library.start_release(g(7), [1; 32], 1)?;
    payload(&mut library, g(7), b"payload")?;
    let mut current = binding(&temp.path().join("original"), "supported");
    library.bind_source(g(7), [1; 32], current.clone())?;
    library.mark_prepared(g(7), [1; 32], "1".repeat(64))?;
    current.fingerprint = "2".repeat(64);
    library.bind_source(g(7), [1; 32], current.clone())?;
    assert!(library.chain(g(7)).unwrap().preparation.is_none());
    assert!(!library.releases()[&g(7)].installed);
    library.mark_prepared(g(7), [1; 32], "3".repeat(64))?;
    current.variant = "another-supported-version".into();
    library.bind_source(g(7), [1; 32], current)?;
    assert!(library.chain(g(7)).unwrap().preparation.is_none());
    assert!(!library.releases()[&g(7)].installed);
    drop(library);
    assert!(!PackLibrary::open(&paths)?.releases()[&g(7)].installed);
    Ok(())
}

#[test]
fn local_cleanup_queue_survives_restart_and_cannot_remove_a_reinstalled_identity() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let paths = Paths::for_test(temp.path());
    let original = identity();
    let mut library = PackLibrary::open(&paths)?;
    library.bind_identity(g(7), original.clone())?;
    library.start_release(g(7), [1; 32], 1)?;
    library.remove_release(g(7))?;
    assert_eq!(
        library.pending_game_cleanup(),
        std::slice::from_ref(&original)
    );
    drop(library);
    let mut library = PackLibrary::open(&paths)?;
    assert_eq!(
        library.pending_game_cleanup(),
        std::slice::from_ref(&original)
    );
    library.bind_identity(g(7), original.clone())?;
    library.start_release(g(7), [2; 32], 2)?;
    assert!(library.pending_game_cleanup().is_empty());
    drop(library);
    let mut library = PackLibrary::open(&paths)?;
    assert!(library.pending_game_cleanup().is_empty());
    library.remove_release(g(7))?;
    assert_eq!(
        library.pending_game_cleanup(),
        std::slice::from_ref(&original)
    );
    library.finish_game_cleanup(&original)?;
    drop(library);
    assert!(PackLibrary::open(&paths)?.pending_game_cleanup().is_empty());
    Ok(())
}

#[test]
fn matches_source_checks_variant_fingerprint_and_retain_sources_prunes_stale_ids() -> Result<()> {
    use dodged_package::{AssetSource, AssetVariant, PackageFile, Product};
    let file_hash = [0x22; 32];
    let source = AssetSource {
        id: "orig".into(),
        product: Product::Steam { app_id: 480 },
        discovery: None,
        variants: vec![AssetVariant {
            id: "v1".into(),
            files: vec![PackageFile {
                path: "Addons/worlds.pbo".into(),
                size: 1024,
                blake3: file_hash,
            }],
        }],
    };
    let root = tempfile::tempdir()?;
    let addons = root.path().join("Addons");
    fs::create_dir_all(&addons)?;
    let bytes = vec![7u8; 1024];
    let exact_hash = *blake3::hash(&bytes).as_bytes();
    let mut exact_source = source.clone();
    exact_source.variants[0].files[0].blake3 = exact_hash;
    fs::write(addons.join("worlds.pbo"), &bytes)?;
    let valid = crate::originals::validate_source(&exact_source, root.path())?.binding;
    assert!(valid.matches_source(&exact_source));
    // Same variant ID `"v1"` with different file bytes in a newer manifest must NOT match!
    assert!(!valid.matches_source(&source));

    let paths = Paths::for_test(root.path());
    let mut library = PackLibrary::open(&paths)?;
    library.bind_identity(g(7), identity())?;
    library.start_release(g(7), [1; 32], 1)?;
    library.bind_source(g(7), [1; 32], valid)?;
    library.bind_source(
        g(7),
        [1; 32],
        SourceBinding {
            source_id: "dropped_dlc".into(),
            ..binding(root.path(), "v1")
        },
    )?;
    assert_eq!(library.bindings(g(7), false).len(), 2);
    library.retain_sources(g(7), [1; 32], &[String::from("orig")])?;
    let kept = library.bindings(g(7), false);
    assert_eq!(kept.len(), 1);
    assert!(kept.contains_key("orig"));
    Ok(())
}
