//! Synthetic package v3 delivery only: no original installation or game process.
use super::super::release::*;
use super::super::*;
use dodged_core::game::GameIdentity;
use dodged_core::Paths;
use dodged_ipc::{Event, ObjectHash, ObjectSize, Request};
use dodged_net::{
    object_size, sealed_object_path, DirectBlobsProtocol, DirectPeer, ObjectId, PackBlobStore,
    PackStore, PackSwarmDownloader, ServeController, BLOBS_ALPN,
};
use dodged_package::MAX_MANIFEST_BYTES;
use dodged_sdk_proto::ids::GameKey;
use iroh::protocol::Router;
use serde_json::json;
use std::path::{Path, PathBuf};

const KEY: ObjectHash = [0x5a; 32];
/// The game whose manifests name `KEY`.
const GAME: GameKey = GameKey(KEY);

struct Fixture {
    manifest: Vec<u8>,
    content: Vec<u8>,
    declaration: Vec<u8>,
    payload: Vec<u8>,
    original: ObjectHash,
}
fn hash(bytes: &[u8]) -> ObjectHash {
    *blake3::hash(bytes).as_bytes()
}
fn fixture() -> Fixture {
    let payload = b"synthetic publisher game bytes; never executed".to_vec();
    let original = hash(b"private original fixture never delivered");
    let declaration = serde_json::to_vec(&json!({"schema":1,"profile":"fixture-v1","sources":[{
        "id":"orig","product":{"provider":"steam","appId":480},
        "variants":[{"id":"fixture","files":[{"path":"Addons/private.pbo","size":b"private original fixture never delivered".len(),"blake3":hex::encode(original)}]}]
    }]})).unwrap();
    let (mut manifest, content) = super::v3_package(
        &KEY,
        &[
            ("Game.exe", &payload),
            ("same.dll", &payload),
            ("empty.txt", b""),
        ],
        Some(&declaration),
        json!({"title": "Fixture"}),
    );
    manifest.push(b'\n'); // Exact publisher bytes are retained, not reserialized.
    Fixture {
        manifest,
        content,
        declaration,
        payload,
        original,
    }
}
fn cache(root: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    let path = sealed_object_path(root, ObjectId::from_bytes(hash(bytes)));
    std::fs::create_dir_all(path.parent().unwrap())?;
    std::fs::write(path, bytes)?;
    Ok(())
}
fn state(root: &Path) -> anyhow::Result<Delivery> {
    let paths = Paths::for_test(root);
    let state = Delivery::alone();
    state.open_library(&paths).map_err(anyhow::Error::msg)?;
    Ok(state)
}
fn objects(dirs: &[PathBuf], manifest: &ObjectHash) -> anyhow::Result<Vec<(ObjectHash, u64)>> {
    match release_plan(dirs, manifest, &KEY).map_err(anyhow::Error::msg)? {
        ReleasePlan::Objects(objects) => Ok(objects),
        plan => anyhow::bail!("descriptors are missing: {plan:?}"),
    }
}

#[test]
fn plan_waits_for_descriptors_then_keeps_exact_root_and_only_unique_nonempty_objects(
) -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let f = fixture();
    let dirs = [temp.path().to_path_buf()];
    cache(temp.path(), &f.manifest)?;
    assert_eq!(
        release_plan(&dirs, &hash(&f.manifest), &KEY).map_err(anyhow::Error::msg)?,
        ReleasePlan::Descriptors(vec![
            (hash(&f.content), f.content.len() as u64),
            (hash(&f.declaration), f.declaration.len() as u64),
        ])
    );
    cache(temp.path(), &f.content)?;
    assert_eq!(
        release_plan(&dirs, &hash(&f.manifest), &KEY).map_err(anyhow::Error::msg)?,
        ReleasePlan::Descriptors(vec![(hash(&f.declaration), f.declaration.len() as u64)])
    );
    cache(temp.path(), &f.declaration)?;
    let plan = objects(&dirs, &hash(&f.manifest))?;
    assert_eq!(
        plan,
        vec![
            (hash(&f.content), f.content.len() as u64),
            (hash(&f.declaration), f.declaration.len() as u64),
            (hash(&f.payload), f.payload.len() as u64),
            (hash(&f.manifest), f.manifest.len() as u64)
        ]
    );
    assert!(!plan
        .iter()
        .any(|(root, _)| *root == f.original || *root == hash(b"")));
    // Hash-check the actual cached bytes again, even after the first valid read.
    let path = sealed_object_path(temp.path(), ObjectId::from_bytes(hash(&f.manifest)));
    std::fs::write(path, b"tampered")?;
    assert!(release_plan(&dirs, &hash(&f.manifest), &KEY)
        .unwrap_err()
        .contains("manifestHash"));
    Ok(())
}

/// The root's completion queues its descriptors; their completion queues the
/// files. The objects are in the test library, so the role's real cache is
/// only looked at, never written.
#[test]
fn root_completion_queues_descriptors_and_their_completion_queues_files() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let f = fixture();
    let state = state(temp.path())?;
    super::attach_sink_role(&state)?;
    let completed = |request_id, hash| Event::DownloadComplete {
        request_id,
        hash,
        total_bytes: 0,
        downloaded_bytes: 0,
        providers_used: 0,
    };
    let sent_hashes = |state: &Delivery| -> Vec<ObjectHash> {
        state
            .sent
            .lock()
            .unwrap()
            .iter()
            .filter_map(|request| match request {
                Request::Download(spec) => Some(spec.hash),
                _ => None,
            })
            .collect()
    };
    state
        .with_library(|library| {
            library.bind_identity(
                GAME,
                GameIdentity {
                    network: "ton-testnet".into(),
                    store_root: format!("0:{}", "a".repeat(64)),
                    game_sale: format!("0:{}", hex::encode(KEY)),
                },
            )?;
            library.start_release(GAME, hash(&f.manifest), 1)?;
            std::fs::write(library.pack_path(&hash(&f.manifest)), &f.manifest)?;
            Ok(())
        })
        .map_err(anyhow::Error::msg)?;
    let root = state.network.lock().unwrap().reserve(
        Some(GAME),
        hash(&f.manifest),
        ObjectSize::Bounded(MAX_MANIFEST_BYTES),
    );
    assert!(state
        .continue_release(&completed(root, hash(&f.manifest)))
        .is_none());
    assert_eq!(
        sent_hashes(&state),
        vec![hash(&f.content), hash(&f.declaration)]
    );
    let requests: Vec<_> = state
        .network
        .lock()
        .unwrap()
        .manifests
        .keys()
        .copied()
        .collect();
    assert_eq!(requests.len(), 2);
    state
        .with_library(|library| {
            std::fs::write(library.pack_path(&hash(&f.content)), &f.content)?;
            std::fs::write(library.pack_path(&hash(&f.declaration)), &f.declaration)?;
            Ok(())
        })
        .map_err(anyhow::Error::msg)?;
    state.sent.lock().unwrap().clear();
    assert!(state
        .continue_release(&completed(requests[0], hash(&f.content)))
        .is_none());
    // Everything but the payload is already in the library.
    assert_eq!(sent_hashes(&state), vec![hash(&f.payload)]);
    state
        .with_library(|library| {
            assert_eq!(library.chain(GAME).unwrap().packs.len(), 4);
            Ok(())
        })
        .map_err(anyhow::Error::msg)?;
    // A content.json that does not match its root fails its own request.
    state.sent.lock().unwrap().clear();
    let other = state.network.lock().unwrap().reserve(
        Some(GAME),
        hash(&f.manifest),
        ObjectSize::Bounded(MAX_MANIFEST_BYTES),
    );
    state
        .with_library(|library| {
            library.set_packs(GAME, vec![])?;
            std::fs::write(library.pack_path(&hash(&f.content)), b"{}")?;
            Ok(())
        })
        .map_err(anyhow::Error::msg)?;
    let failure = state
        .continue_release(&completed(other, hash(&f.manifest)))
        .expect("refused content");
    assert!(matches!(failure, Event::DownloadFailed { request_id, .. } if request_id == other));
    Ok(())
}

/// Each descriptor's completion plans the release again: the declaration
/// still downloading when `content.json` finishes is not requested twice, and
/// neither is a file when both descriptors finish with the same plan.
#[test]
fn two_descriptors_of_a_root_queue_every_object_once() -> anyhow::Result<()> {
    let f = fixture();
    // The declaration arrives after `content.json` was handled, or with it.
    for together in [false, true] {
        let temp = tempfile::tempdir()?;
        let state = state(temp.path())?;
        super::attach_sink_role(&state)?;
        let write = |bytes: &[u8]| {
            state
                .with_library(|library| Ok(std::fs::write(library.pack_path(&hash(bytes)), bytes)?))
                .map_err(anyhow::Error::msg)
        };
        state
            .with_library(|library| {
                library.bind_identity(
                    GAME,
                    GameIdentity {
                        network: "ton-testnet".into(),
                        store_root: format!("0:{}", "a".repeat(64)),
                        game_sale: format!("0:{}", hex::encode(KEY)),
                    },
                )?;
                library.start_release(GAME, hash(&f.manifest), 1).map(drop)
            })
            .map_err(anyhow::Error::msg)?;
        write(&f.manifest)?;
        let root = state.network.lock().unwrap().reserve(
            Some(GAME),
            hash(&f.manifest),
            ObjectSize::Bounded(MAX_MANIFEST_BYTES),
        );
        // A completion as the monitor of the role handles it.
        let finish = |request_id, object| {
            let event = super::completed(request_id, object);
            assert!(state.continue_release(&event).is_none());
            state.apply_event(event);
        };
        let requested = || -> Vec<(u64, ObjectHash)> {
            let sent = state.sent.lock().unwrap();
            let downloads = sent.iter().filter_map(|request| match request {
                Request::Download(spec) => Some((spec.request_id, spec.hash)),
                _ => None,
            });
            downloads.collect()
        };
        finish(root, hash(&f.manifest));
        let descriptors = requested();
        assert_eq!(descriptors.len(), 2);
        write(&f.content)?;
        if together {
            write(&f.declaration)?;
        }
        finish(descriptors[0].0, hash(&f.content));
        write(&f.declaration)?;
        finish(descriptors[1].0, hash(&f.declaration));
        let hashes: Vec<_> = requested().into_iter().map(|(_, hash)| hash).collect();
        assert_eq!(
            hashes,
            vec![hash(&f.content), hash(&f.declaration), hash(&f.payload)],
            "together: {together}"
        );
    }
    Ok(())
}

#[test]
fn exact_object_completion_does_not_restart_plan_expansion() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let f = fixture();
    for bytes in [&f.manifest, &f.content, &f.declaration] {
        cache(temp.path(), bytes)?;
    }
    let plan = objects(&[temp.path().to_path_buf()], &hash(&f.manifest))?;
    // A role may report the cached exact root before either new payload
    // object, or last. Only a request in `manifests` expands the plan.
    for reverse in [false, true] {
        let state = state(
            &temp
                .path()
                .join(if reverse { "reverse" } else { "forward" }),
        )?;
        let mut requests = plan
            .iter()
            .map(|(hash, size)| {
                let id = state.network.lock().unwrap().reserve(
                    Some(GAME),
                    *hash,
                    ObjectSize::Exact(*size),
                );
                (id, *hash, *size)
            })
            .collect::<Vec<_>>();
        if reverse {
            requests.reverse();
        }
        assert!(state.network.lock().unwrap().manifests.is_empty());
        for (request_id, hash, total_bytes) in requests {
            let event = Event::DownloadComplete {
                request_id,
                hash,
                total_bytes,
                downloaded_bytes: 0,
                providers_used: 0,
            };
            assert!(state.continue_release(&event).is_none());
            state.apply_event(event.clone());
            state.apply_event(event); // Duplicate terminal event remains harmless.
        }
        assert!(state
            .network
            .lock()
            .unwrap()
            .downloads
            .values()
            .all(|download| download.state == DownloadState::Completed));
        assert!(state.sent.lock().unwrap().is_empty());
    }
    Ok(())
}

#[test]
fn delivery_moves_verified_root_content_and_declaration_without_activating_game(
) -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let f = fixture();
    let cache_root = temp.path().join("cache");
    for bytes in [&f.manifest, &f.content, &f.declaration, &f.payload] {
        cache(&cache_root, bytes)?;
    }
    let plan = objects(&[cache_root.clone()], &hash(&f.manifest))?;
    let state = state(&temp.path().join("library"))?;
    state
        .with_library(|library| {
            library.start_release(GAME, hash(&f.manifest), 1)?;
            library.set_packs(GAME, plan)
        })
        .map_err(anyhow::Error::msg)?;
    state
        .install_release(GAME, &cache_root)
        .map_err(anyhow::Error::msg)?;
    state
        .with_library(|library| {
            assert!(library.missing_packs(GAME).is_empty());
            assert!(!library.chain(GAME).unwrap().installed);
            assert!(library.chain(GAME).unwrap().preparation.is_none());
            assert_eq!(
                std::fs::read(library.pack_path(&hash(&f.manifest)))?,
                f.manifest
            );
            let package = library.package(GAME, false)?;
            assert_eq!(
                package
                    .decode_original_assets(&std::fs::read(
                        library.pack_path(&hash(&f.declaration))
                    )?)?
                    .sources[0]
                    .product
                    .app_id(),
                480
            );
            assert!(!library.pack_path(&f.original).exists());
            Ok(())
        })
        .map_err(anyhow::Error::msg)?;
    // Resume after the CAS handoff needs no second network transfer.
    assert!(state
        .pending_downloads(GAME)
        .map_err(anyhow::Error::msg)?
        .is_empty());
    state
        .install_release(GAME, &cache_root)
        .map_err(anyhow::Error::msg)?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bounded_root_is_reused_as_exact_object_after_peer_disconnect() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let f = fixture();
    let provider_store = PackStore::open(temp.path().join("provider"))?.with_free_space_reserve(0);
    for bytes in [&f.manifest, &f.content, &f.declaration, &f.payload] {
        let id = ObjectId::from_bytes(hash(bytes));
        provider_store.create(id, bytes.len() as u64)?;
        provider_store.write_range(id, 0, bytes)?;
    }
    let provider = Router::builder(super::loopback_endpoint().await?)
        .accept(
            BLOBS_ALPN,
            DirectBlobsProtocol::with_controller(
                &PackBlobStore::new(provider_store),
                ServeController::new(Default::default())?,
            ),
        )
        .spawn();
    let peers = vec![DirectPeer::new(super::loopback(provider.endpoint()))];
    let client = super::loopback_endpoint().await?;
    let cache_root = temp.path().join("client");
    let store = PackStore::open(&cache_root)?.with_free_space_reserve(0);
    let id = ObjectId::from_bytes(hash(&f.manifest));
    let size = object_size(
        &client,
        &store,
        &peers,
        id,
        ObjectSize::Bounded(MAX_MANIFEST_BYTES),
    )
    .await?;
    PackSwarmDownloader::new(client.clone(), store.clone(), peers.clone())?
        .download(id, size)
        .await?;
    let dirs = [cache_root.clone()];
    let ReleasePlan::Descriptors(descriptors) =
        release_plan(&dirs, &hash(&f.manifest), &KEY).map_err(anyhow::Error::msg)?
    else {
        anyhow::bail!("descriptors are not in the cache yet");
    };
    for (hash, size) in descriptors {
        PackSwarmDownloader::new(client.clone(), store.clone(), peers.clone())?
            .download(ObjectId::from_bytes(hash), size)
            .await?;
    }
    let plan = objects(&dirs, &hash(&f.manifest))?;
    for (hash, size) in &plan {
        PackSwarmDownloader::new(client.clone(), store.clone(), peers.clone())?
            .download(ObjectId::from_bytes(*hash), *size)
            .await?;
    }
    provider.shutdown().await?;
    for (hash, size) in plan {
        let id = ObjectId::from_bytes(hash);
        let exact = object_size(&client, &store, &[], id, ObjectSize::Exact(size)).await?;
        let reused = PackSwarmDownloader::new(client.clone(), store.clone(), Vec::new())?
            .download(id, exact)
            .await?;
        assert_eq!(reused.downloaded_bytes, 0);
        assert_eq!(reused.providers_used, 0);
    }
    assert_eq!(store.objects().len(), 4);
    assert!(!store.objects().contains(&ObjectId::from_bytes(f.original)));
    assert_eq!(
        std::fs::read(sealed_object_path(&cache_root, id))?,
        f.manifest
    );
    client.close().await;
    Ok(())
}

/// The manifest of a release of `KEY` whose `content.json` is `content`.
fn release_manifest(content: &[u8], blocks: bool) -> Vec<u8> {
    let requires: &[&str] = match blocks {
        true => &["native-windows-x64/1", "blocks/1"],
        false => &["native-windows-x64/1"],
    };
    serde_json::to_vec(
        &json!({"format":3,"kind":"game","gameKey":hex::encode(KEY),
            "version":"fixture","requires":requires,"permissions":{},"page":{"title":"x"},
            "payload":{"entrypoint":"Game.exe","content":{"blake3":hex::encode(hash(content)),"size":content.len()}}}),
    )
    .unwrap()
}

/// Installs the release `previous` (manifest, `content.json`) with its
/// `packs` and starts `candidate` as its update: the descriptors of the
/// update are in the download cache of the default library, its pack list
/// is in the journal. Returns the delivery and the cache root.
fn started_update(
    root: &Path,
    previous: (&[u8], &[u8]),
    packs: &[&[u8]],
    candidate: (&[u8], &[u8]),
) -> anyhow::Result<(Delivery, PathBuf)> {
    let state = state(&root.join("main"))?;
    let paths = Paths::for_test(root.join("main"));
    let cache_root = paths.downloads_of(&paths.library);
    cache(&cache_root, candidate.0)?;
    cache(&cache_root, candidate.1)?;
    let plan = objects(&[cache_root.clone()], &hash(candidate.0))?;
    state
        .with_library(|library| {
            library.start_release(GAME, hash(previous.0), 1)?;
            let mut installed = Vec::new();
            for bytes in [previous.0, previous.1].iter().chain(packs) {
                std::fs::write(library.pack_path(&hash(bytes)), bytes)?;
                installed.push((hash(bytes), bytes.len() as u64));
            }
            library.set_packs(GAME, installed)?;
            library.mark_prepared(GAME, hash(previous.0), "ab".repeat(32))?;
            library.commit_update(GAME)?;
            library.start_release(GAME, hash(candidate.0), 2)?;
            library.set_packs(GAME, plan)?;
            assert!(!library.pack_path(&hash(candidate.0)).exists());
            Ok(())
        })
        .map_err(anyhow::Error::msg)?;
    Ok((state, cache_root))
}

/// The role's part of an update: `pack` is put together from the `base`
/// pieces of library packs and the rest comes from a peer that has it.
/// Returns the bytes that came from the peer.
async fn fetch_with_base(
    root: &Path,
    cache_root: &Path,
    pack: &[u8],
    base: &[dodged_ipc::BasePiece],
) -> anyhow::Result<u64> {
    use dodged_net::{import_from_base, OutboardProtocol, OUTBOARD_ALPN};
    let id = ObjectId::from_bytes(hash(pack));
    let spec = dodged_ipc::DownloadSpec {
        library: 0,
        request_id: 1,
        hash: hash(pack),
        size: ObjectSize::Exact(pack.len() as u64),
        peers: Vec::new(),
        base: base.to_vec(),
        roots: Vec::new(),
    };
    spec.validate().map_err(anyhow::Error::msg)?;
    let provider_store =
        PackStore::open(root.join(format!("provider-{}", hex::encode(hash(pack)))))?
            .with_free_space_reserve(0);
    provider_store.create(id, pack.len() as u64)?;
    provider_store.write_range(id, 0, pack)?;
    let provider = Router::builder(super::loopback_endpoint().await?)
        .accept(
            BLOBS_ALPN,
            DirectBlobsProtocol::with_controller(
                &PackBlobStore::new(provider_store.clone()),
                ServeController::new(Default::default())?,
            ),
        )
        .accept(
            OUTBOARD_ALPN,
            OutboardProtocol::new(provider_store, ServeController::new(Default::default())?),
        )
        .spawn();
    let client = super::loopback_endpoint().await?;
    let peers = vec![DirectPeer::new(super::loopback(provider.endpoint()))];
    let library = Paths::for_test(&root.join("main")).library_packs();
    let store = PackStore::open_with_library(cache_root, Some(library))?.with_free_space_reserve(0);
    import_from_base(&client, &store, &peers, id, pack.len() as u64, base).await?;
    let report = PackSwarmDownloader::new(client.clone(), store, peers)?
        .download(id, pack.len() as u64)
        .await?;
    assert_eq!(std::fs::read(sealed_object_path(cache_root, id))?, pack);
    provider.shutdown().await?;
    client.close().await;
    Ok(report.downloaded_bytes)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_pack_update_downloads_only_changed_group() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let old = (0..300_000).map(|i| (i % 251) as u8).collect::<Vec<_>>();
    let mut new = old.clone();
    new[123_456] ^= 0xff;
    // One pack holding only Game.exe: its bytes are the file's bytes.
    let package = |bytes: &[u8]| -> anyhow::Result<(Vec<u8>, Vec<u8>)> {
        let content = dodged_package::Content::whole_files(
            vec![dodged_package::PackageFile {
                path: "Game.exe".into(),
                size: bytes.len() as u64,
                blake3: hash(bytes),
            }],
            vec![dodged_package::Pack {
                object: dodged_package::ObjectRef {
                    blake3: hash(bytes),
                    size: bytes.len() as u64,
                },
                members: vec![0],
            }],
        )?
        .encode()?;
        Ok((release_manifest(&content, false), content))
    };
    let (previous, previous_content) = package(&old)?;
    let (candidate, candidate_content) = package(&new)?;
    let (state, cache_root) = started_update(
        temp.path(),
        (&previous, &previous_content),
        &[&old],
        (&candidate, &candidate_content),
    )?;
    let base = state
        .with_library(|library| Ok(library.update_base(GAME, &hash(&new))))
        .map_err(anyhow::Error::msg)?;
    assert_eq!(
        base,
        vec![dodged_ipc::BasePiece::head(hash(&old), old.len() as u64)],
        "candidate package is still in cache; the file changed in place"
    );
    let downloaded = fetch_with_base(temp.path(), &cache_root, &new, &base).await?;
    assert_eq!(downloaded, 16 * 1024);
    state
        .with_library(|library| {
            assert_eq!(library.releases()[&GAME].manifest, hash(&previous));
            assert_eq!(std::fs::read(library.pack_path(&hash(&old)))?, old);
            Ok(())
        })
        .map_err(anyhow::Error::msg)?;
    Ok(())
}

/// An update between two releases of `blocks/1`: one block changed, one
/// added, the packs cut elsewhere. Only the changed blocks come from the
/// network, with the 16 KiB groups at the ends of their run; a pack that is
/// byte for byte an installed one is not downloaded at all.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn blocks_update_downloads_only_changed_blocks() -> anyhow::Result<()> {
    use dodged_package::{Block, Codec, Content, ObjectRef, PackageFile};
    const BLOCK: usize = 100_000;
    // Bytes that do not repeat: a group of one block is no group of another.
    let bytes = |seed: u32| -> Vec<u8> {
        let mut state = seed.wrapping_mul(0x9e37_79b9) | 1;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as u8
        };
        (0..BLOCK).map(|_| next()).collect()
    };
    // A release: packs of blocks stored as they are, one file over them all.
    let package = |packs: &[&[u32]]| -> anyhow::Result<(Vec<u8>, Vec<u8>, Vec<Vec<u8>>)> {
        let mut blocks = Vec::new();
        let mut objects = Vec::new();
        let mut stored = Vec::new();
        let mut file = blake3::Hasher::new();
        for (pack, seeds) in packs.iter().enumerate() {
            let mut held = Vec::new();
            for seed in *seeds {
                let block = bytes(*seed);
                blocks.push(Block {
                    size: BLOCK as u64,
                    blake3: hash(&block),
                    pack: pack as u32,
                    codec: Codec::Raw,
                    stored: BLOCK as u64,
                });
                file.update(&block);
                held.extend(block);
            }
            objects.push(ObjectRef {
                blake3: hash(&held),
                size: held.len() as u64,
            });
            stored.push(held);
        }
        let content = Content {
            files: vec![PackageFile {
                path: "Game.exe".into(),
                size: (blocks.len() * BLOCK) as u64,
                blake3: *file.finalize().as_bytes(),
            }],
            blocks,
            packs: objects,
        }
        .encode_blocks()?;
        Ok((release_manifest(&content, true), content, stored))
    };
    let temp = tempfile::tempdir()?;
    let (previous, previous_content, old) = package(&[&[1, 2, 3, 4], &[5, 6], &[7]])?;
    // Block 2 changed (12), block 20 added, the first two packs cut after
    // other blocks; the third pack is the installed one.
    let (candidate, candidate_content, new) = package(&[&[1, 12, 20, 3, 4, 5], &[6], &[7]])?;
    let packs: Vec<&[u8]> = old.iter().map(Vec::as_slice).collect();
    let (state, cache_root) = started_update(
        temp.path(),
        (&previous, &previous_content),
        &packs,
        (&candidate, &candidate_content),
    )?;
    let (missing, bases) = state
        .with_library(|library| {
            let missing = library.missing_packs(GAME);
            let base =
                |(pack, _): &(ObjectHash, u64)| library.update_base(GAME, pack);
            let bases: Vec<_> = missing.iter().map(base).collect();
            Ok((missing, bases))
        })
        .map_err(anyhow::Error::msg)?;
    let hashes = |packs: &[Vec<u8>]| packs.iter().map(|pack| hash(pack)).collect::<Vec<_>>();
    let missing: Vec<_> = missing.into_iter().map(|(pack, _)| pack).collect();
    let (mut wanted, descriptors) = (hashes(&new[..2]), [&candidate, &candidate_content]);
    wanted.extend(descriptors.map(|bytes| hash(bytes)));
    assert_eq!(
        missing.iter().collect::<std::collections::BTreeSet<_>>(),
        wanted.iter().collect(),
        "the unchanged pack is not downloaded"
    );
    let base_of = |pack: &[u8]| {
        let at = missing.iter().position(|missing| *missing == hash(pack));
        bases[at.unwrap()].clone()
    };
    let piece = |pack: usize, from: usize, to: usize, len: usize| dodged_ipc::BasePiece {
        pack: hash(&old[pack]),
        from: (from * BLOCK) as u64,
        to: (to * BLOCK) as u64,
        len: (len * BLOCK) as u64,
    };
    // Blocks 1, 3, 4 and 5 are the installed ones. The changed blocks are
    // stored as they are, so they are also looked for at their place of
    // the file in the installed pack (joined to block 1): the tree of the
    // new pack refuses those groups and they are fetched.
    assert_eq!(
        base_of(&new[0]),
        vec![piece(0, 0, 0, 3), piece(0, 2, 3, 2), piece(1, 0, 5, 1)]
    );
    assert_eq!(base_of(&new[1]), vec![piece(1, 1, 0, 1)]);
    assert!(base_of(&candidate).is_empty() && base_of(&candidate_content).is_empty());
    // Two changed blocks in one run, and a group at each end of it.
    let downloaded = fetch_with_base(temp.path(), &cache_root, &new[0], &base_of(&new[0])).await?;
    assert!(
        downloaded > 0 && downloaded <= (2 * BLOCK + 2 * 16 * 1024) as u64,
        "{downloaded}"
    );
    let downloaded = fetch_with_base(temp.path(), &cache_root, &new[1], &base_of(&new[1])).await?;
    assert_eq!(downloaded, 0, "a pack cut out of an installed one");
    Ok(())
}
