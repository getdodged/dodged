//! Shard, account and history proofs (`docs/ton-liteserver-proofs.md`, §2 items 4-6),
//! and configuration parameters of the masterchain state (the prices of the
//! purchase budgets, protocol §3.9).
//!
//! Pure functions over liteserver answers, checked against a masterchain
//! block proven by the key-block chain (`lite::chain`, [`BlockRef`]).
//!
//! Only the TL-B fields on the proof path are read. Every cell we descend
//! into must be an ordinary cell: a pruned branch there means the server
//! withheld what the proof needs, and the answer is rejected.

use std::collections::BTreeMap;

use anyhow::{bail, ensure, Context, Result};
use tonlib_core::cell::{ArcCell, BagOfCells, Cell, CellParser};
use tonlib_core::wallet::{version_helper::VersionHelper, wallet_version::WalletVersion};
use tonlib_core::TonAddress;

use super::chain::BlockRef;
use super::tl::{AccountState as AccountAnswer, BlockIdExt, ConfigInfo, TransactionList};
use super::{TooLarge, Unsupported};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AccountState {
    Active {
        code_hash: Option<[u8; 32]>,
        data: Option<ArcCell>,
    },
    Frozen {
        state_hash: [u8; 32],
    },
    Uninit,
    Nonexist,
}

/// An account state proven to be in masterchain block `block`.
#[derive(Clone, Debug)]
pub struct ProvenAccount {
    pub block: BlockRef,
    pub shard_block: BlockIdExt,
    /// Time of the proven shard state, which can lag the masterchain head.
    pub shard_gen_utime: u32,
    pub address: TonAddress,
    pub state: AccountState,
    pub balance: u128,
    /// `(last_trans_lt, last_trans_hash)` of the proven `ShardAccount`.
    pub last_tx: Option<(u64, [u8; 32])>,
    /// What the account pays rent for and what it owes (§3.1); zero for an
    /// absent account.
    pub storage: Storage,
}

/// `StorageInfo` of an account: the cells and bits its rent is counted on,
/// when it was last paid, and the rent debt (`due_payment`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Storage {
    pub cells: u64,
    pub bits: u64,
    pub last_paid: u32,
    pub due: u128,
}

/// A transaction proven to belong to the hash chain of an account.
#[derive(Clone, Debug)]
pub struct ProvenTx {
    pub lt: u64,
    pub hash: [u8; 32],
    /// `(prev_trans_lt, prev_trans_hash)`: where the next page starts.
    pub prev: (u64, [u8; 32]),
    pub now: u32,
    pub cell: ArcCell,
}

/// The inbound internal message of a transaction.
#[derive(Clone, Debug)]
pub struct Inbound {
    pub source: TonAddress,
    /// Nanograms the message brought.
    pub value: u128,
    /// The message is a bounce of one this account sent.
    pub bounced: bool,
    pub body: ArcCell,
}

impl ProvenTx {
    /// The inbound internal message; `None` for an external one or none.
    /// `int_msg_info$0 ihr_disabled bounce bounced src dest value ihr_fee
    /// fwd_fee created_lt created_at`, then `init:(Maybe (Either StateInit
    /// ^StateInit)) body:(Either X ^X)`.
    pub fn inbound(&self) -> Result<Option<Inbound>> {
        let mut msgs = child(open(&self.cell)?, 0)?.parser();
        let Some(msg) = msgs.load_maybe_cell_ref()? else {
            return Ok(None);
        };
        let mut m = open(&msg)?.parser();
        if m.load_bit()? {
            return Ok(None);
        }
        m.skip_bits(2)?; // ihr_disabled, bounce
        let bounced = m.load_bit()?;
        let source = m.load_address()?;
        m.load_address()?; // dest
        let value = m.load_coins()?.try_into()?;
        m.load_maybe_cell_ref()?; // other currencies
        m.load_coins()?; // ihr_fee (extra_flags)
        m.load_coins()?; // fwd_fee
        m.skip_bits(64 + 32)?; // created_lt, created_at
        if m.load_bit()? {
            if m.load_bit()? {
                m.next_reference()?;
            } else {
                // StateInit: fixed_prefix_length, special, code, data, library.
                if m.load_bit()? {
                    m.skip_bits(5)?;
                }
                if m.load_bit()? {
                    m.skip_bits(2)?;
                }
                for _ in 0..3 {
                    m.load_maybe_cell_ref()?;
                }
            }
        }
        let body = m.load_either_cell_or_cell_ref()?;
        open(&body)?;
        Ok(Some(Inbound {
            source,
            value,
            bounced,
            body,
        }))
    }
}

impl ProvenAccount {
    /// `data` of an active account running exactly `code`; any other state is an error.
    pub fn data_with_code(&self, code: &ArcCell) -> Result<&ArcCell> {
        match &self.state {
            AccountState::Active {
                code_hash: Some(hash),
                data: Some(data),
            } if hash == code.cell_hash().as_slice() => Ok(data),
            AccountState::Active { .. } => bail!("account runs other code"),
            other => bail!("account is not active: {other:?}"),
        }
    }

    /// The wallet the code hash identifies; only the versions we support.
    pub fn wallet_version(&self) -> Option<WalletVersion> {
        [WalletVersion::V4R2, WalletVersion::V5R1]
            .into_iter()
            .find(|v| VersionHelper::get_code(*v).is_ok_and(|c| self.data_with_code(c).is_ok()))
    }
}

/// Checks a `getAccountState` answer for `address` against masterchain block
/// `block`: block → `ShardHashes` → shard block → `ShardAccounts` → account.
pub fn verify_account(
    block: &BlockRef,
    address: &TonAddress,
    answer: &AccountAnswer,
) -> Result<ProvenAccount> {
    ensure!(answer.id == *block.id(), "answer is for another block");
    ensure!(
        address.workchain == 0 && answer.shardblk.workchain == 0,
        "only basechain accounts are read"
    );
    let key: [u8; 32] = address.hash_part.as_slice().try_into()?;

    // Masterchain: the shard block covering the address.
    let roots = two_roots(&answer.shard_proof, "shard_proof")?;
    let mc_state = proven_state(&block.id().root_hash, &roots[0], &roots[1])?;
    let mut extra = child(mc_state, 3)?.parser();
    ensure!(extra.load_u16(16)? == 0xcc26, "not McStateExtra");
    ensure!(extra.load_bit()?, "no shard hashes");
    let shards = extra.next_reference()?;
    let tree = hashmap_get(&shards, &0u32.to_be_bytes(), 32, false, |p| {
        Ok(p.next_reference()?)
    })?
    .context("no basechain in shard hashes")?;
    let descr = shard_descr(&tree, &key)?;
    ensure!(
        descr == answer.shardblk,
        "shard block is not the proven one"
    );

    // Shard: the account in the state of that block.
    let roots = two_roots(&answer.proof, "proof")?;
    let state = proven_state(&answer.shardblk.root_hash, &roots[0], &roots[1])?;
    let mut header = state.parser();
    header.skip_bits(32 + 32)?; // ShardStateUnsplit tag, global_id
    ensure!(header.load_u8(2)? == 0, "not ShardIdent");
    header.skip_bits(6 + 32 + 64 + 32 + 32)?; // shard id, seq_no, vert_seq_no
    let shard_gen_utime = header.load_u32(32)?;
    let mut accounts = child(state, 1)?.parser();
    let found = if accounts.load_bit()? {
        hashmap_get(&accounts.next_reference()?, &key, 256, true, |p| {
            let account = p.next_reference()?.get_hash(0);
            Ok((account, p.load_u256()?, p.load_u64(64)?))
        })?
    } else {
        None
    };

    let mut proven = ProvenAccount {
        block: *block,
        shard_block: answer.shardblk,
        shard_gen_utime,
        address: address.clone(),
        state: AccountState::Nonexist,
        balance: 0,
        last_tx: None,
        storage: Storage::default(),
    };
    let Some((account_hash, tx_hash, tx_lt)) = found else {
        ensure!(answer.state.is_empty(), "state sent for an absent account");
        return Ok(proven);
    };
    let root = parse_boc(&answer.state)?.single_root()?;
    // The representation hash equals the level-0 one only for a cell without
    // pruned branches, so this also rejects a state with withheld cells.
    ensure!(
        root.cell_hash() == account_hash,
        "state does not match the proven account"
    );
    proven.last_tx = (tx_lt != 0).then_some((tx_lt, tx_hash));
    let mut p = open(&root)?.parser();
    if !p.load_bit()? {
        return Ok(proven);
    }
    ensure!(
        p.load_address()? == *address,
        "state is for another address"
    );
    // StorageInfo: used cells and bits, extra, last_paid, due_payment.
    let cells = load_var_uint(&mut p, 3)?;
    let bits = load_var_uint(&mut p, 3)?;
    match p.load_u8(3)? {
        0 => {}
        1 => p.skip_bits(256)?,
        tag => bail!(Unsupported(format!("StorageExtraInfo {tag}"))),
    }
    let last_paid = p.load_u32(32)?;
    let due = match p.load_bit()? {
        true => p.load_coins()?.try_into()?,
        false => 0,
    };
    proven.storage = Storage {
        cells,
        bits,
        last_paid,
        due,
    };
    // AccountStorage: last_trans_lt, balance, state.
    p.skip_bits(64)?;
    proven.balance = p.load_coins()?.try_into()?;
    p.load_maybe_cell_ref()?;
    proven.state = if p.load_bit()? {
        // StateInit: fixed_prefix_length, special, code, data.
        if p.load_bit()? {
            p.skip_bits(5)?;
        }
        if p.load_bit()? {
            p.skip_bits(2)?;
        }
        let code = p.load_maybe_cell_ref()?;
        AccountState::Active {
            code_hash: code
                .map(|c| c.cell_hash().as_slice().try_into())
                .transpose()?,
            data: p.load_maybe_cell_ref()?,
        }
    } else if p.load_bit()? {
        AccountState::Frozen {
            state_hash: p.load_u256()?,
        }
    } else {
        AccountState::Uninit
    };
    Ok(proven)
}

/// Configuration parameters proven to be in the state of masterchain block `block`.
#[derive(Clone, Debug)]
pub struct ProvenConfig {
    pub block: BlockRef,
    /// The cells of the asked parameters the configuration has, each whole
    /// (no pruned branch anywhere in it); an absent parameter is proven absent.
    pub params: BTreeMap<u32, ArcCell>,
}

/// Checks a `getConfigParams` answer for `params` against masterchain block
/// `block`: block → state hash → `McStateExtra.config` → each parameter.
pub fn verify_config(
    block: &BlockRef,
    params: &[u32],
    answer: &ConfigInfo,
) -> Result<ProvenConfig> {
    ensure!(answer.id == *block.id(), "answer is for another block");
    let block_proof = parse_boc(&answer.state_proof)
        .context("state_proof")?
        .single_root()?;
    let state_proof = parse_boc(&answer.config_proof)
        .context("config_proof")?
        .single_root()?;
    let state = proven_state(&block.id().root_hash, &block_proof, &state_proof)?;
    let mut extra = child(state, 3)?.parser();
    ensure!(extra.load_u16(16)? == 0xcc26, "not McStateExtra");
    if extra.load_bit()? {
        extra.next_reference()?; // shard_hashes, pruned
    }
    extra.skip_bits(256)?; // config_addr
    let config = extra.next_reference()?;
    let mut found = BTreeMap::new();
    for &n in params {
        let cell = hashmap_get(&config, &n.to_be_bytes(), 32, false, |p| {
            Ok(p.next_reference()?)
        })?;
        if let Some(cell) = cell {
            whole(&cell)?;
            found.insert(n, cell);
        }
    }
    Ok(ProvenConfig {
        block: *block,
        params: found,
    })
}

/// Every cell of the tree is ordinary: the parsers of a parameter may read
/// any of them.
fn whole(cell: &ArcCell) -> Result<()> {
    open(cell)?;
    cell.references().iter().try_for_each(whole)
}

/// Checks a `getTransactions` answer for `address` starting at `from`, which
/// must itself be proven: `ProvenAccount::last_tx`, or `ProvenTx::prev` of the
/// last transaction of the previous page. Each transaction must be the one the
/// previous points to; a skipped or replaced one breaks the chain.
pub fn verify_transactions(
    address: &TonAddress,
    from: (u64, [u8; 32]),
    answer: &TransactionList,
) -> Result<Vec<ProvenTx>> {
    let boc = parse_boc(&answer.transactions)?;
    ensure!(
        !boc.roots.is_empty() && boc.roots.len() == answer.ids.len(),
        "transaction count does not match block ids"
    );
    let mut want = from;
    let mut out = Vec::with_capacity(boc.roots.len());
    for cell in boc.roots {
        // Representation hash: a pruned branch in place of the transaction fails.
        let hash: [u8; 32] = cell.cell_hash().as_slice().try_into()?;
        ensure!(hash == want.1, "transaction is not the expected one");
        let mut p = open(&cell)?.parser();
        ensure!(p.load_u8(4)? == 0b0111, "not a transaction");
        ensure!(
            p.load_u256()? == address.hash_part.as_slice(),
            "transaction of another account"
        );
        let lt = p.load_u64(64)?;
        ensure!(lt == want.0, "transaction lt is not the expected one");
        let prev_hash = p.load_u256()?;
        let prev = (p.load_u64(64)?, prev_hash);
        let now = p.load_u32(32)?;
        out.push(ProvenTx {
            lt,
            hash,
            prev,
            now,
            cell,
        });
        want = prev;
    }
    Ok(out)
}

pub(super) trait LoadU256 {
    fn load_u256(&mut self) -> Result<[u8; 32]>;
}

impl LoadU256 for CellParser<'_> {
    fn load_u256(&mut self) -> Result<[u8; 32]> {
        Ok(self.load_bits(256)?.try_into().expect("256 bits"))
    }
}

/// An ordinary cell, or an error for a pruned branch (or any exotic cell).
pub(super) fn open(cell: &ArcCell) -> Result<&Cell> {
    ensure!(
        !cell.is_exotic(),
        "pruned branch where the proof needs data"
    );
    Ok(cell)
}

pub(super) fn child(cell: &Cell, idx: usize) -> Result<&Cell> {
    open(cell.reference(idx)?)
}

/// A BoC from a server. `tonlib-core` 0.26.11 `BagOfCells::parse` indexes
/// cells by the reference and root numbers it reads, unchecked: a number
/// beyond the cell count panics (found by the L1 fuzzer, stage 5), and the
/// cell count sizes an allocation. [`check_boc`] refuses such a BoC first;
/// any other panic of the parser is a refusal too.
pub(crate) fn parse_boc(bytes: &[u8]) -> Result<BagOfCells> {
    check_boc(bytes)?;
    std::panic::catch_unwind(|| BagOfCells::parse(bytes))
        .map_err(|_| anyhow::anyhow!("malformed BoC"))?
        .map_err(Into::into)
}

/// The deepest cell tree TON itself builds. A tree far deeper (TON never
/// builds one) may overflow the stack, since `tonlib-core` frees a tree, and
/// [`whole`] walks it, by recursion.
const MAX_BOC_DEPTH: u16 = 1024;

/// More cells than the answers the launcher asks for hold: an account state
/// is at most 65 536 cells (ConfigParam 43), a page of 16 transactions of
/// the launcher's own wallets and the Treasury with the largest messages
/// (8 192 cells each, in and out) under ~230 000. The parser
/// builds every cell (a few hundred bytes with its hashes) before any hash
/// is checked, so a server could otherwise make one answer of 8 MiB cost
/// about a gigabyte. More is [`TooLarge`], not a forgery: an honest answer
/// about an account of somebody's choice may be this large.
const MAX_BOC_CELLS: usize = 1 << 18;

/// The `serialized_boc#b5ee9c72` layout as `tonlib-core` reads it: every root
/// and reference number must name a cell, a reference only a later cell, no
/// path of references is deeper than [`MAX_BOC_DEPTH`], every cell is reached
/// from a root (TON never serializes another), and there are at most
/// [`MAX_BOC_CELLS`].
fn check_boc(b: &[u8]) -> Result<()> {
    let mut at = 0usize;
    let mut take = |n: usize| -> Result<&[u8]> {
        let part = b.get(at..at + n).context("BoC truncated")?;
        at += n;
        Ok(part)
    };
    let num = |part: &[u8]| part.iter().fold(0usize, |v, x| (v << 8) | usize::from(*x));
    ensure!(
        take(4)? == [0xb5, 0xee, 0x9c, 0x72],
        "unsupported BoC magic"
    );
    let flags = take(1)?[0];
    let size = usize::from(flags & 7);
    let off_bytes = usize::from(take(1)?[0]);
    ensure!((1..=4).contains(&size) && off_bytes <= 8, "bad BoC sizes");
    let cells = num(take(size)?);
    let roots = num(take(size)?);
    take(size)?; // absent
    take(off_bytes)?; // tot_cells_size
    ensure!(
        cells <= b.len() / 2 && (1..=cells).contains(&roots),
        "bad BoC counts"
    );
    if cells > MAX_BOC_CELLS {
        bail!(TooLarge);
    }
    let mut reached = vec![false; cells];
    for _ in 0..roots {
        let r = num(take(size)?);
        ensure!(r < cells, "BoC root out of range");
        reached[r] = true;
    }
    if flags & 0x80 != 0 {
        take(cells * off_bytes)?; // index
    }
    // References only go forward: a cell's depth is final when it is reached,
    // and a cell no earlier cell names and no root is never reached.
    let mut depth = vec![0u16; cells];
    for index in 0..cells {
        ensure!(reached[index], "BoC has a cell no root reaches");
        let (d1, d2) = (take(1)?[0], take(1)?[0]);
        if d1 & 0x10 != 0 {
            let hashes = (d1 >> 5).count_ones() as usize + 1;
            take(hashes * 34)?;
        }
        take(usize::from((d2 >> 1) + (d2 & 1)))?;
        for _ in 0..(d1 & 7) {
            let r = num(take(size)?);
            ensure!(r > index && r < cells, "BoC reference out of range");
            reached[r] = true;
            depth[r] = depth[r].max(depth[index] + 1);
            ensure!(depth[r] <= MAX_BOC_DEPTH, "BoC deeper than TON allows");
        }
    }
    Ok(())
}

fn two_roots(boc: &[u8], name: &str) -> Result<[ArcCell; 2]> {
    let roots = parse_boc(boc).context(name.to_string())?.roots;
    roots
        .try_into()
        .map_err(|_| anyhow::anyhow!("{name} must have 2 roots"))
}

/// Body of a Merkle proof whose virtual root hash is `hash`.
pub(super) fn merkle_proof<'a>(proof: &'a ArcCell, hash: &[u8; 32]) -> Result<&'a Cell> {
    let d = proof.data();
    // tonlib-core checked at parse time that bytes 1..33 are the body's hash.
    ensure!(
        proof.is_exotic() && d[0] == 3 && d[1..33] == hash[..],
        "not a Merkle proof of the expected cell"
    );
    child(proof, 0)
}

/// `ShardStateUnsplit` of block `root_hash`: the block proof gives the new
/// state hash from `state_update`, the state proof gives the state.
fn proven_state<'a>(
    root_hash: &[u8; 32],
    block_proof: &ArcCell,
    state_proof: &'a ArcCell,
) -> Result<&'a Cell> {
    let block = merkle_proof(block_proof, root_hash)?;
    ensure!(block.parser().load_u32(32)? == 0x11ef55aa, "not a block");
    let update = block.reference(2)?;
    let d = update.data();
    ensure!(
        update.is_exotic() && d[0] == 4,
        "state_update is not a Merkle update"
    );
    let state = merkle_proof(state_proof, d[33..65].try_into()?)?;
    ensure!(
        state.parser().load_u32(32)? == 0x9023afe2,
        "not ShardStateUnsplit"
    );
    Ok(state)
}

fn bit(key: &[u8], i: usize) -> bool {
    key[i / 8] >> (7 - i % 8) & 1 == 1
}

/// Bits of `#<= m`.
fn len_bits(m: usize) -> usize {
    (usize::BITS - m.leading_zeros()) as usize
}

/// A `HmLabel` of at most `m` bits.
fn label(p: &mut CellParser, m: usize) -> Result<Vec<bool>> {
    let (len, same) = if !p.load_bit()? {
        (p.load_unary_length()?, None)
    } else if !p.load_bit()? {
        (p.load_u32(len_bits(m))? as usize, None)
    } else {
        let v = p.load_bit()?;
        (p.load_u32(len_bits(m))? as usize, Some(v))
    };
    ensure!(len <= m, "hashmap label too long");
    (0..len)
        .map(|_| Ok(same.map_or_else(|| p.load_bit(), Ok)?))
        .collect()
}

/// Looks `key` (`n` bits) up in a `Hashmap n X` (or `HashmapAug` when `aug`,
/// skipping `DepthBalanceInfo`) and reads the leaf with `leaf`. A label that
/// diverges from the key inside ordinary cells proves the key is absent.
pub(super) fn hashmap_get<T>(
    root: &ArcCell,
    key: &[u8],
    n: usize,
    aug: bool,
    leaf: impl FnOnce(&mut CellParser) -> Result<T>,
) -> Result<Option<T>> {
    let mut cell = open(root)?;
    let mut pos = 0;
    loop {
        let mut p = cell.parser();
        let l = label(&mut p, n - pos)?;
        if l.iter().enumerate().any(|(i, b)| *b != bit(key, pos + i)) {
            return Ok(None);
        }
        pos += l.len();
        if pos == n {
            if aug {
                // DepthBalanceInfo: split_depth, CurrencyCollection.
                p.skip_bits(5)?;
                p.load_coins()?;
                p.load_maybe_cell_ref()?;
            }
            return leaf(&mut p).map(Some);
        }
        cell = child(cell, usize::from(bit(key, pos)))?;
        pos += 1;
    }
}

/// Calls `leaf` for every entry of a `Hashmap n X` (`n` <= 32) in key order.
pub(crate) fn hashmap_each(
    cell: &Cell,
    n: usize,
    prefix: u32,
    leaf: &mut dyn FnMut(u32, &mut CellParser) -> Result<()>,
) -> Result<()> {
    let mut p = cell.parser();
    let l = label(&mut p, n)?;
    let key = l.iter().fold(prefix, |k, b| k << 1 | u32::from(*b));
    let m = n - l.len();
    if m == 0 {
        return leaf(key, &mut p);
    }
    for b in 0..2 {
        hashmap_each(child(cell, b as usize)?, m - 1, key << 1 | b, leaf)?;
    }
    Ok(())
}

/// The `ShardDescr` leaf of the `BinTree` covering `key`, as a block id.
fn shard_descr(tree: &ArcCell, key: &[u8; 32]) -> Result<BlockIdExt> {
    let mut cell = open(tree)?;
    let mut depth = 0;
    let mut prefix = 0u64;
    let mut p = cell.parser();
    while p.load_bit()? {
        ensure!(depth < 60, "shard tree too deep");
        let b = bit(key, depth);
        prefix |= u64::from(b) << (63 - depth);
        cell = child(cell, usize::from(b))?;
        p = cell.parser();
        depth += 1;
    }
    let tag = p.load_u8(4)?;
    ensure!(
        matches!(tag, 0xa | 0xb),
        Unsupported(format!("ShardDescr {tag:#x}"))
    );
    let seqno = p.load_u32(32)?;
    p.skip_bits(32 + 64 + 64)?;
    Ok(BlockIdExt {
        workchain: 0,
        shard: prefix | 1 << (63 - depth),
        seqno,
        root_hash: p.load_u256()?,
        file_hash: p.load_u256()?,
    })
}

/// `VarUInteger n` with a length of `len_bits` bits; `StorageUsed` keeps at
/// most 6 bytes in each (`VarUInteger 7`).
fn load_var_uint(p: &mut CellParser, len_bits: usize) -> Result<u64> {
    let len = usize::from(p.load_u8(len_bits)?);
    ensure!(len <= 8, "VarUInteger longer than 8 bytes");
    Ok(if len == 0 { 0 } else { p.load_u64(len * 8)? })
}

#[cfg(test)]
mod tests {
    use super::{parse_boc, verify_transactions, ProvenTx, TonAddress, MAX_BOC_CELLS};
    use crate::lite::tl::{LiteResponse, TransactionList};

    /// The recorded history answer of `net` as transactions (not chained here).
    fn recorded(net: &str) -> Vec<ProvenTx> {
        let path = format!(
            "{}/tests/vectors/{net}/transactions.bin",
            env!("CARGO_MANIFEST_DIR")
        );
        let list = TransactionList::from_bytes(&std::fs::read(path).unwrap()).unwrap();
        let cells = parse_boc(&list.transactions).unwrap().roots;
        let tx = |cell: tonlib_core::cell::ArcCell| ProvenTx {
            lt: 0,
            hash: [0; 32],
            prev: (0, [0; 32]),
            now: 0,
            cell,
        };
        cells.into_iter().map(tx).collect()
    }

    /// Real transactions: StoreRoot is driven by internal messages of the
    /// family (their bodies start with an op `0x4751…`), a wallet by
    /// external ones. On a public network strangers also send any active
    /// address plain transfers with a text comment (op 0; the recorded
    /// history holds three with advertising): they are read like any other
    /// message and are not of the family.
    #[test]
    fn the_inbound_message_of_recorded_transactions_is_read() {
        let root = recorded("testnet");
        let mut internal = 0;
        for tx in &root {
            let Some(message) = tx.inbound().unwrap() else {
                continue;
            };
            assert_eq!(message.source.workchain, 0);
            assert!(!message.bounced);
            assert!(message.value > 0 && message.value < 1_000_000_000_000);
            // The deployment brought a StateInit and an empty body.
            if message.body.bit_len() > 0 {
                let op = message.body.parser().load_u32(32).unwrap();
                // A comment of a stranger, or a message of the family.
                assert!(op == 0 || op >> 16 == 0x4751, "op {op:#x}");
                internal += usize::from(op != 0);
            }
        }
        assert!(
            internal > 0,
            "no message of the family in {} transactions",
            root.len()
        );
        let wallet = recorded("mainnet");
        assert!(wallet.iter().any(|tx| tx.inbound().unwrap().is_none()));
        assert!(wallet.iter().all(|tx| tx.inbound().is_ok()));
    }

    #[test]
    fn a_boc_naming_a_missing_cell_is_refused_not_panicking() {
        // One cell (no data) whose reference names cell 5; then a root 3.
        let bad_ref = [
            0xb5, 0xee, 0x9c, 0x72, 0x01, 0x01, 1, 1, 0, 3, 0, 0x01, 0x00, 5,
        ];
        assert!(parse_boc(&bad_ref).is_err());
        let bad_root = [
            0xb5, 0xee, 0x9c, 0x72, 0x01, 0x01, 1, 1, 0, 2, 3, 0x00, 0x00,
        ];
        assert!(parse_boc(&bad_root).is_err());
        let huge = [
            0xb5, 0xee, 0x9c, 0x72, 0x04, 0x01, 0xff, 0xff, 0xff, 0xff, 0, 0, 0, 1,
        ];
        assert!(parse_boc(&huge).is_err());
        let fine = [
            0xb5, 0xee, 0x9c, 0x72, 0x01, 0x01, 1, 1, 0, 2, 0, 0x00, 0x00,
        ];
        assert!(parse_boc(&fine).is_ok());
    }

    /// Cells no root reaches, and more cells than an answer holds, are
    /// refused before the parser builds them (C-01 of the 22.11 check).
    #[test]
    fn a_boc_padded_with_cells_is_refused_before_the_parser() {
        // Root 0 without references; cell 1 is named by nothing.
        let padded = [
            0xb5, 0xee, 0x9c, 0x72, 0x01, 0x01, 2, 1, 0, 4, 0, 0x00, 0x00, 0x00, 0x00,
        ];
        let err = parse_boc(&padded).unwrap_err();
        assert!(err.to_string().contains("no root reaches"), "{err}");
        // The same two cells, the second named by the root: read.
        let named = [
            0xb5, 0xee, 0x9c, 0x72, 0x01, 0x01, 2, 1, 0, 5, 0, 0x01, 0x00, 1, 0x00, 0x00,
        ];
        assert!(parse_boc(&named).is_ok());
        // One cell more than the bound, in bytes enough for that many.
        let cells = (MAX_BOC_CELLS + 1) as u32;
        let mut many = vec![0xb5, 0xee, 0x9c, 0x72, 0x03, 0x04];
        many.extend(&cells.to_be_bytes()[1..]);
        many.extend([0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        many.resize(2 * MAX_BOC_CELLS + 64, 0);
        let err = parse_boc(&many).unwrap_err();
        assert!(err.is::<super::TooLarge>(), "{err}");
    }

    /// A chain of `n` empty cells as the bytes of a BoC, written by hand:
    /// built from cells, a long one overflows the stack of the test itself.
    fn chain(n: u32) -> Vec<u8> {
        let num = |v: u32| v.to_be_bytes()[1..].to_vec(); // 3-byte numbers
        let mut boc = vec![0xb5, 0xee, 0x9c, 0x72, 3, 4];
        boc.extend(num(n));
        boc.extend(num(1)); // one root
        boc.extend(num(0)); // no absent cells
        boc.extend((n * 5 - 3).to_be_bytes()); // tot_cells_size
        boc.extend(num(0)); // the root is cell 0
        for next in 1..n {
            boc.extend([1, 0]); // one reference, no data
            boc.extend(num(next));
        }
        boc.extend([0, 0]);
        boc
    }

    #[test]
    fn a_boc_deeper_than_ton_allows_is_refused() {
        // Depth 1024, as deep as TON builds, is read; one more is refused.
        assert!(parse_boc(&chain(1025)).is_ok());
        let err = parse_boc(&chain(1026)).unwrap_err();
        assert!(err.to_string().contains("deeper"), "{err}");
        // A chain of 200 000 cells from a server is refused before the
        // parser builds (and frees) it, on a stack where freeing it would
        // overflow it.
        let deep = TransactionList {
            ids: vec![],
            transactions: chain(200_000),
        };
        std::thread::Builder::new()
            .stack_size(2 << 20)
            .spawn(move || {
                let from = (0, [0; 32]);
                let err = verify_transactions(&TonAddress::NULL, from, &deep).unwrap_err();
                assert!(format!("{err:#}").contains("deeper"), "{err:#}");
            })
            .unwrap()
            .join()
            .unwrap();
    }
}
