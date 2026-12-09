//! The launcher's mirror of the contract family `dodged-open-1`
//! (`docs/open-protocol-v1.md` §3): the family description of each network,
//! address formulas (`address`), message bodies (`body`), storage parsers and
//! the effective price (`read`), the split shown in the payment window
//! (`split`), developer invoices (`invoice`), the value of a payment priced
//! by the network configuration (`fees`), the VIP of a player (`vip`), the
//! rate of prices in dollars (`usd_rate`) and the Board beside the family
//! (`board`).
//!
//! Nothing here is a copy of the contracts: the codes, the StoreRoot address
//! and the constants come from `spec/families/dodged-open-1/<network>.json`,
//! the opcodes from `spec/registry.json` (both `include_str!`, written by
//! `contracts/scripts/export-family.mjs`). `tests/parity.rs` checks every
//! formula against `spec/vectors/ton/`.
//!
//! Only reading, address math and message bodies live here; signing stays in
//! the wallet. The proof-checked liteserver reads are `lite` (L1) and
//! `providers` on top of it.

use std::collections::HashSet;
use std::sync::{Arc, OnceLock};

use anyhow::{anyhow, ensure, Context, Result};
use num_bigint::BigUint;
use serde::Deserialize;
use tonlib_core::cell::{ArcCell, BagOfCells, CellBuilder};
use tonlib_core::TonAddress;

pub mod address;
pub mod board;
pub mod body;
pub mod fees;
pub mod invoice;
pub mod lite;
pub mod providers;
pub mod read;
pub mod split;
pub mod usd_rate;
pub mod vip;

use lite::config::Network;

/// Receipt key of the game license (§3.10): `Receipt(sale, wallet, 0)`.
/// Invoice payments use the invoice item or [`address::repeatable_key`].
pub const ACCESS_KEY: u64 = 0;

/// The four core contract codes of the family.
#[derive(Clone)]
pub struct Codes {
    pub store_root: ArcCell,
    pub treasury: ArcCell,
    pub game_sale: ArcCell,
    pub receipt: ArcCell,
}

/// Constants of §3.9 the client needs, from the family description.
#[derive(Clone, Debug)]
pub struct Constants {
    pub network_bps: u32,
    /// The curators' pool of one payment: `⌊N / CURATOR_PARTS⌋` (7.5 %).
    pub curator_parts: u32,
    /// The most curator lines of one payment.
    pub max_curators: usize,
    /// A full curator weight: alone it takes the whole pool.
    pub curator_unit: u64,
    /// The most lines of a download report.
    pub max_seeders: usize,
    /// Seconds from a `SetPrice` to its price (§3.7).
    pub terms_delay: u32,
    /// The smallest payout to a curator or a seeder, in prices of forwarding
    /// one message ([`fees::Prices::min_payout`]).
    pub min_payout_forwards: u64,
}

/// One network's family description (§2): the client recognises only this
/// StoreRoot. When the file is loaded the Treasury address is computed from
/// its code and owner, and the StoreRoot address from the codes, `network`,
/// the Treasury and the register deposit.
pub struct Family {
    pub network: Network,
    /// `network: int32` of the StoreRoot initial data: [`Network::id`].
    pub network_id: i32,
    pub store_root: TonAddress,
    /// Receives the VIP fee and Board proposal fees (§3.11); StoreRoot names it.
    pub treasury: TonAddress,
    /// True while the embedded description still uses a provisional Treasury
    /// owner (`mainnet.json` until the owner names the real Treasury address).
    pub treasury_owner_provisional: bool,
    /// What `Register` leaves on a new record to pay its rent (§3.4): data of
    /// this network's StoreRoot, not a constant of the code.
    pub register_deposit: BigUint,
    /// Standalone companion `VipPass` contract (§3.13), decoupled from StoreRoot.
    pub vip: vip::VipCompanion,
    /// The UsdRate whose `Priced` the records and the Board take (§3.14): a
    /// client names it in `Register` and `SetPrice`, the Board in its data.
    pub usd_rate: usd_rate::UsdRate,
    /// The Board beside the family: places of records with their DHT nodes.
    pub board: board::Board,
    pub codes: Codes,
    pub constants: Constants,
    /// Gas budgets of §3.9 in units; [`fees::Prices`] prices them.
    pub budgets: fees::Budgets,
    /// The reserve rule (§3.9): the largest states whose rent StoreRoot, a
    /// record and the Board keep ahead ([`fees::rent_ahead`]).
    pub rent: fees::Rent,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FamilyFile {
    family: String,
    network: String,
    treasury: String,
    treasury_owner: String,
    #[serde(default)]
    treasury_owner_provisional: bool,
    store_root: String,
    register_deposit: String,
    vip: vip::FileVip,
    usd_rate: usd_rate::FileUsdRate,
    board: board::FileBoard,
    codes: FileCodes,
    constants: FileConstants,
    budgets: FileBudgets,
    rent: fees::FileRent,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileBudgets {
    purchase: fees::Budget,
    register: fees::Budget,
    vote: fees::Budget,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct FileCodes {
    store_root: FileCode,
    treasury: FileCode,
    game_sale: FileCode,
    receipt: FileCode,
}

#[derive(Deserialize)]
pub(crate) struct FileCode {
    hash: String,
    depth: u16,
    boc: String,
}

#[derive(Deserialize)]
#[allow(non_snake_case)]
struct FileConstants {
    NETWORK_BPS: u32,
    CURATOR_PARTS: u32,
    MAX_CURATORS: usize,
    CURATOR_UNIT: u64,
    MAX_SEEDERS: usize,
    TERMS_DELAY: u32,
    MIN_PAYOUT_FORWARDS: u64,
}

impl FileCode {
    pub(crate) fn cell(&self, name: &str) -> Result<ArcCell> {
        let cell = cell_from_b64(&self.boc).with_context(|| format!("code {name}"))?;
        ensure!(
            hex::encode(cell.cell_hash().as_slice()) == self.hash
                && cell.get_depth(0) == self.depth,
            "code {name} does not match its hash"
        );
        Ok(cell)
    }
}

impl Family {
    /// The description embedded in the build (`spec/families/dodged-open-1/`).
    pub fn embedded(network: Network) -> &'static Family {
        static MAINNET: OnceLock<Family> = OnceLock::new();
        static TESTNET: OnceLock<Family> = OnceLock::new();
        let (cell, json) = match network {
            Network::Mainnet => (
                &MAINNET,
                include_str!("../../../../spec/families/dodged-open-1/mainnet.json"),
            ),
            Network::Testnet => (
                &TESTNET,
                include_str!("../../../../spec/families/dodged-open-1/testnet.json"),
            ),
        };
        cell.get_or_init(|| Family::from_json(network, json).expect("embedded family description"))
    }

    /// Refuses a mainnet family description whose `treasuryOwner` is still
    /// marked provisional (`treasuryOwnerProvisional: true`).
    pub fn ensure_production_ready(&self) -> Result<()> {
        ensure!(
            self.network != Network::Mainnet || !self.treasury_owner_provisional,
            "mainnet family still has a provisional treasury owner"
        );
        Ok(())
    }

    /// A family description file of `network`, checked: the codes match their
    /// hashes, the Treasury address follows from its code and owner, the
    /// UsdRate from its code and three sources (a testnet mock from its code
    /// and data), the Board from its code, the Treasury
    /// and its prices (which name that UsdRate), and the StoreRoot address
    /// from the codes, the network, the Treasury and the register deposit.
    /// `networkId` of the file is not read: the StoreRoot of
    /// another network does not follow from [`Network::id`].
    pub fn from_json(network: Network, json: &str) -> Result<Family> {
        let f: FamilyFile = serde_json::from_str(json).context("family description")?;
        ensure!(f.family == "dodged-open-1", "unknown family {}", f.family);
        ensure!(
            f.network == network.name(),
            "description of {} is not for {}",
            f.network,
            network.name()
        );
        let codes = Codes {
            store_root: f.codes.store_root.cell("StoreRoot")?,
            treasury: f.codes.treasury.cell("Treasury")?,
            game_sale: f.codes.game_sale.cell("GameSale")?,
            receipt: f.codes.receipt.cell("Receipt")?,
        };
        let c = f.constants;
        let b = f.budgets;
        let treasury = parse_address(&f.treasury)?;
        let usd_rate = f.usd_rate.usd_rate(network)?;
        let family = Family {
            network,
            network_id: network.id(),
            store_root: parse_address(&f.store_root)?,
            treasury_owner_provisional: f.treasury_owner_provisional,
            register_deposit: f.register_deposit.parse().context("registerDeposit")?,
            vip: f.vip.vip()?,
            board: f.board.board(&treasury, &usd_rate.address)?,
            usd_rate,
            treasury,
            codes,
            constants: Constants {
                network_bps: c.NETWORK_BPS,
                curator_parts: c.CURATOR_PARTS,
                max_curators: c.MAX_CURATORS,
                curator_unit: c.CURATOR_UNIT,
                max_seeders: c.MAX_SEEDERS,
                terms_delay: c.TERMS_DELAY,
                min_payout_forwards: c.MIN_PAYOUT_FORWARDS,
            },
            budgets: fees::Budgets {
                purchase: b.purchase,
                register: b.register,
                vote: b.vote,
            },
            rent: f.rent.rent()?,
        };
        let owner = parse_address(&f.treasury_owner)?;
        ensure!(
            address::treasury(&family.codes, &owner)? == family.treasury,
            "treasury of the description does not follow from its code and owner"
        );
        ensure!(
            family.computed_store_root()? == family.store_root,
            "storeRoot of the description does not follow from its codes, treasury and deposit"
        );
        Ok(family)
    }
}

/// User-friendly base64url (`kQ…`/`EQ…`) or raw `0:hex`.
pub fn parse_address(s: &str) -> Result<TonAddress> {
    TonAddress::from_base64_url(s)
        .or_else(|_| TonAddress::from_hex_str(s))
        .map_err(|e| anyhow!("bad TON address {s:?}: {e}"))
}

/// A single-root BoC in base64 (code, data, a message body).
pub fn cell_from_b64(b64: &str) -> Result<ArcCell> {
    BagOfCells::parse_base64(b64)
        .context("parse BoC")?
        .single_root()
        .context("BoC must have a single root")
}

/// The longest BoC [`untrusted_cell`] reads, in bytes; an invoice with its
/// title is a few hundred. Depth, which the stack needs, is limited for every
/// BoC in `check_boc`.
const MAX_UNTRUSTED_BOC: usize = 4096;

/// The single-root BoC of an untrusted source (an invoice a game sends to
/// `pay_invoice`): parsed with the checks of L1, so a malformed BoC is an
/// error and not a panic; exotic cells are refused.
pub fn untrusted_cell(boc: &[u8]) -> Result<ArcCell> {
    ensure!(boc.len() <= MAX_UNTRUSTED_BOC, "BoC too long");
    let root = lite::proof::parse_boc(boc)?
        .single_root()
        .context("BoC must have a single root")?;
    // A BoC is a DAG: a cell reached by many paths is checked once (65 cells
    // that each name the next one twice are 2^65 paths), and the stack is
    // explicit, so a long chain does not grow the thread's.
    let mut seen = HashSet::new();
    let mut stack = vec![&root];
    while let Some(cell) = stack.pop() {
        if seen.insert(Arc::as_ptr(cell)) {
            ensure!(!cell.is_exotic(), "exotic cell");
            stack.extend(cell.references());
        }
    }
    Ok(root)
}

/// A cell as a BoC (what liteservers and wallets take).
pub fn to_boc(cell: &ArcCell) -> Result<Vec<u8>> {
    BagOfCells::from_root((**cell).clone())
        .serialize(true)
        .map_err(|e| anyhow!("serialize BoC: {e}"))
}

/// The external message that carries `body` to the account `dest`, as the BoC
/// a liteserver takes: `ext_in_msg_info` without a source and an import fee,
/// no StateInit, the body by reference. No wallet signs it: the account
/// itself decides whether to accept it (`Flush` on `UsdRate`, `SetNodes` on `Board`).
pub fn external(dest: &TonAddress, body: &ArcCell) -> Result<Vec<u8>> {
    let message = build(|b| {
        b.store_u8(4, 0b1000)?; // ext_in, src addr_none
        b.store_address(dest)?;
        b.store_coins(&BigUint::ZERO)?; // import_fee
        b.store_bit(false)?; // no StateInit
        b.store_bit(true)?;
        b.store_reference(body)?;
        Ok(())
    })?;
    to_boc(&message)
}

/// A fresh `queryId` for a payment message, random from the OS generator: two
/// payments of a repeatable invoice get two receipts (`hash{item, queryId}`).
pub fn new_query_id() -> u64 {
    let mut id = [0u8; 8];
    getrandom::getrandom(&mut id).expect("OS randomness");
    u64::from_le_bytes(id)
}

fn build<F: FnOnce(&mut CellBuilder) -> Result<()>>(f: F) -> Result<ArcCell> {
    let mut b = CellBuilder::new();
    f(&mut b)?;
    Ok(Arc::new(b.build()?))
}

/// The 256-bit account id of a chain-0 address: how `Keys`, `Refs` and `Sale`
/// store addresses (§3.1, §3.3).
fn account_id(address: &TonAddress) -> Result<[u8; 32]> {
    ensure!(
        address.workchain == 0,
        "address {address} is not in chain 0"
    );
    Ok(address.hash_part.as_slice().try_into()?)
}

/// A chain-0 address from its 256-bit account id.
pub fn chain0(id: [u8; 32]) -> TonAddress {
    TonAddress::new(0, tonlib_core::TonHash::from(id))
}

/// Big-endian 256-bit representation of `value` (`None` if it exceeds 256 bits).
pub fn u256_bytes(value: &BigUint) -> Option<[u8; 32]> {
    let bytes = value.to_bytes_be();
    if bytes.len() > 32 {
        return None;
    }
    let mut out = [0u8; 32];
    out[32 - bytes.len()..].copy_from_slice(&bytes);
    Some(out)
}

/// Every bit and reference of a cell was read: a layout mismatch is an error,
/// not a silently ignored tail.
fn end(p: &mut tonlib_core::cell::CellParser, what: &str) -> Result<()> {
    ensure!(
        p.remaining_bits() == 0 && p.remaining_refs() == 0,
        "{what}: unexpected data after the last field"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The BoC of `len` cells above `leaf`, each naming the one below it
    /// `refs` times.
    fn chain(leaf: ArcCell, len: usize, refs: usize) -> Vec<u8> {
        let mut cell = leaf;
        for _ in 0..len {
            cell = build(|b| {
                for _ in 0..refs {
                    b.store_reference(&cell)?;
                }
                Ok(())
            })
            .unwrap();
        }
        to_boc(&cell).unwrap()
    }

    fn ordinary() -> ArcCell {
        build(|_| Ok(())).unwrap()
    }

    /// A library cell: exotic, type 2 and a 256-bit hash.
    fn exotic() -> ArcCell {
        build(|b| {
            b.set_cell_is_exotic(true);
            b.store_u8(8, 2)?.store_slice(&[0; 32])?;
            Ok(())
        })
        .unwrap()
    }

    /// 65 cells, each naming the next one twice: 2^65 paths from the root.
    #[test]
    fn shared_references_of_an_untrusted_boc_are_walked_once() {
        let boc = chain(ordinary(), 64, 2);
        let started = std::time::Instant::now();
        untrusted_cell(&boc).unwrap();
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
    }

    #[test]
    fn an_exotic_cell_anywhere_in_an_untrusted_boc_is_refused() {
        let refused = |boc: Vec<u8>| untrusted_cell(&boc).unwrap_err().to_string() == "exotic cell";
        assert!(refused(to_boc(&exotic()).unwrap()));
        // Below shared references, where only the first path looks.
        assert!(refused(chain(exotic(), 64, 2)));
        // The second reference of a cell whose first one is ordinary.
        let (first, second) = (ordinary(), exotic());
        let root = build(|b| {
            b.store_reference(&first)?.store_reference(&second)?;
            Ok(())
        })
        .unwrap();
        assert!(refused(to_boc(&root).unwrap()));
    }

    /// A chain of `n` empty cells as the bytes of a BoC, written by hand:
    /// built from cells, a long one overflows the stack of the test itself.
    fn long_chain(n: u16) -> Vec<u8> {
        // Magic, 2-byte numbers, 3-byte offsets.
        let mut boc = vec![0xb5, 0xee, 0x9c, 0x72, 2, 3];
        boc.extend(n.to_be_bytes());
        boc.extend([0, 1, 0, 0]); // one root, no absent cells
        boc.extend(&(u32::from(n) * 4 - 2).to_be_bytes()[1..]);
        boc.extend([0, 0]); // the root is cell 0
        for next in 1..n {
            boc.extend([1, 0]); // one reference, no data
            boc.extend(next.to_be_bytes());
        }
        boc.extend([0, 0]);
        boc
    }

    #[test]
    fn a_long_chain_of_an_untrusted_boc_does_not_overflow_the_stack() {
        // The longest chain within the limit is read and freed.
        let longest = long_chain(1020);
        assert!(longest.len() + 4 > MAX_UNTRUSTED_BOC && longest.len() <= MAX_UNTRUSTED_BOC);
        untrusted_cell(&longest).unwrap();
        // What an SDK frame carries is refused before the parser builds it.
        assert!(untrusted_cell(&long_chain(16000)).is_err());
    }
}
