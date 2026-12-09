//! The SDK channel of a running game, served in main until the game exits
//! (protocol §7.3; the format is `dodged_sdk_proto::sdk`). **The channel
//! names the game:** `game` is the GameKey of the launch, sent in `Welcome`,
//! signed into every ticket and the record every payment goes to. The
//! channel is served always: without an account the game still gets
//! `Welcome`, and every method answers `NO_ACCOUNT`. Persona and server
//! tickets come from the wallet (`SdkBroker`), a ticket only with the
//! license; `pay_invoice` and `check_receipt` are for the channel's record
//! and the launcher's wallet (`payment`); `get_vip` is the VIP term of the
//! same wallet from its `VipPass`. No key reaches the game. A frame
//! carries an error code only: the reason goes to the game's log folder
//! (`game-sdk.log`, [`Journal`]).

use crate::core::pause::GameProcess;
use crate::core::payment::{self, Pay};
use crate::core::wallet_commands::{store_address, wallet};
use crate::ton_reads::Freshness;
use dodged_core::game::SdkEnds;
use dodged_sdk_proto::ids::GameKey;
use dodged_sdk_proto::{
    error, method, Broker, Limits, Paid, Persona, FEATURES, PAYMENT_FEATURES, VIP_FEATURE,
};
// `check_receipt`, `pay_invoice` and `get_vip` together prove a new head at
// most this often per game (protocol §7.3: a game polls no more often).
use dodged_ton::lite::pool::HEAD_REFRESH;
use num_bigint::BigUint;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, Instant};
use tonlib_core::TonAddress;

/// A server ticket needs the license again after this long.
const ACCESS_RECHECK: Duration = Duration::from_secs(600);
/// A payment `pay_invoice` sent answers "sent" again this long: its receipt
/// may not be proven yet (protocol §7.3: a game polls up to two minutes).
const SENT_HOLD: Duration = Duration::from_secs(120);

/// A receipt `pay_invoice` sent a payment for: game, payer, key and when.
type Sent = (GameKey, TonAddress, BigUint, Instant);

/// The receipts `pay_invoice` sent payments for in this process — a repeat
/// with the same nonce opens no second window.
static SENT: Mutex<Vec<Sent>> = Mutex::new(Vec::new());

/// Whether `key` of `game` and `payer` is in `sent` within [`SENT_HOLD`] of
/// `now`; older lines are dropped.
fn sent_held(
    sent: &mut Vec<Sent>,
    game: GameKey,
    payer: &TonAddress,
    key: &BigUint,
    now: Instant,
) -> bool {
    sent.retain(|(.., at)| now.saturating_duration_since(*at) < SENT_HOLD);
    sent.iter()
        .any(|(g, p, k, _)| *g == game && p == payer && k == key)
}

/// Whether a channel last proving a new head at `last` may prove one at
/// `now`; a yes counts as that read.
fn refresh_due(last: &mut Option<Instant>, now: Instant) -> bool {
    let due = last.is_none_or(|at| now.saturating_duration_since(at) >= HEAD_REFRESH);
    if due {
        *last = Some(now);
    }
    due
}

/// Whether `game` may prove a new head now — one clock of `check_receipt`,
/// `pay_invoice` and `get_vip` per game for the whole process, so that, like
/// the limits, a relaunch does not reset it. Spent only by a real read.
fn refresh(game: GameKey) -> bool {
    static REFRESHED: Mutex<BTreeMap<GameKey, Instant>> = Mutex::new(BTreeMap::new());
    let mut clocks = REFRESHED.lock().unwrap_or_else(|e| e.into_inner());
    let mut last = clocks.get(&game).copied();
    let due = refresh_due(&mut last, Instant::now());
    if let Some(at) = last {
        clocks.insert(game, at);
    }
    due
}

/// `pay_invoice` once its invoice is parsed into `key`: a receipt in `sent`
/// answers at once; else `check` — the invoice against the channel's record,
/// `None` if the record could not be read (the payment tells the player) —
/// then `paid` — the receipt remembered on this computer, or read, asking
/// `refresh` for a new head first, as `check_receipt` does — and only then
/// `pay`, the window and the payment, whose key goes to `sent`. A receipt
/// whose read `refresh` refused is `RATE_LIMITED`, one whose read failed
/// `UNAVAILABLE`: no window before the receipt is read (§7.3).
fn pay_ordered(
    sent: &Mutex<Vec<Sent>>,
    (game, payer, key): (GameKey, &TonAddress, &BigUint),
    journal: &Journal,
    check: impl FnOnce() -> Option<Result<(), u64>>,
    refresh: impl FnOnce() -> bool,
    paid: impl FnOnce(&mut dyn FnMut() -> bool) -> Result<bool, u64>,
    pay: impl FnOnce() -> Result<BigUint, u64>,
) -> Result<BigUint, u64> {
    // The checks of the invoice come first, also for a key sent a moment ago:
    // an invoice of another record or payer is refused whatever its key.
    let checked = check();
    if let Some(checked) = checked {
        checked?;
    }
    let held = sent
        .lock()
        .is_ok_and(|mut sent| sent_held(&mut sent, game, payer, key, Instant::now()));
    if held {
        return Ok(key.clone());
    }
    if checked.is_some() {
        let (mut refresh, mut refused) = (Some(refresh), false);
        let mut fresh = || {
            let due = refresh.take().is_some_and(|refresh| refresh());
            refused = !due;
            due
        };
        if paid(&mut fresh)? {
            return Ok(key.clone());
        }
        if refused {
            journal.because("квитанцию на свежей голове TON проверяли меньше 5 с назад");
            return Err(error::RATE_LIMITED);
        }
    }
    let sent_key = pay()?;
    if let Ok(mut sent) = sent.lock() {
        sent.push((game, payer.clone(), sent_key.clone(), Instant::now()));
    }
    Ok(sent_key)
}

/// The VIP term last proven for an account in this process, 0 for none.
/// Cleared when a new `BuyVip` / `Distribute` is sent and refreshed via
/// [`note_vip`] whenever `support_status` or `keeper` proves a newer `until`
/// on TON so running games immediately observe active VIP.
static VIP: Mutex<Option<(TonAddress, u32)>> = Mutex::new(None);

pub(super) fn forget_vip() {
    if let Ok(mut vip) = VIP.lock() {
        *vip = None;
    }
}

/// Records a proven `VipPass` term for `wallet` (`0` = absent / expired /
/// frozen), replacing any stale cached term from before an extension.
pub(super) fn note_vip(wallet: TonAddress, until: u32) {
    if let Ok(mut vip) = VIP.lock() {
        *vip = Some((wallet, until));
    }
}

/// Generation counter bumped when the launcher profile changes (`set_profile`),
/// so an open SDK channel caches `get_persona` without repeating DPAPI + PBKDF2
/// and disk writes on every call (R2P-4).
static PROFILE_GEN: AtomicU64 = AtomicU64::new(0);

pub(super) fn forget_persona() {
    PROFILE_GEN.fetch_add(1, Ordering::Release);
}

/// What `get_vip` answers without a read: the `remembered` term while it
/// holds at `now` — the clock of this computer: without a read there is no
/// block time; otherwise (past it, "no VIP" or nothing remembered) 0 while
/// `due` refuses a new head, as `check_receipt` answers "not paid".
/// `None`: read at a new head.
fn vip_remembered(remembered: Option<u32>, now: u64, due: impl FnOnce() -> bool) -> Option<u32> {
    if let Some(until) = remembered.filter(|until| dodged_ton::read::vip_holds(*until, now)) {
        return Some(until);
    }
    (!due()).then_some(0)
}

/// Serves the channel of game `game` on its own thread. `process` is the
/// game as its launch counted it: the channel only borrows it, to pause the
/// game for its payment windows, and the end of the channel does not take
/// the game out of the running ones. Limits survive relaunches.
pub(crate) fn serve_api(
    game: GameKey,
    ends: SdkEnds,
    state_dir: PathBuf,
    process: Arc<GameProcess>,
) {
    static LIMITS: Mutex<BTreeMap<GameKey, Limits>> = Mutex::new(BTreeMap::new());
    let spawned = std::thread::Builder::new()
        .name("dodged-sdk".into())
        .spawn(move || {
            let take = || LIMITS.lock().ok()?.remove(&game);
            let mut limits = take().unwrap_or_default();
            let journal = Journal::new(Some(ends.journal));
            let channel = Channel {
                game,
                state_dir: &state_dir,
                process: Some(&*process),
                journal: &journal,
            };
            // The account of the launch, for every method: one created or
            // confirmed later is seen by the next launch of the game.
            let account = account_store(wallet());
            let served = channel.serve(ends.read, ends.write, account, &mut limits);
            if let Err(error) = served {
                eprintln!("SDK channel of game {game}: {error}");
            }
            if let Ok(mut all) = LIMITS.lock() {
                all.insert(game, limits);
            }
        });
    if let Err(error) = spawned {
        eprintln!("SDK channel of game {game}: {error}");
    }
}

/// The wallet store and the address of its account. The account of the
/// channel is a wallet with a confirmed backup (`store_address`), as for
/// payments; without one the channel is served as [`NoAccount`], so every
/// method answers `NO_ACCOUNT` (protocol §7.3).
fn account_store(
    store: Option<Arc<dodged_wallet::WalletStore>>,
) -> Option<(Arc<dodged_wallet::WalletStore>, TonAddress)> {
    let store = store?;
    let owner = store_address(&store)?;
    Some((store, owner))
}

/// One channel of a game: what its brokers borrow.
struct Channel<'a> {
    game: GameKey,
    state_dir: &'a std::path::Path,
    process: Option<&'a GameProcess>,
    journal: &'a Journal,
}

impl Channel<'_> {
    /// Serves the channel: with the wallet of `account`, or without an
    /// account.
    fn serve(
        &self,
        read: impl std::io::Read,
        write: impl Write,
        account: Option<(Arc<dodged_wallet::WalletStore>, TonAddress)>,
        limits: &mut Limits,
    ) -> std::io::Result<()> {
        let (game, journal) = (self.game, self.journal);
        let Some((store, owner)) = account else {
            let mut broker =
                GameBroker::new(NoAccount, game, None, self.process, self.state_dir, journal);
            return dodged_sdk_proto::serve(read, write, &game.0, &mut broker, limits);
        };
        let mut wallet = dodged_wallet::SdkBroker {
            store: &store,
            state_dir: self.state_dir,
            testnet: crate::ton_reads::TESTNET,
        };
        let mut verified_at = Some(Instant::now());
        let licensed = LicensedBroker {
            inner: &mut wallet,
            access: || {
                if verified_at.is_some_and(|at| at.elapsed() <= ACCESS_RECHECK) {
                    return Ok(true);
                }
                let allowed = crate::ton_reads::game_access(game, Some(&owner)).map_err(|e| {
                    journal.because(format!("{e:#}"));
                    error::UNAVAILABLE
                })?;
                if allowed {
                    verified_at = Some(Instant::now());
                }
                Ok(allowed)
            },
        };
        let mut broker = GameBroker::new(
            licensed,
            game,
            Some(owner.clone()),
            self.process,
            self.state_dir,
            journal,
        );
        dodged_sdk_proto::serve(read, write, &game.0, &mut broker, limits)
    }
}

/// `game-sdk.log` of one launch: a line for every refused call and for the
/// reason the channel closed. Bounded, so a game cannot fill the disk
/// through its errors.
pub(crate) struct Journal {
    file: Option<File>,
    left: Cell<u32>,
    reason: RefCell<Option<String>>,
}

impl Journal {
    const MAX_LINES: u32 = 2000;
    const MAX_LINE_CHARS: usize = 600;

    /// `None`: nothing is written (a test, a stand).
    pub(crate) fn new(file: Option<File>) -> Self {
        Self {
            file,
            left: Cell::new(Self::MAX_LINES),
            reason: RefCell::new(None),
        }
    }

    /// The reason of the refusal the broker is about to answer.
    fn because(&self, why: impl Into<String>) {
        *self.reason.borrow_mut() = Some(why.into());
    }

    fn line(&self, text: &str) {
        let (Some(mut file), Some(left)) = (self.file.as_ref(), self.left.get().checked_sub(1))
        else {
            return;
        };
        self.left.set(left);
        // One line, without hidden characters (the text rule).
        let text: String = dodged_sdk_proto::text::clean(&text.replace(['\r', '\n'], " "))
            .chars()
            .take(Self::MAX_LINE_CHARS)
            .collect();
        let _ = writeln!(file, "{} {text}", crate::freshness::unix_now());
    }

    /// The line of one refused call.
    fn refused(&self, method: u64, code: u64) {
        let name = method::name(method).map_or_else(|| format!("method {method}"), str::to_owned);
        let why = self.reason.take().unwrap_or_else(|| {
            match code {
                error::NO_ACCESS => "у этого аккаунта нет лицензии на игру",
                error::NO_ACCOUNT => "в лаунчере нет аккаунта",
                error::RATE_LIMITED => "вызовы идут чаще предела из Welcome",
                error::BAD_ARGS => "аргументы не того вида или размера",
                error::UNSUPPORTED => "этого метода у лаунчера нет",
                _ => "лаунчер не смог выполнить запрос",
            }
            .to_owned()
        });
        self.line(&format!("{name}: {} ({code}) — {why}", error::name(code)));
    }
}

/// The broker of a launcher without an account.
pub(crate) struct NoAccount;

impl Broker for NoAccount {
    fn persona(&mut self) -> Result<Persona, u64> {
        Err(error::NO_ACCOUNT)
    }
    fn auth_ticket(&mut self, _: &[u8; 32], _: &[u8; 32], _: &[u8; 32]) -> Result<Vec<u8>, u64> {
        Err(error::NO_ACCOUNT)
    }
}

/// The channel identifies the game. Recheck access before issuing a server
/// ticket so a long-running process cannot borrow another account's license.
pub(crate) struct LicensedBroker<'a, B, F> {
    pub(crate) inner: &'a mut B,
    pub(crate) access: F,
}

impl<B: Broker, F: FnMut() -> Result<bool, u64>> Broker for LicensedBroker<'_, B, F> {
    fn persona(&mut self) -> Result<Persona, u64> {
        self.inner.persona()
    }
    fn auth_ticket(
        &mut self,
        game_key: &[u8; 32],
        fingerprint: &[u8; 32],
        nonce: &[u8; 32],
    ) -> Result<Vec<u8>, u64> {
        let allowed = (self.access)()?;
        if !allowed {
            return Err(error::NO_ACCESS);
        }
        self.inner.auth_ticket(game_key, fingerprint, nonce)
    }
}

/// The broker of one channel — licensed, or without an account — with its
/// payments and its journal.
pub(crate) struct GameBroker<'a, B> {
    inner: B,
    /// The game, paused while a payment window is open.
    process: Option<&'a GameProcess>,
    /// The launcher's `state/`: payment settings, the providers journal and
    /// the receipts proven on this computer.
    state_dir: &'a std::path::Path,
    /// The game of the channel: the record of its payments and receipts,
    /// its clock of new heads ([`refresh`]).
    game: GameKey,
    /// The account of the launch: it pays, its receipts and VIP are read;
    /// `None` — every method answers `NO_ACCOUNT`.
    owner: Option<TonAddress>,
    journal: &'a Journal,
    persona: Option<(u64, Persona)>,
}

impl<'a, B> GameBroker<'a, B> {
    pub(crate) fn new(
        inner: B,
        game: GameKey,
        owner: Option<TonAddress>,
        process: Option<&'a GameProcess>,
        state_dir: &'a std::path::Path,
        journal: &'a Journal,
    ) -> Self {
        Self {
            inner,
            process,
            state_dir,
            game,
            owner,
            journal,
            persona: None,
        }
    }

    fn owner(&self) -> Result<TonAddress, u64> {
        self.owner.clone().ok_or(error::NO_ACCOUNT)
    }

    /// `code`, with its reason for the journal.
    fn refuse(&self, code: u64, why: impl Into<String>) -> u64 {
        self.journal.because(why);
        code
    }
}

/// A receipt key as `pay_invoice` answers it: 32 bytes, big-endian.
pub(crate) use dodged_ton::u256_bytes as key_bytes;

impl<B: Broker> Broker for GameBroker<'_, B> {
    fn persona(&mut self) -> Result<Persona, u64> {
        let generation = PROFILE_GEN.load(Ordering::Acquire);
        if let Some((at, cached)) = &self.persona {
            if *at == generation {
                return Ok(cached.clone());
            }
        }
        let persona = self.inner.persona()?;
        self.persona = Some((generation, persona.clone()));
        Ok(persona)
    }
    fn auth_ticket(
        &mut self,
        game_key: &[u8; 32],
        fingerprint: &[u8; 32],
        nonce: &[u8; 32],
    ) -> Result<Vec<u8>, u64> {
        self.inner.auth_ticket(game_key, fingerprint, nonce)
    }

    /// §7.3: the invoice must be for the channel's record, signed by its
    /// proven `invoiceKey`, valid now and for this payer (`payment`); money
    /// goes out only after the player confirms the window. A receipt this
    /// process sent within [`SENT_HOLD`], or one paid already — a one-time
    /// invoice, or a retry with the game's saved nonce — answers at once,
    /// without a window and without gas. After the invoice checks pass (the
    /// record at a head up to 90 s old) a receipt remembered as paid answers
    /// at once; else it is read, at a new head at most once in
    /// [`HEAD_REFRESH`] per game with `check_receipt` and `get_vip`; an
    /// unpaid one sooner — `RATE_LIMITED` ([`pay_ordered`]). The answer means
    /// "sent", not "paid".
    fn pay_invoice(
        &mut self,
        _game_key: &[u8; 32],
        invoice_boc: &[u8],
        signature: &[u8; 64],
        nonce: Option<u64>,
    ) -> Result<Paid, u64> {
        let (game, owner) = (self.game, self.owner()?);
        let cell = dodged_ton::untrusted_cell(invoice_boc)
            .map_err(|e| self.refuse(error::BAD_ARGS, format!("BOC квитанции: {e:#}")))?;
        let invoice = dodged_ton::invoice::parse(&cell)
            .map_err(|e| self.refuse(error::BAD_ARGS, format!("квитанция: {e:#}")))?;
        let nonce = nonce.unwrap_or_else(dodged_ton::new_query_id);
        let key = invoice
            .key(nonce)
            .map_err(|e| self.refuse(error::UNAVAILABLE, format!("{e:#}")))?;
        let (journal, state_dir, process) = (self.journal, self.state_dir, self.process);
        let check = || {
            // A read that failed goes on to the payment: it tells the player.
            let read = crate::ton_reads::configured(game, Freshness::Action).ok()?;
            let sale = crate::releases::sale(game);
            let invoice_key = &read.record.invoice_key;
            Some(
                payment::check_invoice(&cell, signature, &sale, invoice_key, &owner, read.at)
                    .map(drop)
                    .map_err(|failure| {
                        journal.because(failure.message());
                        failure.sdk_code()
                    }),
            )
        };
        let paid = |fresh: &mut dyn FnMut() -> bool| {
            let fresh = || fresh().then_some(true);
            crate::ton_reads::receipt_paid(state_dir, game, &owner, &key, fresh).map_err(|e| {
                journal.because(format!("{e:#}"));
                error::UNAVAILABLE
            })
        };
        let pay = || {
            let what = Pay::Invoice {
                cell: cell.clone(),
                signature: *signature,
                query_id: nonce,
            };
            let sent = payment::pay_in(game, what, process, state_dir).map_err(|failure| {
                journal.because(failure.message());
                failure.sdk_code()
            })?;
            Ok(sent.key)
        };
        let key = pay_ordered(
            &SENT,
            (game, &owner, &key),
            journal,
            check,
            || refresh(game),
            paid,
            pay,
        )?;
        Ok(Paid {
            receipt_key: key_bytes(&key).ok_or(error::UNAVAILABLE)?,
            nonce,
        })
    }

    /// `Receipt(channel's record, the launcher's wallet, key)`, proven — or
    /// proven once before on this computer (`ton_reads::licenses`), which
    /// answers without a read and leaves the clock of new heads alone. A
    /// receipt not remembered is read only at a new head ([`refresh`]); in
    /// between it is "not paid" without a read.
    fn check_receipt(&mut self, _game_key: &[u8; 32], key: &[u8; 32]) -> Result<bool, u64> {
        let (game, owner) = (self.game, self.owner()?);
        crate::ton_reads::receipt_paid(
            self.state_dir,
            game,
            &owner,
            &BigUint::from_bytes_be(key),
            || refresh(game).then_some(true),
        )
        .map_err(|e| self.refuse(error::UNAVAILABLE, format!("{e:#}")))
    }

    /// `until` of the VIP of the launcher's wallet (protocol §3.13): the
    /// answer remembered in this process ([`vip_remembered`]), else a proven
    /// read of its `VipPass`, only at a new head and as often as [`refresh`]
    /// allows the game.
    fn vip(&mut self) -> Result<u32, u64> {
        let owner = self.owner()?;
        let remembered = VIP.lock().ok().and_then(|vip| {
            let (wallet, until) = vip.as_ref()?;
            (*wallet == owner).then_some(*until)
        });
        let (game, now) = (self.game, crate::freshness::unix_now());
        if let Some(until) = vip_remembered(remembered, now, || refresh(game)) {
            return Ok(until);
        }
        let _ = crate::ton_reads::forget_head();
        let (pass, at) = crate::ton_reads::vip_pass_at(&owner, Freshness::Action)
            .map_err(|e| self.refuse(error::UNAVAILABLE, format!("{e:#}")))?;
        super::support::observe_vip(&owner, &pass, at);
        // §3.13: the term counts by the time of the block of the read.
        let until = pass
            .into_active()
            .filter(|pass| pass.open_at(at))
            .map_or(0, |pass| pass.until);
        note_vip(owner, until);
        Ok(until)
    }

    fn features(&self) -> u64 {
        FEATURES | PAYMENT_FEATURES | VIP_FEATURE
    }

    fn refused(&mut self, method: u64, code: u64) {
        self.journal.refused(method, code);
    }

    fn closed(&mut self, why: &str) {
        self.journal.line(&format!("канал закрыт: {why}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sdk_tickets_require_access_and_distinguish_an_unavailable_check() {
        #[derive(Default)]
        struct Signer {
            calls: usize,
        }
        impl Broker for Signer {
            fn persona(&mut self) -> Result<Persona, u64> {
                Err(error::UNAVAILABLE)
            }
            fn auth_ticket(
                &mut self,
                _: &[u8; 32],
                _: &[u8; 32],
                _: &[u8; 32],
            ) -> Result<Vec<u8>, u64> {
                self.calls += 1;
                Ok(vec![1])
            }
        }
        let mut signer = Signer::default();
        for denied in [Ok(false), Err(error::UNAVAILABLE)] {
            let mut broker = LicensedBroker {
                inner: &mut signer,
                access: || denied,
            };
            assert_eq!(
                broker.auth_ticket(&[5; 32], &[7; 32], &[8; 32]),
                Err(denied.err().unwrap_or(error::NO_ACCESS))
            );
        }
        assert_eq!(signer.calls, 0);
        let mut broker = LicensedBroker {
            inner: &mut signer,
            access: || Ok(true),
        };
        assert_eq!(
            broker.auth_ticket(&[5; 32], &[7; 32], &[8; 32]),
            Ok(vec![1])
        );
        assert_eq!(signer.calls, 1);
    }

    #[test]
    fn a_receipt_key_is_32_big_endian_bytes() {
        let mut five = [0u8; 32];
        five[31] = 5;
        assert_eq!(key_bytes(&BigUint::from(5u8)), Some(five));
        assert_eq!(key_bytes(&BigUint::ZERO), Some([0; 32]));
        let max = BigUint::from_bytes_be(&[0xff; 32]);
        assert_eq!(key_bytes(&max), Some([0xff; 32]));
        assert_eq!(key_bytes(&(max + 1u8)), None);
    }

    /// The pure part of `get_vip`: a remembered term counts while it is
    /// ahead of the clock; past it, after "no VIP" and with nothing
    /// remembered, the `VipPass` is read only at a new head, 0 in between (the
    /// term of a read counts by its block: `VipPassState::open_at`).
    #[test]
    fn a_remembered_vip_term_holds_until_its_time_and_not_after() {
        let (due, refused) = (|| true, || false);
        let unasked = || -> bool { panic!("no new head is asked for") };
        // Nothing is remembered: read at a new head, never at the cached one.
        assert_eq!(vip_remembered(None, 1000, due), None);
        assert_eq!(vip_remembered(None, 1000, refused), Some(0));
        // A remembered term answers without a read up to its last second.
        assert_eq!(vip_remembered(Some(2000), 1999, unasked), Some(2000));
        assert_eq!(vip_remembered(Some(2000), 2000, due), None);
        assert_eq!(
            vip_remembered(Some(u32::MAX), u64::from(u32::MAX) + 1, due),
            None
        );
        // Past the term, or "no VIP": 0 without a read until a new head.
        assert_eq!(vip_remembered(Some(2000), 2000, refused), Some(0));
        assert_eq!(vip_remembered(Some(0), 1000, refused), Some(0));
        assert_eq!(vip_remembered(Some(0), 1000, due), None);
    }

    /// `check_receipt` and `pay_invoice` share one clock of new heads per
    /// game, kept across channels: the first call proves one, the next
    /// within 5 s does not.
    #[test]
    fn a_game_proves_a_new_head_at_most_once_in_five_seconds() {
        let t0 = Instant::now();
        let mut last = None;
        assert!(refresh_due(&mut last, t0));
        assert!(!refresh_due(&mut last, t0 + HEAD_REFRESH / 2));
        assert_eq!(last, Some(t0), "a refused read does not move the clock");
        assert!(refresh_due(&mut last, t0 + HEAD_REFRESH));
        assert!(!refresh_due(&mut last, t0 + HEAD_REFRESH));
        // The process clock: per game, and a new channel does not reset it.
        let (game, other) = (GameKey([0x60; 32]), GameKey([0x61; 32]));
        assert!(refresh(game));
        assert!(!refresh(game));
        assert!(refresh(other));
    }

    /// The order of `pay_invoice`: a bad invoice is refused before any read;
    /// an unpaid invoice whose new head the clock refuses within 5 s is
    /// `RATE_LIMITED` without a window; a receipt remembered as paid answers
    /// at once even then; a repeat with the nonce of a payment just sent
    /// answers "sent" without a read and without a second window.
    #[test]
    fn pay_invoice_checks_then_reads_then_pays_once() {
        let sent = Mutex::new(Vec::new());
        let journal = Journal::new(None);
        let game = GameKey([0x62; 32]);
        let payer = TonAddress::new(0, tonlib_core::TonHash::from([0x11; 32]));
        let item = BigUint::from(0x4c34u32);
        let key = dodged_ton::address::repeatable_key(&item, 7).unwrap();
        let other = dodged_ton::address::repeatable_key(&item, 8).unwrap();
        let (last, reads, pays) = (Cell::new(None), Cell::new(0), Cell::new(0));
        // `paid`: Some(true) — remembered on disk, no read; Some(false) — a
        // read that failed; None — unpaid, read only at a new head.
        let call = |key: &BigUint, check: Option<Result<(), u64>>, paid: Option<bool>| {
            pay_ordered(
                &sent,
                (game, &payer, key),
                &journal,
                || check,
                || {
                    let mut at = last.get();
                    let due = refresh_due(&mut at, Instant::now());
                    last.set(at);
                    due
                },
                |fresh| match paid {
                    Some(true) => Ok(true),
                    Some(false) => Err(error::UNAVAILABLE),
                    None => {
                        if fresh() {
                            reads.set(reads.get() + 1);
                        }
                        Ok(false)
                    }
                },
                || {
                    pays.set(pays.get() + 1);
                    Ok(key.clone())
                },
            )
        };
        // A bad signature: refused, nothing read, the clock untouched.
        assert_eq!(
            call(&key, Some(Err(error::BAD_ARGS)), None),
            Err(error::BAD_ARGS)
        );
        assert_eq!((last.get(), reads.get(), pays.get()), (None, 0, 0));
        // A good one: read at a new head, unpaid — one window, then held.
        assert_eq!(call(&key, Some(Ok(())), None), Ok(key.clone()));
        assert_eq!((reads.get(), pays.get()), (1, 1));
        assert_eq!(sent.lock().unwrap().len(), 1);
        // The same nonce at once: "sent", no read, no second window.
        assert_eq!(call(&key, Some(Ok(())), None), Ok(key.clone()));
        assert_eq!((reads.get(), pays.get()), (1, 1));
        // Another invoice within 5 s: no new head — RATE_LIMITED, no window.
        assert_eq!(call(&other, Some(Ok(())), None), Err(error::RATE_LIMITED));
        assert_eq!(pays.get(), 1);
        // ...unless its receipt is remembered as paid: answered at once.
        assert_eq!(call(&other, Some(Ok(())), Some(true)), Ok(other.clone()));
        assert_eq!(pays.get(), 1);
        // A read of the receipt that failed: UNAVAILABLE, no window.
        assert_eq!(
            call(&other, Some(Ok(())), Some(false)),
            Err(error::UNAVAILABLE)
        );
        assert_eq!((reads.get(), pays.get()), (1, 1));
    }

    /// A repeat of `pay_invoice` with the nonce of a payment just sent
    /// answers "sent" without a window — for that game, payer and receipt
    /// only, and until [`SENT_HOLD`] is over.
    #[test]
    fn a_repeat_with_the_nonce_of_a_sent_payment_opens_no_second_window() {
        let (game, other_game) = (GameKey([0x50; 32]), GameKey([0x51; 32]));
        let payer = TonAddress::new(0, tonlib_core::TonHash::from([0x11; 32]));
        let other_payer = TonAddress::new(0, tonlib_core::TonHash::from([0x12; 32]));
        let item = BigUint::from(0x4c34u32);
        let nonce = 77;
        let key = dodged_ton::address::repeatable_key(&item, nonce).unwrap();
        let t0 = Instant::now();
        let mut sent = vec![(game, payer.clone(), key.clone(), t0)];
        let soon = t0 + Duration::from_secs(1);
        assert!(sent_held(&mut sent, game, &payer, &key, soon));
        let another = dodged_ton::address::repeatable_key(&item, nonce + 1).unwrap();
        assert!(!sent_held(&mut sent, game, &payer, &another, soon));
        assert!(!sent_held(&mut sent, other_game, &payer, &key, soon));
        assert!(!sent_held(&mut sent, game, &other_payer, &key, soon));
        let last = t0 + SENT_HOLD - Duration::from_millis(1);
        assert!(sent_held(&mut sent, game, &payer, &key, last));
        assert!(!sent_held(&mut sent, game, &payer, &key, t0 + SENT_HOLD));
        assert!(sent.is_empty(), "a line past its hold is dropped");
    }

    /// The receipt key of the protocol (`spec/vectors/sdk/receipt-key.json`,
    /// `dodged_sdk_proto::receipt_key`) is the one the contracts compute
    /// (`dodged_ton::repeatable_key`, `repeatableKey` of `address.tolk`).
    #[test]
    fn sdk_receipt_key_of_the_protocol_is_the_contracts() {
        let vectors: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../spec/vectors/sdk/receipt-key.json"
        ))
        .unwrap();
        let cases = vectors["cases"].as_array().unwrap();
        assert!(cases.len() >= 4);
        for case in cases {
            let item: [u8; 32] = hex::decode(case["item"].as_str().unwrap())
                .unwrap()
                .try_into()
                .unwrap();
            let nonce: u64 = case["nonce"].as_str().unwrap().parse().unwrap();
            let key =
                dodged_ton::address::repeatable_key(&BigUint::from_bytes_be(&item), nonce).unwrap();
            let expected = dodged_sdk_proto::receipt_key(&item, nonce);
            assert_eq!(key_bytes(&key), Some(expected));
            assert_eq!(hex::encode(expected), case["receiptKey"].as_str().unwrap());
        }
    }

    /// Without an account the channel is served: `Welcome` with the game,
    /// `NO_ACCOUNT` from every method, and the reason in the journal — also
    /// when the wallet store is there but holds no account.
    #[test]
    fn sdk_channel_without_an_account_welcomes_and_answers_no_account() {
        use dodged_sdk_proto::{Client, Map, Value};
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("game-sdk.log");
        let journal = Journal::new(Some(File::create(&log).unwrap()));
        let (game_read, launcher_write) = std::io::pipe().unwrap();
        let (launcher_read, game_write) = std::io::pipe().unwrap();
        let game = [0x50; 32];
        // The game is the other thread; this one serves, as main does.
        let played = std::thread::spawn(move || {
            let mut client = Client::connect(game_read, game_write).unwrap();
            assert_eq!(client.game_key(), Some(game));
            let ticket = Map::from([(1, Value::B(vec![7; 32])), (2, Value::B(vec![13; 32]))]);
            assert_eq!(
                client.call(method::GET_PERSONA, Map::new()).unwrap(),
                Err(error::NO_ACCOUNT)
            );
            assert_eq!(
                client.call(method::GET_AUTH_TICKET, ticket).unwrap(),
                Err(error::NO_ACCOUNT)
            );
            assert_eq!(client.vip().unwrap(), Err(error::NO_ACCOUNT));
            let receipt = Map::from([(1, Value::B(vec![9; 32]))]);
            assert_eq!(
                client.call(method::CHECK_RECEIPT, receipt).unwrap(),
                Err(error::NO_ACCOUNT)
            );
            assert_eq!(
                client.call(77, Map::new()).unwrap(),
                Err(error::UNSUPPORTED)
            );
        });
        // The launcher's store is there, with no account in it: the channel
        // takes the branch without an account, as main does.
        let store = dodged_wallet::WalletStore::new(dir.path()).unwrap();
        let account = account_store(Some(Arc::new(store)));
        assert!(account.is_none());
        let channel = Channel {
            game: GameKey(game),
            state_dir: dir.path(),
            process: None,
            journal: &journal,
        };
        let mut limits = Limits::default();
        channel
            .serve(launcher_read, launcher_write, account, &mut limits)
            .unwrap();
        played.join().unwrap();
        let text = std::fs::read_to_string(&log).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines[0].contains("get_persona: NO_ACCOUNT (8) — в лаунчере нет аккаунта"));
        assert!(lines[1].contains("get_auth_ticket: NO_ACCOUNT (8)"));
        assert!(lines[2].contains("get_vip: NO_ACCOUNT (8)"));
        assert!(lines.last().unwrap().contains("method 77: UNSUPPORTED (7)"));
    }

    /// The journal is one bounded line per refusal, without hidden characters.
    #[test]
    fn sdk_journal_is_bounded_and_clean() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("game-sdk.log");
        let journal = Journal::new(Some(File::create(&log).unwrap()));
        journal.because("первая\nстрока\u{202e} причины");
        journal.refused(method::PAY_INVOICE, error::UNAVAILABLE);
        journal.because("x".repeat(5000));
        for _ in 0..Journal::MAX_LINES + 10 {
            journal.refused(method::CHECK_RECEIPT, error::UNAVAILABLE);
        }
        let text = std::fs::read_to_string(&log).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), Journal::MAX_LINES as usize);
        assert!(lines[0].ends_with("pay_invoice: UNAVAILABLE (5) — первая строка причины"));
        assert!(lines[1].chars().count() < Journal::MAX_LINE_CHARS + 20);
        // A journal without a file writes nothing and does not fail.
        Journal::new(None).refused(method::GET_PERSONA, error::NO_ACCOUNT);
    }

    /// R2P-4: `get_persona` is cached for the life of the channel and only
    /// re-read after `forget_persona()` (e.g. `set_profile`).
    #[test]
    fn persona_is_cached_until_profile_changes() {
        struct Counting(usize);
        impl Broker for Counting {
            fn persona(&mut self) -> Result<Persona, u64> {
                self.0 += 1;
                Ok(Persona {
                    id: "dg_test".into(),
                    name: format!("nick-{}", self.0),
                })
            }
            fn auth_ticket(
                &mut self,
                _: &[u8; 32],
                _: &[u8; 32],
                _: &[u8; 32],
            ) -> Result<Vec<u8>, u64> {
                Err(error::UNAVAILABLE)
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let journal = Journal::new(None);
        let mut broker = GameBroker::new(
            Counting(0),
            GameKey([1; 32]),
            None,
            None,
            dir.path(),
            &journal,
        );
        let first = broker.persona().unwrap();
        let second = broker.persona().unwrap();
        assert_eq!(first, second);
        assert_eq!(first.name, "nick-1");
        forget_persona();
        let after = broker.persona().unwrap();
        assert_eq!(after.name, "nick-2");
    }
}
