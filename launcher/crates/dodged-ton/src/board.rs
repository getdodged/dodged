//! The Board (`contracts/src/board.tolk`, protocol §3.12): a contract beside
//! the family with one paid list of places — records (curator lists and
//! launcher versions). A record's place is priced by the market
//! ([`Board::propose_price`]) in dollars with a fallback in GRAM
//! ([`BoardPrices`]) and paid only through the UsdRate
//! ([`crate::usd_rate::quote`]). Each place names a node key (`Propose`),
//! which writes up to `NODES_PER_PLACE` Mainline DHT addresses of the place
//! by the external `SetNodes` ([`set_nodes`]), with no wallet. Here are its
//! place in the family description (the `board` field), the parser of its
//! data, the bodies and the proven read.
//!
//! The Board checks nothing of what is written on it: a record need not be a
//! launcher and an address need not be a node. A reader gets untrusted
//! entries; all the proof says is that they stand on the Board of this
//! family at the proven block. Entries whose term has run out stay in the
//! data until their place is taken — their price is still needed — and
//! [`BoardState::live`] drops them.
//! `tests/board.rs` checks the parser and the bodies against
//! `spec/vectors/ton/board.json`.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use anyhow::{anyhow, ensure, Context, Result};
use num_bigint::BigUint;
use serde::Deserialize;
use tonlib_core::cell::dict::predefined_readers::key_reader_256bit;
use tonlib_core::cell::{ArcCell, CellParser, TonCellError};
use tonlib_core::{TonAddress, TonHash};

use crate::lite::pool::{Freshness, LiteTransport, ReadError, TonReader};
use crate::lite::proof::{AccountState, ProvenAccount};
use crate::providers::{shard_at, Verified};
use crate::usd_rate::usd_to_gram;
use crate::{build, end, parse_address, Family, FileCode};

/// `BoardPrices`, a cell of the Board's data: the least price of a place in
/// micro-USD₮ with its fallback in nanoGRAM, turned into GRAM by
/// [`crate::usd_rate::usd_to_gram`] at the rate of a payment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardPrices {
    /// The UsdRate whose `Priced` the Board takes.
    pub usd_rate: TonAddress,
    pub floor_usd: BigUint,
    pub floor_gram: BigUint,
}

impl BoardPrices {
    /// The least price of a place at `rate`, nanoGRAM; rate 0 is the fallback.
    pub fn floor(&self, rate: &BigUint) -> BigUint {
        usd_to_gram(&self.floor_usd, &self.floor_gram, rate)
    }

    /// The cell `{usdRate, floorUsd, floorGram}`.
    pub fn cell(&self) -> Result<ArcCell> {
        build(|b| {
            b.store_address(&self.usd_rate)?;
            b.store_coins(&self.floor_usd)?;
            b.store_coins(&self.floor_gram)?;
            Ok(())
        })
    }

    fn parse(cell: &ArcCell) -> Result<BoardPrices> {
        let mut p = cell.parser();
        let prices = BoardPrices {
            usd_rate: p.load_address().context("prices.usdRate")?,
            floor_usd: p.load_coins().context("prices.floorUsd")?,
            floor_gram: p.load_coins().context("prices.floorGram")?,
        };
        end(&mut p, "BoardPrices")?;
        Ok(prices)
    }
}

/// The Board of one network, from the family description. Its address is the
/// hash of its code and of its initial data — the Treasury and the prices —
/// so the description is checked when it is loaded.
#[derive(Clone)]
pub struct Board {
    pub address: TonAddress,
    pub code: ArcCell,
    pub prices: BoardPrices,
    /// How long a place lasts, seconds: a constant of the code.
    pub proposal_term: u32,
    /// The price of a freed place halves every this many seconds.
    pub place_step: u32,
    /// Places on the Board, and addresses in the list of one place.
    pub max_proposals: usize,
    pub nodes_per_place: usize,
    /// `SetNodes` of a place comes at most once in this many seconds, and
    /// its `validUntil` is at most this far ahead of the block.
    pub nodes_interval: u32,
    pub nodes_window: u32,
    /// Gas budgets of `Propose` and `SetNodes` on the Board.
    pub propose_budget: crate::fees::Budget,
    pub nodes_budget: crate::fees::Budget,
}

/// The `board` field of a family description file.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FileBoard {
    address: String,
    code: FileCode,
    prices: FilePrices,
    prices_cell: FilePricesCell,
    constants: FileLimits,
    budgets: FileBoardBudgets,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FilePrices {
    usd_rate: String,
    floor_usd: String,
    floor_gram: String,
}

#[derive(Deserialize)]
struct FilePricesCell {
    hash: String,
}

#[derive(Deserialize)]
#[allow(non_snake_case)]
struct FileLimits {
    PROPOSAL_TERM: u32,
    PLACE_STEP: u32,
    MAX_PROPOSALS: usize,
    NODES_PER_PLACE: usize,
    NODES_INTERVAL: u32,
    NODES_WINDOW: u32,
}

#[derive(Deserialize)]
struct FileBoardBudgets {
    propose: crate::fees::Budget,
    nodes: crate::fees::Budget,
}

impl FileBoard {
    /// The Board of `treasury` and `usd_rate`: the code matches its hash, the
    /// prices name that UsdRate, and the address follows from the code, the
    /// Treasury and the prices.
    pub(crate) fn board(self, treasury: &TonAddress, usd_rate: &TonAddress) -> Result<Board> {
        let p = &self.prices;
        let number = |s: &str, name: &str| {
            (s.parse::<BigUint>()).with_context(|| format!("board.prices.{name}"))
        };
        let prices = BoardPrices {
            usd_rate: parse_address(&p.usd_rate)?,
            floor_usd: number(&p.floor_usd, "floorUsd")?,
            floor_gram: number(&p.floor_gram, "floorGram")?,
        };
        ensure!(
            prices.usd_rate == *usd_rate,
            "the board of the description takes the rate of another UsdRate"
        );
        ensure!(
            hex::encode(prices.cell()?.cell_hash().as_slice()) == self.prices_cell.hash,
            "board.pricesCell is not the cell of board.prices"
        );
        let c = &self.constants;
        let board = Board {
            address: parse_address(&self.address)?,
            code: self.code.cell("Board")?,
            prices,
            proposal_term: c.PROPOSAL_TERM,
            place_step: c.PLACE_STEP,
            max_proposals: c.MAX_PROPOSALS,
            nodes_per_place: c.NODES_PER_PLACE,
            nodes_interval: c.NODES_INTERVAL,
            nodes_window: c.NODES_WINDOW,
            propose_budget: self.budgets.propose,
            nodes_budget: self.budgets.nodes,
        };
        let data = initial_data(treasury, &board.prices)?;
        let computed = TonAddress::derive(0, board.code.clone(), data).context("derive address")?;
        ensure!(
            computed == board.address,
            "board of the description does not follow from its code, the treasury and its prices"
        );
        Ok(board)
    }
}

/// Board initial data `{treasury, ^BoardPrices, proposalCount: 0,
/// proposals: none}`.
pub fn initial_data(treasury: &TonAddress, prices: &BoardPrices) -> Result<ArcCell> {
    let prices = prices.cell()?;
    build(|b| {
        b.store_address(treasury)?;
        b.store_reference(&prices)?;
        b.store_u8(8, 0)?;
        b.store_bit(false)?;
        Ok(())
    })
}

/// The place of a record — a curator list or a launcher version; nothing says
/// it is one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proposal {
    /// The GameKey: the account id of the record.
    pub record: [u8; 32],
    /// The place is free at a block of this time or later.
    pub expires_at: u32,
    /// What its last taker paid, nanoGRAM: the price of the freed place
    /// starts at twice this.
    pub paid: BigUint,
    /// The Ed25519 key that signs `SetNodes` of the place, as `Propose`
    /// named it; nothing says whose it is.
    pub node_key: [u8; 32],
    /// `SetNodes` of the record taken so far, and the block time of the last
    /// one in this term (0: none yet).
    pub nodes_seq: u32,
    pub nodes_at: u32,
    /// The Mainline DHT addresses (UDP) of the place, as written: unchecked.
    pub nodes: Vec<SocketAddr>,
}

/// `BoardStorage`: every place, in the order of its record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardState {
    pub treasury: TonAddress,
    pub prices: BoardPrices,
    pub proposals: Vec<Proposal>,
}

impl BoardState {
    /// Without the places that are free at `at`, the `gen_utime` of the block
    /// the state was read in: the contract gives away a place once
    /// `expiresAt <= now`.
    pub fn live(mut self, at: u32) -> Self {
        self.proposals.retain(|p| p.expires_at > at);
        self
    }

    /// The node addresses of every place held, each once, in the order of
    /// the places; a reader takes them of [`Self::live`] places only.
    pub fn nodes(&self) -> Vec<SocketAddr> {
        let mut nodes = Vec::new();
        for node in self.proposals.iter().flat_map(|p| &p.nodes) {
            if !nodes.contains(node) {
                nodes.push(*node);
            }
        }
        nodes
    }
}

/// `NodeList`: `nodes` one after another in one cell, `$0 ip:uint32
/// port:uint16` for IPv4 (an IPv4-mapped IPv6 address too) and `$1
/// ip:bits128 port:uint16` for IPv6. The Board takes at most
/// `NODES_PER_PLACE` (443); the length is the caller's.
pub fn node_list(nodes: &[SocketAddr]) -> Result<ArcCell> {
    build(|b| {
        for node in nodes {
            match node.ip().to_canonical() {
                IpAddr::V4(ip) => b.store_bit(false)?.store_u32(32, ip.into())?,
                IpAddr::V6(ip) => b.store_bit(true)?.store_slice(&ip.octets())?,
            };
            b.store_u16(16, node.port())?;
        }
        Ok(())
    })
}

/// A `NodeList` read to its end: no reference, no bits after the last
/// address.
fn parse_node_list(cell: &ArcCell) -> Result<Vec<SocketAddr>> {
    ensure!(cell.references().is_empty(), "NodeList: a reference");
    let mut p = cell.parser();
    let mut nodes = Vec::new();
    while p.remaining_bits() > 0 {
        let ip = if p.load_bit()? {
            let mut ip = [0u8; 16];
            p.load_slice(&mut ip)?;
            IpAddr::V6(Ipv6Addr::from(ip))
        } else {
            IpAddr::V4(Ipv4Addr::from(p.load_u32(32)?))
        };
        nodes.push(SocketAddr::new(ip, p.load_u16(16)?));
    }
    Ok(nodes)
}

/// `Place {expiresAt, paid, nodeKey, nodesSeq, nodesAt, nodes: ^NodeList?}`
/// of a record; the list is read by [`parse_board`].
type RawPlace = (u32, BigUint, [u8; 32], u32, u32, Option<ArcCell>);

fn load_place(p: &mut CellParser) -> Result<RawPlace, TonCellError> {
    let expires_at = p.load_u32(32)?;
    let paid = p.load_coins()?;
    let mut node_key = [0u8; 32];
    p.load_slice(&mut node_key)?;
    let nodes_seq = p.load_u32(32)?;
    let nodes_at = p.load_u32(32)?;
    let nodes = p.load_maybe_cell_ref()?;
    p.ensure_empty()?;
    Ok((expires_at, paid, node_key, nodes_seq, nodes_at, nodes))
}

fn id(key: TonHash) -> Result<[u8; 32]> {
    Ok(key.as_slice().try_into()?)
}

/// The data of a Board. Every cell of the list is read to its end.
pub fn parse_board(data: &ArcCell) -> Result<BoardState> {
    let mut p = data.parser();
    let treasury = p.load_address().context("board.treasury")?;
    let prices = BoardPrices::parse(&p.next_reference().context("board.prices")?)?;
    let proposal_count = p.load_u8(8).context("board.proposalCount")?;
    let proposals = p
        .load_dict(256, key_reader_256bit, load_place)
        .map_err(|e| anyhow!("board.proposals: {e}"))?;
    end(&mut p, "BoardStorage")?;
    // A place once taken stays in the list: the count is its size.
    ensure!(
        proposals.len() == usize::from(proposal_count),
        "BoardStorage: the list is not as long as its count"
    );
    let mut proposals = (proposals.into_iter())
        .map(|(record, place)| {
            let (expires_at, paid, node_key, nodes_seq, nodes_at, nodes) = place;
            let nodes = match nodes {
                Some(list) => parse_node_list(&list).context("board.proposals.nodes")?,
                None => Vec::new(),
            };
            Ok(Proposal {
                record: id(record)?,
                expires_at,
                paid,
                node_key,
                nodes_seq,
                nodes_at,
                nodes,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    proposals.sort_by_key(|p| p.record);
    Ok(BoardState {
        treasury,
        prices,
        proposals,
    })
}

impl Board {
    /// The price of `place` once its term ran out, at `at` (`placePrice` of
    /// `board.tolk`): twice what was paid, halved every full `place_step`
    /// since it ran out, never below `floor` ([`BoardPrices::floor`] at the
    /// rate of the payment).
    pub fn place_price(&self, place: &Proposal, at: u32, floor: &BigUint) -> BigUint {
        let k = at.saturating_sub(place.expires_at) / self.place_step.max(1);
        let price = if k >= 128 {
            BigUint::ZERO
        } else {
            (&place.paid * 2u32) >> k
        };
        price.max(floor.clone())
    }

    /// What `Propose` of `record` costs at `at` and `rate`, without its gas
    /// budget, as `board.tolk` takes it: the record's own place that ran out
    /// at that place's price, else an empty place at the floor, else the
    /// cheapest place that ran out. `None` when it can take none: its own
    /// place is live (438) or every place is (433). `state` must hold every
    /// place, the run out ones too.
    pub fn propose_price(
        &self,
        state: &BoardState,
        record: &[u8; 32],
        at: u32,
        rate: &BigUint,
    ) -> Option<BigUint> {
        if let Some(own) = state.proposals.iter().find(|p| &p.record == record) {
            let floor = self.prices.floor(rate);
            return (own.expires_at <= at).then(|| self.place_price(own, at, &floor));
        }
        self.entry_price(state, at, rate)
    }

    /// What `Propose` of a record that holds no place costs at `at` and
    /// `rate`: an empty place at the floor, else the cheapest place that ran
    /// out; `None` while every place is live (433).
    pub fn entry_price(&self, state: &BoardState, at: u32, rate: &BigUint) -> Option<BigUint> {
        let floor = self.prices.floor(rate);
        if state.proposals.len() < self.max_proposals {
            return Some(floor);
        }
        (state.proposals.iter())
            .filter(|p| p.expires_at <= at)
            .map(|p| self.place_price(p, at, &floor))
            .min()
    }
}

/// `Propose { queryId, record, nodeKey }` for the Board: the record takes a
/// place for the term at the price of [`Board::propose_price`], and
/// `node_key` signs the `SetNodes` of the place (0: none). Anyone may send
/// it, for any record, as the body of a [`crate::usd_rate::quote`] to the
/// Board (sent directly it is refused, 439): the price of the place goes to
/// the Treasury but its fund.
pub fn propose(query_id: u64, record: &[u8; 32], node_key: &[u8; 32]) -> Result<ArcCell> {
    build(|b| {
        b.store_u32(32, crate::body::ops().propose)?;
        b.store_u64(64, query_id)?;
        b.store_slice(record)?;
        b.store_slice(node_key)?;
        Ok(())
    })
}

/// `NodesEntry {board, place, seq, validUntil, ^NodeList}`: the list
/// `nodes` of the place of record `place` on `board`, the `seq`-th
/// (`nodesSeq + 1`), taken until the block time `valid_until`. The node key
/// of the place signs its cell hash.
pub fn nodes_entry(
    board: &TonAddress,
    place: &[u8; 32],
    seq: u32,
    valid_until: u32,
    nodes: &[SocketAddr],
) -> Result<ArcCell> {
    let list = node_list(nodes)?;
    build(|b| {
        b.store_address(board)?;
        b.store_slice(place)?;
        b.store_u32(32, seq)?;
        b.store_u32(32, valid_until)?;
        b.store_reference(&list)?;
        Ok(())
    })
}

/// `SetNodes { signature, ^NodesEntry }`, the body of an external message to
/// the Board ([`crate::external`]): `signature` is Ed25519 of the node
/// key of the place over the cell hash of `entry` ([`nodes_entry`]).
pub fn set_nodes(signature: &[u8; 64], entry: &ArcCell) -> Result<ArcCell> {
    build(|b| {
        b.store_u32(32, crate::body::ops().set_nodes)?;
        b.store_slice(signature)?;
        b.store_reference(entry)?;
        Ok(())
    })
}

/// The Board of `family` in a proven account state, with every place it
/// holds. The account must run the Board's code and hold the Treasury and
/// the prices of the description, which name the UsdRate of the family. An
/// account that does not exist yet or is frozen holds no readable places.
pub fn state_of(family: &Family, account: &ProvenAccount) -> Result<BoardState> {
    let board = &family.board;
    if matches!(
        account.state,
        AccountState::Nonexist | AccountState::Uninit | AccountState::Frozen { .. }
    ) {
        return Ok(BoardState {
            treasury: family.treasury.clone(),
            prices: board.prices.clone(),
            proposals: Vec::new(),
        });
    }
    let state = parse_board(account.data_with_code(&board.code)?)?;
    // Code and address fix the initial data, and no message changes these.
    ensure!(
        state.treasury == family.treasury && state.prices == board.prices,
        "the account is not the Board of this family"
    );
    ensure!(
        state.proposals.len() <= board.max_proposals
            && (state.proposals.iter()).all(|p| p.nodes.len() <= board.nodes_per_place),
        "the Board holds more places or nodes than its code allows"
    );
    Ok(state)
}

/// Every place of the Board of `family`, proven at a head for `need`, the
/// run out ones too (their price is needed): `gen_utime` is the shard time of
/// the proven account, and `value.live(gen_utime)` keeps the live ones.
pub async fn read<T: LiteTransport>(
    reader: &mut TonReader<T>,
    family: &Family,
    need: Freshness,
) -> Result<Verified<BoardState>, ReadError> {
    let account = reader.account(&family.board.address, need).await?;
    Ok(shard_at(state_of(family, &account)?, &account))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use tonlib_core::cell::CellBuilder;

    use super::*;
    use crate::lite::chain::BlockRef;
    use crate::lite::config::Network;

    fn family() -> &'static Family {
        Family::embedded(Network::Testnet)
    }

    /// A place as the contract stores it: `(expiresAt, nodeKey byte, its
    /// list)`; `paid` is a thousand times `expiresAt`.
    type Place = (u32, u8, Option<Vec<SocketAddr>>);

    fn write_place(b: &mut CellBuilder, place: Place) -> Result<(), TonCellError> {
        let (expires_at, key, nodes) = place;
        b.store_u32(32, expires_at)?;
        b.store_coins(&(BigUint::from(expires_at) * 1000u32))?;
        b.store_slice(&[key; 32])?
            .store_u32(32, 2)?
            .store_u32(32, 7)?;
        match nodes {
            Some(nodes) => {
                let list =
                    node_list(&nodes).map_err(|e| TonCellError::InternalError(e.to_string()))?;
                b.store_bit(true)?.store_reference(&list)?;
            }
            None => {
                b.store_bit(false)?;
            }
        }
        Ok(())
    }

    fn key(byte: u8) -> BigUint {
        BigUint::from_bytes_be(&[byte; 32])
    }

    /// The data of the testnet Board with these places, in the layout of
    /// `BoardStorage`; `count` is its counter.
    fn data(places: &[(u8, Place)], count: u8) -> ArcCell {
        let f = family();
        let places: HashMap<BigUint, Place> =
            (places.iter().map(|(k, p)| (key(*k), p.clone()))).collect();
        let prices = f.board.prices.cell().unwrap();
        build(|b| {
            b.store_address(&f.treasury)?;
            b.store_reference(&prices)?;
            b.store_u8(8, count)?;
            b.store_dict(256, write_place, places)?;
            Ok(())
        })
        .unwrap()
    }

    fn addr(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    fn places() -> Vec<(u8, Place)> {
        vec![
            (0xa2, (3000, 0xe2, None)),
            (
                0xa1,
                (
                    1000,
                    0xe1,
                    Some(vec![addr("203.0.113.1:6881"), addr("[2001:db8::7]:65535")]),
                ),
            ),
        ]
    }

    /// An account proven to hold `state`; the block is the embedded root.
    fn account(state: AccountState) -> ProvenAccount {
        let block = BlockRef::init_block(Network::Testnet);
        ProvenAccount {
            block,
            shard_block: *block.id(),
            shard_gen_utime: 0,
            address: family().board.address.clone(),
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

    /// `Propose` as the contract reads it: the opcode of the registry
    /// (`tonBoard`), the query id, the record and the node key, and nothing
    /// after them.
    #[test]
    fn propose_is_the_opcode_the_query_the_record_and_the_node_key() {
        let body = propose(7, &[0xab; 32], &[0xcd; 32]).unwrap();
        let mut parser = body.parser();
        assert_eq!(parser.load_u32(32).unwrap(), 0x4751_0070);
        assert_eq!(crate::body::ops().propose, 0x4751_0070);
        assert_eq!(parser.load_u64(64).unwrap(), 7);
        assert_eq!(parser.load_bits(256).unwrap(), vec![0xab; 32]);
        assert_eq!(parser.load_bits(256).unwrap(), vec![0xcd; 32]);
        assert_eq!(parser.remaining_bits(), 0);
        assert_eq!(body.references().len(), 0);
    }

    /// A list reads back as written: IPv4 (an IPv4-mapped address as IPv4)
    /// and IPv6; a reference or a cut address is refused.
    #[test]
    fn a_node_list_reads_back_and_a_bad_one_is_refused() {
        let nodes = [
            addr("1.2.3.4:6881"),
            addr("[2001:db8::1]:51413"),
            addr("[::ffff:198.51.100.9]:1"),
        ];
        let list = node_list(&nodes).unwrap();
        assert_eq!(list.bit_len(), 2 * 49 + 145);
        let back = parse_node_list(&list).unwrap();
        assert_eq!(back[..2], nodes[..2]);
        assert_eq!(back[2], addr("198.51.100.9:1"));
        assert!(parse_node_list(&node_list(&[]).unwrap())
            .unwrap()
            .is_empty());
        let cut = build(|b| {
            b.store_bit(false)?.store_u32(32, 1)?;
            Ok(())
        })
        .unwrap();
        assert!(parse_node_list(&cut).is_err());
        let with_ref = build(|b| {
            b.store_reference(&list)?;
            Ok(())
        })
        .unwrap();
        assert!(parse_node_list(&with_ref).is_err());
    }

    /// Which place `Propose` takes and at what price, as `board.tolk` does:
    /// the record's own live place is refused (438), its own run out place
    /// is priced as that place; else an empty place at the floor; on a full
    /// Board the cheapest place that ran out; every place live is refused
    /// (433). This price is the ceiling of what `Propose` sends.
    #[test]
    fn propose_takes_its_own_place_an_empty_one_or_the_cheapest_run_out() {
        let board = &family().board;
        let (rate, at) = (BigUint::ZERO, 2_000_000_000u32);
        let floor = board.prices.floor(&rate);
        let place = |byte: u8, expires_at: u32, paid: u32| Proposal {
            record: [byte; 32],
            expires_at,
            paid: &floor * paid,
            node_key: [0; 32],
            nodes_seq: 0,
            nodes_at: 0,
            nodes: Vec::new(),
        };
        let state = |proposals: Vec<Proposal>| BoardState {
            treasury: family().treasury.clone(),
            prices: board.prices.clone(),
            proposals,
        };
        let own = [1u8; 32];
        let price = |s: &BoardState, record: &[u8; 32]| board.propose_price(s, record, at, &rate);

        // Its own place: live — refused; run out one step ago — half of
        // twice what was paid.
        assert_eq!(price(&state(vec![place(1, at + 1, 50)]), &own), None);
        let ran_out = state(vec![place(1, at - board.place_step, 50)]);
        assert_eq!(price(&ran_out, &own), Some(&floor * 50u32));

        // A free place while the Board is not full: the floor, even though a
        // run out place would cost more.
        let some = state(vec![place(2, at, 50), place(3, at + 1, 1)]);
        assert_eq!(price(&some, &own), Some(floor.clone()));

        // A full Board: the cheapest place that ran out (the live one is
        // cheaper and is skipped); with every place live — refused.
        assert_eq!(board.max_proposals, 10);
        let full: Vec<Proposal> = (0..10u8)
            .map(|i| {
                place(
                    0x10 + i,
                    if i == 9 { at + 1 } else { at },
                    20 - u32::from(i),
                )
            })
            .collect();
        assert_eq!(price(&state(full.clone()), &own), Some(&floor * 24u32));
        assert_eq!(
            board.entry_price(&state(full), at, &rate),
            Some(&floor * 24u32)
        );
        let live: Vec<Proposal> = (0..10u8).map(|i| place(0x10 + i, at + 1, 1)).collect();
        assert_eq!(price(&state(live.clone()), &own), None);
        assert_eq!(board.entry_price(&state(live), at, &rate), None);
    }

    /// The description of each network names its Board, and the address
    /// follows from the code, the Treasury and the prices (checked when the
    /// description is loaded; the deployed one is read by the stand
    /// `testnet_board_is_read_with_proofs`): 10 $ a place in mainnet, a
    /// hundredth of that in testnet, each with its fallback in GRAM; 10
    /// places of 4 nodes, written at most once a day.
    #[test]
    fn the_family_names_the_board_of_each_network() {
        let testnet = &family().board;
        let n = |n: u64| BigUint::from(n);
        assert_eq!(testnet.prices.floor_usd, n(100_000));
        let mainnet = &Family::embedded(Network::Mainnet).board;
        assert_eq!(mainnet.prices.floor_usd, n(10_000_000));
        for (board, network) in [(testnet, Network::Testnet), (mainnet, Network::Mainnet)] {
            let rate = &Family::embedded(network).usd_rate.address;
            assert_eq!(&board.prices.usd_rate, rate);
            let p = &board.prices;
            assert!(p.floor_gram > BigUint::ZERO);
            // Without a rate the fallback, at a rate within the corridor.
            assert_eq!(p.floor(&BigUint::ZERO), p.floor_gram);
            assert_eq!(p.floor(&n(u64::MAX)), &p.floor_gram * 2u8);
            assert_eq!((board.max_proposals, board.nodes_per_place), (10, 4));
            assert_eq!((board.nodes_interval, board.nodes_window), (86_400, 3_600));
        }
        // The same code under other prices is another Board.
        assert_eq!(mainnet.code.cell_hash(), testnet.code.cell_hash());
        assert_ne!(mainnet.address, testnet.address);
    }

    /// A description whose Board does not follow from its code, the Treasury
    /// and the prices is refused: a changed price, another Treasury.
    #[test]
    fn a_board_that_does_not_follow_from_the_description_is_refused() {
        let json = include_str!("../../../../spec/families/dodged-open-1/testnet.json");
        let file = |edit: &dyn Fn(&mut serde_json::Value)| {
            let mut v: serde_json::Value = serde_json::from_str(json).unwrap();
            edit(&mut v["board"]);
            serde_json::from_value::<FileBoard>(v["board"].take()).unwrap()
        };
        let treasury = &family().treasury;
        let rate = &family().usd_rate.address;
        assert!(file(&|_| ()).board(treasury, rate).is_ok());
        let dearer = file(&|b| b["prices"]["floorGram"] = "95655139".into());
        assert!(dearer.board(treasury, rate).is_err());
        let other = TonAddress::new(0, TonHash::from([7; 32]));
        assert!(file(&|_| ()).board(&other, rate).is_err());
        assert!(file(&|_| ()).board(treasury, &other).is_err());
        let moved = file(&|b| b["address"] = other.to_hex().into());
        assert!(moved.board(treasury, rate).is_err());
        let cell = file(&|b| b["pricesCell"]["hash"] = "00".repeat(32).into());
        assert!(cell.board(treasury, rate).is_err());
    }

    /// The data of a Board reads back as its places, in the order of their
    /// keys, with their keys and lists; `live` drops the places whose term
    /// has run out at the block, and their nodes with them.
    #[test]
    fn board_data_is_read_and_expired_places_are_skipped() {
        let f = family();
        let state = parse_board(&data(&places(), 2)).unwrap();
        assert_eq!(state.treasury, f.treasury);
        assert_eq!(state.prices, f.board.prices);
        let records = |s: &BoardState| s.proposals.iter().map(|p| p.record[0]).collect::<Vec<_>>();
        assert_eq!(records(&state), [0xa1, 0xa2]);
        let first = &state.proposals[0];
        assert_eq!(first.expires_at, 1000);
        assert_eq!(
            first.paid,
            BigUint::from(1_000_000u32),
            "what was paid is read"
        );
        assert_eq!(
            (first.node_key, first.nodes_seq, first.nodes_at),
            ([0xe1; 32], 2, 7)
        );
        assert_eq!(
            state.nodes(),
            [addr("203.0.113.1:6881"), addr("[2001:db8::7]:65535")]
        );
        assert!(state.proposals[1].nodes.is_empty());

        // The contract gives a place away once `expiresAt <= now`.
        for (at, kept, nodes) in [
            (0, &[0xa1, 0xa2][..], 2),
            (999, &[0xa1, 0xa2], 2),
            (1000, &[0xa2], 0),
            (2999, &[0xa2], 0),
            (3000, &[], 0),
            (u32::MAX, &[], 0),
        ] {
            let live = state.clone().live(at);
            assert_eq!(records(&live), kept, "at {at}");
            assert_eq!(live.nodes().len(), nodes, "at {at}");
        }
    }

    /// A Board as deployed, and one nobody deployed yet, hold nothing.
    #[test]
    fn an_empty_board_and_an_undeployed_one_hold_nothing() {
        let f = family();
        let b = &f.board;
        let empty = initial_data(&f.treasury, &b.prices).unwrap();
        assert_eq!(empty.cell_hash(), data(&[], 0).cell_hash());
        let deployed = state_of(f, &active(&b.code, empty)).unwrap();
        assert!(deployed.proposals.is_empty());
        for state in [
            AccountState::Nonexist,
            AccountState::Uninit,
            AccountState::Frozen {
                state_hash: [1; 32],
            },
        ] {
            assert_eq!(state_of(f, &account(state)).unwrap(), deployed);
        }
    }

    /// Only the Board of the family is read: the account runs its code and
    /// holds its Treasury and prices; a place with more nodes than the code
    /// takes is not the Board's.
    #[test]
    fn only_the_board_code_of_the_family_is_read() {
        let f = family();
        let good = data(&places(), 2);
        let state = state_of(f, &active(&f.board.code, good.clone())).unwrap();
        assert_eq!(state.proposals.len(), 2);

        // The same data under another code of the family.
        let error = state_of(f, &active(&f.codes.treasury, good.clone())).unwrap_err();
        assert_eq!(error.to_string(), "account runs other code");
        let unknown = account(AccountState::Active {
            code_hash: None,
            data: Some(good),
        });
        assert!(state_of(f, &unknown).is_err());

        // The Board's code over data of another Board: the mainnet prices.
        let m = &Family::embedded(Network::Mainnet).board;
        let other = initial_data(&f.treasury, &m.prices).unwrap();
        let error = state_of(f, &active(&f.board.code, other)).unwrap_err();
        assert_eq!(
            error.to_string(),
            "the account is not the Board of this family"
        );

        let five = (0..5).map(|i| addr(&format!("198.51.100.{i}:1"))).collect();
        let crowded = data(&[(0xa1, (1000, 0xe1, Some(five)))], 1);
        assert!(parse_board(&crowded).is_ok());
        assert!(state_of(f, &active(&f.board.code, crowded)).is_err());
    }

    /// A layout that is not `BoardStorage` is an error and never a guess: a
    /// tail, a missing field, a count that is not the size of its list, a
    /// value of another size.
    #[test]
    fn board_data_of_another_layout_is_refused() {
        assert!(parse_board(&data(&places(), 2)).is_ok());
        assert!(parse_board(&data(&places(), 3)).is_err());
        assert!(parse_board(&data(&places(), 1)).is_err());
        assert!(parse_board(&build(|_| Ok(())).unwrap()).is_err());

        let f = family();
        let with = |tail: bool, wide: bool| {
            let entry: HashMap<BigUint, Place> = [(key(1), (5, 1, None))].into();
            let prices = f.board.prices.cell().unwrap();
            build(|b| {
                b.store_address(&f.treasury)?;
                b.store_reference(&prices)?;
                b.store_u8(8, 1)?;
                if wide {
                    let wide = |b: &mut CellBuilder, p: Place| {
                        write_place(b, p)?;
                        b.store_bit(true).map(|_| ())
                    };
                    b.store_dict(256, wide, entry)?;
                } else {
                    b.store_dict(256, write_place, entry)?;
                }
                if tail {
                    b.store_bit(true)?;
                }
                Ok(())
            })
            .unwrap()
        };
        assert_eq!(parse_board(&with(false, false)).unwrap().proposals.len(), 1);
        assert!(parse_board(&with(true, false)).is_err());
        assert!(parse_board(&with(false, true)).is_err());
    }
}
