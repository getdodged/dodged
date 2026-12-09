//! Proven TON reads for `dodged-seed`: resolves a `GameKey` to its current
//! on-chain `(release_id, manifest_hash)` via `dodged-ton` liteserver proofs.
//! No wallet or signing keys live here.

use std::path::Path;

use anyhow::{ensure, Context, Result};
use dodged_ton::{
    chain0,
    lite::{
        config::{embedded_liteservers, liteservers, Network},
        pool::{merge_servers, Adnl, Freshness, TonReader},
    },
    providers::Store,
    Family,
};

/// On-chain release info for a tracked `GameKey`.
#[derive(Clone, Debug)]
pub struct OnChainRelease {
    pub release_id: u32,
    pub manifest: [u8; 32],
    pub frozen: bool,
}

/// Proof-checked TON client bound to one network family.
pub struct TonClient {
    store: Store<Adnl>,
}

impl TonClient {
    pub fn open(
        network: Network,
        state_dir: &Path,
        extra_liteservers: Option<&Path>,
    ) -> Result<Self> {
        let family = Family::embedded(network);
        let extra = match extra_liteservers {
            Some(path) => {
                let json = std::fs::read_to_string(path)
                    .with_context(|| format!("read liteservers {}", path.display()))?;
                liteservers(&json).context("parse liteservers config")?
            }
            None => Vec::new(),
        };
        let servers = merge_servers(embedded_liteservers(network), extra);
        let trust = state_dir.join(format!("ton-trust-{}.json", network.name()));
        let cache = state_dir.join(format!("ton-reads-{}.json", network.name()));
        let reader = TonReader::new(network, trust, servers, Adnl::default());
        Ok(Self {
            store: Store::new(reader, family, cache),
        })
    }

    /// Reads the proven current release of `game_key` from TON.
    pub async fn read_release(&mut self, game_key: [u8; 32]) -> Result<OnChainRelease> {
        let sale = chain0(game_key);
        let verified = self
            .store
            .game(&sale, Freshness::Display)
            .await
            .map_err(|error| anyhow::anyhow!("TON read for {}: {error}", hex::encode(game_key)))?;
        let state = verified.value;
        let mutable = state
            .mutable
            .as_ref()
            .context("record is not configured yet")?;
        let current = mutable
            .current
            .as_ref()
            .context("record has no published release yet")?;
        let manifest = current.manifest_root()?;
        ensure!(current.release_id > 0, "record release_id is zero");
        Ok(OnChainRelease {
            release_id: current.release_id,
            manifest,
            frozen: mutable.frozen,
        })
    }
}
