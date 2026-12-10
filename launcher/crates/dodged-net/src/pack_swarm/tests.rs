//! Тесты роя: общие заготовки — локальные узлы iroh, раздающие с PackStore,
//! поддельные и пустые раздающие. Сами тесты — в файлах по темам кода.

use super::download::{open_peer, PeerEvent, PIECE_TIMEOUT};
use super::health::PeerPenalty;
use super::pieces::{availability, available_groups, endgame_extra_copies, observed, rarest_first};
use super::*;
use crate::{
    connect, direct_ip, ByteRange, DirectBlobsProtocol, PackBlobStore, ServeConfig, ServeController,
};
use anyhow::Context;
use futures_lite::StreamExt;
use iroh::{
    endpoint::{presets, Connection},
    protocol::{AcceptError, ProtocolHandler, Router},
    RelayMode, SecretKey,
};
use iroh_blobs::{
    protocol::{ChunkRanges, ChunkRangesExt, GetRequest},
    store::mem::MemStore,
    BlobsProtocol, Hash,
};
use std::{
    hash::RandomState,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Mutex,
    },
    time::Instant,
};
use tokio::{
    sync::Notify,
    time::{sleep, timeout},
};

mod download;
mod health;
mod pieces;

const KIB: u64 = 1024;

async fn endpoint() -> Result<Endpoint> {
    Ok(Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::Disabled)
        .clear_relay_transports()
        .clear_address_lookup()
        .bind()
        .await?)
}

fn payload(size: u64) -> Vec<u8> {
    (0..size)
        .map(|index| (index as u32).wrapping_mul(2_654_435_761).to_le_bytes()[3])
        .collect()
}

fn pack_store(root: &tempfile::TempDir, name: &str) -> Result<PackStore> {
    Ok(PackStore::open(root.path().join(name))?.with_free_space_reserve(0))
}

/// A complete provider of `bytes`, optionally behind a serve controller.
async fn seeder(
    store: PackStore,
    bytes: &[u8],
    controller: Option<ServeController>,
) -> Result<Router> {
    let object = ObjectId::from(blake3::hash(bytes));
    store.create(object, bytes.len() as u64)?;
    store.write_range(object, 0, bytes)?;
    serve(store, controller).await
}

async fn serve(store: PackStore, controller: Option<ServeController>) -> Result<Router> {
    let blobs = PackBlobStore::new(store);
    let protocol = match controller {
        Some(controller) => DirectBlobsProtocol::with_controller(&blobs, controller),
        None => DirectBlobsProtocol::new(BlobsProtocol::new(&blobs, None)),
    };
    Ok(Router::builder(endpoint().await?)
        .accept(crate::BLOBS_ALPN, protocol)
        .spawn())
}

fn peer(router: &Router) -> DirectPeer {
    DirectPeer::new(router.endpoint().addr())
}

/// Upload limit with a drained bucket, so a provider serves slowly.
async fn throttled(kib_per_second: u64) -> Result<ServeController> {
    let controller = ServeController::new(ServeConfig {
        max_slots: 8,
        max_slots_per_peer: 4,
        upload_kib_per_second: kib_per_second,
    })?;
    let drain = controller
        .acquire(
            SecretKey::generate().public(),
            Some(std::net::Ipv4Addr::LOCALHOST.into()),
        )
        .await?;
    drain.throttle(kib_per_second * KIB).await;
    drain.finish(0).await;
    Ok(controller)
}

/// A provider that lies: it claims the whole object and answers every
/// Get with garbage (`corrupt`) or never answers it.
#[derive(Debug, Clone)]
struct FakeProvider {
    size: u64,
    corrupt: bool,
    end_observe: bool,
    gets: Arc<AtomicUsize>,
}

impl ProtocolHandler for FakeProvider {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let mut stalled = Vec::new();
        while let Ok((mut send, mut recv)) = connection.accept_bi().await {
            let request = recv.read_to_end(64 * 1024).await.unwrap_or_default();
            let reply = if request.first() == Some(&1) {
                let item = iroh_blobs::protocol::ObserveItem {
                    size: self.size,
                    ranges: if self.end_observe {
                        ChunkRanges::empty()
                    } else {
                        ChunkRanges::all()
                    },
                };
                let mut reply = Vec::new();
                irpc::util::WriteVarintExt::write_length_prefixed(&mut reply, item)
                    .map_err(AcceptError::from)?;
                reply
            } else {
                self.gets.fetch_add(1, Ordering::SeqCst);
                if !self.corrupt {
                    stalled.push(send); // keep the stream open, send nothing
                    continue;
                }
                let mut reply = self.size.to_le_bytes().to_vec();
                reply.extend([0xa5; 4096]);
                reply
            };
            let _ = send.write_all(&reply).await;
            if request.first() == Some(&1) && !self.end_observe {
                stalled.push(send); // a live subscription, even without new ranges
                continue;
            }
            let _ = send.finish();
        }
        Ok(())
    }
}

/// A provider with a live but empty Observe (K1-04): it answers every
/// subscription with an empty bitfield and keeps it open, so it neither
/// sends data nor ever fails.
#[derive(Debug, Clone)]
struct EmptyObserve {
    size: u64,
}

impl ProtocolHandler for EmptyObserve {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let mut open = Vec::new();
        while let Ok((mut send, mut recv)) = connection.accept_bi().await {
            let _ = recv.read_to_end(64 * 1024).await;
            let item = iroh_blobs::protocol::ObserveItem {
                size: self.size,
                ranges: ChunkRanges::empty(),
            };
            let mut reply = Vec::new();
            irpc::util::WriteVarintExt::write_length_prefixed(&mut reply, item)
                .map_err(AcceptError::from)?;
            let _ = send.write_all(&reply).await;
            open.push(send);
        }
        Ok(())
    }
}

/// A provider that claims the whole object and refuses every Get for its
/// limits (`ERR_LIMIT`): it never sends data and never fails.
#[derive(Debug, Clone)]
struct AlwaysBusy;

impl ProtocolHandler for AlwaysBusy {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let mut open = Vec::new();
        while let Ok((mut send, mut recv)) = connection.accept_bi().await {
            let request = recv.read_to_end(64 * 1024).await.unwrap_or_default();
            if request.first() != Some(&1) {
                let _ = send.reset(iroh_blobs::protocol::ERR_LIMIT);
                continue;
            }
            let item = iroh_blobs::protocol::ObserveItem {
                size: 0,
                ranges: ChunkRanges::all(),
            };
            let mut reply = Vec::new();
            irpc::util::WriteVarintExt::write_length_prefixed(&mut reply, item)
                .map_err(AcceptError::from)?;
            let _ = send.write_all(&reply).await;
            open.push(send);
        }
        Ok(())
    }
}

pub(crate) async fn empty_observe(size: u64) -> Result<Router> {
    Ok(Router::builder(endpoint().await?)
        .accept(crate::BLOBS_ALPN, EmptyObserve { size })
        .spawn())
}

async fn fake(size: u64, corrupt: bool) -> Result<(Router, Arc<AtomicUsize>)> {
    let gets = Arc::new(AtomicUsize::new(0));
    let provider = FakeProvider {
        size,
        corrupt,
        end_observe: false,
        gets: gets.clone(),
    };
    let router = Router::builder(endpoint().await?)
        .accept(crate::BLOBS_ALPN, provider)
        .spawn();
    Ok((router, gets))
}

#[test]
fn peer_budget_coalesces_limit_bursts_and_recovers_via_aimd() {
    let budget = Arc::new(PeerBudget::default());
    let peer = SecretKey::from_bytes(&[7; 32]).public();
    let now = Instant::now();

    // Acquire 4 initial permits, then simulate a same-RTT burst where 2 are
    // refused with `ERR_LIMIT` while 2 remain in flight: cap settles at 2
    // without entering cooldown or collapsing to 1.
    let (p1, _e1) = budget
        .try_acquire(peer, 4, MAX_PEER_WINDOW, true, true, now)
        .expect("slot 1");
    let (p2, _e2) = budget
        .try_acquire(peer, 4, MAX_PEER_WINDOW, true, true, now)
        .expect("slot 2");
    let (p3, e3) = budget
        .try_acquire(peer, 4, MAX_PEER_WINDOW, true, true, now)
        .expect("slot 3");
    let (p4, e4) = budget
        .try_acquire(peer, 4, MAX_PEER_WINDOW, true, true, now)
        .expect("slot 4");
    assert!(budget
        .try_acquire(peer, 4, MAX_PEER_WINDOW, true, true, now)
        .is_none());

    drop(p4);
    assert!(!budget.note_busy(peer, e4, Duration::from_secs(60), now));
    drop(p3);
    assert!(!budget.note_busy(peer, e3, Duration::from_secs(60), now));
    assert!(!budget.is_cooling_down(peer, now));
    // Two permits still in flight -> sibling download sees peer busy elsewhere.
    assert!(budget.is_busy_elsewhere(peer, 0));
    assert!(!budget.is_busy_elsewhere(peer, 2));
    assert!(budget
        .try_acquire(peer, 4, MAX_PEER_WINDOW, true, true, now)
        .is_none());

    // Release one surviving slot -> new slot opens immediately up to cap=2.
    drop(p2);
    let (p5, _) = budget
        .try_acquire(peer, 4, MAX_PEER_WINDOW, true, true, now)
        .expect("cap stays at 2");
    drop(p1);
    drop(p5);

    // After CAP_PROBE_INTERVAL elapses, AIMD grows above 4 up to MAX_PEER_WINDOW.
    let later = now + Duration::from_secs(20);
    for _ in 0..80 {
        budget.note_success(peer, MAX_PEER_WINDOW, later);
    }
    let mut held = Vec::new();
    while let Some((permit, _)) =
        budget.try_acquire(peer, 4, MAX_PEER_WINDOW, true, true, later)
    {
        held.push(permit);
    }
    assert!(
        held.len() > 4 && held.len() <= MAX_PEER_WINDOW,
        "AIMD grew window to {}",
        held.len()
    );
}
