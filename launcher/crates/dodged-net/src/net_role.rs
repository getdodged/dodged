//! Trusted `--role=net` process entry point.
//!
//! The role owns the iroh endpoints and receives only the typed IPC contract.
//! Directory slots are opaque; the main process remains the only component
//! that resolves user paths and wallet state.

mod accept;
mod bootstrap;
mod downloads;
mod seed;
mod session;
mod status;
mod uptime;

pub use seed::{
    is_release_root, serve_public, PublicFetcher, PublicNode, PublicNodeConfig, PublicNodeStatus,
    DEFAULT_PUBLIC_SLOTS,
};
pub use session::PublicPorts;
pub use uptime::place_nodes;

use std::{
    collections::BTreeSet,
    io::{self, BufWriter, Write},
    path::PathBuf,
    time::Duration,
};

use dodged_ipc::{read_frame, write_frame, Event, Fault, Limits, Message, Request};
use dodged_sdk_proto::ids::GameKey;

use crate::{
    candidates::Candidates, ObjectId, PackStore, ServeController, ValidationReport,
    MAX_ROOT_ANNOUNCEMENTS, NO_PROGRESS_AFTER,
};

use accept::Accepting;
use downloads::Downloads;
use session::Session;
use status::{
    receive_config, send_status, serve_config, RateMeter, DHT_ENTRY_TIME, STATUS_INTERVAL,
};

/// The full re-check of an object, finished off the role loop.
type Validated = anyhow::Result<ValidationReport>;

/// Re-checks `object` on the blocking pool; the role loop keeps answering
/// and receives the result (§7.1).
fn spawn_validation(tx: &tokio::sync::mpsc::Sender<Validated>, store: PackStore, object: ObjectId) {
    let tx = tx.clone();
    tokio::spawn(async move {
        let result = tokio::task::spawn_blocking(move || store.validate(object))
            .await
            .unwrap_or_else(|error| Err(error.into()));
        let _ = tx.send(result).await;
    });
}

/// What the searches found is handed to the downloads this often: one that
/// waits for a source starts, one with few sources takes the new ones.
const SOURCES_INTERVAL: Duration = Duration::from_secs(1);
/// The snapshot of DHT contacts in `state/net` is written this often and at
/// the end of a session; the next session starts from it (policy §5).
const CONTACTS_INTERVAL: Duration = Duration::from_secs(5 * 60);

/// While public, the session looks after its announces, its probe and its
/// registration at open nodes this often ([`Session::upkeep`]).
const UPKEEP_INTERVAL: Duration = Duration::from_secs(30);
/// Whether the session entered the DHT is looked at this often; a change is
/// reported with a `Status` (`dht_unreachable`).
const DHT_CHECK_INTERVAL: Duration = Duration::from_secs(5);

pub fn run_net_role() -> anyhow::Result<()> {
    // The parent supplies its own Known-Folders root before entering the
    // AppContainer, whose Known Folders resolve to isolated package storage.
    // No path is accepted from the IPC or from a publisher/download request.
    let roots = RoleRoots::from_args(std::env::args_os().skip(1))?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(run(
        roots,
        io::stdin(),
        io::stdout().lock(),
        NO_PROGRESS_AFTER,
    ))
}

/// Most library folders the role takes besides the default one.
const MAX_LIBRARIES: usize = dodged_ipc::MAX_LIBRARIES;

struct RoleRoots {
    /// The stores, a download cache with its library each: the default
    /// library first, then the library folders main named, in its order
    /// (`DownloadSpec::library` counts them).
    stores: Vec<(PathBuf, Option<PathBuf>)>,
    /// Allowed `<library>/common` roots that `.slices` maps may point into.
    common: Vec<PathBuf>,
    state: PathBuf,
}

impl RoleRoots {
    fn from_args(args: impl IntoIterator<Item = std::ffi::OsString>) -> anyhow::Result<Self> {
        let mut args = args.into_iter();
        let (mut root, mut libraries) = (None, Vec::new());
        while let Some(arg) = args.next() {
            let missing = || anyhow::anyhow!("missing network data root");
            if arg == "--dodged-net-root" {
                anyhow::ensure!(root.is_none(), "duplicate network data root");
                root = Some(PathBuf::from(args.next().ok_or_else(missing)?));
            } else if arg == "--dodged-net-library" {
                anyhow::ensure!(libraries.len() < MAX_LIBRARIES, "too many libraries");
                libraries.push(PathBuf::from(args.next().ok_or_else(missing)?));
            }
        }
        // Direct developer/CLI invocation keeps its managed location. The
        // launcher always passes the validated root with explicit OS grants.
        let mut roots = Self::new(match root {
            Some(root) => root,
            None => dodged_ipc::managed_data_root()?,
        })?;
        for library in libraries {
            local_root(&library)?;
            roots
                .stores
                .push((library.join("downloads"), Some(library.join("packs"))));
            roots.common.push(library.join("common"));
        }
        Ok(roots)
    }

    fn new(root: PathBuf) -> anyhow::Result<Self> {
        local_root(&root)?;
        Ok(Self {
            stores: vec![(
                root.join("cache/downloads/packs"),
                Some(root.join("library/packs")),
            )],
            common: vec![root.join("library/common")],
            state: root.join("state/net"),
        })
    }
}

/// A root main names: an absolute path on a local disk.
fn local_root(root: &std::path::Path) -> anyhow::Result<()> {
    use std::path::Component;
    anyhow::ensure!(root.is_absolute(), "network data root must be absolute");
    anyhow::ensure!(
        root.as_os_str().len() <= 16_384,
        "network data root is too long"
    );
    for component in root.components() {
        match component {
            Component::ParentDir | Component::CurDir => anyhow::bail!("relative network root"),
            #[cfg(windows)]
            Component::Prefix(prefix) => anyhow::ensure!(
                matches!(
                    prefix.kind(),
                    std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)
                ),
                "network data root must be a local disk path"
            ),
            Component::Normal(name) => anyhow::ensure!(
                !name.to_string_lossy().contains(':'),
                "alternate stream network root"
            ),
            _ => {}
        }
    }
    Ok(())
}

/// The role loop: requests from `input`, events to `output`; here are its
/// `select!` and the dispatch of requests, the downloads are [`Downloads`].
/// A download round without verified bytes for `no_progress_after` searches
/// again.
async fn run(
    roots: RoleRoots,
    input: impl io::Read + Send + 'static,
    output: impl io::Write,
    no_progress_after: Duration,
) -> anyhow::Result<()> {
    // Large enough to absorb the full startup restore burst while `Start`
    // resolves DHT bootstrap DNS (up to `DHT_RESOLVE_TIMEOUT`), without
    // stalling stdin and tripping `INPUT_WRITE_TIMEOUT` (R2M-4).
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Result<Request, String>>(4096);
    let (mut downloads, mut inbox) = Downloads::new(no_progress_after);
    let (mut accepting, mut checked_rx) = Accepting::new();
    // The answers of lookups (`FindServers`, `FindOffers`) end off the loop.
    let (answers_tx, mut answers_rx) = tokio::sync::mpsc::channel::<Event>(8);
    std::thread::spawn(move || read_requests(input, tx));

    let mut output = BufWriter::new(output);
    let mut objects = BTreeSet::<[u8; 32]>::new();
    // Release roots to announce while public (policy §5: at most 200).
    let mut announced = BTreeSet::<[u8; 32]>::new();
    // One controller for the role lifetime: the game-running pause and
    // accounting survive `Start` and `SetLimits`; so does the tip wallet.
    let controller = ServeController::new(serve_config(Limits::default()))?;
    let mut tip_wallet = None;
    // A second controller paces downloads: only its token bucket is used.
    let receive = ServeController::new(Default::default())?;
    let mut download_limit = 0;
    let mut session: Option<Session> = None;
    let mut meter = RateMeter::default();
    let mut status_tick = tokio::time::interval(STATUS_INTERVAL);
    status_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut upkeep_tick = tokio::time::interval(UPKEEP_INTERVAL);
    upkeep_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut contacts_tick = tokio::time::interval(CONTACTS_INTERVAL);
    contacts_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut dht_tick = tokio::time::interval(DHT_CHECK_INTERVAL);
    dht_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut sources_tick = tokio::time::interval(SOURCES_INTERVAL);
    sources_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // `dht_unreachable` of the session as the tick saw it last.
    let mut dht_unreachable = false;
    let mut last_receive_cfg: Option<crate::ServeConfig> = None;
    let (validated_tx, mut validated_rx) = tokio::sync::mpsc::channel::<Validated>(4);

    loop {
        let game_running = controller.is_paused().await;
        let receive_cfg = receive_config(download_limit, game_running, meter.peak_download);
        if last_receive_cfg != Some(receive_cfg) {
            receive.set_config(receive_cfg).await?;
            last_receive_cfg = Some(receive_cfg);
        }
        let busy = downloads.busy() || session.as_ref().is_some_and(|s| s.peers() > 0);
        let public = session.as_ref().is_some_and(|s| s.public.is_some());
        let sourcing = downloads.sourcing();
        let message = if let Some(spec) = downloads.next_ready() {
            Some(Ok(Request::Download(spec)))
        } else {
            tokio::select! {
                finished = inbox.finished.recv() => {
                    if let Some(finished) = finished {
                        downloads.finished(&mut output, &mut objects, &mut meter, finished)?;
                    }
                    continue;
                }
                found = inbox.found.recv() => {
                    if let Some((root, provider)) = found {
                        downloads.found(root, provider);
                    }
                    continue;
                }
                _ = sources_tick.tick(), if sourcing => {
                    downloads.take_sources(&mut output, session.as_ref(), &mut meter)?;
                    continue;
                }
                checked = checked_rx.recv() => {
                    if let Some(checked) = checked {
                        accepting.checked(&mut output, &mut objects, checked)?;
                    }
                    continue;
                }
                answer = answers_rx.recv() => {
                    if let Some(answer) = answer {
                        write_frame(&mut output, &Message::Event(answer))?;
                        output.flush()?;
                    }
                    continue;
                }
                progress = inbox.progress.recv() => {
                    if let Some(progress) = progress {
                        downloads.progress(&mut output, &mut meter, progress)?;
                    }
                    continue;
                }
                validated = validated_rx.recv() => {
                    let Some(report) = validated else {
                        continue;
                    };
                    let result = report.and_then(|report| {
                        anyhow::ensure!(
                            report.corrupt_ranges.is_empty(),
                            "object validation found {} corrupt ranges",
                            report.corrupt_ranges.len()
                        );
                        Ok(())
                    });
                    match result {
                        Ok(()) => {
                            send_status(&mut output, session.as_ref(), &controller, &mut meter).await?
                        }
                        Err(error) => send_error(&mut output, Fault::ObjectDamaged, &format!("{error:#}"))?,
                    }
                    continue;
                }
                _ = status_tick.tick(), if busy => {
                    send_status(&mut output, session.as_ref(), &controller, &mut meter).await?;
                    continue;
                }
                _ = upkeep_tick.tick(), if public => {
                    if let Some(active) = session.as_mut() {
                        active.upkeep(&announced);
                    }
                    continue;
                }
                _ = dht_tick.tick(), if session.is_some() => {
                    let now = session
                        .as_ref()
                        .is_some_and(|active| active.dht_unreachable(DHT_ENTRY_TIME));
                    if now != dht_unreachable {
                        dht_unreachable = now;
                        send_status(&mut output, session.as_ref(), &controller, &mut meter).await?;
                    }
                    continue;
                }
                _ = contacts_tick.tick() => {
                    if let Some(active) = session.as_ref() {
                        active.save_contacts();
                    }
                    downloads.save_candidates();
                    continue;
                }
                message = rx.recv() => message,
            }
        };
        let request = match message {
            None => break,
            Some(Ok(request)) => request,
            Some(Err(reason)) => {
                send_error(&mut output, Fault::BadFrame, &reason)?;
                continue;
            }
        };
        match request {
            Request::Start {
                mode,
                limits,
                network,
            } => {
                let started = async {
                    network.validate().map_err(anyhow::Error::msg)?;
                    downloads.abort_all(&mut output, "download interrupted by role restart")?;
                    // What the searches of the previous session still sent.
                    while inbox.found.try_recv().is_ok() {}
                    meter = RateMeter::default();
                    accepting.new_session();
                    objects.clear();
                    announced.clear();
                    download_limit = limits.download_bytes_per_second;
                    controller.set_config(serve_config(limits)).await?;
                    if let Some(previous) = session.take() {
                        if let Err(error) = previous.shutdown().await {
                            eprintln!("net role: previous session shutdown failed: {error:#}");
                        }
                    }
                    let store = PackStore::open_roots_with_common(
                        roots.stores.clone(),
                        roots.common.clone(),
                    )?;
                    let mut started = Session::bind(
                        store,
                        controller.clone(),
                        network,
                        roots.state.clone(),
                        PublicPorts::default(),
                    )
                    .await?;
                    downloads.new_session(Candidates::open(&roots.state, started.relays.clone()));
                    *started
                        .tip_wallet
                        .write()
                        .map_err(|_| anyhow::anyhow!("tip wallet lock poisoned"))? = tip_wallet;
                    started.set_mode(mode).await?;
                    session = Some(started);
                    dht_unreachable = false;
                    anyhow::Ok(())
                }
                .await;
                // A failed start ends the role; main sees why before the exit.
                if let Err(error) = started {
                    send_error(&mut output, Fault::StartFailed, &format!("{error:#}"))?;
                    return Err(error);
                }
                send_status(&mut output, session.as_ref(), &controller, &mut meter).await?;
            }
            Request::SetMode(mode) => {
                let Some(active) = session.as_mut() else {
                    send_error(&mut output, Fault::NotStarted, &"SetMode before Start")?;
                    continue;
                };
                if let Err(error) = active.set_mode(mode).await {
                    send_error(&mut output, Fault::ModeNotSwitched, &format!("{error:#}"))?;
                    continue;
                }
                active.upkeep(&announced);
                send_status(&mut output, session.as_ref(), &controller, &mut meter).await?;
            }
            Request::SetLimits(limits) => {
                download_limit = limits.download_bytes_per_second;
                if let Err(error) = controller.set_config(serve_config(limits)).await {
                    send_error(&mut output, Fault::BadRequest, &error)?;
                    continue;
                }
                send_status(&mut output, session.as_ref(), &controller, &mut meter).await?;
            }
            Request::GameRunning(running) => {
                controller.set_paused(running).await;
                send_status(&mut output, session.as_ref(), &controller, &mut meter).await?;
            }
            Request::RemoveObject { hash } => {
                objects.remove(&hash);
                if let Some(active) = session.as_mut() {
                    active.store.remove(ObjectId::from_bytes(hash));
                }
                send_status(&mut output, session.as_ref(), &controller, &mut meter).await?;
            }
            Request::InstallCommitted { hash } => {
                let Some(active) = session.as_mut() else {
                    send_error(
                        &mut output,
                        Fault::NotStarted,
                        &"InstallCommitted before Start",
                    )?;
                    continue;
                };
                match active.store.commit_install(ObjectId::from_bytes(hash)) {
                    Ok(true) => {
                        objects.insert(hash);
                    }
                    // Unknown to this cache: nothing to serve.
                    Ok(false) => {}
                    Err(error) => {
                        send_error(&mut output, Fault::InstallMismatch, &format!("{error:#}"))?
                    }
                }
            }
            Request::Validate { hash } => {
                if !objects.contains(&hash) {
                    send_error(
                        &mut output,
                        Fault::UnknownObject,
                        &ObjectId::from_bytes(hash),
                    )?;
                } else if let Some(active) = session.as_ref() {
                    let store = active.store.clone();
                    spawn_validation(&validated_tx, store, ObjectId::from_bytes(hash));
                } else {
                    send_error(&mut output, Fault::NotStarted, &"Validate before Start")?;
                }
            }
            Request::Announce { root } => {
                if !announced.contains(&root) && announced.len() >= MAX_ROOT_ANNOUNCEMENTS {
                    let detail = format!("at most {MAX_ROOT_ANNOUNCEMENTS} releases are announced");
                    send_error(&mut output, Fault::TooManyAnnounces, &detail)?;
                    continue;
                }
                announced.insert(root);
                if let Some(active) = session.as_mut() {
                    // Best effort: the tick keeps the announces right.
                    let _ = active.announce(root);
                }
            }
            Request::Unannounce { root } => {
                announced.remove(&root);
                if let Some(active) = session.as_mut() {
                    active.unannounce(root);
                }
            }
            Request::SetTipWallet(wallet) => {
                tip_wallet = wallet;
                if let Some(active) = session.as_ref() {
                    if let Ok(mut current) = active.tip_wallet.write() {
                        *current = wallet;
                    }
                }
            }
            Request::Download(spec) => {
                downloads.start(&mut output, session.as_ref(), &mut meter, &receive, spec)?;
            }
            Request::CancelDownload { request_id } => {
                downloads.cancel(&mut output, &mut meter, request_id)?;
            }
            Request::FindServers {
                request_id,
                game_key,
            } => {
                let lookup = session
                    .as_ref()
                    .and_then(|active| active.find_servers(GameKey(game_key)));
                let tx = answers_tx.clone();
                tokio::spawn(async move {
                    let servers = match lookup {
                        Some(lookup) => lookup.await,
                        None => Vec::new(),
                    };
                    let _ = tx
                        .send(Event::ServersFound {
                            request_id,
                            servers,
                        })
                        .await;
                });
            }
            Request::CountSeeders { request_id, root } => {
                let lookup = (session.as_ref())
                    .and_then(|active| active.find_providers(root, dodged_ipc::MAX_SEEDERS_COUNTED));
                // Without a session nothing is counted and nothing answered:
                // the main process keeps the count unknown, not a false 0
                // for its ten minutes (22.11, G-06).
                if let Some(lookup) = lookup {
                    let tx = answers_tx.clone();
                    tokio::spawn(async move {
                        let seeders = u32::try_from(lookup.await.len()).unwrap_or(u32::MAX);
                        let _ = tx.send(Event::SeedersCounted { request_id, seeders }).await;
                    });
                }
            }
            Request::FindOffers {
                request_id,
                game_key,
                known,
            } => {
                if known.len() > dodged_ipc::MAX_ASKED_NODES {
                    send_error(&mut output, Fault::BadRequest, &"too many known nodes")?;
                    continue;
                }
                let lookup = (session.as_ref()).map(|active| active.find_offers(game_key, &known));
                let tx = answers_tx.clone();
                tokio::spawn(async move {
                    let found = match lookup {
                        Some(lookup) => lookup.await,
                        None => Vec::new(),
                    };
                    let _ = tx.send(Event::OffersFound { request_id, found }).await;
                });
            }
            Request::BoardNodes {
                request_id,
                written,
            } => {
                if written.len() > dodged_ipc::MAX_PLACE_NODES {
                    send_error(&mut output, Fault::BadRequest, &"too many written nodes")?;
                    continue;
                }
                let (candidates, silent) = match session.as_ref() {
                    Some(active) => active.board_nodes(&written),
                    None => (Vec::new(), written.len()),
                };
                let silent = u16::try_from(silent).unwrap_or(u16::MAX);
                let answer = Event::BoardNodes {
                    request_id,
                    candidates,
                    silent,
                };
                let tx = answers_tx.clone();
                tokio::spawn(async move {
                    let _ = tx.send(answer).await;
                });
            }
            Request::PublishReferral {
                request_id,
                code,
                signed,
            } => {
                if !dodged_sdk_proto::referral::is_valid_code(&code)
                    || signed.len() > dodged_sdk_proto::referral::MAX_RECORD_BYTES
                {
                    send_error(&mut output, Fault::BadRequest, &"bad referral record")?;
                    continue;
                }
                let task = session
                    .as_ref()
                    .map(|active| active.publish_referral(code, signed));
                let tx = answers_tx.clone();
                tokio::spawn(async move {
                    let stored = match task {
                        Some(task) => task.await,
                        None => 0,
                    };
                    let _ = tx
                        .send(Event::ReferralPublished { request_id, stored })
                        .await;
                });
            }
            Request::FindReferral { request_id, code } => {
                if !dodged_sdk_proto::referral::is_valid_code(&code) {
                    send_error(&mut output, Fault::BadRequest, &"bad referral code")?;
                    continue;
                }
                let task = session.as_ref().map(|active| active.find_referral(code));
                let tx = answers_tx.clone();
                tokio::spawn(async move {
                    let records = match task {
                        Some(task) => task.await,
                        None => Vec::new(),
                    };
                    let _ = tx
                        .send(Event::ReferralFound {
                            request_id,
                            records,
                        })
                        .await;
                });
            }
            Request::Accept {
                request_id,
                objects: staged,
                library,
            } => {
                let store = session.as_ref().map(|active| &active.store);
                accepting.start(&mut output, store, request_id, staged, library)?;
            }
            Request::Offers {
                game_key,
                own,
                others,
            } => match session.as_ref() {
                _ if !offers_bounded(&own, &others) => {
                    send_error(&mut output, Fault::BadRequest, &"offers above their bounds")?
                }
                Some(active) => active.changes.set(game_key, own, others),
                None => send_error(&mut output, Fault::NotStarted, &"Offers before Start")?,
            },
            Request::Shutdown => break,
        }
    }
    downloads.abort_all(&mut output, "download interrupted by role shutdown")?;
    if let Some(session) = session {
        session.shutdown().await?;
    }
    Ok(())
}

/// Forwards requests from the main process pipe until EOF. A frame error is
/// reported once with its own reason and ends reading; an event frame is
/// refused and reading goes on.
fn read_requests(mut input: impl io::Read, tx: tokio::sync::mpsc::Sender<Result<Request, String>>) {
    loop {
        let (next, stop) = match read_frame(&mut input) {
            Ok(Some(Message::Request(request))) => (Ok(request), false),
            Ok(Some(Message::Event(_))) => {
                (Err("net role accepts only Request frames".into()), false)
            }
            Ok(None) => break,
            Err(error) => (Err(error.to_string()), true),
        };
        if tx.blocking_send(next).is_err() || stop {
            break;
        }
    }
}

/// PackStore root of the role; the main process reads sealed manifests there.
pub fn managed_pack_root() -> anyhow::Result<PathBuf> {
    Ok(dodged_ipc::managed_data_root()?
        .join("cache")
        .join("downloads")
        .join("packs"))
}

/// `Event::Error`: main is told what failed by its type; the `detail` is
/// for the log of the role (its stderr).
fn send_error(
    output: &mut BufWriter<impl io::Write>,
    fault: Fault,
    detail: &dyn std::fmt::Display,
) -> anyhow::Result<()> {
    eprintln!("net role: {fault:?}: {detail}");
    write_frame(output, &Message::Event(Event::Error(fault)))?;
    output.flush()?;
    Ok(())
}

/// The offers of [`Request::Offers`] within the bounds of one `changes/1`
/// response (protocol §5.5).
fn offers_bounded(own: &[Vec<u8>], others: &[Vec<u8>]) -> bool {
    use dodged_sdk_proto::change::{MAX_OFFERS, MAX_OFFER_BYTES};
    own.len() + others.len() <= MAX_OFFERS
        && own.iter().chain(others).all(|o| o.len() <= MAX_OFFER_BYTES)
}

#[cfg(test)]
mod tests;
