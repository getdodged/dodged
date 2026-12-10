//! DODGED's iroh transport.
//!
//! The crate owns the iroh transport (the direct path first, a relay when
//! hole punching fails), the BitTorrent-like swarm, PackStore persistence,
//! discovery, the directory of seeders on open nodes, serving limits and the trusted `--role=net` entry point.
//! `tree` reads and writes a file tree of whole files from sealed objects.
//! Main/UI IPC is kept in the separate `dodged-ipc` crate.

mod candidates;
mod changes;
mod discovery;
mod net_role;
mod outboard;
mod pack_blobs;
mod pack_swarm;
pub mod package;
mod packstore;
mod peers;
mod referrals;
mod serve;
pub mod tree;
mod wire;

// What other crates, the binaries of this crate and the application's tests
// take. The rest of the crate is its own.
pub use discovery::{MainlineBackend, DEFAULT_RELAYS, MAINLINE_BOOTSTRAP, MAX_ROOT_ANNOUNCEMENTS};
pub use dodged_sdk_proto::dht::{content_key, server_key};
pub use net_role::{
    is_release_root, managed_pack_root, place_nodes, run_net_role, serve_public, PublicFetcher,
    PublicNode, PublicNodeConfig, PublicNodeStatus, PublicPorts, DEFAULT_PUBLIC_SLOTS,
};
pub use outboard::{import_from_base, OutboardProtocol};
pub use pack_blobs::{object_size, DirectBlobsProtocol, PackBlobStore};
pub use pack_swarm::{DirectPeer, PackSwarmDownloader};
pub use packstore::{
    available_space, object_bytes_on_disk, sealed_object_bytes, sealed_object_bytes_in,
    sealed_object_path, slices_object_path, ByteRange, ObjectId, ObjectState, ObjectStatus,
    PackStore, FREE_SPACE_RESERVE, STAGING_DIR,
};
pub use serve::ServeController;
pub use wire::{BLOBS_ALPN, OUTBOARD_ALPN};

// The crate's own names, as its modules call them.
pub(crate) use changes::{ChangesProtocol, Offers, CHANGES_ALPN};
pub(crate) use discovery::Provider;
pub(crate) use discovery::{
    is_global_unicast, open_key, query_whoami, whoami_responder, DhtKey, MAX_RECORD_ADDRS,
};
pub(crate) use pack_swarm::{
    ConnectionPool, Credit, PackSwarmProgress, PackSwarmReport, PackVerifiedPiece, PeerBudget,
    PeerHealth,
};
pub(crate) use pack_swarm::{NoProgress, MAX_PEER_SLOTS, NO_PROGRESS_AFTER};
pub(crate) use packstore::GROUP_SIZE;
pub(crate) use packstore::ValidationReport;
pub(crate) use peers::PEERS_ALPN;
pub(crate) use referrals::{Referrals, ReferralsProtocol, REFERRALS_ALPN};
pub(crate) use serve::ServeConfig;
pub(crate) use wire::{connect, direct_ip, CONNECT_TIMEOUT};

/// Проверяет минимальный контракт N0 для локального прямого соединения.
///
/// В тесте намеренно используется `Minimal + RelayMode::Disabled`: он не
/// обращается к внешнему relay и позволяет проверить именно API путей iroh.
#[cfg(test)]
mod direct_path_tests {
    use std::time::Duration;

    use futures_lite::StreamExt;
    use iroh::{endpoint::presets, Endpoint, RelayMode};

    const ALPN: &[u8] = b"dodged/net/n0-direct/0";

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn direct_path_api_loopback() -> anyhow::Result<()> {
        let server = Endpoint::builder(presets::Minimal)
            .alpns(vec![ALPN.to_vec()])
            .relay_mode(RelayMode::Disabled)
            .clear_relay_transports()
            .clear_address_lookup()
            .bind()
            .await?;
        let client = Endpoint::builder(presets::Minimal)
            .alpns(vec![ALPN.to_vec()])
            .relay_mode(RelayMode::Disabled)
            .clear_relay_transports()
            .clear_address_lookup()
            .bind()
            .await?;

        let accept_task = {
            let server = server.clone();
            tokio::spawn(async move {
                let incoming = server
                    .accept()
                    .await
                    .ok_or_else(|| anyhow::anyhow!("accept closed"))?;
                let connection = incoming.await?;
                let mut recv = connection.accept_uni().await?;
                let payload = recv.read_to_end(1024).await?;
                anyhow::ensure!(payload == b"n0", "unexpected payload");
                anyhow::Ok(())
            })
        };

        let connection = client.connect(server.addr(), ALPN).await?;

        // `paths()` is a snapshot; the selected path must be a direct IP path
        // when both endpoints use the relay-disabled local setup.
        let paths = connection.paths();
        anyhow::ensure!(!paths.is_empty(), "connection has no open paths");
        anyhow::ensure!(
            paths.iter().any(|path| path.is_selected() && path.is_ip()),
            "no selected direct IP path"
        );
        anyhow::ensure!(
            paths
                .iter()
                .filter(|path| path.is_selected())
                .all(|path| !path.is_relay()),
            "relay path selected in direct-only test"
        );

        // `path_events()` is the change stream. Subscribe before closing and
        // verify that the close produces an observable path event.
        let mut path_events = connection.path_events();
        let mut send = connection.open_uni().await?;
        send.write_all(b"n0").await?;
        send.finish()?;
        accept_task.await??;
        connection.close(0u32.into(), b"n0 done");
        let event = tokio::time::timeout(Duration::from_secs(2), path_events.next()).await?;
        anyhow::ensure!(event.is_some(), "path event stream produced no event");

        client.close().await;
        server.close().await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use iroh_blobs::store::mem::MemStore;

    async fn assert_iroh_import_matches_manifest(length: usize) -> anyhow::Result<()> {
        let data: Vec<u8> = (0..length).map(|index| index as u8).collect();
        let store = MemStore::new();
        let tag = store.blobs().add_bytes(data.clone()).await?;
        assert_eq!(
            tag.hash.as_bytes(),
            blake3::hash(&data).as_bytes(),
            "iroh-blobs import root mismatch at {length} bytes"
        );
        store.shutdown().await?;
        Ok(())
    }

    #[tokio::test]
    async fn blake3_parity_iroh_import_small_boundaries() -> anyhow::Result<()> {
        let lengths = [
            0usize,
            1usize,
            1024,
            16 * 1024 - 1,
            16 * 1024,
            16 * 1024 + 1,
            1024 * 1024 + 7,
        ];
        for length in lengths {
            assert_iroh_import_matches_manifest(length).await?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn blake3_parity_iroh_import_64_mib() -> anyhow::Result<()> {
        assert_iroh_import_matches_manifest(64 * 1024 * 1024).await
    }
}
