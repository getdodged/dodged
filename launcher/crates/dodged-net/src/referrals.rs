//! 5-digit VIP referral code directory over iroh — `dodged/referrals/1`.
//!
//! Public/open DODGED nodes store signed `ReferralRecord` entries (verified by
//! TON wallet `Delegation` + Ed25519 signature, persisted in
//! `state/net/referrals.json`) and serve `Put` / `Get` over `REFERRALS_ALPN`.
//! Clients (even invisible nodes behind NAT with sharing off) publish their
//! 5-digit code to the closest open nodes selected by `peers::order_key`, and
//! resolve friends' 5-digit codes from both direct DHT announcers and those
//! open nodes.

use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, Result};
pub use dodged_sdk_proto::referral::ALPN as REFERRALS_ALPN;
use dodged_sdk_proto::{
    peers as peers_proto,
    referral::{
        self as proto, accept_any_network, is_valid_code, referral_root, Request, Response,
        MAX_AGE_SECS, MAX_RECORD_BYTES, MAX_RECORDS, MAX_REQUEST_BYTES, MAX_RESPONSE_BYTES,
        RESET_BUSY, RESET_REQUEST,
    },
};
use iroh::{
    endpoint::{Connection, RecvStream},
    protocol::{AcceptError, ProtocolHandler},
    Endpoint, EndpointAddr, RelayUrl,
};
use tokio::{task::JoinSet, time::timeout};

use crate::{
    peers::unix_now,
    serve::{open, reply, Requests, ASK_TIMEOUT},
    Provider,
};

/// Maximum signed referral records kept by one node.
const MAX_STORED: usize = 10_000;
/// Maximum referral roots announced directly in DHT by an open node.
const MAX_ANNOUNCED_ROOTS: usize = 64;
/// Deterministic closest open nodes contacted first (matches `peers.rs`).
const ORDERED_NODES: usize = 4;
/// Total open nodes targeted on `Put` / `Get`.
const PUBLISH_NODES: usize = 6;
const FIND_NODES: usize = 8;
/// Per-call hard bound for one iroh referral exchange.
const IO_TIMEOUT: Duration = Duration::from_secs(4);

#[derive(Clone, Debug)]
struct StoredEntry {
    code: String,
    wallet: [u8; 32],
    signed_at: u64,
    revoke: bool,
    signed: Vec<u8>,
}

#[derive(Default)]
struct StoreState {
    /// Latest record per `(wallet, code)`.
    by_wallet_code: HashMap<([u8; 32], String), StoredEntry>,
}

/// Persistent bounded directory of signed 5-digit referral records.
pub(crate) struct Referrals {
    path: PathBuf,
    state: Mutex<StoreState>,
    io_lock: Mutex<()>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Insert {
    Changed,
    AlreadyPresent,
    Rejected,
}

impl std::fmt::Debug for Referrals {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Referrals")
            .field("path", &self.path)
            .finish()
    }
}

impl Referrals {
    /// Opens or initializes `path` (`state/net/referrals.json`), dropping any
    /// expired or malformed records.
    pub(crate) fn open(path: PathBuf) -> Self {
        let mut state = StoreState::default();
        let now = unix_now();
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Ok(hexes) = serde_json::from_str::<Vec<String>>(&text) {
                for item in hexes {
                    if let Some(bytes) = from_hex(&item) {
                        insert_checked(&mut state, bytes, now);
                    }
                }
            }
        }
        Self {
            path,
            state: Mutex::new(state),
            io_lock: Mutex::new(()),
        }
    }

    /// Validates and stores `signed` if it is fresh and newer than any existing
    /// record for the same `(wallet, code)`. Persists on change.
    pub(crate) fn put(&self, signed: &[u8], now: u64) -> bool {
        let outcome = {
            let mut state = self.state.lock().expect("referrals lock");
            prune(&mut state, now);
            insert_checked(&mut state, signed.to_vec(), now)
        };
        if outcome == Insert::Changed {
            let _io = self.io_lock.lock().expect("referrals io lock");
            let hexes: Vec<String> = {
                let state = self.state.lock().expect("referrals lock");
                state
                    .by_wallet_code
                    .values()
                    .map(|e| to_hex(&e.signed))
                    .collect()
            };
            save_file(&self.path, &hexes);
        }
        outcome != Insert::Rejected
    }

    /// Returns up to [`MAX_RECORDS`] live signed records for `code` (newest first).
    pub(crate) fn get(&self, code: &str, now: u64) -> Vec<Vec<u8>> {
        if !is_valid_code(code) {
            return Vec::new();
        }
        let mut state = self.state.lock().expect("referrals lock");
        prune(&mut state, now);
        let mut matches: Vec<&StoredEntry> = state
            .by_wallet_code
            .values()
            .filter(|e| e.code == code)
            .collect();
        // Oldest active first for deterministic winner visibility, plus revocations.
        matches.sort_by_key(|e| (e.revoke, e.signed_at, e.wallet));
        matches
            .into_iter()
            .take(MAX_RECORDS)
            .map(|e| e.signed.clone())
            .collect()
    }

    /// DHT roots (`referral_root(code)`) of active codes held by this node.
    pub(crate) fn roots(&self, now: u64) -> Vec<[u8; 32]> {
        let mut state = self.state.lock().expect("referrals lock");
        prune(&mut state, now);
        let mut active: Vec<(u64, &str)> = state
            .by_wallet_code
            .values()
            .filter(|e| !e.revoke)
            .map(|e| (e.signed_at, e.code.as_str()))
            .collect();
        active.sort_by(|a, b| b.0.cmp(&a.0));
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        for (_, code) in active {
            if seen.insert(code) {
                out.push(referral_root(code));
                if out.len() >= MAX_ANNOUNCED_ROOTS {
                    break;
                }
            }
        }
        out
    }
}

fn prune(state: &mut StoreState, now: u64) {
    state
        .by_wallet_code
        .retain(|_, entry| now.saturating_sub(entry.signed_at) <= MAX_AGE_SECS);
}

fn insert_checked(state: &mut StoreState, signed: Vec<u8>, now: u64) -> Insert {
    if signed.len() > MAX_RECORD_BYTES {
        return Insert::Rejected;
    }
    let Ok((_, rec)) = accept_any_network(&signed, now) else {
        return Insert::Rejected;
    };
    let Some(wallet) = rec.wallet() else {
        return Insert::Rejected;
    };
    let key = (wallet, rec.code.clone());
    if let Some(prev) = state.by_wallet_code.get(&key) {
        if prev.signed == signed {
            return Insert::AlreadyPresent;
        }
        if prev.signed_at > rec.signed_at || (prev.signed_at == rec.signed_at && prev.revoke) {
            return Insert::Rejected;
        }
    } else {
        // Keep at most 2 entries per wallet (active code + latest revocation).
        let mut own_keys: Vec<([u8; 32], String, u64)> = state
            .by_wallet_code
            .iter()
            .filter(|((w, _), _)| *w == wallet)
            .map(|((w, c), e)| (*w, c.clone(), e.signed_at))
            .collect();
        if own_keys.len() >= 2 {
            own_keys.sort_by_key(|(_, _, at)| *at);
            if let Some((w, c, _)) = own_keys.first() {
                state.by_wallet_code.remove(&(*w, c.clone()));
            }
        }
        if state.by_wallet_code.len() >= MAX_STORED {
            if let Some(oldest_key) = state
                .by_wallet_code
                .iter()
                .min_by_key(|(_, e)| e.signed_at)
                .map(|(k, _)| k.clone())
            {
                state.by_wallet_code.remove(&oldest_key);
            }
        }
    }
    state.by_wallet_code.insert(
        key,
        StoredEntry {
            code: rec.code,
            wallet,
            signed_at: rec.signed_at,
            revoke: rec.revoke,
            signed,
        },
    );
    Insert::Changed
}

fn save_file(path: &Path, hexes: &[String]) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string(hexes) {
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, json).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }
}

fn to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn from_hex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    for chunk in s.as_bytes().chunks_exact(2) {
        let hi = (chunk[0] as char).to_digit(16)?;
        let lo = (chunk[1] as char).to_digit(16)?;
        out.push(((hi << 4) | lo) as u8);
    }
    Some(out)
}

/// Serves `dodged/referrals/1` from [`Referrals`], within [`Requests`] limits.
#[derive(Clone, Debug)]
pub(crate) struct ReferralsProtocol {
    referrals: Arc<Referrals>,
    controller: Option<crate::ServeController>,
}

impl ReferralsProtocol {
    pub(crate) fn new(referrals: Arc<Referrals>) -> Self {
        Self {
            referrals,
            controller: None,
        }
    }

    pub(crate) fn with_controller(mut self, controller: crate::ServeController) -> Self {
        self.controller = Some(controller);
        self
    }

    async fn answer(&self, recv: &mut RecvStream) -> Result<Response, u32> {
        let message = timeout(ASK_TIMEOUT, read_message(recv, MAX_REQUEST_BYTES))
            .await
            .ok()
            .flatten()
            .ok_or(RESET_REQUEST)?;
        let request = Request::decode(&message).ok_or(RESET_REQUEST)?;
        let now = unix_now();
        Ok(match request {
            Request::Put { signed } => Response::Stored {
                ok: self.referrals.put(&signed, now),
            },
            Request::Get { code } => Response::Records {
                records: self.referrals.get(&code, now),
            },
        })
    }
}

impl ProtocolHandler for ReferralsProtocol {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let mut requests =
            Requests::new(&connection, RESET_BUSY).with_controller(self.controller.clone());
        while let Some((send, mut recv)) = requests.next().await {
            let reply_bytes = self
                .answer(&mut recv)
                .await
                .map(|response| peers_proto::frame(&response.encode()));
            reply(send, reply_bytes).await;
        }
        Ok(())
    }
}

async fn read_message(recv: &mut RecvStream, max: usize) -> Option<Vec<u8>> {
    let mut len = [0; 2];
    recv.read_exact(&mut len).await.ok()?;
    let len = usize::from(u16::from_le_bytes(len));
    if len > max {
        return None;
    }
    let mut message = vec![0; len];
    recv.read_exact(&mut message).await.ok()?;
    Some(message)
}

async fn exchange(connection: &Connection, request: &Request) -> Result<Response> {
    let task = async {
        let (mut send, mut recv) = connection.open_bi().await?;
        send.write_all(&peers_proto::frame(&request.encode()))
            .await?;
        send.finish()?;
        let message = read_message(&mut recv, MAX_RESPONSE_BYTES).await;
        Response::decode(&message.context("no response")?).context("not a response")
    };
    timeout(IO_TIMEOUT, task).await.context("timed out")?
}

async fn ask(endpoint: &Endpoint, addr: EndpointAddr, request: Request) -> Result<Response> {
    let connection = open(endpoint, addr, REFERRALS_ALPN).await?;
    let response = exchange(&connection, &request).await;
    connection.close(0u32.into(), b"done");
    response
}

/// Deterministic rendezvous selection matching `peers.rs`: top [`ORDERED_NODES`]
/// by `order_key(referral_root(code), endpoint_id)` followed by remaining nodes.
fn choose(code: &str, nodes: Vec<Provider>, count: usize) -> Vec<Provider> {
    let root = referral_root(code);
    let key = |node: &Provider| peers_proto::order_key(&root, &node.record.endpoint_id);
    let mut keys = nodes.iter().map(key).collect::<Vec<_>>();
    keys.sort_unstable();
    let last = keys
        .get(ORDERED_NODES.saturating_sub(1))
        .or(keys.last())
        .copied();
    let (first, others): (Vec<_>, Vec<_>) = nodes
        .into_iter()
        .partition(|node| last.is_some_and(|last| key(node) <= last));
    first.into_iter().chain(others).take(count).collect()
}

/// Pushes `signed` to up to [`PUBLISH_NODES`] open DODGED nodes over iroh.
pub(crate) async fn publish_to(
    endpoint: &Endpoint,
    relays: &[RelayUrl],
    nodes: Vec<Provider>,
    code: &str,
    signed: Vec<u8>,
) -> u32 {
    let chosen = choose(code, nodes, PUBLISH_NODES);
    let mut tasks = JoinSet::new();
    for addr in chosen.iter().filter_map(|n| n.responder_addr(relays)) {
        let (endpoint, signed) = (endpoint.clone(), signed.clone());
        tasks.spawn(async move {
            matches!(
                ask(&endpoint, addr, Request::Put { signed }).await,
                Ok(Response::Stored { ok: true })
            )
        });
    }
    let mut stored = 0u32;
    while let Some(res) = tasks.join_next().await {
        if matches!(res, Ok(true)) {
            stored = stored.saturating_add(1);
        }
    }
    stored
}

/// Queries direct DHT announcers of `referral_root(code)` FIRST, then fills
/// remaining slots up to [`FIND_NODES`] with deterministic open DODGED nodes.
/// Only cryptographically valid records matching `code` count toward `limit`.
pub(crate) async fn find_at(
    endpoint: &Endpoint,
    relays: &[RelayUrl],
    direct: Vec<Provider>,
    open_nodes: Vec<Provider>,
    code: &str,
    limit: usize,
) -> Vec<Vec<u8>> {
    let mut seen_ids = BTreeSet::new();
    let mut chosen = Vec::with_capacity(FIND_NODES);
    for node in direct {
        if seen_ids.insert(node.record.endpoint_id) {
            chosen.push(node);
            if chosen.len() >= FIND_NODES {
                break;
            }
        }
    }
    if chosen.len() < FIND_NODES {
        let rest: Vec<Provider> = open_nodes
            .into_iter()
            .filter(|n| seen_ids.insert(n.record.endpoint_id))
            .collect();
        chosen.extend(choose(code, rest, FIND_NODES - chosen.len()));
    }
    let mut tasks = JoinSet::new();
    for addr in chosen.iter().filter_map(|n| n.responder_addr(relays)) {
        let (endpoint, code) = (endpoint.clone(), code.to_owned());
        tasks.spawn(async move {
            match ask(&endpoint, addr, Request::Get { code }).await {
                Ok(Response::Records { records }) => records,
                _ => Vec::new(),
            }
        });
    }
    let now = unix_now();
    let mut seen = BTreeSet::new();
    let mut found = Vec::new();
    while let Some(res) = tasks.join_next().await {
        if let Ok(records) = res {
            for rec in records {
                if rec.len() > proto::MAX_RECORD_BYTES {
                    continue;
                }
                let Ok((_, parsed)) = accept_any_network(&rec, now) else {
                    continue;
                };
                if parsed.code != code {
                    continue;
                }
                if seen.insert(rec.clone()) {
                    found.push(rec);
                    if found.len() >= limit {
                        return found;
                    }
                }
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use dodged_sdk_proto::referral::{resolve_winner, ReferralRecord};
    use dodged_sdk_proto::ticket::{rights, Delegation, WalletRef, MAINNET, WALLET_V5R1};
    use ed25519_dalek::SigningKey;
    use iroh::{endpoint::presets, protocol::Router, RelayMode};

    fn make_signed(seed: u8, code: &str, signed_at: u64, revoke: bool) -> (Vec<u8>, [u8; 32]) {
        let wallet_key = SigningKey::from_bytes(&[seed; 32]);
        let device_key = SigningKey::from_bytes(&[seed.wrapping_add(50); 32]);
        let wallet = WalletRef {
            version: WALLET_V5R1,
            wallet_id: 2147483409,
            public_key: wallet_key.verifying_key().to_bytes(),
        };
        let mut delegation = Delegation {
            wallet,
            network: MAINNET,
            seq: 1,
            not_before: (signed_at - 60) as u32,
            expires: (signed_at + 86_400) as u32,
            device_key: device_key.verifying_key().to_bytes(),
            enc_key: [0u8; 32],
            rights: rights::GAME_LOGIN | rights::PROPOSE,
            revoked: Vec::new(),
            signed_at,
            signature: [0u8; 64],
        };
        delegation.sign(&wallet_key);
        let addr = delegation.wallet.address().unwrap();
        let rec = ReferralRecord {
            code: code.to_owned(),
            signed_at,
            delegation,
            revoke,
        };
        (rec.sign(&device_key), addr)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn iroh_referrals_put_get_persist_and_revoke_over_loopback() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store_path = dir.path().join("referrals.json");
        let store = Arc::new(Referrals::open(store_path.clone()));

        // Open node serving `dodged/referrals/1` over real iroh QUIC.
        let server_ep = Endpoint::builder(presets::Minimal)
            .relay_mode(RelayMode::Disabled)
            .clear_relay_transports()
            .clear_address_lookup()
            .bind()
            .await?;
        let server_addr = server_ep.addr();
        let router = Router::builder(server_ep)
            .accept(REFERRALS_ALPN, ReferralsProtocol::new(store.clone()))
            .spawn();

        // Invisible client A publishes 5-digit code "48291" over iroh.
        let client_a = Endpoint::builder(presets::Minimal)
            .relay_mode(RelayMode::Disabled)
            .clear_relay_transports()
            .clear_address_lookup()
            .bind()
            .await?;
        let client_b = Endpoint::builder(presets::Minimal)
            .relay_mode(RelayMode::Disabled)
            .clear_relay_transports()
            .clear_address_lookup()
            .bind()
            .await?;

        let now = unix_now();
        let (signed_a, wallet_a) = make_signed(7, "48291", now, false);
        let put_reply = ask(
            &client_a,
            server_addr.clone(),
            Request::Put {
                signed: signed_a.clone(),
            },
        )
        .await?;
        assert_eq!(put_reply, Response::Stored { ok: true });

        // Client B resolves "48291" over iroh and verifies wallet_a cryptographically.
        let get_reply = ask(
            &client_b,
            server_addr.clone(),
            Request::Get {
                code: "48291".to_owned(),
            },
        )
        .await?;
        let Response::Records { records } = get_reply else {
            panic!("expected Records");
        };
        assert_eq!(
            resolve_winner(&records, "48291", MAINNET, now),
            Some(wallet_a)
        );

        // Identical republish stays idempotent (`ok: true`) and forged bytes are rejected.
        assert_eq!(
            ask(
                &client_a,
                server_addr.clone(),
                Request::Put {
                    signed: signed_a.clone(),
                }
            )
            .await?,
            Response::Stored { ok: true }
        );
        assert_eq!(
            ask(
                &client_a,
                server_addr.clone(),
                Request::Put {
                    signed: vec![0xde, 0xad, 0xbe, 0xef]
                }
            )
            .await?,
            Response::Stored { ok: false }
        );

        // Reloading from disk keeps the persisted mapping.
        let reloaded = Referrals::open(store_path);
        assert_eq!(
            resolve_winner(&reloaded.get("48291", now), "48291", MAINNET, now),
            Some(wallet_a)
        );

        // Client A revokes "48291" when changing to "77331".
        let (revoke_a, _) = make_signed(7, "48291", now + 5, true);
        assert_eq!(
            ask(
                &client_a,
                server_addr.clone(),
                Request::Put { signed: revoke_a }
            )
            .await?,
            Response::Stored { ok: true }
        );
        let Response::Records { records } = ask(
            &client_b,
            server_addr,
            Request::Get {
                code: "48291".to_owned(),
            },
        )
        .await?
        else {
            panic!("expected Records");
        };
        assert_eq!(resolve_winner(&records, "48291", MAINNET, now + 5), None);

        client_a.close().await;
        client_b.close().await;
        router.shutdown().await?;
        Ok(())
    }
}
