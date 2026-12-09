use super::*;
use std::fs;

fn public_phrase(index: usize) -> SecretString {
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../tests/public-vectors.json")).unwrap();
    SecretString::new(fixture["vectors"][index]["phrase"].as_str().unwrap().into())
}

/// The node key of the public phrase 0 (`mnemonic::nodes_key`).
#[cfg(windows)]
const NODE_KEY_OF_VECTOR_0: &str =
    "5b9591672fb8c33a10332de6b461d3e2af9eab4c29d8a238fc36969e405b0833";

#[test]
fn secrets_are_redacted_in_debug() {
    let secret = SecretString::new("public test marker".into());
    assert_eq!(format!("{secret:?}"), "SecretString([REDACTED])");
}

#[test]
fn new_phrase_is_twelve_word_bip39() {
    let phrase = mnemonic::generate().unwrap();
    assert!(phrase.expose().split(' ').count() == 12);
    assert!(mnemonic::select_scheme(phrase.expose(), Some(MnemonicScheme::Bip39)).is_ok());
    assert!(mnemonic::select_scheme(phrase.expose(), Some(MnemonicScheme::Ton)).is_err());
}

#[test]
fn public_official_sdk_vectors_match_both_wallet_versions() {
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../tests/public-vectors.json")).unwrap();
    for vector in fixture["vectors"].as_array().unwrap() {
        let phrase = mnemonic::normalize(vector["phrase"].as_str().unwrap()).unwrap();
        let scheme: MnemonicScheme = serde_json::from_value(vector["scheme"].clone()).unwrap();
        assert!(mnemonic::select_scheme(phrase.expose(), Some(scheme)).is_ok());
        let public = mnemonic::public_key(phrase.expose(), scheme).unwrap();
        assert_eq!(hex::encode(public), vector["publicKey"]);
        for (version, key) in [(WalletVersion::V4R2, "v4r2"), (WalletVersion::V5R1, "v5r1")] {
            let (address, raw) = mnemonic::addresses(&public, version, false).unwrap();
            assert_eq!(address, vector[key]["address"]);
            assert_eq!(raw, vector[key]["rawAddress"]);
        }
    }
}

#[test]
fn ambiguous_twenty_four_word_import_requires_explicit_scheme() {
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../tests/public-vectors.json")).unwrap();
    let phrase = mnemonic::normalize(fixture["ambiguousPhrase"].as_str().unwrap()).unwrap();
    assert!(mnemonic::select_scheme(phrase.expose(), None)
        .unwrap_err()
        .to_string()
        .contains("both"));
    assert!(mnemonic::select_scheme(phrase.expose(), Some(MnemonicScheme::Ton)).is_ok());
    assert!(mnemonic::select_scheme(phrase.expose(), Some(MnemonicScheme::Bip39)).is_ok());
    assert!(
        mnemonic::public_key(phrase.expose(), MnemonicScheme::Ton).unwrap()
            != mnemonic::public_key(phrase.expose(), MnemonicScheme::Bip39).unwrap()
    );
}

#[test]
fn invalid_input_and_corrupt_vault_are_not_replaced() {
    assert!(mnemonic::normalize("not twelve words").is_err());
    assert!(mnemonic::normalize(&"word ".repeat(25)).is_err());
    let root = tempfile::tempdir().unwrap();
    let store = WalletStore::new(root.path()).unwrap();
    let path = root.path().join("wallet/vault.json");
    // Also the password vault of the first preview (format 1): this build
    // neither reads nor replaces it.
    let other: [&[u8]; 2] = [
        b"not a wallet vault",
        br#"{"header":{"formatVersion":1},"ciphertext":"AAAAAAAAAAAAAAAAAAAAAAAA"}"#,
    ];
    for unknown in other {
        fs::write(&path, unknown).unwrap();
        assert!(store.status().is_err());
        assert!(store.create_local(WalletVersion::V5R1).is_err());
        assert!(store.export_local().is_err());
        assert_eq!(fs::read(&path).unwrap(), unknown);
    }
}

#[cfg(windows)]
#[test]
fn device_vault_real_dpapi_backup_resume_and_no_plaintext() {
    let root = tempfile::tempdir().unwrap();
    let store = WalletStore::new(root.path()).unwrap();
    let created = store
        .persist_device_new(
            public_phrase(0),
            WalletVersion::V5R1,
            MnemonicScheme::Bip39,
            false,
        )
        .unwrap();
    assert!(created.authenticated && !created.backup_confirmed);
    let path = root.path().join("wallet/vault.json");
    let original = fs::read(&path).unwrap();
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../tests/public-vectors.json")).unwrap();
    let text = std::str::from_utf8(&original).unwrap();
    assert!(!text.contains(public_phrase(0).expose()));
    assert!(!text.contains(created.address.as_ref().unwrap()));
    assert!(!text.contains(created.raw_address.as_ref().unwrap()));
    assert!(!text.contains(fixture["vectors"][0]["publicKey"].as_str().unwrap()));
    let wrapper: serde_json::Value = serde_json::from_slice(&original).unwrap();
    assert_eq!(wrapper.as_object().unwrap().len(), 3);
    assert_eq!(wrapper["formatVersion"], 2);
    assert!(store.export_local().unwrap().expose() == public_phrase(0).expose());
    assert!(store
        .import_local(
            public_phrase(0),
            WalletVersion::V5R1,
            Some(MnemonicScheme::Bip39)
        )
        .is_err());
    assert!(fs::read(&path).unwrap() == original);
    assert!(store
        .chain_address(false)
        .unwrap_err()
        .to_string()
        .contains("backup"));
    let old_challenge = store.begin_backup_local().unwrap();
    let restarted = WalletStore::new(root.path()).unwrap();
    let status = restarted.status().unwrap();
    assert_eq!(status.address, created.address);
    assert!(status.authenticated && !status.backup_confirmed);
    assert!(restarted
        .confirm_backup_local(
            &old_challenge.challenge_id,
            std::array::from_fn(|_| SecretString::new("example".into()))
        )
        .is_err());
    let challenge = restarted.begin_backup_local().unwrap();
    assert!(challenge.positions.windows(2).all(|w| w[0] < w[1]));
    assert!(restarted
        .confirm_backup_local(
            &challenge.challenge_id,
            std::array::from_fn(|_| SecretString::new("example".into()))
        )
        .is_err());
    assert!(fs::read(&path).unwrap() == original);
    let phrase = public_phrase(0);
    let words: Vec<&str> = phrase.expose().split(' ').collect();
    let answers = challenge
        .positions
        .map(|p| SecretString::new(words[(p - 1) as usize].into()));
    let confirmed = restarted
        .confirm_backup_local(&challenge.challenge_id, answers)
        .unwrap();
    assert!(confirmed.backup_confirmed);
    assert!(
        WalletStore::new(root.path())
            .unwrap()
            .status()
            .unwrap()
            .backup_confirmed
    );
    let committed = fs::read(&path).unwrap();
    assert!(committed != original);
    let mut changed: serde_json::Value = serde_json::from_slice(&committed).unwrap();
    changed["address"] = serde_json::json!("untrusted public metadata");
    fs::write(&path, serde_json::to_vec(&changed).unwrap()).unwrap();
    assert!(restarted.status().is_err());
    assert!(restarted.export_local().is_err());
    assert!(fs::read(&path).unwrap() != committed);
    fs::write(&path, &committed).unwrap();
    assert_eq!(restarted.status().unwrap().address, created.address);
}

#[cfg(windows)]
#[test]
fn device_vault_tampering_and_bounds_fail_closed() {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let root = tempfile::tempdir().unwrap();
    let store = WalletStore::new(root.path()).unwrap();
    let imported = store
        .import_local(
            public_phrase(2),
            WalletVersion::V4R2,
            Some(MnemonicScheme::Ton),
        )
        .unwrap();
    assert!(imported.backup_confirmed);
    // A classic TON phrase of 24 words: the address of the public vector.
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../tests/public-vectors.json")).unwrap();
    let vector = &fixture["vectors"][2]["v4r2"];
    assert_eq!(imported.address.as_deref(), vector["address"].as_str());
    assert_eq!(
        (imported.word_count, imported.derivation_path),
        (Some(24), None)
    );
    let path = root.path().join("wallet/vault.json");
    let valid = fs::read(&path).unwrap();
    let mut damaged: serde_json::Value = serde_json::from_slice(&valid).unwrap();
    let mut blob = STANDARD.decode(damaged["blob"].as_str().unwrap()).unwrap();
    let position = blob.len() / 2;
    blob[position] ^= 1;
    damaged["blob"] = serde_json::json!(STANDARD.encode(blob));
    let damaged_bytes = serde_json::to_vec(&damaged).unwrap();
    fs::write(&path, &damaged_bytes).unwrap();
    assert!(store.status().is_err());
    assert!(store.export_local().is_err());
    assert!(fs::read(&path).unwrap() == damaged_bytes);
    damaged["blob"] = serde_json::json!("A".repeat(16 * 1024));
    fs::write(&path, serde_json::to_vec(&damaged).unwrap()).unwrap();
    assert!(store.status().is_err());
    fs::write(&path, &valid).unwrap();
    assert_eq!(store.status().unwrap().address, imported.address);
}

#[test]
fn wallet_operations_are_locked_across_processes() {
    fn probe(directory: &std::path::Path, should_be_locked: bool) {
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "tests::wallet_lock_probe", "--ignored"])
            .env("DODGED_TEST_WALLET_DIRECTORY", directory)
            .env(
                "DODGED_TEST_EXPECT_LOCKED",
                if should_be_locked { "1" } else { "0" },
            )
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        assert!(command.status().unwrap().success());
    }
    let root = tempfile::tempdir().unwrap();
    let _store = WalletStore::new(root.path()).unwrap();
    let directory = root.path().join("wallet");
    let held = storage::lock(&directory).unwrap();
    probe(&directory, true);
    drop(held);
    probe(&directory, false);
}

/// A lock another thread holds for a moment is waited for, not refused at
/// once: a refusal reads as «no account» to the callers (22.11).
#[test]
fn a_wallet_lock_held_for_a_moment_is_waited_for() {
    let root = tempfile::tempdir().unwrap();
    let _store = WalletStore::new(root.path()).unwrap();
    let directory = root.path().join("wallet");
    let held = storage::lock(&directory).unwrap();
    let waiting = {
        let directory = directory.clone();
        std::thread::spawn(move || storage::lock(&directory).map(drop))
    };
    std::thread::sleep(std::time::Duration::from_millis(200));
    drop(held);
    assert!(waiting.join().unwrap().is_ok());
}

#[test]
#[ignore = "Only invoked as a child process by wallet_operations_are_locked_across_processes"]
fn wallet_lock_probe() {
    let directory =
        std::env::var_os("DODGED_TEST_WALLET_DIRECTORY").expect("Missing test directory");
    let expected = std::env::var("DODGED_TEST_EXPECT_LOCKED").unwrap() == "1";
    let result = storage::lock(std::path::Path::new(&directory));
    assert_eq!(result.is_err(), expected);
}

#[cfg(windows)]
fn confirmed_store(version: WalletVersion) -> (tempfile::TempDir, WalletStore) {
    let root = tempfile::tempdir().unwrap();
    let store = WalletStore::new(root.path()).unwrap();
    store
        .persist_device_new(public_phrase(0), version, MnemonicScheme::Bip39, true)
        .unwrap();
    (root, store)
}

/// A typed message BoC for the tests (any cell is a valid body).
fn body(tag: u32) -> tonlib_core::cell::ArcCell {
    let mut b = tonlib_core::cell::CellBuilder::new();
    b.store_u32(32, tag).unwrap();
    std::sync::Arc::new(b.build().unwrap())
}

/// The raw address a store gives as a destination.
fn dest(raw: &str) -> tonlib_core::TonAddress {
    tonlib_core::TonAddress::from_hex_str(raw).unwrap()
}

#[cfg(windows)]
#[test]
fn active_network_status_matches_chain_address_without_rewriting_the_vault() {
    use base64::Engine;
    use tonlib_core::TonAddress;

    for version in [WalletVersion::V4R2, WalletVersion::V5R1] {
        let (root, store) = confirmed_store(version);
        let path = root.path().join("wallet/vault.json");
        let original = fs::read(&path).unwrap();
        let mainnet = store.status().unwrap();
        let testnet = store.status_for_network(true).unwrap();
        assert_eq!(store.status_for_network(false).unwrap(), mainnet);
        assert_eq!(
            testnet.raw_address,
            Some(store.chain_address(true).unwrap())
        );
        assert_eq!(
            mainnet.raw_address,
            Some(store.chain_address(false).unwrap())
        );
        assert_eq!(
            testnet.raw_address == mainnet.raw_address,
            version == WalletVersion::V4R2
        );
        let address = testnet.address.as_deref().unwrap();
        assert_eq!(
            TonAddress::from_base64_url(address).unwrap().to_hex(),
            testnet.raw_address.as_deref().unwrap()
        );
        let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(address)
            .unwrap();
        assert_ne!(
            bytes[0] & 0x80,
            0,
            "friendly address must carry the testnet flag"
        );
        // The product's network: the friendly mainnet address has no
        // testnet flag and names the mainnet chain address.
        let main = mainnet.address.as_deref().unwrap();
        assert_eq!(
            TonAddress::from_base64_url(main).unwrap().to_hex(),
            mainnet.raw_address.as_deref().unwrap()
        );
        let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(main)
            .unwrap();
        assert_eq!(bytes[0] & 0x80, 0, "a mainnet address has no testnet flag");
        assert_eq!(testnet.version, mainnet.version);
        assert_eq!(testnet.derivation_path, mainnet.derivation_path);
        assert_eq!(testnet.mnemonic_scheme, mainnet.mnemonic_scheme);
        assert_eq!(store.status().unwrap(), mainnet);
        assert_eq!(fs::read(path).unwrap(), original);
    }
}

#[test]
fn active_network_status_keeps_unavailable_wallet_addresses_hidden() {
    let root = tempfile::tempdir().unwrap();
    let store = WalletStore::new(root.path()).unwrap();
    let empty = store.status_for_network(true).unwrap();
    assert_eq!(empty, store.status_for_network(false).unwrap());
    assert!(!empty.exists && !empty.authenticated);
    assert!(empty.address.is_none() && empty.raw_address.is_none());
    let refused = store.chain_address(true).unwrap_err().to_string();
    assert!(refused.contains("Create or import"));
}

#[cfg(windows)]
#[test]
fn a_transaction_carries_one_to_four_messages_in_both_versions() {
    use tonlib_core::cell::BagOfCells;
    for version in [WalletVersion::V4R2, WalletVersion::V5R1] {
        let (_root, store) = confirmed_store(version);
        let testnet = store.chain_address(true).unwrap();
        let mainnet = store.chain_address(false).unwrap();
        // V5R1 binds the network id into its address; V4R2 does not.
        assert_eq!(testnet == mainnet, version == WalletVersion::V4R2);
        let message = |n: u32| Outgoing {
            dest: dest(&testnet),
            value_nanoton: 50_000_000,
            body: body(n),
            init: (n == 0).then(|| body(9)),
            bounce: true,
        };
        let id = store.default_wallet_id(true).unwrap();
        for n in 1..=4 {
            let messages: Vec<_> = (0..n).map(message).collect();
            let boc = store
                .sign_transfer_until(&messages, 0, id, u32::MAX)
                .unwrap();
            let external = BagOfCells::parse(&boc).unwrap().single_root().unwrap();
            // ext_in to the wallet itself, deployed with its StateInit (seqno 0).
            let mut p = external.parser();
            assert_eq!(p.load_u8(2).unwrap(), 0b10);
            p.load_u8(2).unwrap();
            assert_eq!(p.load_address().unwrap().to_hex(), testnet);
            p.load_coins().unwrap();
            assert!(p.load_bit().unwrap(), "seqno 0 carries the StateInit");
            if version == WalletVersion::V4R2 {
                assert_eq!(
                    external.reference(1).unwrap().references().len(),
                    n as usize
                );
            }
        }
        let five: Vec<_> = (0..5).map(message).collect();
        assert!(store.sign_transfer_until(&five, 0, id, u32::MAX).is_err());
        assert!(store.sign_transfer_until(&[], 0, id, u32::MAX).is_err());
    }
}

/// The bounce flag of each internal message of the signed transaction is the
/// one of its `Outgoing`: a message to a contract comes back when refused, a
/// plain transfer to a wallet without code stays there.
#[cfg(windows)]
#[test]
fn the_bounce_flag_of_a_signed_message_is_the_senders_choice() {
    use tonlib_core::cell::BagOfCells;
    let (_root, store) = confirmed_store(WalletVersion::V4R2);
    let message = |bounce| Outgoing {
        dest: dest(&store.chain_address(true).unwrap()),
        value_nanoton: 20_000_000,
        body: body(1),
        init: None,
        bounce,
    };
    let id = store.default_wallet_id(true).unwrap();
    let boc = store
        .sign_transfer_until(&[message(true), message(false)], 7, id, u32::MAX)
        .unwrap();
    let external = BagOfCells::parse(&boc).unwrap().single_root().unwrap();
    // V4R2: the signed body names each internal message by a reference.
    let signed = external.reference(0).unwrap();
    let flags: Vec<[bool; 4]> = signed
        .references()
        .iter()
        .map(|internal| {
            // int_msg_info$0 ihr_disabled bounce bounced.
            let mut p = internal.parser();
            [(); 4].map(|_| p.load_bit().unwrap())
        })
        .collect();
    assert_eq!(
        flags,
        [[false, true, true, false], [false, true, false, false]]
    );
}

#[cfg(windows)]
#[test]
fn explicit_transfer_expiry_is_exact_even_for_initial_wallet_deployment() {
    use tonlib_core::cell::BagOfCells;
    const EXPIRY: u32 = 1_800_000_060;
    for version in [WalletVersion::V4R2, WalletVersion::V5R1] {
        let (_root, store) = confirmed_store(version);
        let message = Outgoing {
            dest: dest(&store.chain_address(true).unwrap()),
            value_nanoton: 1,
            body: body(1),
            init: None,
            bounce: true,
        };
        for seqno in [0, 7] {
            let boc = store
                .sign_transfer_until(
                    std::slice::from_ref(&message),
                    seqno,
                    store.default_wallet_id(true).unwrap(),
                    EXPIRY,
                )
                .unwrap();
            let root = BagOfCells::parse(&boc).unwrap().single_root().unwrap();
            let signed = root.reference(if seqno == 0 { 1 } else { 0 }).unwrap();
            let mut parser = signed.parser();
            if version == WalletVersion::V4R2 {
                parser.skip_bits(512).unwrap(); // leading signature
            } else {
                parser.skip_bits(32).unwrap(); // V5 signed_external opcode
            }
            parser.skip_bits(32).unwrap(); // wallet_id
            assert_eq!(parser.load_u32(32).unwrap(), EXPIRY);
            assert_eq!(parser.load_u32(32).unwrap(), seqno);
        }
    }
}

#[cfg(windows)]
#[test]
fn device_key_persists_and_follows_the_account() {
    let (root, store) = confirmed_store(WalletVersion::V4R2);
    let key = store.device_public_key().unwrap();
    assert_eq!(
        WalletStore::new(root.path())
            .unwrap()
            .device_public_key()
            .unwrap(),
        key
    );
    let file = fs::read_to_string(root.path().join("wallet/device-key.json")).unwrap();
    assert!(file.contains(&hex::encode(key)) && file.contains("dpapi"));

    // A damaged file gives a new key; so does another account.
    fs::write(root.path().join("wallet/device-key.json"), b"{}").unwrap();
    let renewed = store.device_public_key().unwrap();
    assert_ne!(renewed, key);
    let mut other: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(root.path().join("wallet/device-key.json")).unwrap(),
    )
    .unwrap();
    other["account"] = serde_json::json!("0:other");
    fs::write(
        root.path().join("wallet/device-key.json"),
        other.to_string(),
    )
    .unwrap();
    assert_ne!(store.device_public_key().unwrap(), renewed);
}

/// The node key of the places on the Board comes from the phrase in its own
/// domain: the same on a restored wallet, and neither the device key nor the
/// wallet key. It signs the hash of a `NodesEntry`.
#[cfg(windows)]
#[test]
fn the_node_key_comes_from_the_phrase_in_its_own_domain() {
    use ed25519_dalek::Verifier;
    let (_root, store) = confirmed_store(WalletVersion::V4R2);
    let (_other, restored) = confirmed_store(WalletVersion::V5R1);
    let nodes = store.nodes_public_key().unwrap();
    assert_eq!(restored.nodes_public_key().unwrap(), nodes);
    let wallet = mnemonic::public_key(public_phrase(0).expose(), MnemonicScheme::Bip39).unwrap();
    let device = store.device_public_key().unwrap();
    assert!(nodes != device && nodes != wallet);
    // The public vector pins the derivation: changing it would orphan the
    // node key every live place names.
    assert_eq!(hex::encode(nodes), NODE_KEY_OF_VECTOR_0);
    let hash = [0x6e; 32];
    let signature = store.nodes_signer().unwrap().sign_entry(&hash);
    let key = ed25519_dalek::VerifyingKey::from_bytes(&nodes).unwrap();
    let signature = ed25519_dalek::Signature::from_bytes(&signature);
    key.verify(&hash, &signature).unwrap();
    assert!(key.verify(&[0x6f; 32], &signature).is_err());

    // The VIP plan key uses its own domain: deterministic across restores,
    // distinct from wallet, device, and Board node keys.
    let vip = store.vip_public_key().unwrap();
    assert_eq!(restored.vip_public_key().unwrap(), vip);
    assert!(vip != nodes && vip != device && vip != wallet);
    let plan_hash = [0x76; 32];
    let plan_sig = store.vip_signer().unwrap().sign_plan(&plan_hash);
    let vip_vk = ed25519_dalek::VerifyingKey::from_bytes(&vip).unwrap();
    let plan_sig = ed25519_dalek::Signature::from_bytes(&plan_sig);
    vip_vk.verify(&plan_hash, &plan_sig).unwrap();
    assert!(vip_vk.verify(&[0x77; 32], &plan_sig).is_err());
}

#[test]
fn sdk_session_export_and_verify() {
    let (root, store) = confirmed_store(WalletVersion::V4R2);
    let state_dir = root.path().join("state");
    let session = store
        .export_sdk_session(&state_dir, true, Some("nightLegend"), Some([0x77; 32]))
        .unwrap();
    assert!(session.account.starts_with("dg_") && session.account.len() == 32);
    // K1: one device key (DPAPI), and the file never holds its secret.
    assert_eq!(
        session.device_pubkey,
        hex::encode(store.device_public_key().unwrap())
    );
    let raw = fs::read_to_string(state_dir.join("sdk-session.json")).unwrap();
    assert!(!raw.contains("deviceSecret") && !raw.contains("device_secret"));
    assert_eq!(session.nickname, "nightLegend");
    assert_eq!(session.avatar_blake3, hex::encode([0x77; 32]));
    // The account is derived from the wallet key, never stored on its own.
    let wallet_pubkey: [u8; 32] = hex::decode(&session.wallet_pubkey)
        .unwrap()
        .try_into()
        .unwrap();
    assert_eq!(
        dodged_sdk_proto::ids::player_id(&wallet_pubkey),
        session.account
    );

    // The wallet's signData delegation to this device key, for testnet logins.
    let delegation = dodged_sdk_proto::ticket::Delegation::from_bytes(
        &hex::decode(&session.delegation).unwrap(),
        dodged_sdk_proto::ticket::TESTNET,
    )
    .unwrap();
    assert_eq!(hex::encode(delegation.device_key), session.device_pubkey);
    assert_eq!(
        hex::encode(delegation.wallet.public_key),
        session.wallet_pubkey
    );
    delegation.verify(unix_now().unwrap()).unwrap();

    // Two edits in one second still order; a plain re-export keeps the stamp.
    let second = store
        .export_sdk_session(&state_dir, true, Some("Legend2"), None)
        .unwrap();
    let third = store
        .export_sdk_session(&state_dir, true, Some("Legend3"), None)
        .unwrap();
    assert!(session.updated_unix < second.updated_unix);
    assert!(second.updated_unix < third.updated_unix);
    let same = store
        .export_sdk_session(&state_dir, true, None, None)
        .unwrap();
    assert_eq!(same.updated_unix, third.updated_unix);
    assert_eq!(same.nickname, "Legend3");
}

#[test]
fn sanitized_nickname_drops_hidden_characters_and_counts_chars() {
    let key = [5; 32];
    assert_eq!(sanitize_nickname(" Gh\u{202E}o\u{200B}st ", &key), "Ghost");
    let long = "я".repeat(40);
    assert_eq!(sanitize_nickname(&long, &key).chars().count(), 32);
    assert!(sanitize_nickname("\u{200B}\u{2066}", &key).starts_with("Survivor_"));
    for raw in ["x".repeat(31) + " y", "😀".repeat(33)] {
        let nickname = sanitize_nickname(&raw, &key);
        assert_eq!(
            dodged_sdk_proto::text::validate_nickname(&nickname),
            Ok(nickname.as_str())
        );
    }
}

/// `dodged-sdk-proto` rebuilds the `signData` cells by hand (as SERVER and
/// Unity do); tonlib-core builds them independently here: the wallet address
/// from `WalletRef`, the `dodged_delegation` payload with its `HashmapE 256 True`,
/// and the `Message` cell whose hash the wallet signs.
#[test]
fn delegation_cells_match_tonlib() {
    use dodged_sdk_proto::ticket::{
        rights, Delegation, WalletRef, SCHEMA_HASH, TESTNET, WALLET_V4R2, WALLET_V5R1,
    };
    use std::{collections::HashMap, sync::Arc};
    use tonlib_core::cell::CellBuilder;
    use tonlib_core::wallet::ton_wallet::TonWallet;

    let wallet_key = ed25519_dalek::SigningKey::from_bytes(&[1; 32]);
    let public = wallet_key.verifying_key().to_bytes();
    for (version, ours) in [
        (WalletVersion::V4R2, WALLET_V4R2),
        (WalletVersion::V5R1, WALLET_V5R1),
    ] {
        for testnet in [false, true] {
            let wallet_id = mnemonic::wallet_id(version, testnet);
            let theirs = TonWallet::new_with_params(
                mnemonic::ton_version(version),
                tonlib_core::wallet::mnemonic::KeyPair {
                    public_key: public.to_vec(),
                    secret_key: Vec::new(),
                },
                0,
                wallet_id,
            )
            .unwrap()
            .address;
            let wallet = WalletRef {
                version: ours,
                wallet_id,
                public_key: public,
            };
            assert_eq!(
                wallet.address().unwrap(),
                theirs.hash_part.as_slice(),
                "{version:?} testnet={testnet}"
            );
        }
    }

    let mut revoked = vec![[0x11; 32], [0x12; 32], [0xee; 32], [0x80; 32]];
    revoked.sort();
    for revoked in [Vec::new(), revoked] {
        let mut d = Delegation {
            wallet: WalletRef {
                version: WALLET_V5R1,
                wallet_id: mnemonic::wallet_id(WalletVersion::V5R1, true),
                public_key: public,
            },
            network: TESTNET,
            seq: 3,
            not_before: 1_762_000_000,
            expires: 1_762_000_000 + 86_400,
            device_key: [2; 32],
            enc_key: [3; 32],
            rights: rights::GAME_LOGIN,
            revoked: revoked.clone(),
            signed_at: 1_762_000_005,
            signature: [0; 64],
        };
        d.sign(&wallet_key);
        let mut payload = CellBuilder::new();
        payload.store_u32(32, 0x6467_0101).unwrap();
        payload.store_slice(&d.cell_address()).unwrap();
        payload.store_i32(32, d.network).unwrap();
        for v in [d.seq, d.not_before, d.expires] {
            payload.store_u32(32, v).unwrap();
        }
        payload.store_slice(&d.device_key).unwrap();
        payload.store_slice(&d.enc_key).unwrap();
        payload.store_u32(32, d.rights).unwrap();
        let keys: HashMap<num_bigint::BigUint, ()> = revoked
            .iter()
            .map(|k| (num_bigint::BigUint::from_bytes_be(k), ()))
            .collect();
        payload.store_dict(256, |_, ()| Ok(()), keys).unwrap();
        let mut domain = CellBuilder::new();
        domain.store_slice(b"dodged\0").unwrap();
        let address = tonlib_core::TonAddress::new(0, d.wallet.address().unwrap().into());
        let mut message = CellBuilder::new();
        message.store_u32(32, 0x7556_9022).unwrap();
        message.store_u32(32, SCHEMA_HASH).unwrap();
        message.store_u64(64, d.signed_at).unwrap();
        message.store_address(&address).unwrap();
        message
            .store_reference(&Arc::new(domain.build().unwrap()))
            .unwrap();
        message
            .store_reference(&Arc::new(payload.build().unwrap()))
            .unwrap();
        let message = message.build().unwrap();
        assert_eq!(
            d.message_hash().unwrap(),
            message.cell_hash().as_slice(),
            "revoked {}",
            revoked.len()
        );
        d.verify(1_762_000_010).unwrap();
    }
    // `schema_hash` is CRC-32 (IEEE) of the schema text (identity §3.3).
    assert_eq!(
        SCHEMA_HASH,
        crc32fast_reference(dodged_sdk_proto::ticket::DELEGATION_SCHEMA.as_bytes())
    );
}

/// Table-driven CRC-32 (IEEE 802.3), independent of the bitwise one in sdk-proto.
fn crc32fast_reference(bytes: &[u8]) -> u32 {
    let table: Vec<u32> = (0..256u32)
        .map(|n| {
            (0..8).fold(n, |c, _| {
                if c & 1 == 1 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                }
            })
        })
        .collect();
    !bytes.iter().fold(!0u32, |c, b| {
        table[((c ^ *b as u32) & 0xff) as usize] ^ (c >> 8)
    })
}

#[test]
fn delegation_is_renewed_with_seven_days_left_and_signs_tickets() {
    use dodged_sdk_proto::ticket::{Delegation, Ticket, MAINNET, TESTNET};
    // M4: renewal at <= 7 days left (was <= 1 day).
    let now = 1_762_000_000;
    assert!(delegation_fresh(now + 7 * 86_400 + 1, now));
    assert!(!delegation_fresh(now + 7 * 86_400, now));
    let (root, store) = confirmed_store(WalletVersion::V5R1);
    let state_dir = root.path().join("state");
    let first = store
        .export_sdk_session(&state_dir, true, None, None)
        .unwrap();
    let again = store
        .export_sdk_session(&state_dir, true, None, None)
        .unwrap();
    assert_eq!(first.delegation, again.delegation);
    let d = Delegation::from_bytes(&hex::decode(&first.delegation).unwrap(), TESTNET).unwrap();
    assert_eq!(d.seq, 1);
    // The delegation names the wallet the launcher shows for this network.
    let raw = store.status_for_network(true).unwrap().raw_address.unwrap();
    assert_eq!(
        raw,
        format!("0:{}", hex::encode(d.wallet.address().unwrap()))
    );
    // Another network: a new delegation with the next seq.
    let main = store
        .export_sdk_session(&state_dir, false, None, None)
        .unwrap();
    let m = Delegation::from_bytes(&hex::decode(&main.delegation).unwrap(), MAINNET).unwrap();
    assert_eq!(m.seq, 2);
    m.verify(unix_now().unwrap()).unwrap();

    let ticket = store
        .sign_auth_ticket(&state_dir, true, &[0x50; 32], &[7; 32], &[13; 32])
        .unwrap();
    let parsed = Ticket::parse(&ticket, TESTNET).unwrap();
    parsed
        .verify(&[0x50; 32], (&[7; 32], &[13; 32]), unix_now().unwrap())
        .unwrap();
    // The server of another game refuses it (ticket/3, protocol §8).
    assert!(parsed
        .verify(&[0x51; 32], (&[7; 32], &[13; 32]), unix_now().unwrap())
        .is_err());
    assert_eq!(parsed.delegation.seq, 3);
    assert_eq!(
        hex::encode(parsed.delegation.device_key),
        first.device_pubkey
    );
    assert!(Ticket::parse(&ticket, MAINNET)
        .unwrap()
        .verify(&[0x50; 32], (&[7; 32], &[13; 32]), unix_now().unwrap())
        .is_err());
}

#[test]
fn a_change_offer_is_signed_under_propose_and_accepted() {
    use dodged_sdk_proto::change::{accept, Refused, Source};
    use dodged_sdk_proto::ticket::{rights, Delegation, TESTNET};
    let (root, store) = confirmed_store(WalletVersion::V5R1);
    let state_dir = root.path().join("state");
    let game = [0x44; 32];
    let source = Source {
        blake3: [9; 32],
        size: 1234,
    };
    let offer = store
        .sign_change(&state_dir, true, &game, 3, Some([8; 32]), Some(source))
        .unwrap();
    let change = accept(&offer, &game, TESTNET, unix_now().unwrap()).unwrap();
    assert_eq!(
        (change.slot, change.parent, change.source),
        (3, Some([8; 32]), Some(source))
    );
    assert_eq!(
        change.delegation.rights,
        rights::GAME_LOGIN | rights::PROPOSE
    );
    let raw = store.status_for_network(true).unwrap().raw_address.unwrap();
    assert_eq!(raw, format!("0:{}", hex::encode(change.wallet().unwrap())));
    assert_eq!(
        accept(&offer, &[0x45; 32], TESTNET, unix_now().unwrap()).unwrap_err(),
        Refused::OtherGame
    );

    // A revocation carries neither the parent nor the source.
    let revocation = store
        .sign_change(&state_dir, true, &game, 3, None, None)
        .unwrap();
    let revoked = accept(&revocation, &game, TESTNET, unix_now().unwrap()).unwrap();
    assert!(revoked.is_revocation() && revoked.parent.is_none());
    // Slot 8 and a parent without a source are not signed.
    assert!(store
        .sign_change(&state_dir, true, &game, 8, None, None)
        .is_err());
    assert!(store
        .sign_change(&state_dir, true, &game, 0, Some([8; 32]), None)
        .is_err());

    // A delegation of an earlier build with GAME_LOGIN alone is signed anew
    // with PROPOSE and the next seq, without a question.
    let path = state_dir.join("sdk-session.json");
    let mut file: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let held = hex::decode(file["delegation"].as_str().unwrap()).unwrap();
    let mut old = Delegation::from_bytes(&held, TESTNET).unwrap();
    old.rights = rights::GAME_LOGIN;
    let phrase = public_phrase(0);
    old.sign(&mnemonic::signing_key(phrase.expose(), MnemonicScheme::Bip39).unwrap());
    file["delegation"] = hex::encode(old.to_bytes()).into();
    fs::write(&path, serde_json::to_vec(&file).unwrap()).unwrap();
    let offer = store
        .sign_change(&state_dir, true, &game, 0, Some([8; 32]), Some(source))
        .unwrap();
    let change = accept(&offer, &game, TESTNET, unix_now().unwrap()).unwrap();
    assert_eq!(change.delegation.seq, old.seq + 1);
    assert_eq!(
        change.delegation.rights,
        rights::GAME_LOGIN | rights::PROPOSE
    );
}
