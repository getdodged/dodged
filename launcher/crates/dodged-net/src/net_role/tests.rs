//! Tests of the role: shared fixtures (sessions on a loopback DHT, a role
//! driven over pipes) and the request loop itself; the rest is in the files
//! named after the code they test.

use super::downloads::{local_download_complete, Round};
use super::session::{
    is_own_address, load_or_create_node_key, record_addrs, whoami_answer, MAX_CONTACTS,
};
use super::status::{status_event, PROGRESS_INTERVAL};
use super::*;
use crate::{
    candidates::DHT_WANTED_PEERS, content_key, server_key, DirectBlobsProtocol, DirectPeer,
    PackBlobStore, PackSwarmDownloader, PackSwarmProgress, Provider,
};
use dodged_ipc::{
    DeliveredBy, DownloadPeer, DownloadSpec, Fault, Mode, NetworkOptions, Rates, Reachability,
};
use iroh::{endpoint::presets, protocol::Router, Endpoint, EndpointAddr, SecretKey};
use std::{
    net::{Ipv4Addr, SocketAddr},
    path::Path,
    time::Instant,
};

mod accept;
mod bootstrap;
mod downloads;
mod peers;
mod session;
mod status;

async fn session(root: &Path, controller: ServeController) -> anyhow::Result<Session> {
    dht_session(root, controller, Vec::new()).await
}

async fn dht_session(
    root: &Path,
    controller: ServeController,
    dht_bootstrap: Vec<String>,
) -> anyhow::Result<Session> {
    let network = NetworkOptions {
        dht_bootstrap,
        ..Default::default()
    };
    network_session(root, controller, network).await
}

async fn network_session(
    root: &Path,
    controller: ServeController,
    network: NetworkOptions,
) -> anyhow::Result<Session> {
    let store = PackStore::open(root.join("packs"))?.with_free_space_reserve(0);
    Session::bind(
        store,
        controller,
        network,
        root.join("state"),
        PublicPorts::default(),
    )
    .await
}

async fn client() -> anyhow::Result<Endpoint> {
    Ok(Endpoint::builder(presets::Minimal)
        .relay_mode(iroh::RelayMode::Disabled)
        .bind()
        .await?)
}

fn loopback(endpoint: &Endpoint) -> EndpointAddr {
    let port = endpoint
        .bound_sockets()
        .iter()
        .find(|addr| addr.is_ipv4())
        .expect("ipv4 socket")
        .port();
    EndpointAddr::new(endpoint.id()).with_ip_addr(SocketAddr::new(Ipv4Addr::LOCALHOST.into(), port))
}

/// `Offers` within the bounds of one `changes/1` response, counting both
/// lists, and no offer longer than the protocol allows.
#[test]
fn offers_are_bounded_by_the_protocol() {
    use dodged_sdk_proto::change::{MAX_OFFERS, MAX_OFFER_BYTES};
    let bounded =
        |own: usize, bytes: usize| offers_bounded(&vec![vec![1; bytes]; own], &[vec![2; 8]]);
    assert!(bounded(MAX_OFFERS - 1, MAX_OFFER_BYTES));
    assert!(!bounded(MAX_OFFERS, 8));
    assert!(!bounded(1, MAX_OFFER_BYTES + 1));
}

/// The pipe reader keeps the reason of a bad frame (R3.14).
/// Main names the data root and every added library: the role has a store
/// for each, the default library's first.
#[test]
fn the_role_has_a_store_for_every_library_main_names() -> anyhow::Result<()> {
    let args = [
        "--dodged-net-root",
        r"C:\Users\p\AppData\Local\DODGED",
        "--dodged-net-library",
        r"D:\DODGEDLibrary",
        "--dodged-net-library",
        r"E:\Games",
    ];
    let roots = RoleRoots::from_args(args.map(std::ffi::OsString::from))?;
    let store = |root: &str, cache: &str, packs: &str| {
        (Path::new(root).join(cache), Some(Path::new(root).join(packs)))
    };
    assert_eq!(
        roots.stores,
        [
            store(args[1], "cache/downloads/packs", "library/packs"),
            store(args[3], "downloads", "packs"),
            store(args[5], "downloads", "packs"),
        ]
    );
    let network = ["--dodged-net-library", r"\\server\share"];
    assert!(RoleRoots::from_args(network.map(std::ffi::OsString::from)).is_err());
    Ok(())
}

#[test]
fn frame_errors_keep_their_reason() {
    let mut pipe = Vec::new();
    let event = Message::Event(Event::Error(Fault::BadFrame));
    write_frame(&mut pipe, &event).unwrap();
    write_frame(&mut pipe, &Message::Request(Request::Shutdown)).unwrap();
    pipe.extend_from_slice(&[2, 0, 0, 0, 0xff, 0xff]);
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    read_requests(pipe.as_slice(), tx);
    assert_eq!(
        rx.try_recv().unwrap(),
        Err("net role accepts only Request frames".into())
    );
    assert_eq!(rx.try_recv().unwrap(), Ok(Request::Shutdown));
    let error = rx.try_recv().unwrap().unwrap_err();
    assert!(error.contains("postcard decode"), "{error}");
    assert!(rx.try_recv().is_err(), "reading stops after a frame error");
}

/// The loop of `run_net_role` over in-memory pipes, on its own thread
/// and runtime like the real role.
struct PipedRole {
    requests: std::io::PipeWriter,
    events: std::sync::mpsc::Receiver<Event>,
    role: Option<std::thread::JoinHandle<anyhow::Result<()>>>,
}

impl PipedRole {
    fn start(
        root: &Path,
        dht_bootstrap: Vec<String>,
        no_progress_after: Duration,
    ) -> anyhow::Result<Self> {
        let network = NetworkOptions {
            dht_bootstrap,
            ..Default::default()
        };
        Self::start_on(root, network, no_progress_after)
    }

    /// A role started invisible on `network`.
    fn start_on(
        root: &Path,
        network: NetworkOptions,
        no_progress_after: Duration,
    ) -> anyhow::Result<Self> {
        let (input, requests) = std::io::pipe()?;
        let (mut events_in, output) = std::io::pipe()?;
        let roots = RoleRoots::new(root.to_path_buf())?;
        let role = std::thread::spawn(move || {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()?
                .block_on(run(roots, input, output, no_progress_after))
        });
        let (tx, events) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            while let Ok(Some(Message::Event(event))) = read_frame(&mut events_in) {
                if tx.send(event).is_err() {
                    break;
                }
            }
        });
        let mut role = Self {
            requests,
            events,
            role: Some(role),
        };
        role.send(Request::Start {
            mode: Mode::Invisible,
            limits: Limits::default(),
            network,
        })?;
        role.next(
            |event| matches!(event, Event::Status { .. }),
            Duration::from_secs(30),
        )?;
        Ok(role)
    }

    fn send(&mut self, request: Request) -> anyhow::Result<()> {
        Ok(write_frame(&mut self.requests, &Message::Request(request))?)
    }

    /// The next event `wanted` accepts within `within`; others are skipped.
    fn next(&self, wanted: impl Fn(&Event) -> bool, within: Duration) -> anyhow::Result<Event> {
        let deadline = Instant::now() + within;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let event = tokio::task::block_in_place(|| self.events.recv_timeout(left))?;
            if wanted(&event) {
                return Ok(event);
            }
        }
    }

    /// Downloads `hash`, its own release root, and returns its end:
    /// complete or failed.
    fn download(
        &mut self,
        request_id: u64,
        hash: [u8; 32],
        size: u64,
        peers: Vec<DownloadPeer>,
        within: Duration,
    ) -> anyhow::Result<Event> {
        self.download_from(request_id, hash, size, peers, vec![hash], within)
    }

    /// Downloads `hash` of the releases `roots`.
    fn download_from(
        &mut self,
        request_id: u64,
        hash: [u8; 32],
        size: u64,
        peers: Vec<DownloadPeer>,
        roots: Vec<[u8; 32]>,
        within: Duration,
    ) -> anyhow::Result<Event> {
        self.send(Request::Download(DownloadSpec {
            library: 0,
            request_id,
            hash,
            size: dodged_ipc::ObjectSize::Exact(size),
            peers,
            base: Vec::new(),
            roots,
        }))?;
        self.next(
            |event| match event {
                Event::DownloadComplete { request_id: id, .. }
                | Event::DownloadFailed { request_id: id, .. } => *id == request_id,
                _ => false,
            },
            within,
        )
    }

    fn shutdown(mut self) -> anyhow::Result<()> {
        self.send(Request::Shutdown)?;
        let role = self.role.take().expect("role thread");
        tokio::task::block_in_place(|| role.join())
            .map_err(|_| anyhow::anyhow!("role thread panicked"))?
    }
}

fn object_bytes(seed: u8) -> Vec<u8> {
    (0..256 * 1024u32)
        .map(|index| (index % 251) as u8 ^ seed)
        .collect()
}

/// A public provider on the loopback DHT holding `objects`; it announces
/// only `announced`.
async fn dht_provider(
    root: &Path,
    bootstrap: &[String],
    objects: &[&[u8]],
    announced: &[ObjectId],
) -> anyhow::Result<Session> {
    let controller = ServeController::new(Default::default())?;
    let mut provider = dht_session(root, controller, bootstrap.to_vec()).await?;
    for bytes in objects {
        let object = ObjectId(*blake3::hash(bytes).as_bytes());
        provider.store.create(object, bytes.len() as u64)?;
        provider.store.write_range(object, 0, bytes)?;
    }
    provider.set_mode(Mode::Public).await?;
    for object in announced {
        provider.announce(object.0)?;
    }
    Ok(provider)
}

/// Waits until a lookup of `object` finds `provider`.
async fn findable(searcher: &Session, object: ObjectId, provider: &Session) {
    let provider = provider.public.as_ref().expect("public").endpoint().id();
    for _ in 0..8 {
        let lookup = searcher.find_providers(object.0, 1).expect("DHT is on");
        if lookup
            .await
            .iter()
            .any(|found| found.endpoint_id() == Some(provider))
        {
            return;
        }
    }
    panic!("the provider of {object:?} is not findable");
}

fn download_peer(endpoint: &Endpoint) -> DownloadPeer {
    let addr = loopback(endpoint);
    let port = addr.ip_addrs().next().expect("loopback address").port();
    DownloadPeer {
        endpoint_id: *endpoint.id().as_bytes(),
        ipv4: Some(Ipv4Addr::LOCALHOST.octets()),
        ipv6: None,
        port,
    }
}

/// The next event after a `Download` that ended with `DownloadComplete`.
fn delivered(role: &PipedRole, request_id: u64) -> anyhow::Result<Vec<DeliveredBy>> {
    let event = role.next(
        |event| matches!(event, Event::Delivered { request_id: id, .. } if *id == request_id),
        Duration::from_secs(5),
    )?;
    let Event::Delivered { providers, .. } = event else {
        unreachable!()
    };
    Ok(providers)
}
