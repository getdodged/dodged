//! The rate of TON in USD₮ (`contracts/src/usd-rate-contract.tolk`, §3.14):
//! the UsdRate contract beside the family asks three pools TON/USD₮ of three
//! DEX (DeDust v2, STON.fi v2, TONCO, in this order of slots) at every
//! payment priced in dollars and hands the rate of their votes on to the
//! record or the Board in `Priced`. Here are its place in the family
//! description (the `usdRate` field: address, code, sources), the rule
//! [`usd_to_gram`], the parser of its data, the bodies `Quote` and `Flush`,
//! and the proven read.
//!
//! Only UsdRate decides the rate; the client reads `lastRate` of the data,
//! the rate the last request closed with, for an estimate (the contracts
//! decide nothing by it), and [`rate_of_votes`] of a waiting request only to
//! know when `Flush` may close it. `tests/parity.rs` checks everything here
//! against `spec/vectors/ton/usd-rate.json` (the address: `addresses.json`);
//! its `votes` are the rule of a vote for other clients.

use anyhow::{anyhow, ensure, Context, Result};
use num_bigint::BigUint;
use serde::Deserialize;
use tonlib_core::cell::dict::predefined_readers::key_reader_u64;
use tonlib_core::cell::{ArcCell, CellParser, TonCellError};
use tonlib_core::TonAddress;

use crate::fees::{Budget, Size};
use crate::lite::config::Network;
use crate::lite::pool::{Freshness, LiteTransport, ReadError, TonReader};
use crate::lite::proof::{AccountState, ProvenAccount};
use crate::providers::{shard_at, Verified};
use crate::{build, cell_from_b64, end, parse_address, Family, FileCode};

/// Micro-USD₮ in one USD₮: prices in dollars carry 6 decimals.
pub const USD_UNIT: u64 = 1_000_000;

/// The rule of a price in dollars (`usdToGram` of `contracts/src/usd-rate.tolk`):
/// `price_usd` (micro-USD₮) at `rate` (nanograms per 1 USD₮), not below half
/// and not above twice `price_gram`; rate 0 or `price_usd` 0 is `price_gram`.
pub fn usd_to_gram(price_usd: &BigUint, price_gram: &BigUint, rate: &BigUint) -> BigUint {
    if *price_usd == BigUint::ZERO {
        return price_gram.clone();
    }
    match gram_at(price_usd, rate) {
        Some(by_rate) => by_rate.max(price_gram / 2u8).min(price_gram * 2u8),
        None => price_gram.clone(),
    }
}

/// The ceiling a client pays a price in dollars with (`expectedPrice`; above
/// it the record answers 409 and the money comes back): `min(2 × fallback,
/// ⌈est × 1,1⌉)`, `est` — `usd_to_gram` at `lastRate`.
pub fn ceiling(est: &BigUint, fallback: &BigUint) -> BigUint {
    ceiling_under(est, &(fallback * 2u8))
}

/// `min(⌈est × 1,1⌉, top)`: the estimate + 10 %, never above `top` — what
/// any rate could make of the price. The one place of the 10 %.
pub fn ceiling_under(est: &BigUint, top: &BigUint) -> BigUint {
    let raised = (est * 11u8 + 9u8) / 10u8;
    raised.min(top.clone())
}

/// `usd` micro-USD₮ at `rate` (nanograms per 1 USD₮) in nanograms, rounded
/// up as `usdToGram` rounds, without its bounds; none at rate 0. For sums in
/// dollars with no price in GRAM: VIP, an invoice.
pub fn gram_at(usd: &BigUint, rate: &BigUint) -> Option<BigUint> {
    (*rate != BigUint::ZERO).then(|| div_ceil(usd * rate, &BigUint::from(USD_UNIT)))
}

/// `mulDivCeil` of Tolk for a positive divisor.
fn div_ceil(n: BigUint, d: &BigUint) -> BigUint {
    (n + d - 1u8) / d
}

/// The format of a source; the slot of a source is the order of its variant.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SourceFormat {
    DedustV2,
    StonfiV2,
    ToncoV2,
}

/// The formats of the three slots, in order.
pub const SOURCE_FORMATS: [SourceFormat; 3] = [
    SourceFormat::DedustV2,
    SourceFormat::StonfiV2,
    SourceFormat::ToncoV2,
];

/// The UsdRate of one network, from the family description. Its address is
/// the hash of its code and of `(^sources, minDepth)`, so the description is
/// checked when it is loaded.
#[derive(Clone)]
pub struct UsdRate {
    pub address: TonAddress,
    pub code: ArcCell,
    /// DeDust v2, STON.fi v2, TONCO (in testnet their mocks).
    pub sources: [TonAddress; 3],
    /// A USD₮ reserve below this gives no vote, micro-USD₮.
    pub min_depth: BigUint,
    /// Seconds after which anyone may close a request with `Flush`.
    pub pending_ttl: u32,
    /// And this soon when its votes already give a rate ([`rate_of_votes`]).
    pub early_ttl: u32,
    /// Two votes agree when the larger is at most this many basis points
    /// above the smaller ([`rate_of_votes`]).
    pub agree_bps: u64,
    /// The gas and forwarding of UsdRate itself (`RATE_*`).
    pub rate_budget: Budget,
    /// What each source demands for one request (one message each).
    pub source_budgets: [Budget; 3],
    /// Gas a request carries above twice the demand of its source
    /// (`POOL_SPARE_GAS`, [`crate::fees::query_value`]).
    pub spare_gas: u64,
    /// The longest honest body of a `Quote`, without the cell of the Quote
    /// (`QUOTE_BITS`, `QUOTE_CELLS`): a `Quote` whose body has more distinct
    /// cells or more bits is refused (408).
    pub quote: Size,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FileUsdRate {
    address: String,
    code: FileCode,
    sources: Vec<FileSource>,
    min_depth: String,
    constants: FileRateConstants,
    budgets: FileRateBudgets,
    quote: Size,
}

#[derive(Deserialize)]
struct FileSource {
    format: SourceFormat,
    address: String,
    /// Mainnet: what was checked of the pool.
    read: Option<FileSourceRead>,
    /// Testnet: the mock in its slot.
    mock: Option<FileMock>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileSourceRead {
    code_hash: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileMock {
    data_hash: String,
    code: FileCode,
    data: FileBoc,
}

#[derive(Deserialize)]
struct FileBoc {
    boc: String,
}

#[derive(Deserialize)]
#[allow(non_snake_case)]
struct FileRateConstants {
    PENDING_TTL: u32,
    EARLY_TTL: u32,
    USD_UNIT: u64,
    AGREE_BPS: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileRateBudgets {
    rate: Budget,
    sources: Vec<Budget>,
    spare_gas: u64,
}

impl FileSource {
    /// The address of the source: a pool read in mainnet (its code hash only
    /// well formed: UsdRate asks it, `export-family` checks it), a mock in
    /// testnet that follows from its code and data; a mock is never a source
    /// in mainnet, anyone sets its rate.
    fn address(&self, slot: usize, network: Network) -> Result<TonAddress> {
        ensure!(
            self.format == SOURCE_FORMATS[slot],
            "usdRate.sources[{slot}] is not {:?}",
            SOURCE_FORMATS[slot]
        );
        let address = parse_address(&self.address)?;
        match (network, &self.read, &self.mock) {
            (Network::Mainnet, Some(read), None) => {
                let hash = hex::decode(&read.code_hash).ok();
                ensure!(
                    hash.is_some_and(|h| h.len() == 32),
                    "usdRate.sources[{slot}].read.codeHash"
                );
            }
            (Network::Testnet, None, Some(mock)) => {
                let code = mock.code.cell("a mock source")?;
                let data = cell_from_b64(&mock.data.boc).context("mock data")?;
                let derived =
                    TonAddress::derive(0, code, data.clone()).context("derive address")?;
                ensure!(
                    hex::encode(data.cell_hash().as_slice()) == mock.data_hash
                        && derived == address,
                    "usdRate.sources[{slot}].mock does not follow from its code and data or is not the source"
                );
            }
            _ => {
                return Err(anyhow!(
                    "usdRate.sources[{slot}] is not a pool read in mainnet or a mock in testnet"
                ))
            }
        }
        Ok(address)
    }
}

impl FileUsdRate {
    /// The UsdRate of the description of `network`: three sources in the
    /// order of their formats, distinct; its code matches its hash, the
    /// address follows from the code and `(^sources, minDepth)`.
    pub(crate) fn usd_rate(self, network: Network) -> Result<UsdRate> {
        ensure!(
            self.constants.USD_UNIT == USD_UNIT,
            "usdRate.constants.USD_UNIT"
        );
        ensure!(
            self.sources.len() == 3 && self.budgets.sources.len() == 3,
            "usdRate names three sources"
        );
        let sources = [
            self.sources[0].address(0, network)?,
            self.sources[1].address(1, network)?,
            self.sources[2].address(2, network)?,
        ];
        ensure!(
            sources[0] != sources[1] && sources[0] != sources[2] && sources[1] != sources[2],
            "usdRate.sources are not distinct"
        );
        let source_budgets: [Budget; 3] = [0, 1, 2].map(|i| self.budgets.sources[i].clone());
        ensure!(
            source_budgets.iter().all(|b| b.messages == 1),
            "usdRate.budgets.sources: one message each"
        );
        let min_depth: BigUint = self.min_depth.parse().context("usdRate.minDepth")?;
        ensure!(min_depth > BigUint::ZERO, "usdRate.minDepth");
        let usd_rate = UsdRate {
            address: parse_address(&self.address)?,
            code: self.code.cell("UsdRate")?,
            sources,
            min_depth,
            pending_ttl: self.constants.PENDING_TTL,
            early_ttl: self.constants.EARLY_TTL,
            agree_bps: self.constants.AGREE_BPS,
            rate_budget: self.budgets.rate,
            source_budgets,
            spare_gas: self.budgets.spare_gas,
            quote: self.quote,
        };
        let data = initial_data(&usd_rate.sources, &usd_rate.min_depth)?;
        let computed =
            TonAddress::derive(0, usd_rate.code.clone(), data).context("derive address")?;
        ensure!(
            computed == usd_rate.address,
            "usdRate of the description does not follow from its code and sources"
        );
        Ok(usd_rate)
    }
}

/// `RateSources { dedust, ston, tonco }`.
fn sources_cell(sources: &[TonAddress; 3]) -> Result<ArcCell> {
    build(|b| {
        for s in sources {
            b.store_address(s)?;
        }
        Ok(())
    })
}

/// UsdRate initial data `{^sources, minDepth, asked: 0, waiting: 0,
/// lastRate: 0, lastAt: 0, pending: none}`.
pub fn initial_data(sources: &[TonAddress; 3], min_depth: &BigUint) -> Result<ArcCell> {
    let sources = sources_cell(sources)?;
    build(|b| {
        b.store_reference(&sources)?;
        b.store_coins(min_depth)?;
        b.store_u64(64, 0)?.store_u32(32, 0)?;
        b.store_coins(&BigUint::ZERO)?.store_u32(32, 0)?;
        b.store_bit(false)?;
        Ok(())
    })
}

/// A request waiting in `pending` for the votes of the sources.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    /// Its id: `asked` when it came, the `queryId` of its `Priced`.
    pub id: u64,
    /// Who sent the `Quote`: the change and a refusal go to it.
    pub payer: TonAddress,
    pub target: TonAddress,
    /// What goes on to the target with `Priced` (`Quote` less `rateFees()`, forwarding and rent debt).
    pub value: BigUint,
    /// When it came: `Flush` closes it from `at + PENDING_TTL` on, from
    /// `at + EARLY_TTL` when its votes give a rate.
    pub at: u32,
    /// Echoed by TONCO: an answer without it is not to this request.
    pub nonce: u32,
    /// Bit i: the source of slot i has voted.
    pub got: u8,
    /// The votes by slot, nanograms per 1 USD₮; 0 = none.
    pub votes: [u64; 3],
    /// The `Purchase` or `Propose` of the `Quote`.
    pub body: ArcCell,
}

/// `UsdRateStorage`: the requests in the order of their ids.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsdRateState {
    pub sources: [TonAddress; 3],
    pub min_depth: BigUint,
    /// Requests so far: the id of the last one; the next `Quote` gets `asked + 1`.
    pub asked: u64,
    /// Requests in `pending`.
    pub waiting: u32,
    /// The rate the last request closed with, nanograms per 1 USD₮; 0 before the first.
    pub last_rate: BigUint,
    pub last_at: u32,
    pub pending: Vec<Pending>,
}

impl UsdRateState {
    /// The requests `Flush` may close at `at`: those older than
    /// `EARLY_TTL` whose votes already give a rate, the others older than
    /// `PENDING_TTL`. UsdRate also refuses (440) one its balance cannot pay.
    pub fn flushable<'a>(
        &'a self,
        rate: &'a UsdRate,
        at: u32,
    ) -> impl Iterator<Item = &'a Pending> {
        (self.pending.iter()).filter(move |p| u64::from(p.flushable_from(rate)) <= u64::from(at))
    }
}

impl Pending {
    /// When `Flush` may close it: `EARLY_TTL` after it came when its votes
    /// already give a rate, else `PENDING_TTL`.
    pub fn flushable_from(&self, rate: &UsdRate) -> u64 {
        let [a, b, c] = self.votes;
        let early = rate_of_votes(a, b, c, rate.agree_bps) > 0;
        let wait = if early { rate.early_ttl } else { rate.pending_ttl };
        u64::from(self.at) + u64::from(wait)
    }
}

/// `rateOfVotes` of `contracts/src/usd-rate.tolk`: of three votes (nanograms
/// per 1 USD₮, 0 = none) the median; of two the larger when it is at most
/// `agree_bps` above the smaller; else 0, no rate. Only UsdRate decides the
/// rate; the client asks it only when a request may be closed.
pub fn rate_of_votes(a: u64, b: u64, c: u64, agree_bps: u64) -> u64 {
    let lo = a.min(b).min(c);
    let hi = a.max(b).max(c);
    let mid = u128::from(a) + u128::from(b) + u128::from(c) - u128::from(lo) - u128::from(hi);
    if lo > 0 {
        return mid as u64;
    }
    let agree = u128::from(hi) * 10_000 <= mid * (10_000 + u128::from(agree_bps));
    if mid > 0 && agree {
        hi
    } else {
        0
    }
}

fn load_pending(p: &mut CellParser) -> Result<Pending, TonCellError> {
    let payer = p.load_address()?;
    let target = p.load_address()?;
    let value = p.load_coins()?;
    let at = p.load_u32(32)?;
    let nonce = p.load_u32(32)?;
    let got = p.load_u8(3)?;
    let votes = [p.load_u64(64)?, p.load_u64(64)?, p.load_u64(64)?];
    let body = p.next_reference()?;
    p.ensure_empty()?;
    Ok(Pending {
        id: 0,
        payer,
        target,
        value,
        at,
        nonce,
        got,
        votes,
        body,
    })
}

/// The data of a UsdRate. Every cell is read to its end.
pub fn parse_usd_rate(data: &ArcCell) -> Result<UsdRateState> {
    let mut p = data.parser();
    let cell = p.next_reference().context("usdRate.sources")?;
    let mut s = cell.parser();
    let sources = [
        s.load_address().context("usdRate.sources.dedust")?,
        s.load_address().context("usdRate.sources.ston")?,
        s.load_address().context("usdRate.sources.tonco")?,
    ];
    end(&mut s, "RateSources")?;
    let min_depth = p.load_coins().context("usdRate.minDepth")?;
    let asked = p.load_u64(64).context("usdRate.asked")?;
    let waiting = p.load_u32(32).context("usdRate.waiting")?;
    let last_rate = p.load_coins().context("usdRate.lastRate")?;
    let last_at = p.load_u32(32).context("usdRate.lastAt")?;
    let pending = p
        .load_dict(64, key_reader_u64, load_pending)
        .map_err(|e| anyhow!("usdRate.pending: {e}"))?;
    end(&mut p, "UsdRateStorage")?;
    ensure!(
        pending.len() == waiting as usize,
        "UsdRateStorage: waiting is not the size of pending"
    );
    let mut pending: Vec<Pending> = (pending.into_iter())
        .map(|(id, p)| Pending { id, ..p })
        .collect();
    pending.sort_by_key(|p| p.id);
    Ok(UsdRateState {
        sources,
        min_depth,
        asked,
        waiting,
        last_rate,
        last_at,
        pending,
    })
}

/// `Quote { target, ^body }` to UsdRate: `body` (a `Purchase` or `Propose`
/// as it would be sent directly) goes on to `target` as `Priced`
/// with the rate of the moment. The value carries the payment, its budget,
/// [`crate::fees::rate_fees`] and the forwarding of the Quote once more.
pub fn quote(target: &TonAddress, body: &ArcCell) -> Result<ArcCell> {
    build(|b| {
        b.store_u32(32, crate::body::ops().quote)?;
        b.store_address(target)?;
        b.store_reference(body)?;
        Ok(())
    })
}

/// `Flush { id }`, an external message to UsdRate from anyone: closes the
/// request `id` that waited `PENDING_TTL` (`EARLY_TTL` when its votes give a
/// rate) with the votes it has. Its gas comes out of that request; the
/// wallet takes no part.
pub fn flush(id: u64) -> Result<ArcCell> {
    build(|b| {
        b.store_u32(32, crate::body::ops().flush)?;
        b.store_u64(64, id)?;
        Ok(())
    })
}

/// The UsdRate of `family` in a proven account state. The account must run
/// its code and hold the sources and `minDepth` of the description. One
/// that does not exist yet holds its initial data: no rate, no request.
pub fn state_of(family: &Family, account: &ProvenAccount) -> Result<UsdRateState> {
    let rate = &family.usd_rate;
    let data = match account.state {
        AccountState::Nonexist | AccountState::Uninit => {
            initial_data(&rate.sources, &rate.min_depth)?
        }
        _ => account.data_with_code(&rate.code)?.clone(),
    };
    let state = parse_usd_rate(&data)?;
    // Code and address fix these, and no message changes them.
    ensure!(
        state.sources == rate.sources && state.min_depth == rate.min_depth,
        "the account is not the UsdRate of this family"
    );
    Ok(state)
}

/// The UsdRate of `family`, proven at a head for `need`; `gen_utime` is the
/// shard time of the proven account.
pub async fn read<T: LiteTransport>(
    reader: &mut TonReader<T>,
    family: &Family,
    need: Freshness,
) -> Result<Verified<UsdRateState>, ReadError> {
    let account = reader.account(&family.usd_rate.address, need).await?;
    Ok(shard_at(state_of(family, &account)?, &account))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lite::chain::BlockRef;
    use crate::lite::config::Network;

    fn account(state: AccountState) -> ProvenAccount {
        let block = BlockRef::init_block(Network::Testnet);
        ProvenAccount {
            block,
            shard_block: *block.id(),
            shard_gen_utime: 0,
            address: Family::embedded(Network::Testnet).usd_rate.address.clone(),
            state,
            balance: 0,
            last_tx: None,
            storage: Default::default(),
        }
    }

    fn active(code: &ArcCell, data: ArcCell) -> ProvenAccount {
        account(AccountState::Active {
            code_hash: Some(code.cell_hash().as_slice().try_into().unwrap()),
            data: Some(data),
        })
    }

    /// The description of each network names its UsdRate and three sources;
    /// the same code over other sources is another UsdRate.
    #[test]
    fn the_family_names_the_usd_rate_of_each_network() {
        let t = &Family::embedded(Network::Testnet).usd_rate;
        let m = &Family::embedded(Network::Mainnet).usd_rate;
        assert_eq!(t.code.cell_hash(), m.code.cell_hash());
        assert_ne!(t.address, m.address);
        for slot in 0..3 {
            assert_ne!(t.sources[slot], m.sources[slot]);
        }
        for r in [t, m] {
            assert_eq!(r.min_depth, BigUint::from(50_000_000_000u64));
            assert_eq!((r.pending_ttl, r.early_ttl, r.agree_bps), (600, 60, 300));
            assert!(r.source_budgets.iter().all(|b| b.messages == 1));
        }
    }

    /// `Flush` closes a request whose votes give a rate after `EARLY_TTL`,
    /// one whose votes give none after `PENDING_TTL`.
    #[test]
    fn a_request_whose_votes_give_a_rate_is_flushed_early() {
        let rate = &Family::embedded(Network::Testnet).usd_rate;
        let request = |votes: [u64; 3]| Pending {
            id: 1,
            payer: TonAddress::NULL,
            target: TonAddress::NULL,
            value: BigUint::ZERO,
            at: 1_000,
            nonce: 0,
            got: 7,
            votes,
            body: build(|_| Ok(())).unwrap(),
        };
        // Two that agree: the larger; two 3 % apart or more, or one: none.
        let agreeing = request([1_000_000_000, 0, 1_030_000_000]);
        assert_eq!(agreeing.flushable_from(rate), 1_000 + 60);
        for none in [[1_000_000_000, 0, 1_030_000_001], [0, 0, 1_000_000_000]] {
            assert_eq!(request(none).flushable_from(rate), 1_000 + 600);
        }
        let state = UsdRateState {
            sources: rate.sources.clone(),
            min_depth: rate.min_depth.clone(),
            asked: 2,
            waiting: 2,
            last_rate: BigUint::ZERO,
            last_at: 0,
            pending: vec![agreeing, Pending { id: 2, ..request([0; 3]) }],
        };
        let ids = |at: u32| state.flushable(rate, at).map(|p| p.id).collect::<Vec<_>>();
        assert_eq!((ids(1_059), ids(1_060), ids(1_600)), (vec![], vec![1], vec![1, 2]));
    }

    /// A description whose UsdRate or a mock does not follow from it is refused.
    #[test]
    fn a_usd_rate_that_does_not_follow_from_the_description_is_refused() {
        let json = include_str!("../../../../spec/families/dodged-open-1/testnet.json");
        let file = |edit: &dyn Fn(&mut serde_json::Value)| {
            let mut v: serde_json::Value = serde_json::from_str(json).unwrap();
            edit(&mut v["usdRate"]);
            serde_json::from_value::<FileUsdRate>(v["usdRate"].take()).unwrap()
        };
        assert!(file(&|_| ()).usd_rate(Network::Testnet).is_ok());
        assert!(file(&|r| r["minDepth"] = "1".into())
            .usd_rate(Network::Testnet)
            .is_err());
        // The testnet description, with its mocks, is not a mainnet one.
        assert!(file(&|_| ()).usd_rate(Network::Mainnet).is_err());
        let other = "0:".to_owned() + &"07".repeat(32);
        assert!(file(&|r| r["address"] = other.clone().into())
            .usd_rate(Network::Testnet)
            .is_err());
        // A source that is not its mock, mock data moved, slots swapped.
        assert!(file(&|r| r["sources"][0]["address"] = other.clone().into())
            .usd_rate(Network::Testnet)
            .is_err());
        let moved = |r: &mut serde_json::Value| {
            r["sources"][1]["mock"]["data"]["boc"] = r["sources"][0]["mock"]["data"]["boc"].clone()
        };
        assert!(file(&moved).usd_rate(Network::Testnet).is_err());
        let swapped = |r: &mut serde_json::Value| r["sources"].as_array_mut().unwrap().swap(0, 1);
        assert!(file(&swapped).usd_rate(Network::Testnet).is_err());
        // Two sources, or a source with both a read and a mock.
        let two = |r: &mut serde_json::Value| {
            r["sources"].as_array_mut().unwrap().pop();
        };
        assert!(file(&two).usd_rate(Network::Testnet).is_err());
        let both = |r: &mut serde_json::Value| {
            r["sources"][2]["read"] = serde_json::json!({ "codeHash": "00".repeat(32) })
        };
        assert!(file(&both).usd_rate(Network::Testnet).is_err());
    }

    /// Only the UsdRate of the family is read; one not deployed yet has no rate.
    #[test]
    fn only_the_usd_rate_of_the_family_is_read() {
        let f = Family::embedded(Network::Testnet);
        let r = &f.usd_rate;
        let data = initial_data(&r.sources, &r.min_depth).unwrap();
        let deployed = state_of(f, &active(&r.code, data.clone())).unwrap();
        assert_eq!(
            (deployed.asked, deployed.last_rate.clone()),
            (0, BigUint::ZERO)
        );
        assert_eq!(
            state_of(f, &account(AccountState::Nonexist)).unwrap(),
            deployed
        );
        let error = state_of(f, &active(&f.codes.treasury, data)).unwrap_err();
        assert_eq!(error.to_string(), "account runs other code");
        let m = &Family::embedded(Network::Mainnet).usd_rate;
        let other = initial_data(&m.sources, &m.min_depth).unwrap();
        let error = state_of(f, &active(&r.code, other)).unwrap_err();
        assert_eq!(
            error.to_string(),
            "the account is not the UsdRate of this family"
        );
    }
}
