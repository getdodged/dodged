//! Bodies of the messages a client sends to the family (§3.3,
//! `contracts/src/messages.tolk`). Opcodes, the `Invoice` tag and the `what`
//! prefixes come from `spec/registry.json`; `tests/parity.rs` checks each
//! body against `spec/vectors/ton/messages.json` by cell hash.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use anyhow::Result;
use num_bigint::BigUint;
use serde::Deserialize;
use tonlib_core::cell::{ArcCell, CellBuilder};
use tonlib_core::TonAddress;

use crate::{account_id, build};

/// The codes this crate builds and reads.
pub struct Ops {
    pub register: u32,
    pub purchase: u32,
    pub publish: u32,
    pub set_price: u32,
    pub set_payout: u32,
    pub guard: u32,
    pub prove_receipt: u32,
    pub vote: u32,
    /// Standalone `VipPass` ([`crate::vip`], `tonVip`): `BuyVip`, external
    /// `UpdatePlan`, and permissionless `Distribute`.
    pub buy_vip: u32,
    pub update_plan: u32,
    pub distribute_vip: u32,
    /// `Share`, a payout to a wallet ([`crate::read::parse_share`]).
    pub share: u32,
    /// `Fee`, which the Treasury receives ([`crate::read::parse_fee`]).
    pub fee: u32,
    /// UsdRate ([`crate::usd_rate`], `tonUsdRate`): `Quote` to it, the
    /// external `Flush`, and `Priced` it sends on.
    pub quote: u32,
    pub flush: u32,
    pub priced: u32,
    /// `Propose` to the Board ([`crate::board::propose`], `tonBoard`) and
    /// the external `SetNodes` ([`crate::board::set_nodes`]).
    pub propose: u32,
    pub set_nodes: u32,
    /// Tag of the signed `Invoice` cell.
    pub invoice: u32,
    /// 2-bit prefixes of `Purchase.what`.
    pub access: u8,
    pub by_invoice: u8,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Registry {
    ton: TonRegistry,
    ton_usd_rate: OpcodesOnly,
    ton_vip: OpcodesOnly,
    ton_board: OpcodesOnly,
}

#[derive(Deserialize)]
struct OpcodesOnly {
    opcodes: BTreeMap<String, Opcode>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TonRegistry {
    opcodes: BTreeMap<String, Opcode>,
    tags: BTreeMap<String, String>,
    what_prefixes: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct Opcode {
    op: String,
}

/// The opcodes of `spec/registry.json` (`ton`, `tonUsdRate`, `tonVip`, `tonBoard`).
pub fn ops() -> &'static Ops {
    static OPS: OnceLock<Ops> = OnceLock::new();
    OPS.get_or_init(|| {
        let r: Registry = serde_json::from_str(include_str!("../../../../spec/registry.json"))
            .expect("embedded spec/registry.json");
        let hex32 = |s: &str| {
            u32::from_str_radix(s.strip_prefix("0x").expect("0x code"), 16).expect("hex code")
        };
        let op = |name: &str| hex32(&r.ton.opcodes[name].op);
        let what = |name: &str| {
            let bits = r.ton.what_prefixes[name]
                .strip_prefix("0b")
                .expect("0b prefix");
            u8::from_str_radix(bits, 2).expect("binary prefix")
        };
        Ops {
            register: op("Register"),
            purchase: op("Purchase"),
            publish: op("Publish"),
            set_price: op("SetPrice"),
            set_payout: op("SetPayout"),
            guard: op("Guard"),
            prove_receipt: op("ProveReceipt"),
            vote: op("Vote"),
            buy_vip: hex32(&r.ton_vip.opcodes["BuyVip"].op),
            update_plan: hex32(&r.ton_vip.opcodes["UpdatePlan"].op),
            distribute_vip: hex32(&r.ton_vip.opcodes["Distribute"].op),
            share: op("Share"),
            fee: op("Fee"),
            quote: hex32(&r.ton_usd_rate.opcodes["Quote"].op),
            flush: hex32(&r.ton_usd_rate.opcodes["Flush"].op),
            priced: op("Priced"),
            propose: hex32(&r.ton_board.opcodes["Propose"].op),
            set_nodes: hex32(&r.ton_board.opcodes["SetNodes"].op),
            invoice: hex32(&r.ton.tags["Invoice"]),
            access: what("Access"),
            by_invoice: what("ByInvoice"),
        }
    })
}

/// `Keys` of a record (§3.1): chain-0 addresses stored as account ids.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Keys {
    pub publisher: TonAddress,
    pub guardian: TonAddress,
    /// Receives the seller shares; only this address itself names the next
    /// one (`SetPayout`).
    pub seller_payout: TonAddress,
}

pub fn keys_cell(keys: &Keys) -> Result<ArcCell> {
    build(|b| {
        for a in [&keys.publisher, &keys.guardian, &keys.seller_payout] {
            b.store_slice(&account_id(a)?)?;
        }
        Ok(())
    })
}

pub(crate) fn header(b: &mut CellBuilder, op: u32, query_id: u64) -> Result<()> {
    b.store_u32(32, op)?;
    b.store_u64(64, query_id)?;
    Ok(())
}

fn store_maybe_id(b: &mut CellBuilder, a: Option<&TonAddress>) -> Result<()> {
    b.store_bit(a.is_some())?;
    if let Some(a) = a {
        b.store_slice(&account_id(a)?)?;
    }
    Ok(())
}

/// `Register { queryId, price, priceUsd, usdRate, invoiceKey, ^Keys }` to
/// StoreRoot: a new record; `invoiceKey` 0 turns invoices off. `price_usd`
/// (micro-USD₮) 0 is a price in GRAM only, else `price` is its fallback and
/// not 0 (407). `usd_rate` is part of the price: the record takes `Priced`
/// from it only; a client names the UsdRate of its family. Its value is
/// [`crate::fees::register_value`].
pub fn register(
    query_id: u64,
    price: &BigUint,
    price_usd: &BigUint,
    usd_rate: &TonAddress,
    invoice_key: &BigUint,
    keys: &Keys,
) -> Result<ArcCell> {
    let keys = keys_cell(keys)?;
    build(|b| {
        header(b, ops().register, query_id)?;
        b.store_coins(price)?;
        b.store_coins(price_usd)?;
        b.store_address(usd_rate)?;
        b.store_uint(256, invoice_key)?;
        b.store_reference(&keys)?;
        Ok(())
    })
}

/// A line of a list of `Refs` (§3.3): a wallet and its weight — the verified
/// bytes a seeder sent, or a curator's weight (at most `CURATOR_UNIT`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Delivery {
    pub seeder: TonAddress,
    pub size: u64,
}

/// `Refs { report?, curators? }` built by the buyer (§3.3). The client must
/// not put the payer or a contract of the family here (§3.5); GameSale
/// refuses a report of more than `MAX_SEEDERS` lines or a line of 0 bytes,
/// and more than `MAX_CURATORS` curators or a weight of 0 or above
/// `CURATOR_UNIT` (429).
#[derive(Clone, Debug, Default)]
pub struct Refs {
    pub report: Vec<Delivery>,
    /// The curators of this payment (role 4), `size` = weight.
    pub curators: Vec<Delivery>,
}

impl Refs {
    /// Nothing to send: `Purchase` then carries no `Refs`.
    pub fn is_empty(&self) -> bool {
        self.report.is_empty() && self.curators.is_empty()
    }
}

/// A list as the linked list `Delivery { seeder, size, next? }`, in its
/// order; `None` for an empty one.
pub fn report_cell(report: &[Delivery]) -> Result<Option<ArcCell>> {
    let mut next = None;
    for line in report.iter().rev() {
        next = Some(build(|b| {
            b.store_slice(&account_id(&line.seeder)?)?;
            b.store_u64(64, line.size)?;
            b.store_ref_cell_optional(next.as_ref())?;
            Ok(())
        })?);
    }
    Ok(next)
}

pub fn refs_cell(refs: &Refs) -> Result<ArcCell> {
    let report = report_cell(&refs.report)?;
    let curators = report_cell(&refs.curators)?;
    build(|b| {
        b.store_ref_cell_optional(report.as_ref())?;
        b.store_ref_cell_optional(curators.as_ref())?;
        Ok(())
    })
}

/// What a `Purchase` pays for.
pub enum What {
    /// The license (receipt key 0) at the effective price; GameSale refuses it
    /// when its price is above `expected_price` (409).
    Access { expected_price: BigUint },
    /// A developer-signed `Invoice` cell (§3.6).
    ByInvoice {
        signature: [u8; 64],
        invoice: ArcCell,
    },
}

/// `Purchase { queryId, what, ^Refs? }` to GameSale: the one payment message.
/// Empty `refs` are not sent.
pub fn purchase(query_id: u64, what: &What, refs: &Refs) -> Result<ArcCell> {
    let refs = (!refs.is_empty()).then(|| refs_cell(refs)).transpose()?;
    build(|b| {
        header(b, ops().purchase, query_id)?;
        match what {
            What::Access { expected_price } => {
                b.store_u8(2, ops().access)?;
                b.store_coins(expected_price)?;
            }
            What::ByInvoice { signature, invoice } => {
                b.store_u8(2, ops().by_invoice)?;
                b.store_slice(signature)?;
                b.store_reference(invoice)?;
            }
        }
        b.store_ref_cell_optional(refs.as_ref())?;
        Ok(())
    })
}

/// `Publish { queryId, manifestHash }` from the publisher: the new current release.
pub fn publish(query_id: u64, manifest_hash: &[u8; 32]) -> Result<ArcCell> {
    build(|b| {
        header(b, ops().publish, query_id)?;
        b.store_slice(manifest_hash)?;
        Ok(())
    })
}

/// `SetPrice { queryId, price, priceUsd, usdRate }` from the publisher:
/// applies `TERMS_DELAY` later, the UsdRate with it; the fields as in
/// [`register`].
pub fn set_price(
    query_id: u64,
    price: &BigUint,
    price_usd: &BigUint,
    usd_rate: &TonAddress,
) -> Result<ArcCell> {
    build(|b| {
        header(b, ops().set_price, query_id)?;
        b.store_coins(price)?;
        b.store_coins(price_usd)?;
        b.store_address(usd_rate)?;
        Ok(())
    })
}

/// `SetPayout { queryId, payout }` from the payout address of a record to the
/// record: the next payout address, in force at once, on a frozen record too.
/// The record refuses only itself as `payout` (427); the client must refuse
/// every other contract of the family, where the money would be locked.
pub fn set_payout(query_id: u64, payout: &TonAddress) -> Result<ArcCell> {
    build(|b| {
        header(b, ops().set_payout, query_id)?;
        b.store_slice(&account_id(payout)?)?;
        Ok(())
    })
}

/// The fields of `Guard`; every given field applies, all together (§3.8).
#[derive(Clone, Debug, Default)]
pub struct Guard {
    pub publisher: Option<TonAddress>,
    pub guardian: Option<TonAddress>,
    pub invoice_key: Option<BigUint>,
    pub frozen: Option<bool>,
    pub listed: Option<bool>,
}

/// `Guard { queryId, publisher?, guardian?, invoiceKey?, frozen?, listed? }` from the guardian.
pub fn guard(query_id: u64, g: &Guard) -> Result<ArcCell> {
    build(|b| {
        header(b, ops().guard, query_id)?;
        store_maybe_id(b, g.publisher.as_ref())?;
        store_maybe_id(b, g.guardian.as_ref())?;
        b.store_bit(g.invoice_key.is_some())?;
        if let Some(key) = &g.invoice_key {
            b.store_uint(256, key)?;
        }
        for flag in [g.frozen, g.listed] {
            b.store_bit(flag.is_some())?;
            if let Some(flag) = flag {
                b.store_bit(flag)?;
            }
        }
        Ok(())
    })
}

/// `Vote { queryId, like }` from the owner of a paid license to its Receipt:
/// its one like or dislike of the record (§3.7).
pub fn vote(query_id: u64, like: bool) -> Result<ArcCell> {
    build(|b| {
        header(b, ops().vote, query_id)?;
        b.store_bit(like)?;
        Ok(())
    })
}

/// `ProveReceipt { queryId }` to a Receipt: a paid one answers `ReceiptProof`.
pub fn prove_receipt(query_id: u64) -> Result<ArcCell> {
    build(|b| header(b, ops().prove_receipt, query_id))
}
