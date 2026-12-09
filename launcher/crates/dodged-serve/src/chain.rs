//! The server's reads of TON (protocol §3.6, §3.10, §3.13): the license and
//! the receipts of a player's wallet in the record of the game and the VIP
//! term of its `VipPass`, each proven by
//! the liteserver proofs of `dodged-ton` — the reads of the launcher, without
//! its files of marks. What was read is remembered in the memory of the
//! process only.
use crate::{Clock, Error};
use dodged_ton::lite::pool::{Freshness, LiteTransport, TonReader, HEAD_REFRESH};
use dodged_ton::providers;
use dodged_ton::read::GameState;
use dodged_ton::Family;
use num_bigint::BigUint;
use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::sync::{Mutex, MutexGuard};
use tonlib_core::{TonAddress, TonHash};

/// A receipt read as not paid is not read again for this long: a player
/// who asks every frame costs one read in five seconds. A read of a
/// license, a receipt or a VIP proves a new head at most as often, for the whole server
/// ([`Memory::new_head_due`]): a payment is seen within seconds, not within
/// the 90 s a head may be cached, and a client sending a new key each time
/// does not buy a new head each time.
pub const UNPAID_RECHECK_SECS: u64 = HEAD_REFRESH.as_secs();
/// A record read at price 0 is free for this long without another read,
/// never past the time a pending price comes into force ([`price_until`]).
const FREE_RECHECK_SECS: u64 = 60;
/// Answers remembered at once in each table ([`remember`]).
const MAX_REMEMBERED: usize = 4096;

/// `(wallet account, receipt key)`.
type Receipt = ([u8; 32], [u8; 32]);

/// The memory answers at once; only a read waits for the reader, which
/// reads one thing at a time: a hanging read never delays a remembered
/// player.
pub(crate) struct Chain<T> {
    reader: tokio::sync::Mutex<TonReader<T>>,
    memory: Mutex<Memory>,
    clock: Clock,
    family: &'static Family,
    /// The GameSale of the game: its account id is the GameKey.
    sale: TonAddress,
}

#[derive(Default)]
struct Memory {
    /// Receipts proven paid: final, there are no refunds. Each entry cost
    /// its wallet a payment.
    paid: HashSet<Receipt>,
    /// Receipts proven not paid, and the Unix time of the read.
    unpaid: HashMap<Receipt, u64>,
    /// The record was read at price 0: no license is needed before this time.
    free_until: u64,
    /// The record was read as requiring a license: skip re-reading GameSale
    /// before this time (clamped to any pending price activation; R2P-2).
    paid_until: u64,
    /// Wallet account → `(until, valid_until)` of its `VipPass`
    /// (`until == 0`: none / expired) and the local deadline of the cache entry.
    vip: HashMap<[u8; 32], (u32, u64)>,
    /// The Unix time a new head was last proven for a read.
    new_head_at: Option<u64>,
}

impl Memory {
    /// Whether `receipt` is paid, as the memory answers at `now`.
    fn receipt(&self, receipt: &Receipt, now: u64) -> Option<bool> {
        if self.paid.contains(receipt) {
            return Some(true);
        }
        let read_at = self.unpaid.get(receipt)?;
        (now < read_at + UNPAID_RECHECK_SECS).then_some(false)
    }

    /// Whether `wallet` may play, as the memory answers at `now`.
    fn license(&self, wallet: &[u8; 32], now: u64) -> Option<bool> {
        if now < self.free_until {
            return Some(true);
        }
        self.receipt(&(*wallet, [0; 32]), now)
    }

    fn vip(&self, wallet: &[u8; 32], now: u64) -> Option<u32> {
        let &(until, valid_until) = self.vip.get(wallet)?;
        (now < valid_until).then_some(until)
    }

    /// Whether a read at `now` proves a new head: at most once in
    /// [`UNPAID_RECHECK_SECS`] for the whole server; a yes counts as one.
    fn new_head_due(&mut self, now: u64) -> bool {
        let due = self
            .new_head_at
            .is_none_or(|at| now >= at + UNPAID_RECHECK_SECS);
        if due {
            self.new_head_at = Some(now);
        }
        due
    }

    fn remember_receipt(&mut self, receipt: Receipt, paid: bool, now: u64) {
        if paid {
            self.unpaid.remove(&receipt);
            self.paid.insert(receipt);
        } else {
            remember(&mut self.unpaid, receipt, now);
        }
    }
}

/// Puts `key` into `map`; a full table is emptied before a new key.
fn remember<K: Eq + Hash, V>(map: &mut HashMap<K, V>, key: K, value: V) {
    if map.len() >= MAX_REMEMBERED && !map.contains_key(&key) {
        map.clear();
    }
    map.insert(key, value);
}

/// Local deadline until which a proven VIP answer `(until, gen_utime)` stays
/// cached when read at local clock `now`: an active period holds for its
/// remaining shard duration (`until - gen_utime`, then triggers a fresh proof
/// instead of negative-caching `0`); explicit "no VIP" (`until == 0`) holds
/// for [`UNPAID_RECHECK_SECS`].
fn vip_valid_until(until: u32, gen_utime: u32, now: u64) -> u64 {
    if until == 0 {
        now.saturating_add(UNPAID_RECHECK_SECS)
    } else {
        now.saturating_add(u64::from(until).saturating_sub(u64::from(gen_utime)))
    }
}

/// Whether the record needs a license at `at`, the time of the block it was
/// read in ([`dodged_ton::read::GameMutable::needs_license`]).
fn needs_license(game: &GameState, at: u32) -> Result<bool, Error> {
    let record = game.mutable.as_ref().ok_or(Error::NotConfigured)?;
    Ok(record.needs_license(at))
}

/// Until when a record read in the block of time `at` keeps its price side
/// without another read, at `now`: `span` seconds, and never past the
/// activation of a price still pending at `at`.
fn price_until(game: &GameState, at: u32, now: u64, span: u64) -> u64 {
    let pending = game.mutable.as_ref().and_then(|r| r.pending_price.as_ref());
    let activation = pending
        .map(|p| u64::from(p.activation_at))
        .filter(|activation| *activation > u64::from(at));
    let until = now + span;
    activation.map_or(until, |activation| until.min(activation))
}

impl<T: LiteTransport> Chain<T> {
    pub fn new(
        reader: TonReader<T>,
        clock: Clock,
        family: &'static Family,
        game: [u8; 32],
    ) -> Self {
        Self {
            reader: tokio::sync::Mutex::new(reader),
            memory: Mutex::default(),
            clock,
            family,
            sale: TonAddress::new(0, TonHash::from(game)),
        }
    }

    /// What the memory answers now. The guard is never held across a read.
    fn recall<R>(&self, answer: impl Fn(&Memory, u64) -> Option<R>) -> Option<R> {
        answer(&self.memory(), (self.clock)())
    }

    fn memory(&self) -> MutexGuard<'_, Memory> {
        crate::locked(&self.memory)
    }

    /// The reader, or the answer of the memory: another task may have read
    /// the same while this one waited for the reader.
    async fn reader_unless<R>(
        &self,
        answer: impl Fn(&Memory, u64) -> Option<R>,
    ) -> Result<tokio::sync::MutexGuard<'_, TonReader<T>>, R> {
        if let Some(known) = self.recall(&answer) {
            return Err(known);
        }
        let reader = self.reader.lock().await;
        match self.recall(&answer) {
            Some(known) => Err(known),
            None => Ok(reader),
        }
    }

    /// Whether `wallet` may play: the record is free now, or its license
    /// `Receipt(game, wallet, 0)` is paid.
    pub async fn licensed(&self, wallet: &[u8; 32]) -> Result<bool, Error> {
        let mut reader = match self.reader_unless(|m, now| m.license(wallet, now)).await {
            Ok(reader) => reader,
            Err(known) => return Ok(known),
        };
        self.new_head(&mut reader);
        if (self.clock)() >= self.memory().paid_until {
            let game =
                providers::game(&mut reader, self.family, &self.sale, Freshness::Action).await?;
            let now = (self.clock)();
            if !needs_license(&game.value, game.gen_utime)? {
                let mut memory = self.memory();
                memory.paid_until = 0;
                memory.free_until = price_until(&game.value, game.gen_utime, now, FREE_RECHECK_SECS);
                return Ok(true);
            }
            self.memory().paid_until =
                price_until(&game.value, game.gen_utime, now, UNPAID_RECHECK_SECS);
        }
        self.read_receipt(&mut reader, (*wallet, [0; 32])).await
    }

    /// Whether `Receipt(game, wallet, key)` is paid; "not paid" is read
    /// again at a new head ([`Chain::new_head`]).
    pub async fn paid(&self, wallet: &[u8; 32], key: &[u8; 32]) -> Result<bool, Error> {
        let receipt = (*wallet, *key);
        match self.reader_unless(|m, now| m.receipt(&receipt, now)).await {
            Ok(mut reader) => {
                self.new_head(&mut reader);
                self.read_receipt(&mut reader, receipt).await
            }
            Err(known) => Ok(known),
        }
    }

    /// Forgets the cached head before a read, when [`Memory::new_head_due`].
    fn new_head(&self, reader: &mut TonReader<T>) {
        if self.memory().new_head_due((self.clock)()) {
            reader.forget_head();
        }
    }

    async fn read_receipt(
        &self,
        reader: &mut TonReader<T>,
        receipt: Receipt,
    ) -> Result<bool, Error> {
        let (wallet, key) = receipt;
        let owner = TonAddress::new(0, TonHash::from(wallet));
        let read = providers::receipt(
            reader,
            self.family,
            &self.sale,
            &owner,
            &BigUint::from_bytes_be(&key),
            Freshness::Action,
        )
        .await?;
        let paid = read.value.paid;
        self.memory()
            .remember_receipt(receipt, paid, (self.clock)());
        Ok(paid)
    }

    /// `lastRate` of the UsdRate of the family, nanoGRAM per 1 USD₮, proven
    /// at a fresh head; 0 before its first good answer.
    pub async fn rate(&self) -> Result<BigUint, Error> {
        let mut reader = self.reader.lock().await;
        let read = dodged_ton::usd_rate::read(&mut reader, self.family, Freshness::Action);
        Ok(read.await?.value.last_rate)
    }

    /// `until` of the VIP of `wallet`, 0 when it has none or it is over: the
    /// standalone `VipPass` of the wallet, proven, or the memory of an earlier read.
    pub async fn vip(&self, wallet: &[u8; 32]) -> Result<u32, Error> {
        let mut reader = match self.reader_unless(|m, now| m.vip(wallet, now)).await {
            Ok(reader) => reader,
            Err(known) => return Ok(known),
        };
        let owner = TonAddress::new(0, TonHash::from(*wallet));
        self.new_head(&mut reader);
        let read = providers::vip_pass(&mut reader, self.family, &owner, Freshness::Action).await?;
        let pass = read.value.into_active();
        // §3.13: the term counts by the time of the block of the read.
        let open = pass.filter(|pass| pass.open_at(read.gen_utime));
        let until = open.map_or(0, |pass| pass.until);
        let valid_until = vip_valid_until(until, read.gen_utime, (self.clock)());
        remember(&mut self.memory().vip, *wallet, (until, valid_until));
        Ok(until)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dodged_ton::body::Keys;
    use dodged_ton::lite::config::Network;
    use dodged_ton::lite::transport::{LiteServer, TransportError};
    use dodged_ton::read::{GameMutable, PendingPrice};
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use std::sync::Arc;

    /// A liteserver that is out of reach, and counts how often it was asked.
    struct Offline(Arc<AtomicUsize>);

    impl LiteTransport for Offline {
        async fn query(&self, _: &LiteServer, _: Vec<u8>) -> Result<Vec<u8>, TransportError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(TransportError::Protocol("offline"))
        }
    }

    /// A new head is proven at most once in the pause for the whole server,
    /// whatever wallet or key is asked.
    #[test]
    fn a_new_head_is_proven_at_most_once_in_the_pause() {
        let mut memory = Memory::default();
        let pause = UNPAID_RECHECK_SECS;
        assert!(memory.new_head_due(1000));
        assert!(!memory.new_head_due(1000));
        assert!(!memory.new_head_due(1000 + pause - 1));
        assert!(memory.new_head_due(1000 + pause));
        assert_eq!(memory.new_head_at, Some(1000 + pause));
    }

    #[test]
    fn a_remembered_vip_term_holds_to_its_time() {
        let check = |until: u32, gen_utime: u32, read_at: u64, now: u64| {
            let mut memory = Memory::default();
            memory
                .vip
                .insert([1; 32], (until, vip_valid_until(until, gen_utime, read_at)));
            memory.vip(&[1; 32], now)
        };
        // A term ahead holds while remaining shard duration lasts.
        assert_eq!(check(2000, 10, 10, 1999), Some(2000));
        assert_eq!(check(2000, 10, 10, 2000), None);
        // Explicit "no VIP" (`until == 0`) holds for the pause only; an expired
        // positive `until` asks the chain again instead of negative-caching 0.
        let pause = UNPAID_RECHECK_SECS;
        assert_eq!(check(0, 1000, 1000, 1000 + pause - 1), Some(0));
        assert_eq!(check(0, 1000, 1000, 1000 + pause), None);
        assert_eq!(check(900, 1000, 1000, 1001), None);
    }

    /// A liteserver that never answers: it tells when it was asked.
    struct Hanging(Arc<tokio::sync::Notify>);

    impl LiteTransport for Hanging {
        async fn query(&self, _: &LiteServer, _: Vec<u8>) -> Result<Vec<u8>, TransportError> {
            self.0.notify_one();
            std::future::pending().await
        }
    }

    /// A chain of a testnet game over `transport`, at the time in `now`.
    fn chain<T: LiteTransport>(
        dir: &tempfile::TempDir,
        transport: T,
        now: Arc<AtomicU64>,
    ) -> Chain<T> {
        let servers = vec![LiteServer {
            addr: ([10, 0, 0, 1], 4000).into(),
            key: [0; 32],
        }];
        let trust = dir.path().join("trust.json");
        let clock: Clock = Arc::new(move || now.load(Ordering::SeqCst));
        let reader = TonReader::new(Network::Testnet, trust, servers, transport).with_clock({
            let clock = clock.clone();
            move || clock()
        });
        Chain::new(reader, clock, Family::embedded(Network::Testnet), [7; 32])
    }

    /// While a read for one wallet hangs, a remembered player is answered
    /// at once: the memory does not wait for the reader.
    #[tokio::test]
    async fn a_remembered_player_is_answered_while_a_read_hangs() {
        let dir = tempfile::tempdir().unwrap();
        let asked = Arc::new(tokio::sync::Notify::new());
        let now = Arc::new(AtomicU64::new(1_800_000_000));
        let chain = chain(&dir, Hanging(asked.clone()), now.clone());
        let (paid, vip, stranger) = ([1; 32], [2; 32], [3; 32]);
        let start = now.load(Ordering::SeqCst);
        {
            let mut memory = chain.memory();
            memory.remember_receipt((paid, [0; 32]), true, start);
            let until = start as u32 + 3600;
            memory
                .vip
                .insert(vip, (until, vip_valid_until(until, start as u32, start)));
        }
        let hung = chain.licensed(&stranger);
        tokio::pin!(hung);
        tokio::select! {
            biased;
            _ = &mut hung => panic!("the hanging read answered"),
            _ = asked.notified() => {}
        }
        let quick = std::time::Duration::from_secs(1);
        let answer = tokio::time::timeout(quick, async {
            (
                chain.licensed(&paid).await.unwrap(),
                chain.vip(&vip).await.unwrap(),
            )
        });
        let (licensed, until) = answer.await.expect("answered while a read hangs");
        assert!(licensed);
        assert_eq!(u64::from(until), start + 3600);
    }

    /// A license read after the pause proves a new head, as a receipt and
    /// a VIP do: a license bought a moment ago is seen within seconds.
    #[tokio::test]
    async fn a_license_read_proves_a_new_head_after_the_pause() {
        let dir = tempfile::tempdir().unwrap();
        let now = Arc::new(AtomicU64::new(1_800_000_000));
        let chain = chain(&dir, Offline(Arc::default()), now.clone());
        let start = now.load(Ordering::SeqCst);
        assert!(chain.licensed(&[1; 32]).await.is_err());
        assert_eq!(chain.memory().new_head_at, Some(start));
        now.store(start + UNPAID_RECHECK_SECS, Ordering::SeqCst);
        assert!(chain.licensed(&[1; 32]).await.is_err());
        assert_eq!(
            chain.memory().new_head_at,
            Some(start + UNPAID_RECHECK_SECS)
        );
    }

    /// A full table is emptied for a new key only: an answer read again
    /// replaces its own entry.
    #[test]
    fn a_full_table_is_emptied_for_a_new_key_only() {
        let mut map: HashMap<usize, u64> = (0..MAX_REMEMBERED).map(|k| (k, 0)).collect();
        remember(&mut map, 0, 1);
        assert_eq!(map.len(), MAX_REMEMBERED);
        assert_eq!(map[&0], 1);
        remember(&mut map, MAX_REMEMBERED, 1);
        assert_eq!(map.len(), 1);
    }

    /// The memory of `vip` without a network: a remembered term answers with
    /// no read up to its time, "no VIP" for the pause; after that the chain
    /// is asked, and no answer is an error, never "no VIP".
    #[tokio::test]
    async fn vip_is_answered_from_memory_until_its_term_and_then_read_again() {
        let dir = tempfile::tempdir().unwrap();
        let asked = Arc::new(AtomicUsize::new(0));
        let now = Arc::new(AtomicU64::new(1_800_000_000));
        let chain = chain(&dir, Offline(asked.clone()), now.clone());
        let (vip, none, unknown) = ([1; 32], [2; 32], [3; 32]);
        let start = now.load(Ordering::SeqCst);
        let until = start as u32 + 3600;
        chain
            .memory()
            .vip
            .insert(vip, (until, vip_valid_until(until, start as u32, start)));
        chain
            .memory()
            .vip
            .insert(none, (0, vip_valid_until(0, start as u32, start)));

        assert_eq!(chain.vip(&vip).await.unwrap(), until);
        assert_eq!(chain.vip(&none).await.unwrap(), 0);
        now.store(start + UNPAID_RECHECK_SECS - 1, Ordering::SeqCst);
        assert_eq!(chain.vip(&none).await.unwrap(), 0);
        now.store(u64::from(until) - 1, Ordering::SeqCst);
        assert_eq!(chain.vip(&vip).await.unwrap(), until);
        assert_eq!(asked.load(Ordering::SeqCst), 0, "no read so far");

        // Clock skew: shard gen_utime < until <= local wall clock still returns Some(until),
        // and once remaining shard duration elapses it triggers a fresh read instead of caching 0.
        let skewed = [4; 32];
        let skew_now = start + 100;
        let skew_gen = (start + 40) as u32;
        let skew_until = (start + 50) as u32; // gen_utime < until <= wall_now
        chain.memory().vip.insert(
            skewed,
            (skew_until, vip_valid_until(skew_until, skew_gen, skew_now)),
        );
        assert_eq!(chain.memory().vip(&skewed, skew_now), Some(skew_until));
        assert_eq!(chain.memory().vip(&skewed, skew_now + 9), Some(skew_until));
        assert_eq!(chain.memory().vip(&skewed, skew_now + 10), None);

        // Nothing remembered, the pause is over, the term is over: a read.
        now.store(u64::from(until), Ordering::SeqCst);
        for wallet in [unknown, none, vip] {
            let before = asked.load(Ordering::SeqCst);
            assert!(matches!(chain.vip(&wallet).await, Err(Error::Ton(_))));
            assert!(asked.load(Ordering::SeqCst) > before);
        }
    }

    #[test]
    fn a_license_is_needed_only_at_an_effective_price_above_0() {
        let mut game = GameState {
            root: TonAddress::NULL,
            game_id: 2,
            mutable: None,
        };
        // A record before `ConfigureGame` is not a game.
        assert!(matches!(
            needs_license(&game, 100),
            Err(Error::NotConfigured)
        ));
        let mut record = GameMutable {
            listed: true,
            frozen: false,
            price: BigUint::ZERO,
            price_usd: BigUint::ZERO,
            invoice_key: BigUint::ZERO,
            likes: 0,
            dislikes: 0,
            keys: Keys {
                publisher: TonAddress::NULL,
                guardian: TonAddress::NULL,
                seller_payout: TonAddress::NULL,
            },
            usd_rate: TonAddress::NULL,
            current: None,
            pending_price: None,
        };
        game.mutable = Some(record.clone());
        assert!(!needs_license(&game, 100).unwrap());
        // A pending price of 200: the rule itself is `GameMutable::needs_license`.
        record.pending_price = Some(PendingPrice {
            price: BigUint::from(50_000_000u32),
            price_usd: BigUint::ZERO,
            usd_rate: TonAddress::NULL,
            activation_at: 200,
        });
        game.mutable = Some(record.clone());
        // Free at 170, the price comes at 200: free until then, not for 60 s.
        assert_eq!(price_until(&game, 170, 175, FREE_RECHECK_SECS), 200);
        // A far price, or one in force already, leaves the minute as it is.
        assert_eq!(
            price_until(&game, 100, 100, FREE_RECHECK_SECS),
            100 + FREE_RECHECK_SECS
        );
        assert_eq!(
            price_until(&game, 250, 250, FREE_RECHECK_SECS),
            250 + FREE_RECHECK_SECS
        );
        // Delisting stops new purchases, not the need of a license.
        record.listed = false;
        record.price = BigUint::from(1u8);
        game.mutable = Some(record);
        assert!(needs_license(&game, 100).unwrap());
        // R2P-2: paid state caches for UNPAID_RECHECK_SECS, clamped to a pending price.
        assert_eq!(
            price_until(&game, 100, 100, UNPAID_RECHECK_SECS),
            100 + UNPAID_RECHECK_SECS
        );
        let mut record = game.mutable.unwrap();
        record.pending_price = Some(PendingPrice {
            price: BigUint::ZERO,
            price_usd: BigUint::ZERO,
            usd_rate: TonAddress::NULL,
            activation_at: 102,
        });
        game.mutable = Some(record);
        assert_eq!(price_until(&game, 100, 100, UNPAID_RECHECK_SECS), 102);
    }
}
