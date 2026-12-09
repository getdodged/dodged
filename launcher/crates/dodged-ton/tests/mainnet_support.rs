//! The mainnet stand, after the deployment of mainnet (`docs/mainnet-state.md`): proven reads
//! only, nothing is sent. The family of the embedded description — StoreRoot, the Treasury and
//! its owner, UsdRate, the Board — and the two records that
//! `launcher/src-tauri/config/support.json` names (the launcher's own `ownRecord` and
//! `defaultCurator`), each read with proofs through the liteservers of the build; the publisher
//! and the guardian of each record are those of the file. Alone, by name:
//!
//! ```text
//! cargo test -p dodged-ton --test mainnet_support -- --ignored --nocapture
//! ```

use std::path::{Path, PathBuf};

use anyhow::{anyhow, ensure, Context, Result};
use dodged_ton::lite::config::{embedded_liteservers, Network};
use dodged_ton::lite::pool::{Adnl, Freshness, TonReader};
use dodged_ton::{board, parse_address, providers, read, usd_rate, Family};
use num_bigint::BigUint;
use serde_json::Value;
use tonlib_core::{TonAddress, TonHash};

/// `store/`.
fn store() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

fn json(path: &str) -> Result<Value> {
    let path = store().join(path);
    let bytes = std::fs::read(&path).with_context(|| path.display().to_string())?;
    serde_json::from_slice(&bytes).with_context(|| path.display().to_string())
}

/// The GameSale of a GameKey (`ownRecord`, `defaultCurator.record`).
fn record(hex: &Value) -> Result<TonAddress> {
    let bytes: [u8; 32] = hex::decode(hex.as_str().context("a GameKey")?)?
        .try_into()
        .map_err(|_| anyhow!("a GameKey of 32 bytes"))?;
    Ok(TonAddress::new(0, TonHash::from(bytes)))
}

fn address(v: &Value) -> Result<TonAddress> {
    parse_address(v.as_str().context("an address")?)
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "mainnet stand: proven reads of mainnet only, after its deployment (docs/mainnet-state.md)"]
async fn mainnet_family_and_the_records_of_the_support_file_are_read_with_proofs() -> Result<()> {
    let family = Family::embedded(Network::Mainnet);
    family.ensure_production_ready()?;
    let support = json("launcher/src-tauri/config/support.json")?;
    let developer = &support["developer"];
    ensure!(
        !support["ownRecord"].is_null() && !developer.is_null(),
        "support.json names no ownRecord yet: fill it from `node scripts/deploy.mjs --mainnet --check`"
    );
    let owner = address(&json("spec/families/dodged-open-1/mainnet.json")?["treasuryOwner"])?;
    let trust =
        std::env::temp_dir().join(format!("dodged-mainnet-stand-{}.json", std::process::id()));
    let mut reader = TonReader::new(
        Network::Mainnet,
        &trust,
        embedded_liteservers(Network::Mainnet),
        Adnl::default(),
    );
    let need = Freshness::Display;

    // StoreRoot: its code, mainnet, the Treasury and the deposit of the description.
    let root = reader.account(&family.store_root, need).await?;
    let state = read::parse_root(root.data_with_code(&family.codes.store_root)?)?;
    ensure!(
        state.network == Network::Mainnet.id(),
        "StoreRoot of network {}",
        state.network
    );
    ensure!(
        state.treasury == family.treasury && state.deposit == family.register_deposit,
        "StoreRoot names another Treasury or deposit"
    );
    println!(
        "StoreRoot {}: gameCount {}, block time {}",
        family.store_root, state.game_count, root.shard_gen_utime
    );

    // The Treasury: its code, the cold wallet of the description as its owner, no successor named.
    let treasury = reader.account(&family.treasury, need).await?;
    let mut p = treasury.data_with_code(&family.codes.treasury)?.parser();
    ensure!(
        p.load_address()? == owner,
        "the owner of the Treasury is not {owner}"
    );
    ensure!(p.load_u8(2)? == 0, "the Treasury names a successor");
    println!(
        "Treasury {}: owner {owner}, balance {}",
        family.treasury, treasury.balance
    );

    // UsdRate and the Board: their code and data, lastRate seeded.
    let rate = reader.account(&family.usd_rate.address, need).await?;
    rate.data_with_code(&family.usd_rate.code)?;
    let rate = usd_rate::state_of(family, &rate)?;
    ensure!(
        rate.last_rate > BigUint::ZERO,
        "lastRate of UsdRate is not seeded"
    );
    let at = reader.account(&family.board.address, need).await?;
    at.data_with_code(&family.board.code)?;
    let b = board::state_of(family, &at)?;
    ensure!(
        b.treasury == family.treasury && b.prices == family.board.prices,
        "the Board names another Treasury or other prices"
    );
    println!(
        "UsdRate {}: lastRate {}; Board {}: {} proposals, {} nodes",
        family.usd_rate.address,
        rate.last_rate,
        family.board.address,
        b.proposals.len(),
        b.nodes().len()
    );

    // The canonical launcher record of the support file: of this family, at price 0
    // without invoices, listed and not frozen, with the publisher and guardian of the file.
    for (name, key, publisher, guardian) in [(
        "ownRecord",
        &support["ownRecord"],
        &developer["publisher"],
        &developer["guardian"],
    )] {
        let sale = record(key)?;
        let game = providers::game(&mut reader, family, &sale, need).await?;
        let m = game
            .value
            .mutable
            .as_ref()
            .with_context(|| format!("{name}: not configured"))?;
        ensure!(
            m.keys.publisher == address(publisher)? && m.keys.guardian == address(guardian)?,
            "{name}: the record №{} has other keys than support.json",
            game.value.game_id
        );
        ensure!(
            m.listed
                && !m.frozen
                && m.price == BigUint::ZERO
                && m.price_usd == BigUint::ZERO
                && m.invoice_key == BigUint::ZERO,
            "{name}: the record №{} is not listed at price 0 without invoices",
            game.value.game_id
        );
        println!(
            "{name}: record №{} {sale}, publisher {}, guardian {}, release {:?}",
            game.value.game_id,
            m.keys.publisher,
            m.keys.guardian,
            m.current.as_ref().map(|r| r.release_id)
        );
    }
    let _ = std::fs::remove_file(&trust);
    Ok(())
}
