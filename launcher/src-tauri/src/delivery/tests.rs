//! Fixtures shared by the tests of `delivery` (a sink role, loopback
//! endpoints, a v3 package, a state in a temporary folder) and the testnet
//! stand that installs a release from a public seed.

mod downloads;
mod handoff;
mod install;
mod package;
mod release;
mod role;

use super::release::*;
use super::*;
use dodged_core::{PackLibrary, Paths};
use dodged_ipc::{Event, ObjectHash, ObjectSize, Request};
use dodged_net::{
    object_size, sealed_object_path, DirectPeer, ObjectId, PackStore, PackSwarmDownloader,
};
use dodged_package::MAX_MANIFEST_BYTES;
use dodged_roles::{RestartPolicy, RoleSpec, RoleSupervisor};
use dodged_sdk_proto::ids::GameKey;
use iroh::endpoint::presets;
use iroh::{Endpoint, EndpointAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

/// What the tests of the modules above reach of the private delivery state.
impl Delivery {
    /// A delivery with no showcase above it: no hint is known.
    pub(crate) fn alone() -> Self {
        Self::default()
    }

    /// A notice, as delivery tells it to its listeners.
    pub(crate) fn notify(&self, notice: Notice) {
        self.tell(notice);
    }

    /// The library, to arrange a fixture in it.
    pub(crate) fn library_mut<T>(
        &self,
        f: impl FnOnce(&mut PackLibrary) -> anyhow::Result<T>,
    ) -> Result<T, String> {
        self.with_library(f)
    }

    /// The local preparation of `game` ended, as the games module ends it:
    /// its chain, when all its packs lie in the library, is marked prepared.
    pub(crate) fn prepare(&self, game: GameKey) {
        self.with_library(|library| prepared(library, game))
            .unwrap();
    }

    /// What a new process of the role is told after its `Start`.
    pub(crate) fn told_at_start(&self) -> Vec<Request> {
        self.restore_requests()
    }

    /// The requests sent to the role so far.
    pub(crate) fn sent_requests(&self) -> Vec<Request> {
        self.sent.lock().unwrap().clone()
    }

    /// A role that takes every request and answers nothing.
    pub(crate) fn with_sink_role(&self) {
        attach_sink_role(self).unwrap();
    }

    /// An object download of `game` (none: of the showcase) that still runs.
    pub(crate) fn downloading(&self, game: Option<GameKey>, hash: ObjectHash) {
        let mut network = self.network.lock().unwrap();
        network.reserve(game, hash, ObjectSize::Exact(1));
    }

    /// The counter of operation tokens at its end.
    pub(crate) fn exhaust_tokens(&self) {
        self.operations.lock().unwrap().next = u64::MAX;
    }

    /// A preparation of `game` is intended to start by itself, started or not.
    pub(crate) fn intends(&self, game: GameKey) -> bool {
        let operations = self.operations.lock().unwrap();
        operations.installs.contains_key(&game)
    }

    /// The release gate for real: an unread game does not pass (`Book::strict`).
    pub(crate) fn strict(&self) {
        self.releases.lock().unwrap().strict = true;
    }

    /// As a removal of `game` counts: operations begun before it are no
    /// longer current.
    pub(crate) fn bump_removal(&self, game: GameKey) {
        *self
            .network
            .lock()
            .unwrap()
            .removals
            .entry(game)
            .or_default() += 1;
    }
}

/// The one short way of the tests to "the game is installed", by the steps a
/// real install ends with: the pack list of the chain of `game` and, once
/// every pack of it lies in the library, the mark of a finished preparation
/// (`mark_prepared`). Until the packs are there the release is not
/// installed; [`prepared`] marks it after they arrived.
pub(crate) fn mark_installed(
    library: &mut PackLibrary,
    game: GameKey,
    packs: Vec<(ObjectHash, u64)>,
) -> anyhow::Result<()> {
    library.set_packs(game, packs)?;
    prepared(library, game)
}

/// The mark of a finished preparation on the chain of `game`, when all its
/// packs lie in the library.
pub(crate) fn prepared(library: &mut PackLibrary, game: GameKey) -> anyhow::Result<()> {
    let chain = library.chain(game).context("the release is not started")?;
    let (manifest, planned) = (chain.manifest, !chain.packs.is_empty());
    if planned && library.missing_packs(game).is_empty() {
        library.mark_prepared(game, manifest, "0".repeat(64))?;
    }
    Ok(())
}

/// A test game: the GameKey of record `gameId` `n` of the testnet family.
pub(crate) fn test_game(n: u64) -> GameKey {
    crate::ton_reads::game_key_by_id(n).unwrap()
}

/// Test games in the order of the library (by GameKey).
pub(crate) fn sorted(ids: &[u64]) -> Vec<GameKey> {
    let mut games: Vec<_> = ids.iter().map(|&n| test_game(n)).collect();
    games.sort();
    games
}

pub(super) fn attach_sink_role(state: &Delivery) -> anyhow::Result<()> {
    let executable = PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot"))
        .join("System32/WindowsPowerShell/v1.0/powershell.exe");
    let spec = RoleSpec {
        executable,
        args: [
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "[Console]::OpenStandardInput().CopyTo([IO.Stream]::Null)",
        ]
        .map(Into::into)
        .to_vec(),
        start: Request::Shutdown,
        isolation: dodged_roles::RoleIsolation::JobObject,
        stderr_log: None,
    };
    let supervisor = RoleSupervisor::spawn(spec, RestartPolicy::default())?;
    *state.role.lock().unwrap() = Some(RoleHandle {
        supervisor,
        stop: Arc::new(AtomicBool::new(false)),
    });
    Ok(())
}

pub(super) async fn loopback_endpoint() -> anyhow::Result<Endpoint> {
    Ok(Endpoint::builder(presets::Minimal)
        .relay_mode(iroh::RelayMode::Disabled)
        .bind()
        .await?)
}

pub(super) fn loopback(endpoint: &Endpoint) -> EndpointAddr {
    let port = endpoint
        .bound_sockets()
        .iter()
        .find(|addr| addr.is_ipv4())
        .expect("ipv4 socket")
        .port();
    EndpointAddr::new(endpoint.id()).with_ip_addr((std::net::Ipv4Addr::LOCALHOST, port).into())
}

/// A v3 game root and its `content.json`: `files` as `(path, bytes)`
/// without packs, entrypoint `Game.exe`; with `declaration`, `byoa/1`
/// and `originalAssets`. The root names the record `game_key`.
pub(crate) fn v3_package(
    game_key: &dodged_package::Hash,
    files: &[(&str, &[u8])],
    declaration: Option<&[u8]>,
    page: serde_json::Value,
) -> (Vec<u8>, Vec<u8>) {
    let reference = |bytes: &[u8]| serde_json::json!({"blake3": hex::encode(blake3::hash(bytes).as_bytes()), "size": bytes.len()});
    let files: Vec<_> = files
        .iter()
        .map(|(path, bytes)| {
            serde_json::json!({"path": path, "size": bytes.len(),
                "blake3": hex::encode(blake3::hash(bytes).as_bytes())})
        })
        .collect();
    let content = serde_json::to_vec(&serde_json::json!({"files": files, "packs": []})).unwrap();
    let mut manifest = serde_json::json!({"format":3,"kind":"game","gameKey":hex::encode(game_key),
        "version":"fixture","requires":["native-windows-x64/1"],"permissions":{},"page":page,
        "payload":{"entrypoint":"Game.exe","content":reference(&content)}});
    if let Some(declaration) = declaration {
        manifest["requires"] = serde_json::json!(["native-windows-x64/1", "byoa/1"]);
        manifest["payload"]["originalAssets"] = reference(declaration);
    }
    (serde_json::to_vec_pretty(&manifest).unwrap(), content)
}

/// Sharing state with its library in a temporary folder.
pub(super) fn temp_state(root: &Path) -> anyhow::Result<(Delivery, Paths)> {
    let paths = Paths::for_test(root);
    let state = Delivery::alone();
    *state.library.lock().unwrap() = Some(PackLibrary::open(&paths)?);
    Ok((state, paths))
}

pub(super) fn completed(request_id: u64, hash: ObjectHash) -> Event {
    Event::DownloadComplete {
        request_id,
        hash,
        total_bytes: 1,
        downloaded_bytes: 1,
        providers_used: 1,
    }
}

pub(super) fn active(state: &Delivery) -> ObjectHash {
    state
        .with_library(|library| Ok(library.releases()[&test_game(5)].manifest))
        .unwrap()
}

/// Release 1 of game 5 with packs `shared` and `old`, then an update to
/// manifest `[9; 32]` with `shared` and `new`.
pub(super) fn installed_with_update(
    state: &Delivery,
    old: ObjectHash,
    new: (ObjectHash, u64),
) -> anyhow::Result<()> {
    state
        .with_library(|library| {
            library.start_release(test_game(5), [1; 32], 1)?;
            for hash in [[2; 32], old] {
                std::fs::write(library.pack_path(&hash), b"x")?;
            }
            mark_installed(library, test_game(5), vec![([2; 32], 1), (old, 1)])?;
            assert!(!library.start_release(test_game(5), [9; 32], 2)?);
            mark_installed(library, test_game(5), vec![([2; 32], 1), new])
        })
        .map_err(anyhow::Error::msg)
}

/// External end-to-end check over the internet, not loopback: purchase of
/// the paid game `DODGED_E2E_GAME` (default 1) on the launcher path
/// (`ton_reads::tests::e2e_purchase`: Receipt paid, «Мои игры») →
/// release → manifest → packs from a public seed found in Mainline DHT,
/// direct only → install into a library in a temporary data root.
/// Downloads use the role's lookup values (§4.3). The family
/// `dodged-open-1` has no catalog index in StoreRoot; the game is named.
/// `cargo test --release -p dodged testnet_e2e_installs -- --ignored --nocapture`
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "waits for P2: the test records of C3a name no published package yet; Mainline DHT, a public seed, spends test GRAM"]
async fn testnet_e2e_installs_release_from_public_seed() -> anyhow::Result<()> {
    use dodged_net::{content_key, MainlineBackend};
    use std::time::Instant;
    let root = tempfile::tempdir()?;
    let (state, paths) = temp_state(root.path())?;
    let cache = root.path().join("cache");
    let store = PackStore::open(&cache)?;
    let mut bootstrap = Vec::new();
    for node in dodged_net::MAINLINE_BOOTSTRAP {
        bootstrap.extend(tokio::net::lookup_host(node).await?);
    }
    let any = std::net::SocketAddr::from((std::net::Ipv6Addr::UNSPECIFIED, 0));
    let dht = MainlineBackend::bind(any, &bootstrap, None).await?;
    let client = loopback_endpoint().await?;
    // Seeds announce the release root (protocol §5.2), not each object.
    let fetch = |label: String, root: ObjectHash, hash: ObjectHash, size: ObjectSize| {
        let (dht, client, store) = (&dht, client.clone(), store.clone());
        async move {
            let started = Instant::now();
            let key = content_key(&root);
            let found = dht.find_providers(key, Duration::from_secs(5), 8).await;
            let lookup = started.elapsed();
            let stats = dht.stats();
            // Internet only: the seed's Tailscale address (100.64.0.0/10)
            // is dropped, the other published addresses stay.
            let tailnet = |addr: &std::net::SocketAddr| match addr.ip() {
                std::net::IpAddr::V4(ip) => ip.octets()[0] == 100 && ip.octets()[1] & 0xc0 == 64,
                std::net::IpAddr::V6(_) => false,
            };
            let peers = found
                .into_iter()
                .filter_map(|mut provider| {
                    provider.record.addrs.retain(|addr| !tailnet(addr));
                    provider.full_addr(&[]).map(DirectPeer::new)
                })
                .collect::<Vec<_>>();
            println!(
                "{label}: DHT {:.2} s, providers {}, routing table v4 {} v6 {}",
                lookup.as_secs_f64(),
                peers.len(),
                stats.routing_table_size,
                stats.routing_table_size_v6
            );
            let object = ObjectId::from_bytes(hash);
            let started = Instant::now();
            let size = object_size(&client, &store, &peers, object, size).await?;
            let report = PackSwarmDownloader::new(client, store, peers)?
                .download(object, size)
                .await?;
            let seconds = started.elapsed().as_secs_f64();
            println!(
                "{label}: {size} bytes in {seconds:.2} s = {:.1} MiB/s, providers used {}",
                size as f64 / 1048576.0 / seconds,
                report.providers_used
            );
            anyhow::Ok(())
        }
    };

    let game_id = std::env::var("DODGED_E2E_GAME")
        .ok()
        .and_then(|id| id.parse().ok())
        .unwrap_or(1);
    let game = crate::ton_reads::game_key_by_id(game_id)?;
    tokio::task::spawn_blocking(move || crate::ton_reads::tests::e2e_purchase(game)).await??;

    let (manifest, release_id) = release_manifest(game, &crate::ton_reads::release_record(game)?)
        .map_err(anyhow::Error::msg)?;
    let bound = ObjectSize::Bounded(MAX_MANIFEST_BYTES);
    fetch("manifest".into(), manifest, manifest, bound).await?;
    // A v3 root, then its content.json and declaration, then the files.
    let game_key = game.0;
    let dirs = [cache.clone()];
    if let ReleasePlan::Descriptors(missing) =
        release_plan(&dirs, &manifest, &game_key).map_err(anyhow::Error::msg)?
    {
        for (hash, size) in missing {
            fetch("descriptor".into(), manifest, hash, ObjectSize::Exact(size)).await?;
        }
    }
    let ReleasePlan::Objects(packs) =
        release_plan(&dirs, &manifest, &game_key).map_err(anyhow::Error::msg)?
    else {
        anyhow::bail!("descriptors are still missing");
    };
    let library = |f: &dyn Fn(&mut PackLibrary) -> anyhow::Result<()>| {
        state
            .with_library(|library| f(library))
            .map_err(anyhow::Error::msg)
    };
    library(&|library| library.start_release(game, manifest, release_id).map(drop))?;
    library(&|library| mark_installed(library, game, packs.clone()))?;
    for (hash, size) in &packs {
        fetch(
            format!("pack {}", hex::encode(&hash[..4])),
            manifest,
            *hash,
            ObjectSize::Exact(*size),
        )
        .await?;
    }
    let started = Instant::now();
    state
        .install_release(game, &cache)
        .map_err(anyhow::Error::msg)?;
    println!("install: {:.2} s", started.elapsed().as_secs_f64());
    let installed = state.with_library(|library| Ok(library.installed_games()));
    assert_eq!(installed.map_err(anyhow::Error::msg)?, vec![game]);
    for (hash, size) in packs {
        let path = sealed_object_path(&paths.library_packs(), ObjectId::from_bytes(hash));
        let mut hasher = blake3::Hasher::new();
        let read = std::io::copy(&mut std::fs::File::open(&path)?, &mut hasher)?;
        assert_eq!((read, *hasher.finalize().as_bytes()), (size, hash));
        println!(
            "library: {} {size} bytes, BLAKE3 matches",
            hex::encode(hash)
        );
    }
    client.close().await;
    Ok(())
}
