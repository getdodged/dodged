//! One payment from the facts to the sent message: one window per game and a
//! pause after a refusal (policy §3), the invoice checks, the facts read with
//! proofs, and `send_after_window` — the only way out.

use super::payout::{curator_payout, payout_ok};
use super::prompt::{message, nano, purchase, Curator, Facts, Goods, Pay, Usd};
use super::report::report;
use crate::core::pause::GameProcess;
use crate::core::sign::{send_after_window, SendError, Window};
use crate::core::wallet_commands::{covers, wallet_address};
use crate::freshness::unix_now;
use crate::ton_reads;
use crate::work::text;
use dodged_sdk_proto::ids::GameKey;
use dodged_ton::fees::{NoStoragePrices, PurchaseValue};
use dodged_ton::invoice::{self, Invoice, Refused};
use dodged_ton::split;
use num_bigint::BigUint;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use tonlib_core::cell::ArcCell;
use tonlib_core::TonAddress;

pub(crate) const REFUSAL_PAUSE: Duration = Duration::from_secs(30);

/// Why a payment window does not open now.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Busy {
    /// A window of this game is open.
    Open,
    /// The player refused this game's last window; the time left.
    Paused(Duration),
}

#[derive(Default)]
pub(crate) struct Gates(BTreeMap<GameKey, (bool, Option<Instant>)>);

impl Gates {
    pub(crate) fn enter(&mut self, game: GameKey, now: Instant) -> Result<(), Busy> {
        let (open, refused) = self.0.entry(game).or_default();
        if *open {
            return Err(Busy::Open);
        }
        let left = refused
            .and_then(|at| REFUSAL_PAUSE.checked_sub(now.saturating_duration_since(at)))
            .filter(|left| !left.is_zero());
        if let Some(left) = left {
            return Err(Busy::Paused(left));
        }
        *open = true;
        Ok(())
    }

    pub(crate) fn leave(&mut self, game: GameKey, refused_at: Option<Instant>) {
        let gate = self.0.entry(game).or_default();
        gate.0 = false;
        if refused_at.is_some() {
            gate.1 = refused_at;
        }
    }
}

static GATES: Mutex<Gates> = Mutex::new(Gates(BTreeMap::new()));

/// The open window of a game; dropping it closes the gate.
struct Entered {
    game: GameKey,
    refused: Option<Instant>,
}

impl Entered {
    fn new(game: GameKey) -> Result<Self, Failure> {
        GATES
            .lock()
            .map_err(|_| Failure::Unavailable("Оплата недоступна.".into()))?
            .enter(game, Instant::now())
            .map_err(Failure::Busy)?;
        Ok(Self {
            game,
            refused: None,
        })
    }
}

impl Drop for Entered {
    fn drop(&mut self) {
        if let Ok(mut gates) = GATES.lock() {
            gates.leave(self.game, self.refused);
        }
    }
}

/// One payment at a time across games: a second one waits for the first window.
static PAYMENT: Mutex<()> = Mutex::new(());

// ---- the payment ----

/// Why a payment did not go out.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Failure {
    Busy(Busy),
    /// The player refused in the window.
    Refused,
    /// The invoice is not one this record accepts (the code GameSale would give).
    Invalid(String),
    /// A read, the wallet or the send failed.
    Unavailable(String),
    /// Nothing was sent for a reason the player can fix (not enough GRAM, the
    /// record is off sale, no network): a game that asked cannot say it, so
    /// the launcher shows it in a window of its own ([`pay_with`]).
    Player(String),
}

impl Failure {
    pub(crate) fn message(&self) -> String {
        match self {
            Failure::Busy(Busy::Open) => "Окно оплаты этой игры уже открыто.".into(),
            Failure::Busy(Busy::Paused(left)) => format!(
                "Оплата этой игры отклонена недавно: повторить можно через {} с.",
                left.as_secs().max(1)
            ),
            Failure::Refused => "Оплата отменена: она не подтверждена в окне DODGED.".into(),
            Failure::Invalid(why) | Failure::Unavailable(why) | Failure::Player(why) => why.clone(),
        }
    }

    /// The SDK error code of `pay_invoice` (protocol §7.3).
    pub(crate) fn sdk_code(&self) -> u64 {
        use dodged_sdk_proto::error;
        match self {
            Failure::Busy(_) => error::RATE_LIMITED,
            Failure::Refused => error::NO_CONSENT,
            Failure::Invalid(_) => error::BAD_ARGS,
            Failure::Unavailable(_) | Failure::Player(_) => error::UNAVAILABLE,
        }
    }
}

/// A payment that went out.
#[derive(Debug)]
pub(crate) struct Paid {
    pub key: BigUint,
    /// The hash of the sent message.
    pub hash: String,
}

/// §7.3: the invoice is the channel's record's (`sale`), signed by its
/// `invoiceKey` read with proofs, not expired at `now`, for this payer; its
/// title passes the hidden-character rule (§1.5), and a title the text filter
/// takes for a link or an ad is dropped: the window names the item number.
pub(crate) fn check_invoice(
    cell: &ArcCell,
    signature: &[u8; 64],
    sale: &TonAddress,
    invoice_key: &BigUint,
    payer: &TonAddress,
    now: u32,
) -> Result<Invoice, Failure> {
    let mut invoice = invoice::check(cell, signature, sale, invoice_key, payer, now).map_err(|r| {
        Failure::Invalid(match r {
            Refused::Malformed(why) => format!("Квитанция повреждена: {why}"),
            Refused::Exit(418) => "Квитанции этой игры выключены.".into(),
            Refused::Exit(419) => "Квитанция подписана не ключом этой игры.".into(),
            Refused::Exit(420) => "Квитанция выписана для другой игры.".into(),
            Refused::Exit(421) => "Срок квитанции истёк.".into(),
            Refused::Exit(425) => "Квитанция выписана для другого плательщика.".into(),
            Refused::Exit(407) => "В квитанции нулевая сумма.".into(),
            Refused::Exit(428) => {
                "Квитанция на лицензию не принимается: лицензия продаётся только по цене игры."
                    .into()
            }
            Refused::Exit(code) => format!("Квитанция не принимается (код {code})."),
        })
    })?;
    if invoice
        .title
        .as_deref()
        .is_some_and(|t| t.chars().any(dodged_sdk_proto::text::is_hidden))
    {
        return Err(Failure::Invalid(
            "В названии товара есть скрытые символы: квитанция отклонена.".into(),
        ));
    }
    // The developer's text, like any other text of others (AGENTS: `spam`
    // before it is shown): not in the native window of a payment.
    if invoice
        .title
        .as_deref()
        .is_some_and(|t| dodged_sdk_proto::text::spam(t).is_some())
    {
        invoice.title = None;
    }
    Ok(invoice)
}

/// The proven facts of a payment by the launcher's wallet.
fn gather(game: GameKey, what: Pay, dir: &Path) -> Result<Facts, Failure> {
    let unavailable = |e: anyhow::Error| Failure::Unavailable(text(e));
    let payer = wallet_address()
        .ok_or_else(|| Failure::Unavailable("Войдите в аккаунт, чтобы платить.".into()))?;
    // No proven read — any of them: for the player that is "no network".
    let offline = |e: anyhow::Error| {
        Failure::Player(format!(
            "Нет связи с сетью TON: проверьте интернет и повторите оплату. ({e:#})"
        ))
    };
    let read = ton_reads::configured(game, ton_reads::Freshness::Action).map_err(offline)?;
    let (id, m) = (read.game_id, read.record);
    if !m.listed {
        return Err(Failure::Player(format!(
            "Игра №{id} снята с продажи: оплата сейчас не принимается."
        )));
    }
    if m.current.is_none() {
        return Err(Failure::Unavailable(format!("У игры №{id} нет релиза.")));
    }
    let sale = crate::releases::sale(game);
    // A game's invoice comes with its nonce (`pay_invoice`, §7.3).
    let query_id = match &what {
        Pay::License => dodged_ton::new_query_id(),
        Pay::Invoice { query_id, .. } => *query_id,
    };
    let prices = ton_reads::prices().map_err(|e| match NoStoragePrices::is(&e) {
        true => Failure::Player(NoStoragePrices.to_string()),
        false => offline(e),
    })?;
    let mut usd = None;
    let (goods, invoice, amount, key) = match what {
        Pay::License => {
            let fallback = m.effective_price(read.at).clone();
            if fallback == BigUint::ZERO {
                return Err(Failure::Invalid(format!(
                    "Игра №{id} бесплатна: лицензия не нужна."
                )));
            }
            // A second purchase would come back as `Refund` less its gas.
            if ton_reads::license(game, &payer).map_err(offline)?.paid {
                return Err(Failure::Player(BOUGHT.into()));
            }
            let price_usd = m.effective_price_usd(read.at).clone();
            let mut price = fallback.clone();
            // A price in dollars: the estimate at `lastRate` and its ceiling;
            // the record charges the rate of the moment of payment (§3.14).
            if price_usd != BigUint::ZERO {
                // The UsdRate is part of the price: the record takes `Priced`
                // of its own only, and another one would lose the fees.
                let usd_rate = m.effective_usd_rate(read.at);
                if *usd_rate != ton_reads::family().usd_rate.address {
                    return Err(Failure::Unavailable(format!(
                        "Игра №{id} продаётся через другой курс: эта версия DODGED её не оплатит."
                    )));
                }
                let rate = ton_reads::usd_rate(ton_reads::Freshness::Action).map_err(offline)?;
                if crate::core::quote_waiting(&rate.value, &payer, &sale) {
                    return Err(Failure::Player(WAITING.into()));
                }
                price = m.price_at(read.at, &rate.value.last_rate);
                usd = Some(Usd {
                    cap: dodged_ton::usd_rate::ceiling(&price, &fallback),
                    price_usd,
                    fallback,
                    fees: BigUint::ZERO,
                    usd_rate: usd_rate.clone(),
                    old_rate: crate::freshness::old_rate(rate.value.last_at, rate.gen_utime),
                });
            }
            (Goods::License, None, price, BigUint::ZERO)
        }
        Pay::Invoice {
            cell, signature, ..
        } => {
            let i = check_invoice(&cell, &signature, &sale, &m.invoice_key, &payer, read.at)?;
            let key = i.key(query_id).map_err(unavailable)?;
            let amount = i.amount.clone();
            (Goods::Invoice(i), Some((cell, signature)), amount, key)
        }
    };
    // The record keeps what it lacks of its keep with its debt (§3.9).
    let due = ton_reads::rent_due(&sale, &prices).map_err(offline)?;
    let value = PurchaseValue::new(ton_reads::family(), &prices, &amount, &due);
    let balance = ton_reads::proven_balance(&payer).map_err(offline)?;
    let c = &ton_reads::family().constants;
    let min_payout = prices.min_payout(c);
    let curators = curators(game, &payer, c, &min_payout, &amount);
    let weights: Vec<u64> = curators.iter().map(|curator| curator.weight).collect();
    let seeders = split::split(c, &min_payout, &amount, &weights, &[]).seeders;
    let report = report(game, &payer, dir, c, &min_payout, &seeders);
    let mut facts = Facts {
        game_id: id,
        sale,
        payer,
        publisher: m.keys.publisher,
        payout: m.keys.seller_payout,
        goods,
        invoice,
        value,
        usd,
        min_payout,
        query_id,
        key,
        curators,
        report,
    };
    // What the Quote leaves on the UsdRate counts its own forwarding: the
    // Purchase is whole only now. The rent the UsdRate owes is paid on top.
    if let Some(usd) = &facts.usd {
        let due = ton_reads::rent_due(&usd.usd_rate, &prices).map_err(offline)?;
        let purchase = purchase(&facts, c).map_err(Failure::Unavailable)?;
        let quote = dodged_ton::usd_rate::quote(&facts.sale, &purchase).map_err(unavailable)?;
        let fees = dodged_ton::fees::quote_fees(ton_reads::family(), &prices, &quote, &due)
            .map_err(unavailable)?;
        if let Some(usd) = facts.usd.as_mut() {
            usd.fees = fees;
        }
    }
    // The one check before the window: what goes out, whole.
    covers(nano(&facts.sent()), balance).map_err(Failure::Player)?;
    Ok(facts)
}

/// The license of this game is paid: nothing to buy.
pub(crate) const BOUGHT: &str = "Игра уже куплена.";
/// A `Quote` of this purchase waits on the UsdRate: a second one would come
/// back less its gas and `rateFees()`.
pub(crate) const WAITING: &str = "Покупка уже отправлена, ждём подтверждения.";

/// The showcase a payment asks which subscribed curators picked the game:
/// `main` puts it here at start.
static SHOWCASE: OnceLock<crate::catalog::Showcase> = OnceLock::new();

pub(crate) fn set_showcase(showcase: crate::catalog::Showcase) {
    let _ = SHOWCASE.set(showcase);
}

/// A curator list of up to this many games shown on «Главная» has the full
/// weight in a payment (policy §4, §6).
const FOCUS: u64 = 25;

/// Cap on the combined curator weights in one payment: `⌊2/3 × CURATOR_UNIT⌋`
/// (6 666 of 10 000). On the deployed `Receipt` contract (`CURATOR_PARTS = 2`,
/// 7.5 % pool with denominator `max(10 000, Σw)`), capping `Σw ≤ 6 666` keeps
/// the total curator share at ≤ 5 % of the payment and leaves ≥ 10 % for the
/// seeders (85 / 10 / 5) without redeploying the contracts.
pub(super) fn curator_cap(unit: u64) -> u64 {
    unit.saturating_mul(2) / 3
}

/// Scales `raw` weights proportionally so their sum never exceeds `cap`,
/// keeping every positive weight ≥ 1.
fn scale_to_cap(raw: &[u64], cap: u64) -> Vec<u64> {
    let sum: u128 = raw.iter().map(|&w| u128::from(w)).sum();
    if sum <= u128::from(cap) || cap == 0 {
        return raw.to_vec();
    }
    let mut scaled: Vec<u64> = raw
        .iter()
        .map(|&w| ((u128::from(w) * u128::from(cap)) / sum).max(1) as u64)
        .collect();
    let mut total: u64 = scaled.iter().sum();
    for w in &mut scaled {
        if total <= cap {
            break;
        }
        let excess = total - cap;
        let trim = (*w - 1).min(excess);
        *w -= trim;
        total -= trim;
    }
    scaled
}

/// The weight of a curator whose list shows `shown` games: full (`curator_cap`,
/// 5 % of the payment) up to [`FOCUS`], then less in proportion, never 0 — a
/// list that picks everything takes little of each payment, the rest stays
/// with the seeders.
pub(super) fn weight(shown: usize, unit: u64) -> u64 {
    let cap = curator_cap(unit);
    let shown = u64::try_from(shown).unwrap_or(u64::MAX).max(FOCUS);
    (cap.saturating_mul(FOCUS) / shown).max(1)
}

/// The curators of a payment of `amount` for `game` (policy §6): subscribed
/// curators whose lists pick the game, with the payout address of each record
/// read with proofs — not the payer and not a contract of the family. Below
/// the amount at which one curator would be paid nobody is read.
fn curators(
    game: GameKey,
    payer: &TonAddress,
    c: &dodged_ton::Constants,
    min: &BigUint,
    amount: &BigUint,
) -> Vec<Curator> {
    let Some(showcase) = SHOWCASE.get() else {
        return Vec::new();
    };
    choose_curators(showcase.curators_of(game), c, min, amount, |key| {
        let (_, payout) = curator_payout(key)
            .map_err(|error| eprintln!("curator not read: {error}"))
            .ok()?;
        curator_accepted(payout, key, payer, ton_reads::payout_allowed)
    })
}

/// The payout address of the curator record `key`, when a payment by
/// `payer` may name it ([`payout_ok`] with `allowed`): never the record
/// itself, never the payer (427). A read that failed skips this curator: a
/// payment without one binds nothing.
pub(super) fn curator_accepted(
    payout: TonAddress,
    key: GameKey,
    payer: &TonAddress,
    allowed: impl FnOnce(&TonAddress) -> anyhow::Result<bool>,
) -> Option<TonAddress> {
    let own = [crate::releases::sale(key), payer.clone()];
    match payout_ok(&payout, Some(payer), &own, allowed) {
        Ok(ok) => ok.then_some(payout),
        Err(error) => {
            eprintln!("curator not checked: {error:#}");
            None
        }
    }
}

/// The curator lines of a payment of `amount` out of `candidates` (a
/// curator, its name, how many games its list shows): in a random order,
/// then the heaviest first ([`weight`]), each named with the payout address
/// `accepted` gives (none: it is skipped); two with one payout address are
/// one line, their weights added up to [`curator_cap`]. At most `MAX_CURATORS`,
/// scaled so `Σw ≤ curator_cap` (≤ 5 % total to curators, ≥ 10 % to seeders),
/// and none whose part would be dust: every curator named is paid.
pub(super) fn choose_curators(
    mut candidates: Vec<(GameKey, String, usize)>,
    c: &dodged_ton::Constants,
    min: &BigUint,
    amount: &BigUint,
    mut accepted: impl FnMut(GameKey) -> Option<TonAddress>,
) -> Vec<Curator> {
    let cap = curator_cap(c.curator_unit);
    candidates.sort_by_cached_key(|_| {
        let mut bytes = [0u8; 8];
        getrandom::getrandom(&mut bytes).expect("OS randomness");
        u64::from_le_bytes(bytes)
    });
    candidates.sort_by_key(|(_, _, shown)| std::cmp::Reverse(weight(*shown, c.curator_unit)));
    // A curator whose part would be dust even alone is not read at all.
    let dust = |w: u64| split::split(c, min, amount, &[w], &[]).curators[0] == BigUint::ZERO;
    let mut lines: Vec<Curator> = Vec::new();
    for (key, name, shown) in candidates {
        let w = weight(shown, c.curator_unit);
        if dust(w) {
            continue;
        }
        let Some(payout) = accepted(key) else {
            continue;
        };
        // Two with one payout address are one line; a new line only while
        // there is room for it.
        if let Some(line) = lines.iter_mut().find(|line| line.payout == payout) {
            line.weight = (line.weight + w).min(cap);
        } else if lines.len() < c.max_curators {
            lines.push(Curator { name, payout, weight: w });
        }
    }
    lines.sort_by(|a, b| b.weight.cmp(&a.weight));
    lines.truncate(c.max_curators);
    while !lines.is_empty() {
        let raw: Vec<u64> = lines.iter().map(|line| line.weight).collect();
        let scaled = scale_to_cap(&raw, cap);
        if split::split(c, min, amount, &scaled, &[]).curators.last() >= Some(min) {
            for (line, w) in lines.iter_mut().zip(scaled) {
                line.weight = w;
            }
            break;
        }
        lines.pop();
    }
    lines
}

/// Pays for `what` of `game` with the launcher's wallet after the native
/// window; `process` is the game to pause while it is open.
pub(crate) fn pay(
    game: GameKey,
    what: Pay,
    process: Option<&GameProcess>,
) -> Result<Paid, Failure> {
    let dir = dodged_core::Paths::state_dir().map_err(|e| Failure::Unavailable(text(e)))?;
    pay_in(game, what, process, &dir)
}

/// [`pay`] with the payment settings and the seeders journal of `dir`.
pub(crate) fn pay_in(
    game: GameKey,
    what: Pay,
    process: Option<&GameProcess>,
    dir: &Path,
) -> Result<Paid, Failure> {
    pay_with(game, process, || gather(game, what, dir))
}

/// The steps of [`pay`] with the reads passed in.
pub(crate) fn pay_with(
    game: GameKey,
    process: Option<&GameProcess>,
    facts: impl FnOnce() -> Result<Facts, Failure>,
) -> Result<Paid, Failure> {
    let mut entered = Entered::new(game)?;
    let _serial = PAYMENT
        .lock()
        .map_err(|_| Failure::Unavailable("Оплата недоступна. Перезапустите DODGED.".into()))?;
    let facts = match facts() {
        // The game that asked gets a code only: the launcher tells the
        // player, and the game waits as after a refused window.
        Err(Failure::Player(why)) if process.is_some() => {
            crate::core::sign::notice(&why, process);
            entered.refused = Some(Instant::now());
            return Err(Failure::Player(why));
        }
        facts => facts?,
    };
    // The facts give the message: one that cannot be built opens no window.
    let purchase = message(&facts, &ton_reads::family().constants).map_err(Failure::Unavailable)?;
    let sent = send_after_window(Window::Payment(&facts, process), || match &facts.goods {
        // The window may have stayed open: the message lives 60 s.
        Goods::Invoice(invoice) if unix_now() + 60 > u64::from(invoice.valid_until) => {
            Err("Срок квитанции истёк, пока было открыто окно оплаты.".into())
        }
        _ => Ok(vec![purchase]),
    });
    let hash = match sent {
        Ok(Some(hash)) => hash,
        Ok(None) => {
            entered.refused = Some(Instant::now());
            return Err(Failure::Refused);
        }
        // The one thing refused after the window: the invoice ran out.
        Err(SendError::Build(why)) => return Err(Failure::Invalid(why)),
        // A game that keeps its windows on the screen waits like a refused
        // one before it may ask again.
        Err(SendError::NotShown) => {
            entered.refused = Some(Instant::now());
            return Err(Failure::Unavailable(crate::core::pause::NOT_HIDDEN.into()));
        }
        Err(SendError::Send(why) | SendError::Unconfirmed(why)) => {
            return Err(Failure::Unavailable(why))
        }
    };
    Ok(Paid {
        key: facts.key,
        hash,
    })
}
