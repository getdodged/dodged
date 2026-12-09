//! Headless public seed for a host with a reachable address.
//!
//! The process runs the net role's public session without IPC: it announces
//! the release roots of its PackStore (at most 200) in Mainline DHT, answers
//! `DGWHO1` on the DHT socket and serves like any public node, the direct
//! path first and a relay as the fallback (protocol §5). It has no catalog
//! authority, wallet, RPC client or payout code.
//!
//! Developer tools for a package v3 (protocol §4), the packer of
//! `dodged_net::package` (the launcher's publisher wizard uses the same):
//! - `package-native <payload-root> <output-dir> --game-key <hex>` and either
//!   `--entrypoint <exe> --version <version> --title <title>` or
//!   `--manifest <template.json>` scans one folder of a ready native game and
//!   writes `manifest.json` and `content.json` into the output directory. A
//!   template is a manifest whose `format`, `gameKey`, `payload.content` and
//!   the entry `blocks/1` of `requires` the packer writes. No store is opened.
//!   A game is packed in blocks (`blocks/1`): its files are cut into blocks,
//!   each stored as a zstd frame or as it is, and the packs are written into
//!   `packs` of the output directory. `--previous <content.json>` names a
//!   release packed before (its packs in `--previous-packs <dir>`, by default
//!   in `packs` beside it; after `stage-package` they lie in the PackStore):
//!   its blocks are copied, not compressed again, and a pack that did not
//!   change is not written. A run that was interrupted is run again.
//!   `--source <source-root>` makes it a launcher, which keeps the old form
//!   (whole files, no packs written): the folder of its sources is listed
//!   the same way into `source.json`, named by `payload.source`.
//! - `stage-package <manifest.json> <content.json> <payload-root>
//!   [original-assets.json] [--source <source.json> <source-root>]` puts the
//!   exact manifest and content bytes, the declaration and the packs into
//!   this peer's PackStore, the root last. The packs of a game in blocks
//!   move there from `packs` beside `content.json`; the store checks each.
//!   In the old form every listed file is checked (the sources of a launcher
//!   too) and the packs and the files outside packs are streamed from their
//!   member files in order. Original game inputs and prepared outputs never
//!   enter the store.
//! - `inventory-files <root> <paths.json>` reads only the explicitly listed
//!   files and prints package file records (for `original-assets.json`).
//! - `stage-list <manifest.json> <list.json> [image…]` checks a curator list
//!   (protocol §6) and puts its card images, `list.json` and then its root.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use dodged_net::{package, PackStore, PublicPorts};

#[tokio::main]
async fn main() -> Result<()> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args
        .first()
        .is_some_and(|command| command == "inventory-files")
    {
        let [_, root, paths] = args.as_slice() else {
            anyhow::bail!("usage: dodged_net_peer inventory-files <root> <paths.json>");
        };
        println!(
            "{}",
            serde_json::to_string_pretty(&package::inventory_files(
                Path::new(root),
                Path::new(paths)
            )?)?
        );
        return Ok(());
    }
    if args
        .first()
        .is_some_and(|command| command == "package-native")
    {
        println!(
            "{}",
            serde_json::to_string_pretty(&package::package_native(&args[1..])?)?
        );
        return Ok(());
    }
    let state_root = std::env::var_os("DODGED_NET_STATE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("./dodged-net-state"));
    std::fs::create_dir_all(&state_root)?;
    let store = PackStore::open(state_root.join("packs"))?;
    if let [command, rest @ ..] = args.as_slice() {
        return package::stage(&store, command, rest);
    }
    // Fixed UDP ports for the host firewall; 0 lets the OS choose.
    let port = |name: &str| match std::env::var(name) {
        Ok(value) => value
            .parse::<u16>()
            .with_context(|| format!("parse {name}")),
        Err(_) => Ok(0),
    };
    let ports = PublicPorts {
        quic: port("DODGED_NET_QUIC_PORT")?,
        dht: port("DODGED_NET_DHT_PORT")?,
    };
    dodged_net::serve_public(store, state_root, ports).await
}
