//! The value a payment must carry (§3.9): the gas budgets of the family
//! description priced by the network configuration, as the contracts do with
//! `calculateGasFee` and `calculateForwardFee`
//! (`contracts/src/constants.tolk`), the rent a message attaches by the
//! reserve rule (`rentAhead`, `calculateStorageFee`), and the smallest payout
//! of the split. The client reads the prices from configuration parameters
//! 18, 21 and 25 of a proven masterchain state
//! (`lite::pool::TonReader::config`); `tests/parity.rs` checks the formulas
//! against `spec/vectors/ton/fees.json`.

use std::collections::BTreeMap;

use anyhow::{bail, ensure, Context, Result};
use num_bigint::BigUint;
use serde::Deserialize;
use tonlib_core::cell::{ArcCell, CellParser};

use crate::lite::proof::{hashmap_each, Storage};
use crate::lite::Unsupported;
use crate::{Constants, Family};

/// Storage (18), basechain gas (21) and basechain forwarding (25) prices.
pub const CONFIG_PARAMS: [u32; 3] = [18, 21, 25];

/// One budget of §3.9 in units: gas, messages, bits and cells beyond each root;
/// `{gas, messages, bits, cells}` in every budget of the family description.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Budget {
    pub gas: u64,
    pub messages: u64,
    pub bits: u64,
    pub cells: u64,
}

/// Bits and cells: of the largest state of a contract (`rent`) and of the
/// longest honest `Quote` (`usdRate.quote`) in the family description.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Size {
    pub bits: u64,
    pub cells: u64,
}

/// The reserve rule (§3.9): StoreRoot, a record and the Board keep after
/// each send the rent of their largest state for `seconds` (`RENT_YEARS`)
/// and their debt. A message to one of them attaches that rent and the debt
/// of the target on top of its budget ([`rent_ahead`], [`due_at`]); what the
/// contract does not lack comes back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rent {
    pub seconds: u64,
    pub store_root: Size,
    pub record: Size,
    pub board: Size,
}

/// `rent` of the family description.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FileRent {
    years: u64,
    seconds: u64,
    states: FileStates,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FileStates {
    store_root: Size,
    record: Size,
    board: Size,
}

impl FileRent {
    pub(crate) fn rent(self) -> Result<Rent> {
        ensure!(
            self.years > 0 && self.seconds == self.years * 365 * 86_400,
            "rent.seconds is not rent.years of 365 days"
        );
        let s = self.states;
        Ok(Rent {
            seconds: self.seconds,
            store_root: s.store_root,
            record: s.record,
            board: s.board,
        })
    }
}

/// `budgets` of the family description.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Budgets {
    pub purchase: Budget,
    pub register: Budget,
    /// `Vote` at the Receipt and `Rate` at the GameSale.
    pub vote: Budget,
}

/// Basechain prices of one configuration, in the units of the config.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prices {
    pub flat_gas_limit: u64,
    pub flat_gas_price: u64,
    pub gas_price: u64,
    pub lump_price: u64,
    pub bit_price: u64,
    pub cell_price: u64,
    /// Rent of a bit and of a cell, 2⁻¹⁶ nanograms a second: the
    /// `StoragePrices` of parameter 18 in force at the time of the config.
    pub bit_price_ps: u64,
    pub cell_price_ps: u64,
    /// Every basechain `StoragePrices` entry of parameter 18 in the order of
    /// the keys: `(utime_since, bit, cell)` — the rent of a past span
    /// ([`due_at`]).
    pub storage: Vec<(u32, u64, u64)>,
}

fn ceil_shr16(value: BigUint) -> BigUint {
    (value + BigUint::from(0xffffu32)) >> 16
}

/// Parameter 18 names no storage prices in force: no value that carries
/// rent is counted without them.
#[derive(Debug)]
pub struct NoStoragePrices;

impl std::fmt::Display for NoStoragePrices {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Сеть TON не назвала цены хранения: повторите позже.")
    }
}

impl std::error::Error for NoStoragePrices {}

impl NoStoragePrices {
    /// `error`, of a read of [`Prices`], is this one.
    pub fn is(error: &anyhow::Error) -> bool {
        let inner = match error.downcast_ref::<crate::lite::pool::ReadError>() {
            Some(crate::lite::pool::ReadError::Failed(inner)) => inner,
            _ => error,
        };
        inner.is::<NoStoragePrices>()
    }
}

/// The basechain `StoragePrices` entries of parameter 18 in the order of
/// the keys: `(utime_since, bit, cell)`.
fn storage_entries(param: &ArcCell) -> Result<Vec<(u32, u64, u64)>> {
    let mut found = Vec::new();
    hashmap_each(param, 32, 0, &mut |_, p| {
        let tag = p.load_u8(8)?;
        ensure!(tag == 0xcc, Unsupported(format!("StoragePrices {tag:#x}")));
        let since = p.load_u32(32)?;
        found.push((since, p.load_u64(64)?, p.load_u64(64)?));
        Ok(())
    })?;
    Ok(found)
}

/// The rent of a bit and of a cell in force at `at`: of the last entry in
/// the order of the keys whose `utime_since` is not after it (what
/// `GETSTORAGEFEE` takes, `spec/README.md`).
fn in_force(entries: &[(u32, u64, u64)], at: u32) -> Option<(u64, u64)> {
    let entry = entries.iter().rev().find(|(since, _, _)| *since <= at);
    entry.map(|&(_, bit, cell)| (bit, cell))
}

impl Prices {
    /// The prices of the proven parameters [`CONFIG_PARAMS`] at `now`, the
    /// time of the block they were read in. Without storage prices in force
    /// — [`NoStoragePrices`].
    pub fn from_config(params: &BTreeMap<u32, ArcCell>, now: u32) -> Result<Prices> {
        let param = |n: u32| {
            params
                .get(&n)
                .with_context(|| format!("no ConfigParam {n}"))
        };
        let storage = match params.get(&18) {
            Some(param) => storage_entries(param)?,
            None => Vec::new(),
        };
        let (bit_price_ps, cell_price_ps) = in_force(&storage, now).ok_or(NoStoragePrices)?;
        let mut gas = param(21)?.parser();
        let (mut flat_gas_limit, mut flat_gas_price) = (0, 0);
        let mut tag = gas.load_u8(8)?;
        if tag == 0xd1 {
            flat_gas_limit = gas.load_u64(64)?;
            flat_gas_price = gas.load_u64(64)?;
            tag = gas.load_u8(8)?;
        }
        if !matches!(tag, 0xdd | 0xde) {
            bail!(Unsupported(format!("GasLimitsPrices {tag:#x}")));
        }
        let gas_price = gas.load_u64(64)?;
        let mut msg: CellParser = param(25)?.parser();
        let tag = msg.load_u8(8)?;
        ensure!(
            tag == 0xea,
            Unsupported(format!("MsgForwardPrices {tag:#x}"))
        );
        Ok(Prices {
            flat_gas_limit,
            flat_gas_price,
            gas_price,
            lump_price: msg.load_u64(64)?,
            bit_price: msg.load_u64(64)?,
            cell_price: msg.load_u64(64)?,
            bit_price_ps,
            cell_price_ps,
            storage,
        })
    }

    /// `calculateStorageFee(BASECHAIN, seconds, bits, cells)`:
    /// ⌈(bits × bitPricePs + cells × cellPricePs) × seconds / 2¹⁶⌉.
    pub fn storage_fee(&self, seconds: u64, size: &Size) -> BigUint {
        rent((self.bit_price_ps, self.cell_price_ps), seconds, size)
    }

    /// `calculateGasFee(BASECHAIN, gas)`.
    pub fn gas_fee(&self, gas: u64) -> BigUint {
        let flat = BigUint::from(self.flat_gas_price);
        if gas <= self.flat_gas_limit {
            return flat;
        }
        flat + ceil_shr16(BigUint::from(self.gas_price) * (gas - self.flat_gas_limit))
    }

    /// `calculateForwardFeeWithoutLumpPrice(BASECHAIN, bits, cells)`.
    pub fn forward_fee(&self, bits: u64, cells: u64) -> BigUint {
        ceil_shr16(BigUint::from(self.bit_price) * bits + BigUint::from(self.cell_price) * cells)
    }

    /// `gasFee(gas) + messages × lumpPrice + fwd(bits, cells)`.
    pub fn budget(&self, b: &Budget) -> BigUint {
        self.gas_fee(b.gas)
            + BigUint::from(self.lump_price) * b.messages
            + self.forward_fee(b.bits, b.cells)
    }

    /// `minPayout()`: `MIN_PAYOUT_FORWARDS × calculateForwardFee(BASECHAIN, 0, 0)`,
    /// the smallest part of a curator and of a line of the download report
    /// the contracts pay ([`crate::split`]).
    pub fn min_payout(&self, c: &Constants) -> BigUint {
        BigUint::from(self.lump_price) * c.min_payout_forwards
    }

    /// `vipMin()`: `VIP_MIN_PAYOUTS × minPayout()`, the smallest
    /// `BuyVip.amount` `VipPass` takes (407 below it).
    pub fn vip_min(&self, family: &Family) -> BigUint {
        self.min_payout(&family.constants) * family.vip.min_payouts
    }
}

/// The rent of `size` for `seconds` at the prices `(bit, cell)` of a bit
/// and of a cell ([`Prices::storage_fee`]).
fn rent((bit, cell): (u64, u64), seconds: u64, size: &Size) -> BigUint {
    let per_second = BigUint::from(bit) * size.bits + BigUint::from(cell) * size.cells;
    ceil_shr16(per_second * seconds)
}

/// `rentAhead(state)` (§3.9): the rent of the largest `state` of a contract
/// for `RENT_YEARS` under this config. A message to StoreRoot, a record or
/// the Board carries it on top of its budget without reading the balance;
/// the contract keeps what it lacks of its keep, the rest comes back.
pub fn rent_ahead(family: &Family, prices: &Prices, state: &Size) -> BigUint {
    prices.storage_fee(family.rent.seconds, state)
}

/// A day of rent more than the debt at the time of the read: the debt grows
/// until the message lands, and what is not owed comes back.
const DUE_AHEAD: u32 = 86_400;

/// What an account owes a message that lands within [`DUE_AHEAD`] of `at`,
/// at most (`getStorageDuePayment`): its debt and its rent since it was last
/// paid, the whole span at the dearest prices of parameter 18 in force in it
/// (the rent of each part is at most that). Its balance pays first, so this
/// is never short; what is not owed comes back.
pub fn due_at(prices: &Prices, storage: &Storage, at: u32) -> BigUint {
    let end = at.saturating_add(DUE_AHEAD);
    let seconds = u64::from(end.saturating_sub(storage.last_paid));
    let size = Size {
        bits: storage.bits,
        cells: storage.cells,
    };
    // In force in the span: the entry at its start and each one that starts
    // in it; and the prices of the read.
    let starts = (prices.storage.iter().map(|(since, _, _)| *since))
        .filter(|since| *since > storage.last_paid && *since <= end);
    let spans = std::iter::once(storage.last_paid)
        .chain(starts)
        .filter_map(|from| in_force(&prices.storage, from));
    let dearest = spans
        .chain([(prices.bit_price_ps, prices.cell_price_ps)])
        .map(|price| rent(price, seconds, &size))
        .max()
        .unwrap_or_default();
    BigUint::from(storage.due) + dearest
}

/// The value of one `Purchase` broken down: what GameSale requires (§3.5:
/// the amount and the purchase budget, for the license as for any receipt,
/// and what the record lacks of its keep, §3.9) and `rentAhead` of a record
/// with its rent debt in place of that lack. What is above the need and the
/// unused gas come back once, with the `Excess` of the Receipt at the end of
/// the chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PurchaseValue {
    pub amount: BigUint,
    pub gas: BigUint,
    /// [`rent_ahead`] of a record.
    pub rent: BigUint,
    /// What the record owes ([`due_at`] of its proven read).
    pub due: BigUint,
}

impl PurchaseValue {
    pub fn new(family: &Family, prices: &Prices, amount: &BigUint, due: &BigUint) -> Self {
        Self {
            amount: amount.clone(),
            gas: prices.budget(&family.budgets.purchase),
            rent: rent_ahead(family, prices, &family.rent.record),
            due: due.clone(),
        }
    }

    /// `amount + budget(purchase)`: what the record takes when it lacks
    /// nothing of its keep.
    pub fn least(&self) -> BigUint {
        &self.amount + &self.gas
    }

    /// What the message carries above the amount: the gas, the rent ahead
    /// and the debt; what is not spent comes back.
    pub fn margin(&self) -> BigUint {
        &self.gas + &self.rent + &self.due
    }

    /// What the `Purchase` carries: the amount and [`Self::margin`].
    pub fn total(&self) -> BigUint {
        &self.amount + self.margin()
    }
}

/// What a new record keeps (§3.4, §3.9): the deposit of this network's
/// StoreRoot, but at least the keep of a record.
pub fn record_keeps(family: &Family, prices: &Prices) -> BigUint {
    (family.register_deposit.clone()).max(rent_ahead(family, prices, &family.rent.record))
}

/// The value of a `Register` (§3.4): what the new record keeps
/// ([`record_keeps`]), the register budget, `rentAhead` of StoreRoot and
/// `due`, what StoreRoot owes ([`due_at`]) — it keeps what it lacks of its
/// keep (§3.9); unused gas and the rest come back with `Excess` from the new
/// GameSale.
pub fn register_value(family: &Family, prices: &Prices, due: &BigUint) -> BigUint {
    record_keeps(family, prices)
        + prices.budget(&family.budgets.register)
        + rent_ahead(family, prices, &family.rent.store_root)
        + due
}

/// The vote budget (§3.7), `voteFees()`: each of its `messages` steps priced
/// on its own, `messages × (gasFee(gas) + lumpPrice + fwd(bits, cells))`.
/// The Receipt takes a `Vote` from this plus its own rent debt
/// (`getStorageDuePayment`, B-01) on; below the sum it answers 408. Unused
/// gas comes back with `Excess`.
pub fn vote_budget(family: &Family, prices: &Prices) -> BigUint {
    let b = &family.budgets.vote;
    let step = Budget {
        messages: 1,
        ..b.clone()
    };
    prices.budget(&step) * b.messages
}

/// The budget of `BuyVip` (`buyVipFees()`): covers `Fee` to Treasury and
/// `Excess` when `escrow == 0`.
pub fn buy_vip_fees(family: &Family, prices: &Prices) -> BigUint {
    prices.budget(&family.vip.buy_budget)
}

/// The worst-case gas and import fee of one external `UpdatePlan`
/// (`updatePlanFees()`, 24 lines + StateInit).
pub fn update_plan_fees(family: &Family, prices: &Prices) -> BigUint {
    prices.budget(&family.vip.update_budget)
}

/// The worst-case execution and forwarding budget of `Distribute`
/// (`distributeExecFees()`, 24 `Share` + keeper + Treasury top-up + `Excess`).
pub fn distribute_exec_fees(family: &Family, prices: &Prices) -> BigUint {
    prices.budget(&family.vip.distribute_budget)
}

/// The worst-case external import fee of `Distribute`
/// (`distributeImportFees()`, including hostile StateInit).
pub fn distribute_import_fees(family: &Family, prices: &Prices) -> BigUint {
    let imp = &family.vip.distribute_import;
    BigUint::from(prices.lump_price) + prices.forward_fee(imp.bits, imp.cells)
}

/// The storage rent reserved on `VipPass` for one escrow period
/// (`vipRent(VIP_RENT_SECONDS)`, 60 days of worst-case full state).
pub fn vip_rent(family: &Family, prices: &Prices) -> BigUint {
    prices.storage_fee(family.vip.rent_seconds, &family.vip.state)
}

/// What a stranger keeper earns for calling `Distribute` after
/// `VIP_KEEPER_GRACE` (24 h): `minPayout()` when `pot >= VIP_KEEPER_FLOOR × minPayout()`,
/// else 0.
pub fn keeper_reward(family: &Family, prices: &Prices, pot: &BigUint) -> BigUint {
    let min = prices.min_payout(&family.constants);
    if *pot >= &min * family.vip.keeper_floor {
        min
    } else {
        BigUint::ZERO
    }
}

/// Gas, keeper, and storage reserve locked alongside `escrow` in `BuyVip`
/// (`escrowReserve()` in `vip-pass.tolk`). Returns 0 when `escrow == 0`.
pub fn escrow_reserve(
    family: &Family,
    prices: &Prices,
    escrow: &BigUint,
    has_key: bool,
) -> BigUint {
    if *escrow == BigUint::ZERO {
        return BigUint::ZERO;
    }
    let mut reserve = distribute_exec_fees(family, prices)
        + distribute_import_fees(family, prices)
        + keeper_reward(family, prices, escrow)
        + vip_rent(family, prices);
    if has_key {
        reserve += update_plan_fees(family, prices) * family.vip.max_updates;
    }
    reserve
}

/// The least value of a `BuyVip` of `amount` with `treasury_bps` and optional
/// `vip_key` (`has_key`) (408 below it): `amount + buyVipFees() + escrowReserve() + due`
/// (`due` is [`due_at`]; 0 for an undeployed pass). Unused reserve returns to
/// `wallet` via `Excess` on `Distribute` (or immediately when `escrow == 0`).
pub fn buy_vip_value(
    family: &Family,
    prices: &Prices,
    amount: &BigUint,
    treasury_bps: u16,
    has_key: bool,
    due: &BigUint,
) -> BigUint {
    let bps = treasury_bps.min(10_000);
    let treasury_part = amount * u32::from(bps) / 10_000u32;
    let escrow = amount - &treasury_part;
    amount
        + buy_vip_fees(family, prices)
        + escrow_reserve(family, prices, &escrow, has_key)
        + due
}

/// `queryValue(slot)`: what UsdRate sends with a request to the source of
/// `slot` (0 DeDust, 1 STON.fi, 2 TONCO), twice what it demands
/// (`poolDemand`) and the gas of `spareGas`; the rest comes back with the
/// answer.
pub fn query_value(family: &Family, prices: &Prices, slot: usize) -> BigUint {
    let rate = &family.usd_rate;
    prices.budget(&rate.source_budgets[slot]) * 2u8 + prices.gas_fee(rate.spare_gas)
}

/// `rateFees()`: what a `Quote` leaves on UsdRate — the three requests and
/// the gas and forwarding of UsdRate. A `Quote` carries the payment with its
/// budget, this, once more its own forwarding and the rent UsdRate owes (408
/// below it; [`quote_fees`]).
pub fn rate_fees(family: &Family, prices: &Prices) -> BigUint {
    (0..3)
        .map(|slot| query_value(family, prices, slot))
        .sum::<BigUint>()
        + prices.budget(&family.usd_rate.rate_budget)
}

/// What a `Quote` ([`crate::usd_rate::quote`]) carries on top of the value
/// its target takes: [`rate_fees`], the forwarding of the Quote once more,
/// which UsdRate keeps back (`originalForwardFee`), and `due`, the rent
/// UsdRate owes ([`due_at`] of its proven read; normally 0), which it keeps
/// too. The forwarding counts the root of `quote` and every distinct cell
/// below it, so it is never short; the rest comes back with the change.
/// UsdRate refuses (408) a `Quote` whose body is larger than the longest
/// honest one (`usdRate.quote`) by its own size, as `calculateSize` counts
/// it — more distinct cells or more bits, never traded for each other — so
/// such a Quote is not built.
pub fn quote_fees(
    family: &Family,
    prices: &Prices,
    quote: &ArcCell,
    due: &BigUint,
) -> Result<BigUint> {
    let body = quote
        .references()
        .first()
        .context("В сообщении к курсу сети нет тела.")?;
    let (bits, cells) = distinct_size(body);
    let longest = &family.usd_rate.quote;
    ensure!(
        cells <= longest.cells && bits <= longest.bits,
        "Сообщение к курсу сети длиннее, чем он принимает."
    );
    let (bits, cells) = distinct_size(quote);
    Ok(rate_fees(family, prices)
        + BigUint::from(prices.lump_price)
        + prices.forward_fee(bits, cells)
        + due)
}

/// The bits and the distinct cells of the tree under `root`, `root` included:
/// equal cells (by hash) once, as `calculateSize` of TVM counts them.
fn distinct_size(root: &ArcCell) -> (u64, u64) {
    let mut seen = std::collections::HashSet::new();
    let (mut bits, mut cells) = (0u64, 0u64);
    let mut stack = vec![root];
    while let Some(cell) = stack.pop() {
        if seen.insert(cell.cell_hash()) {
            bits += cell.bit_len() as u64;
            cells += 1;
            stack.extend(cell.references());
        }
    }
    (bits, cells)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tonlib_core::cell::CellBuilder;

    fn cell(f: impl FnOnce(&mut CellBuilder)) -> ArcCell {
        let mut b = CellBuilder::new();
        f(&mut b);
        Arc::new(b.build().unwrap())
    }

    /// `StoragePrices` of basechain: `bit` and `cell` from `since`.
    fn storage_entry(b: &mut CellBuilder, (since, bit, cell): (u32, u64, u64)) {
        b.store_u8(8, 0xcc).unwrap();
        b.store_u32(32, since).unwrap();
        for v in [bit, cell, 1000, 500_000] {
            b.store_u64(64, v).unwrap();
        }
    }

    /// Parameter 18 with the entries 0 and 1: one fork below a label of 31
    /// zero bits (`hml_same`), an empty label (`hml_short`) above each leaf.
    fn param_18(first: (u32, u64, u64), second: (u32, u64, u64)) -> ArcCell {
        let leaf = |entry| {
            cell(|b| {
                b.store_bit(false).unwrap().store_bit(false).unwrap();
                storage_entry(b, entry);
            })
        };
        let (zero, one) = (leaf(first), leaf(second));
        cell(|b| {
            b.store_bit(true).unwrap().store_bit(true).unwrap();
            b.store_bit(false).unwrap().store_u8(6, 31).unwrap();
            b.store_reference(&zero).unwrap();
            b.store_reference(&one).unwrap();
        })
    }

    fn sample_prices() -> Prices {
        Prices {
            flat_gas_limit: 100,
            flat_gas_price: 6667,
            gas_price: 4_369_067,
            lump_price: 66_667,
            bit_price: 4_369_067,
            cell_price: 436_906_667,
            bit_price_ps: 0,
            cell_price_ps: 135,
            storage: Vec::new(),
        }
    }

    #[test]
    fn prices_are_read_from_the_config_cells() {
        let gas = cell(|b| {
            b.store_u8(8, 0xd1).unwrap();
            b.store_u64(64, 100).unwrap();
            b.store_u64(64, 6667).unwrap();
            b.store_u8(8, 0xde).unwrap();
            for v in [
                4_369_067u64,
                1_000_000,
                35_000_000,
                10_000,
                10_000_000,
                1 << 36,
                1 << 37,
            ] {
                b.store_u64(64, v).unwrap();
            }
        });
        let msg = cell(|b| {
            b.store_u8(8, 0xea).unwrap();
            for v in [66_667u64, 4_369_067, 436_906_667] {
                b.store_u64(64, v).unwrap();
            }
            b.store_u32(32, 98304).unwrap();
            b.store_u16(16, 21845).unwrap();
            b.store_u16(16, 21845).unwrap();
        });
        let storage = param_18((0, 1, 500), (1_777_500_000, 0, 135));
        let params = BTreeMap::from([(18, storage), (21, gas), (25, msg.clone())]);
        let prices = Prices::from_config(&params, 1_900_000_000).unwrap();
        let entries = vec![(0, 1, 500), (1_777_500_000, 0, 135)];
        assert_eq!(
            prices,
            Prices {
                storage: entries,
                ..sample_prices()
            }
        );
        // Before the second entry the first one is in force.
        let earlier = Prices::from_config(&params, 1_777_499_999).unwrap();
        assert_eq!((earlier.bit_price_ps, earlier.cell_price_ps), (1, 500));
        for n in [18, 21] {
            let mut missing = params.clone();
            missing.remove(&n);
            let e = Prices::from_config(&missing, 1_900_000_000).unwrap_err();
            // Without parameter 18 the network names no rent: said as such.
            assert_eq!(NoStoragePrices::is(&e), n == 18, "{n}");
        }
        // No entry in force yet.
        let later = BTreeMap::from([(18, param_18((10, 1, 500), (20, 0, 135)))]);
        let mut early = params.clone();
        early.extend(later);
        let e = Prices::from_config(&early, 9).unwrap_err();
        assert!(NoStoragePrices::is(&e));
        // So it stays through the read that failed.
        let read = anyhow::Error::new(crate::lite::pool::ReadError::Failed(e));
        assert!(NoStoragePrices::is(&read));
        assert_eq!(
            NoStoragePrices.to_string(),
            "Сеть TON не назвала цены хранения: повторите позже."
        );
        let mut unknown = params;
        unknown.insert(21, msg);
        let e = Prices::from_config(&unknown, 1_900_000_000).unwrap_err();
        assert!(e.is::<Unsupported>(), "a new layout is a new format: {e:#}");
    }

    /// `calculateStorageFee` rounds up; the rent ahead of each state is that
    /// of its size in the description for `RENT_YEARS`.
    #[test]
    fn the_rent_ahead_is_the_storage_fee_of_the_largest_state() {
        let family = Family::embedded(crate::lite::config::Network::Testnet);
        let prices = sample_prices();
        let one = Size { bits: 0, cells: 1 };
        assert_eq!(prices.storage_fee(65_536, &one), BigUint::from(135u32));
        assert_eq!(prices.storage_fee(1, &one), BigUint::from(1u32));
        assert_eq!(prices.storage_fee(0, &one), BigUint::ZERO);
        let rent = &family.rent;
        assert_eq!(rent.seconds, 365 * 86_400);
        for state in [&rent.store_root, &rent.record, &rent.board] {
            assert_eq!(
                rent_ahead(family, &prices, state),
                prices.storage_fee(rent.seconds, state)
            );
        }
    }

    /// A Purchase carries the rent ahead of a record on top of what the
    /// record takes; a Register what the record keeps, its budget and the
    /// rent ahead of StoreRoot; a BuyVip the escrow reserve and debt of VipPass.
    #[test]
    fn the_values_carry_the_rent_ahead() {
        let family = Family::embedded(crate::lite::config::Network::Testnet);
        let prices = sample_prices();
        let record = rent_ahead(family, &prices, &family.rent.record);
        let root = rent_ahead(family, &prices, &family.rent.store_root);
        let amount = BigUint::from(100_000_000u32);
        let v = PurchaseValue::new(family, &prices, &amount, &BigUint::ZERO);
        assert_eq!(v.least(), &amount + prices.budget(&family.budgets.purchase));
        assert_eq!(v.margin(), prices.budget(&family.budgets.purchase) + &record);
        assert_eq!(v.total(), v.least() + &record);
        // In testnet the keep of a record is above the deposit (0.005 GRAM).
        assert!(record > family.register_deposit);
        assert_eq!(record_keeps(family, &prices), record);
        assert_eq!(
            register_value(family, &prices, &BigUint::ZERO),
            &record + prices.budget(&family.budgets.register) + &root
        );
        // What StoreRoot owes comes on top.
        let owed = BigUint::from(777u32);
        assert_eq!(
            register_value(family, &prices, &owed),
            register_value(family, &prices, &BigUint::ZERO) + &owed
        );
        let due = BigUint::from(1234u32);
        let escrow = &amount - (&amount * 5_000u32 / 10_000u32);
        assert_eq!(
            buy_vip_value(family, &prices, &amount, 5_000, true, &due),
            &amount
                + buy_vip_fees(family, &prices)
                + escrow_reserve(family, &prices, &escrow, true)
                + &due
        );
        // 100 % to Treasury -> zero escrow -> zero escrow reserve.
        assert_eq!(
            buy_vip_value(family, &prices, &amount, 10_000, false, &due),
            &amount + buy_vip_fees(family, &prices) + &due
        );
    }

    /// The debt of an account: what it owes and its rent since it was last
    /// paid, a day ahead of the read.
    #[test]
    fn the_debt_grows_until_the_message_lands() {
        let prices = sample_prices();
        let storage = Storage {
            cells: 20,
            bits: 5_000,
            last_paid: 1_000,
            due: 7,
        };
        let size = Size {
            bits: 5_000,
            cells: 20,
        };
        let want = 7u32 + prices.storage_fee(u64::from(2_000 + DUE_AHEAD - 1_000), &size);
        assert_eq!(due_at(&prices, &storage, 2_000), want);
        // A read older than the last payment still counts the day ahead.
        let at_payment = prices.storage_fee(u64::from(DUE_AHEAD - 10), &size) + 7u32;
        assert_eq!(due_at(&prices, &storage, 990), at_payment);
        assert_eq!(due_at(&prices, &Storage::default(), 0), BigUint::ZERO);
    }

    /// A record with a rent debt: the `Purchase` carries the amount, the
    /// purchase budget, the rent ahead and the debt (§3.9); what is not owed
    /// comes back.
    #[test]
    fn a_purchase_of_a_record_in_debt_carries_its_debt() {
        let family = Family::embedded(crate::lite::config::Network::Testnet);
        let prices = sample_prices();
        let record = Storage {
            cells: 72,
            bits: 37_265,
            last_paid: 1_000,
            due: 5_000_000,
        };
        let due = due_at(&prices, &record, 1_000 + 30 * 86_400);
        assert!(due > BigUint::from(record.due));
        let amount = BigUint::from(100_000_000u32);
        let v = PurchaseValue::new(family, &prices, &amount, &due);
        let fees = prices.budget(&family.budgets.purchase);
        let ahead = rent_ahead(family, &prices, &family.rent.record);
        assert!(v.total() >= &amount + &fees + &ahead + &due);
        assert_eq!(v.margin(), fees + ahead + due);
    }

    /// Rent prices that changed since the account was last paid: the span is
    /// counted at the dearest entry in force in it — dearer before the read
    /// or after it, within the day ahead; an entry over before the last
    /// payment does not count.
    #[test]
    fn the_debt_takes_the_dearest_prices_since_the_last_payment() {
        let size = Size {
            bits: 1_000,
            cells: 10,
        };
        let storage = Storage {
            cells: 10,
            bits: 1_000,
            last_paid: 1_000,
            due: 0,
        };
        let at = 100_000;
        let seconds = u64::from(at + DUE_AHEAD - 1_000);
        let with = |entries: Vec<(u32, u64, u64)>| {
            let (bit_price_ps, cell_price_ps) = in_force(&entries, at).unwrap();
            let prices = Prices {
                bit_price_ps,
                cell_price_ps,
                storage: entries,
                ..sample_prices()
            };
            due_at(&prices, &storage, at)
        };
        // Dearer when the account was last paid, cheaper at the read.
        let dear = rent((5, 900), seconds, &size);
        assert_eq!(with(vec![(0, 5, 900), (50_000, 0, 135)]), dear);
        // Dearer from a time between the payment and the read.
        assert_eq!(
            with(vec![(0, 0, 135), (2_000, 5, 900), (60_000, 0, 135)]),
            dear
        );
        // Dearer from within the day ahead.
        assert_eq!(with(vec![(0, 0, 135), (at + 3_600, 5, 900)]), dear);
        // Dearer only before the last payment, or after the day ahead.
        let cheap = rent((0, 135), seconds, &size);
        assert_eq!(with(vec![(0, 5, 900), (900, 0, 135)]), cheap);
        assert_eq!(with(vec![(0, 0, 135), (at + DUE_AHEAD + 1, 5, 900)]), cheap);
    }

    /// The Quote pays its own forwarding once more: lump price and every bit
    /// and cell, the root and each reference below it.
    #[test]
    fn a_quote_pays_rate_fees_and_its_whole_forwarding() {
        let family = Family::embedded(crate::lite::config::Network::Testnet);
        let prices = sample_prices();
        let leaf = cell(|b| {
            b.store_u32(32, 7).unwrap();
        });
        let body = cell(|b| {
            b.store_u64(64, 1).unwrap();
            b.store_reference(&leaf).unwrap();
        });
        let quote = crate::usd_rate::quote(&family.usd_rate.address, &body).unwrap();
        let bits = (quote.bit_len() + 64 + 32) as u64;
        let want = rate_fees(family, &prices)
            + BigUint::from(prices.lump_price)
            + prices.forward_fee(bits, 3);
        assert_eq!(quote_fees(family, &prices, &quote, &BigUint::ZERO).unwrap(), want);
        // The rent UsdRate owes comes on top.
        let due = BigUint::from(4321u32);
        assert_eq!(quote_fees(family, &prices, &quote, &due).unwrap(), want + &due);
    }

    /// A Quote whose body is larger than the longest honest one is not
    /// built: UsdRate would refuse it (408). The bound is the size of the
    /// body itself — its distinct cells and their bits, without the cell of
    /// the Quote — not the price of its forwarding: one cell or one bit more
    /// is refused, so are many near-empty cells whose forwarding is cheaper,
    /// and a cell referenced twice counts once.
    #[test]
    fn a_quote_body_larger_than_the_longest_honest_one_is_not_built() {
        let family = Family::embedded(crate::lite::config::Network::Testnet);
        let prices = sample_prices();
        let longest = &family.usd_rate.quote;
        // `k` distinct cells, each referencing the one before, with `bits`
        // spread over them (`chain` of `contracts/tests/usd-rate.test.mjs`).
        let chain = |k: u64, bits: u64| {
            let mut left = bits;
            let mut below: Option<ArcCell> = None;
            for _ in 0..k {
                let n = left.min(1023);
                left -= n;
                let under = below.take();
                below = Some(cell(|b| {
                    for j in 0..n {
                        b.store_bit(j % 2 == 1).unwrap();
                    }
                    if let Some(under) = &under {
                        b.store_reference(under).unwrap();
                    }
                }));
            }
            assert_eq!(left, 0, "the bits fit the cells");
            below.unwrap()
        };
        let fees = |body: &ArcCell| {
            let quote = crate::usd_rate::quote(&family.usd_rate.address, body).unwrap();
            quote_fees(family, &prices, &quote, &BigUint::ZERO)
        };
        assert!(fees(&chain(longest.cells, longest.bits)).is_ok());
        assert!(fees(&chain(longest.cells + 1, longest.bits)).is_err());
        assert!(fees(&chain(longest.cells, longest.bits + 1)).is_err());
        assert!(fees(&chain(longest.cells + 1, 0)).is_err());
        // The same cell twice under one root: distinct cells are those of the
        // longest honest body, all references are more.
        let shared = chain(longest.cells - 1, longest.bits);
        let twice = cell(|b| {
            b.store_reference(&shared).unwrap();
            b.store_reference(&shared).unwrap();
        });
        assert!(fees(&twice).is_ok());
    }
}
