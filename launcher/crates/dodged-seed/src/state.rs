//! Persistent state (`seeds.json`), target parsing (`dodged://`, TON address,
//! `GameKey`, `manifestHash`), and reference-counted pack garbage collection.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{bail, ensure, Context, Result};
use dodged_net::PackStore;
use dodged_package::Hash;
use dodged_sdk_proto::ids::{parse_address, parse_link, GameKey, NotAddress, MAINNET, TESTNET};
use dodged_ton::lite::config::Network;
use serde::{Deserialize, Serialize};

pub const STATE_SCHEMA: u32 = 1;

/// Lifecycle state of one tracked release or pinned manifest.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SeedStatus {
    #[default]
    Pending,
    Downloading,
    Seeding,
    Error,
}

/// Shared progress & retained object metadata flattened into both
/// [`RecordEntry`] and [`PinEntry`] (preserving the flat `seeds.json` schema).
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseProgress {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub status: SeedStatus,
    #[serde(default)]
    pub bytes_done: u64,
    #[serde(default)]
    pub bytes_total: u64,
    /// Verified objects `(hex, size)` retained for this entry.
    #[serde(default)]
    pub objects: Vec<(String, u64)>,
    #[serde(default)]
    pub last_error: Option<String>,
    #[serde(default)]
    pub updated_at: u64,
}

impl ReleaseProgress {
    pub fn pending_now() -> Self {
        Self {
            status: SeedStatus::Pending,
            updated_at: unix_now(),
            ..Self::default()
        }
    }

    pub fn seeding_now(title: String, objects: Vec<(String, u64)>) -> Self {
        let total = objects
            .iter()
            .map(|(_, sz)| *sz)
            .fold(0u64, u64::saturating_add);
        Self {
            title,
            status: SeedStatus::Seeding,
            bytes_done: total,
            bytes_total: total,
            objects,
            last_error: None,
            updated_at: unix_now(),
        }
    }
}

/// One TON record tracked by `GameKey`: automatically follows newer `releaseId`s.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordEntry {
    pub game_key: String,
    #[serde(default)]
    pub release_id: u32,
    #[serde(default)]
    pub manifest: Option<String>,
    #[serde(flatten)]
    pub progress: ReleaseProgress,
}

/// One manifest root pinned directly by `manifestHash` (works without TON).
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PinEntry {
    pub manifest: String,
    #[serde(flatten)]
    pub progress: ReleaseProgress,
}

/// Compact summary flattened into [`RecordSummary`] and [`PinSummary`] for
/// control `List` responses (omits per-object vectors to stay small).
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProgressSummary {
    pub title: String,
    pub status: SeedStatus,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub object_count: usize,
    pub last_error: Option<String>,
    pub updated_at: u64,
}

impl From<&ReleaseProgress> for ProgressSummary {
    fn from(p: &ReleaseProgress) -> Self {
        Self {
            title: p.title.clone(),
            status: p.status,
            bytes_done: p.bytes_done,
            bytes_total: p.bytes_total,
            object_count: p.objects.len(),
            last_error: p.last_error.clone(),
            updated_at: p.updated_at,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordSummary {
    pub game_key: String,
    pub release_id: u32,
    pub manifest: Option<String>,
    #[serde(flatten)]
    pub progress: ProgressSummary,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PinSummary {
    pub manifest: String,
    #[serde(flatten)]
    pub progress: ProgressSummary,
}

/// Persistent `seeds.json` inside the seeder state directory.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SeedState {
    pub schema_version: u32,
    pub network: String,
    #[serde(default)]
    pub records: BTreeMap<String, RecordEntry>,
    #[serde(default)]
    pub pins: BTreeMap<String, PinEntry>,
}

/// Compact read-only view returned by `list`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SeedSnapshot {
    pub network: String,
    pub records: Vec<RecordSummary>,
    pub pins: Vec<PinSummary>,
    pub total_objects: usize,
    pub total_bytes: u64,
}

impl SeedState {
    pub fn empty(network: Network) -> Self {
        Self {
            schema_version: STATE_SCHEMA,
            network: network.name().to_owned(),
            records: BTreeMap::new(),
            pins: BTreeMap::new(),
        }
    }

    pub fn load(state_dir: &Path, expected_network: Option<Network>) -> Result<Self> {
        let path = state_dir.join("seeds.json");
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::empty(expected_network.unwrap_or(Network::Mainnet)));
            }
            Err(error) => {
                return Err(error).with_context(|| format!("read {}", path.display()));
            }
        };
        let state: Self =
            serde_json::from_slice(&bytes).with_context(|| format!("parse {}", path.display()))?;
        ensure!(
            state.schema_version == STATE_SCHEMA,
            "unsupported seeds.json schema version {}",
            state.schema_version
        );
        if let Some(net) = expected_network {
            ensure!(
                state.network == net.name(),
                "state directory is initialized for {}, not {}",
                state.network,
                net.name()
            );
        }
        Ok(state)
    }

    pub fn save(&self, state_dir: &Path) -> Result<()> {
        fs::create_dir_all(state_dir)?;
        let path = state_dir.join("seeds.json");
        let bytes = serde_json::to_vec_pretty(self)?;
        dodged_package::replace_file(&path, &bytes)
    }

    /// Iterates `(active_manifest_hex, progress)` over every tracked record and pin.
    fn all_entries(&self) -> impl Iterator<Item = (Option<&str>, &ReleaseProgress)> {
        self.records
            .values()
            .map(|r| (r.manifest.as_deref(), &r.progress))
            .chain(
                self.pins
                    .values()
                    .map(|p| (Some(p.manifest.as_str()), &p.progress)),
            )
    }

    /// Release roots that should be announced in Mainline DHT right now.
    pub fn announced_roots(&self) -> BTreeSet<Hash> {
        let mut roots = BTreeSet::new();
        for (manifest, progress) in self.all_entries() {
            if matches!(progress.status, SeedStatus::Seeding | SeedStatus::Downloading) {
                if let Some(hash) = manifest.and_then(|h| decode_hex32(h).ok()) {
                    roots.insert(hash);
                }
            }
        }
        roots
    }

    /// All object hashes currently referenced by any tracked record or pin.
    pub fn referenced_objects(&self) -> BTreeSet<Hash> {
        let mut used = BTreeSet::new();
        for (manifest, progress) in self.all_entries() {
            if let Some(hash) = manifest.and_then(|h| decode_hex32(h).ok()) {
                used.insert(hash);
            }
            for (hex_obj, _) in &progress.objects {
                if let Ok(hash) = decode_hex32(hex_obj) {
                    used.insert(hash);
                }
            }
        }
        used
    }

    /// Removes entries matching `target`. When `pin_only` is true, only removes
    /// a pinned manifest matching `target` without touching TON records whose
    /// active manifest happens to equal `target`.
    pub fn remove_target(&mut self, target: &Hash, pin_only: bool) -> usize {
        let key = hex::encode(target);
        let mut removed = 0;
        if !pin_only {
            if self.records.remove(&key).is_some() {
                removed += 1;
            }
            let matching_records: Vec<String> = self
                .records
                .iter()
                .filter(|(_, entry)| entry.manifest.as_deref() == Some(key.as_str()))
                .map(|(k, _)| k.clone())
                .collect();
            for k in matching_records {
                if self.records.remove(&k).is_some() {
                    removed += 1;
                }
            }
        }
        if self.pins.remove(&key).is_some() {
            removed += 1;
        }
        removed
    }

    /// Deletes every object in `store` not referenced by any remaining entry
    /// or `extra_keep`. Returns `(removed_count, freed_bytes)`.
    pub fn gc(&self, store: &PackStore, extra_keep: &BTreeSet<Hash>) -> (usize, u64) {
        let mut keep = self.referenced_objects();
        keep.extend(extra_keep.iter().copied());
        let mut count = 0usize;
        let mut freed = 0u64;
        for id in store.objects() {
            if !keep.contains(&id.0) {
                let bytes = store.status(id).map_or(0, |s| s.size);
                store.remove(id);
                count += 1;
                freed = freed.saturating_add(bytes);
            }
        }
        (count, freed)
    }

    pub fn snapshot(&self, store: Option<&PackStore>) -> SeedSnapshot {
        let (total_objects, total_bytes) = match store {
            Some(store) => (store.objects().len(), store_total_bytes(store)),
            None => {
                let mut unique = BTreeMap::<&str, u64>::new();
                for (_, progress) in self.all_entries() {
                    for (h, sz) in &progress.objects {
                        unique.insert(h.as_str(), *sz);
                    }
                }
                let bytes = unique.values().copied().fold(0u64, u64::saturating_add);
                (unique.len(), bytes)
            }
        };
        SeedSnapshot {
            network: self.network.clone(),
            records: self
                .records
                .values()
                .map(|r| RecordSummary {
                    game_key: r.game_key.clone(),
                    release_id: r.release_id,
                    manifest: r.manifest.clone(),
                    progress: ProgressSummary::from(&r.progress),
                })
                .collect(),
            pins: self
                .pins
                .values()
                .map(|p| PinSummary {
                    manifest: p.manifest.clone(),
                    progress: ProgressSummary::from(&p.progress),
                })
                .collect(),
            total_objects,
            total_bytes,
        }
    }
}

/// Total allocated bytes across every object (`Complete` and `Partial`) in `store`.
pub fn store_total_bytes(store: &PackStore) -> u64 {
    store
        .objects()
        .into_iter()
        .filter_map(|id| store.status(id).ok())
        .map(|s| s.size)
        .fold(0u64, u64::saturating_add)
}

/// Parsed user-supplied identifier for `add` / `remove`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ParsedTarget {
    /// Explicit TON record (`dodged://` or raw/user-friendly TON address).
    Record {
        game_key: Hash,
        network: Option<Network>,
    },
    /// Bare 64-char hex digest (game key for `add`, game key or manifest for `remove`).
    Hex(Hash),
}

pub fn decode_hex32(input: &str) -> Result<Hash> {
    GameKey::from_hex(input.trim())
        .map(|key| key.0)
        .with_context(|| format!("expected 64 hex characters, got {input:?}"))
}

/// Parses a `dodged://<net>/<GameKey>` link, a TON address (`0:<hex>` or
/// base64url `EQ…`/`UQ…`/`kQ…`/`0Q…`), or a 64-char hex digest.
pub fn parse_target(input: &str) -> Result<ParsedTarget> {
    let s = input.trim();
    if let Some(key) = GameKey::from_hex(s) {
        return Ok(ParsedTarget::Hex(key.0));
    }
    if s.get(..9)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("dodged://"))
    {
        let normalized = format!("dodged://{}", s[9..].trim_end_matches('/'));
        let (net_id, key) =
            parse_link(&normalized).context("expected dodged://<network>/<GameKey>")?;
        let network = match net_id {
            MAINNET => Network::Mainnet,
            TESTNET => Network::Testnet,
            other => bail!("unsupported network id in dodged:// link: {other}"),
        };
        return Ok(ParsedTarget::Record {
            game_key: key.0,
            network: Some(network),
        });
    }
    match (parse_address(s, MAINNET), parse_address(s, TESTNET)) {
        (Ok(key), Ok(_)) => Ok(ParsedTarget::Record {
            game_key: key.0,
            network: None,
        }),
        (Ok(key), Err(NotAddress::OtherNetwork)) => Ok(ParsedTarget::Record {
            game_key: key.0,
            network: Some(Network::Mainnet),
        }),
        (Err(NotAddress::OtherNetwork), Ok(key)) => Ok(ParsedTarget::Record {
            game_key: key.0,
            network: Some(Network::Testnet),
        }),
        (Err(NotAddress::OtherChain), _) | (_, Err(NotAddress::OtherChain)) => {
            bail!("record address must be in workchain 0")
        }
        _ => bail!(
            "unrecognized target {input:?}: pass dodged://<net>/<GameKey>, a TON address, or 64-char hex"
        ),
    }
}

/// Parses a public TON payout address (`EQ…`/`UQ…`/`kQ…`/`0Q…`/`0:…`) into its
/// 32-byte chain-0 account id for `DGWHO1` `tip_wallet`, verifying the friendly
/// network flag matches `network`.
pub fn parse_wallet_id(input: &str, network: Network) -> Result<[u8; 32]> {
    let s = input.trim();
    ensure!(
        s.contains(':') || s.len() == 48,
        "expected a TON address (EQ…/UQ…/kQ…/0:<hex>), got {input:?}"
    );
    match parse_address(s, network.id()) {
        Ok(key) => Ok(key.0),
        Err(NotAddress::OtherNetwork) => bail!(
            "payout wallet {input:?} belongs to the other TON network (expected {})",
            network.name()
        ),
        Err(NotAddress::OtherChain) => bail!("payout wallet must be in workchain 0"),
        Err(NotAddress::Unknown) => bail!("invalid TON payout wallet address: {input:?}"),
    }
}

/// Default state directory when `--state` and `DODGED_SEED_STATE` are unset.
pub fn default_state_dir() -> Result<PathBuf> {
    if let Some(env) = std::env::var_os("DODGED_SEED_STATE") {
        let path = PathBuf::from(env);
        ensure!(!path.as_os_str().is_empty(), "DODGED_SEED_STATE is empty");
        return Ok(path);
    }
    #[cfg(windows)]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            return Ok(PathBuf::from(local).join("DODGED-seed"));
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        return Ok(PathBuf::from(home).join(".dodged-seed"));
    }
    Ok(PathBuf::from("./dodged-seed-state"))
}

pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use dodged_net::ObjectId;

    use super::*;

    #[test]
    fn parses_dodged_links_hex_and_ton_addresses() -> Result<()> {
        let key = [0xABu8; 32];
        let hex_key = hex::encode(key);
        assert_eq!(
            parse_target(&format!("dodged://-239/{hex_key}"))?,
            ParsedTarget::Record {
                game_key: key,
                network: Some(Network::Mainnet),
            }
        );
        assert_eq!(
            parse_target(&format!("DODGED://-3/{hex_key}/"))?,
            ParsedTarget::Record {
                game_key: key,
                network: Some(Network::Testnet),
            }
        );
        assert_eq!(parse_target(&hex_key)?, ParsedTarget::Hex(key));
        assert_eq!(
            parse_target(&format!("0:{hex_key}"))?,
            ParsedTarget::Record {
                game_key: key,
                network: None,
            }
        );
        assert!(parse_target(&format!("-1:{hex_key}")).is_err());

        // Friendly TON addresses carry explicit mainnet/testnet flags.
        let addr = dodged_ton::chain0(key);
        let mainnet_friendly = addr.to_base64_url_flags(false, false);
        let testnet_friendly = addr.to_base64_url_flags(false, true);
        assert_eq!(
            parse_target(&mainnet_friendly)?,
            ParsedTarget::Record {
                game_key: key,
                network: Some(Network::Mainnet),
            }
        );
        assert_eq!(
            parse_target(&testnet_friendly)?,
            ParsedTarget::Record {
                game_key: key,
                network: Some(Network::Testnet),
            }
        );
        assert_eq!(parse_wallet_id(&mainnet_friendly, Network::Mainnet)?, key);
        assert!(parse_wallet_id(&mainnet_friendly, Network::Testnet).is_err());
        assert_eq!(parse_wallet_id(&testnet_friendly, Network::Testnet)?, key);
        assert!(parse_wallet_id(&testnet_friendly, Network::Mainnet).is_err());
        assert_eq!(parse_wallet_id(&format!("0:{hex_key}"), Network::Testnet)?, key);
        assert!(parse_wallet_id(&hex_key, Network::Mainnet).is_err());

        assert!(parse_target("dodged://99/abcd").is_err());
        assert!(parse_target("not-a-target").is_err());
        Ok(())
    }

    #[test]
    fn seeds_json_schema_remains_flat_and_backward_compatible() -> Result<()> {
        let key_a = hex::encode([1u8; 32]);
        let manifest_a = hex::encode([2u8; 32]);
        let legacy = serde_json::json!({
            "schemaVersion": 1,
            "network": "testnet",
            "records": {
                key_a.clone(): {
                    "gameKey": key_a,
                    "title": "Legacy Game",
                    "releaseId": 3,
                    "manifest": manifest_a,
                    "status": "seeding",
                    "bytesDone": 100,
                    "bytesTotal": 100,
                    "objects": [[manifest_a, 100]],
                    "lastError": null,
                    "updatedAt": 42
                }
            },
            "pins": {}
        });
        let parsed: SeedState = serde_json::from_value(legacy)?;
        let record = &parsed.records[&key_a];
        assert_eq!(record.progress.title, "Legacy Game");
        assert_eq!(record.release_id, 3);
        assert_eq!(record.progress.status, SeedStatus::Seeding);
        assert_eq!(record.progress.objects.len(), 1);

        let reserialized = serde_json::to_value(&parsed)?;
        let obj = &reserialized["records"][&key_a];
        assert!(obj.get("progress").is_none(), "progress must be flattened");
        assert_eq!(obj["title"], "Legacy Game");
        assert_eq!(obj["bytesTotal"], 100);
        Ok(())
    }

    #[test]
    fn state_persists_gc_preserves_shared_and_pin_only_remove_keeps_records() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = PackStore::open(dir.path().join("packs"))?.with_free_space_reserve(0);

        let put = |bytes: &[u8]| -> Result<(String, u64)> {
            let id = ObjectId::from(blake3::hash(bytes));
            let len = bytes.len() as u64;
            store.create(id, len)?;
            store.write_range(id, 0, bytes)?;
            Ok((id.hex(), len))
        };

        let (shared, shared_sz) = put(b"shared pack between two releases")?;
        let (only_a, only_a_sz) = put(b"pack belonging only to release A")?;
        let (only_b, only_b_sz) = put(b"pack belonging only to release B")?;

        let mut state = SeedState::empty(Network::Testnet);
        let key_a = hex::encode([1u8; 32]);
        let only_a_hash = decode_hex32(&only_a)?;
        state.records.insert(
            key_a.clone(),
            RecordEntry {
                game_key: key_a.clone(),
                release_id: 1,
                manifest: Some(only_a.clone()),
                progress: ReleaseProgress {
                    title: "Game A".into(),
                    status: SeedStatus::Seeding,
                    bytes_done: shared_sz + only_a_sz,
                    bytes_total: shared_sz + only_a_sz,
                    objects: vec![(shared.clone(), shared_sz), (only_a.clone(), only_a_sz)],
                    last_error: None,
                    updated_at: 1,
                },
            },
        );
        // Pin with the SAME manifest hash as Game A.
        state.pins.insert(
            only_a.clone(),
            PinEntry {
                manifest: only_a.clone(),
                progress: ReleaseProgress {
                    title: "Staged A".into(),
                    status: SeedStatus::Seeding,
                    bytes_done: shared_sz + only_a_sz,
                    bytes_total: shared_sz + only_a_sz,
                    objects: vec![(shared.clone(), shared_sz), (only_a.clone(), only_a_sz)],
                    last_error: None,
                    updated_at: 1,
                },
            },
        );
        let pin_b = hex::encode([2u8; 32]);
        state.pins.insert(
            pin_b.clone(),
            PinEntry {
                manifest: pin_b.clone(),
                progress: ReleaseProgress {
                    title: "Pin B".into(),
                    status: SeedStatus::Seeding,
                    bytes_done: shared_sz + only_b_sz,
                    bytes_total: shared_sz + only_b_sz,
                    objects: vec![(shared.clone(), shared_sz), (only_b.clone(), only_b_sz)],
                    last_error: None,
                    updated_at: 2,
                },
            },
        );
        state.save(dir.path())?;
        let mut reloaded = SeedState::load(dir.path(), Some(Network::Testnet))?;
        assert_eq!(reloaded, state);

        // `pin_only = true` removes ONLY the pin for `only_a` and keeps Game A record intact.
        assert_eq!(reloaded.remove_target(&only_a_hash, true), 1);
        assert!(reloaded.records.contains_key(&key_a));
        assert!(!reloaded.pins.contains_key(&only_a));

        // Removing Game A removes only_a but keeps shared (still referenced by Pin B).
        assert_eq!(reloaded.remove_target(&[1u8; 32], false), 1);
        let (removed, freed) = reloaded.gc(&store, &BTreeSet::new());
        assert_eq!(removed, 1);
        assert_eq!(freed, only_a_sz);
        assert!(store.status(ObjectId::from_bytes(only_a_hash)).is_err());
        assert!(store.status(ObjectId::from_bytes(decode_hex32(&shared)?)).is_ok());
        assert!(store.status(ObjectId::from_bytes(decode_hex32(&only_b)?)).is_ok());

        // Removing Pin B frees both shared and only_b.
        assert_eq!(reloaded.remove_target(&[2u8; 32], false), 1);
        let (removed2, freed2) = reloaded.gc(&store, &BTreeSet::new());
        assert_eq!(removed2, 2);
        assert_eq!(freed2, shared_sz + only_b_sz);
        assert!(store.objects().is_empty());
        Ok(())
    }
}
