//! The masterchain block chain from the embedded root
//! (`docs/ton-liteserver-proofs.md`, §2 items 1-3, §5.4).
//!
//! A forward `getBlockProof` link from a trusted key block to block `to` is
//! accepted as in `BlockProofLink::validate` of `ton-blockchain/ton`
//! (`crypto/block/check-proof.cpp`): the source key block's ConfigParam 34/28
//! give the masterchain validator subset, its `validator_set_hash` and
//! `catchain_seqno` must be the ones in the header of `to`, and signatures of
//! more than 2/3 of the subset's weight must sign `to`. Pure functions here;
//! [`TrustStore`] keeps the last proven key block in `state/ton-trust-<net>.json`.

use std::collections::HashSet;
use std::path::PathBuf;

use anyhow::{bail, ensure, Context, Result};
use ed25519_dalek::{Signature as EdSignature, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256, Sha512};
use tonlib_core::cell::{ArcCell, Cell};

use super::config::{Network, TrustRoot};
use super::proof::{child, hashmap_each, hashmap_get, merkle_proof, open, parse_boc, LoadU256};
use super::tl::{put_bytes, put_u32, simplex_candidate_block};
use super::tl::{BlockIdExt, BlockLink, PartialBlockProof, Signature, SignatureSet};
use super::Unsupported;

const MC_SHARD: u64 = 0x8000_0000_0000_0000;

/// A masterchain block proven by validator signatures from the embedded root.
/// Only this module creates it, so a `BlockRef` is always a proven block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockRef {
    id: BlockIdExt,
    gen_utime: u32,
    /// Key block seqno whose configuration governs this block (`id.seqno` if
    /// this block is a key block, else `prev_key_block_seqno` from `BlockInfo`;
    /// 0 for an embedded root or a trust file from an earlier build).
    config_key_seqno: u32,
}

impl BlockRef {
    /// The embedded `init_block` of the official config snapshot.
    pub fn init_block(network: Network) -> Self {
        Self {
            id: TrustRoot::embedded(network).init_block,
            gen_utime: 0,
            config_key_seqno: 0,
        }
    }

    pub fn id(&self) -> &BlockIdExt {
        &self.id
    }

    /// `gen_utime` from the proven header (0 for an embedded root).
    pub fn gen_utime(&self) -> u32 {
        self.gen_utime
    }

    /// Seqno of the key block whose network configuration governs this block
    /// (0 if unknown, e.g. embedded root or legacy trust file).
    pub fn config_key_seqno(&self) -> u32 {
        self.config_key_seqno
    }
}

/// What one verified `getBlockProof` answer proves.
#[derive(Clone, Copy, Debug)]
pub struct ChainEnd {
    /// The newest key block on the way: where the next request starts.
    pub key_block: BlockRef,
    /// The block the answer ends at (`to`).
    pub last: BlockRef,
}

/// Checks a `getBlockProof` answer that starts at the trusted key block
/// `trusted`: every link is forward, starts where the previous one ended, and
/// is signed by the validators of the previous key block.
pub fn verify_proof(trusted: &BlockRef, proof: &PartialBlockProof) -> Result<ChainEnd> {
    ensure!(
        proof.from == trusted.id,
        "proof does not start at the trusted key block"
    );
    ensure!(!proof.steps.is_empty(), "proof has no links");
    let (mut key_block, mut last) = (*trusted, *trusted);
    for (i, link) in proof.steps.iter().enumerate() {
        let (to, is_key) = verify_link(&last.id, link).with_context(|| format!("link #{i}"))?;
        if is_key {
            key_block = to;
        }
        last = to;
    }
    ensure!(
        last.id == proof.to,
        "chain does not end at the declared block"
    );
    Ok(ChainEnd { key_block, last })
}

/// One forward link from the proven key block `from`.
fn verify_link(from: &BlockIdExt, link: &BlockLink) -> Result<(BlockRef, bool)> {
    let BlockLink::Forward {
        to_key_block,
        from: link_from,
        to,
        dest_proof,
        config_proof,
        signatures,
    } = link
    else {
        bail!("backward links are not accepted");
    };
    ensure!(link_from == from, "link does not start at the proven block");
    ensure!(
        to.workchain == -1 && to.shard == MC_SHARD && to.seqno > from.seqno,
        "link does not go forward in the masterchain"
    );

    // Source: the key block's configuration, proven against its root hash.
    let src_root = parse_boc(config_proof)?.single_root()?;
    let src = merkle_proof(&src_root, &from.root_hash)?;
    let src_info = header(src, from)?;
    let (vset, shuffle) = key_block_validators(src)?;

    // Destination: the header of `to`.
    let dst_root = parse_boc(dest_proof)?.single_root()?;
    let info = header(merkle_proof(&dst_root, &to.root_hash)?, to)?;
    ensure!(info.key_block == *to_key_block, "wrong key block flag");
    // After a hardfork the old validators no longer sign: not a forgery.
    ensure!(
        info.vert_seqno == src_info.vert_seqno,
        Unsupported(format!(
            "hardfork (vert_seqno {} -> {})",
            src_info.vert_seqno, info.vert_seqno
        ))
    );

    let (cc_seqno, set_hash, sigs, message) = match signatures {
        SignatureSet::Ordinary {
            validator_set_hash,
            catchain_seqno,
            signatures,
        } => {
            // ton.blockId root_cell_hash:int256 file_hash:int256 = ton.BlockId
            let mut m = Vec::with_capacity(68);
            put_u32(&mut m, 0xc50b6e70);
            m.extend_from_slice(&to.root_hash);
            m.extend_from_slice(&to.file_hash);
            (*catchain_seqno, *validator_set_hash, signatures, m)
        }
        SignatureSet::Simplex {
            cc_seqno,
            validator_set_hash,
            signatures,
            session_id,
            slot,
            candidate,
        } => {
            ensure!(
                simplex_candidate_block(candidate)? == *to,
                "Simplex candidate is another block"
            );
            (
                *cc_seqno,
                *validator_set_hash,
                signatures,
                simplex_to_sign(session_id, *slot, candidate),
            )
        }
    };
    ensure!(
        cc_seqno as u32 == info.cc_seqno,
        "catchain_seqno is not the block's"
    );
    let subset = main_validators(&vset, shuffle, info.cc_seqno);
    let hash = validator_set_hash(info.cc_seqno, &subset);
    ensure!(
        hash == info.vset_hash && hash == set_hash as u32,
        "validator_set_hash does not match the validators of the key block"
    );
    check_signatures(&subset, &message, sigs)?;
    Ok((
        BlockRef {
            id: *to,
            gen_utime: info.gen_utime,
            config_key_seqno: if info.key_block {
                to.seqno
            } else {
                info.prev_key_block_seqno
            },
        },
        info.key_block,
    ))
}

/// `consensus.dataToSign session_id (consensus.simplex.finalizeVote
/// (consensus.candidateId slot sha256(candidate)))`, as `BlockSignatureSetSimplex::to_sign`.
fn simplex_to_sign(session_id: &[u8; 32], slot: i32, candidate: &[u8]) -> Vec<u8> {
    let mut vote = Vec::with_capacity(44);
    put_u32(&mut vote, 0x40a7e105); // consensus.simplex.finalizeVote
    put_u32(&mut vote, 0xb691cd3f); // consensus.candidateId
    vote.extend_from_slice(&slot.to_le_bytes());
    vote.extend_from_slice(&Sha256::digest(candidate));
    let mut m = Vec::with_capacity(88);
    put_u32(&mut m, 0xa8e33df8); // consensus.dataToSign
    m.extend_from_slice(session_id);
    put_bytes(&mut m, &vote);
    m
}

struct Header {
    key_block: bool,
    vert_seqno: u32,
    gen_utime: u32,
    vset_hash: u32,
    cc_seqno: u32,
    prev_key_block_seqno: u32,
}

/// `BlockInfo` of a masterchain block; its own id must be `id`.
fn header(block: &Cell, id: &BlockIdExt) -> Result<Header> {
    ensure!(block.parser().load_u32(32)? == 0x11ef55aa, "not a block");
    let mut p = child(block, 0)?.parser();
    ensure!(p.load_u32(32)? == 0x9bc7a987, "not BlockInfo");
    p.skip_bits(32)?; // version
    ensure!(!p.load_bit()?, "not a masterchain block");
    p.skip_bits(5)?; // after_merge .. want_merge
    let key_block = p.load_bit()?;
    p.skip_bits(1 + 8)?; // vert_seqno_incr, flags
    let seqno = p.load_u32(32)?;
    let vert_seqno = p.load_u32(32)?;
    ensure!(p.load_u8(2)? == 0, "not ShardIdent");
    let pfx = p.load_u8(6)?;
    let workchain = p.load_i32(32)?;
    let prefix = p.load_u64(64)?;
    ensure!(
        seqno == id.seqno
            && workchain == id.workchain
            && pfx == 0
            && prefix == 0
            && id.shard == MC_SHARD,
        "header is of another block"
    );
    let gen_utime = p.load_u32(32)?;
    p.skip_bits(128)?; // start_lt, end_lt
    let vset_hash = p.load_u32(32)?;
    let cc_seqno = p.load_u32(32)?;
    p.skip_bits(32)?; // min_ref_mc_seqno
    let prev_key_block_seqno = p.load_u32(32)?;
    Ok(Header {
        key_block,
        vert_seqno,
        gen_utime,
        vset_hash,
        cc_seqno,
        prev_key_block_seqno,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Validator {
    key: [u8; 32],
    weight: u64,
    adnl: [u8; 32],
}

struct ValidatorSet {
    main: usize,
    list: Vec<Validator>,
}

/// ConfigParam 34 (current validators) and 28 (`shuffle_mc_validators`) from
/// `McBlockExtra.config` of a key block.
fn key_block_validators(block: &Cell) -> Result<(ValidatorSet, bool)> {
    let extra = child(block, 3)?;
    let mut p = extra.parser();
    ensure!(p.load_u32(32)? == 0x4a33f6fd, "not BlockExtra");
    p.skip_bits(512)?; // rand_seed, created_by
    ensure!(p.load_bit()?, "no McBlockExtra");
    let mut p = child(extra, 3)?.parser();
    ensure!(p.load_u16(16)? == 0xcca5, "not McBlockExtra");
    ensure!(p.load_bit()?, "source block is not a key block");
    p.load_maybe_cell_ref()?; // shard_hashes
    p.load_maybe_cell_ref()?; // shard_fees root
    for _ in 0..2 {
        // shard_fees extra: fees and create CurrencyCollection
        p.load_coins()?;
        p.load_maybe_cell_ref()?;
    }
    p.next_reference()?; // prev_blk_signatures, recover_create_msg, mint_msg
    p.skip_bits(256)?; // config_addr
    let config = p.next_reference()?;
    let param = |n: u32| -> Result<ArcCell> {
        hashmap_get(&config, &n.to_be_bytes(), 32, false, |p| {
            Ok(p.next_reference()?)
        })?
        .with_context(|| format!("no ConfigParam {n}"))
    };

    let cc = param(28)?;
    let mut p = open(&cc)?.parser();
    let shuffle = match p.load_u8(8)? {
        0xc1 => false,
        0xc2 => {
            ensure!(
                p.load_u8(7)? == 0,
                Unsupported("CatchainConfig flags".into())
            );
            p.load_bit()?
        }
        tag => bail!(Unsupported(format!("CatchainConfig {tag:#x}"))),
    };

    // The key block is proven: a record we cannot read is a new format.
    let vs = param(34)?;
    let mut p = open(&vs)?.parser();
    let tag = p.load_u8(8)?;
    ensure!(tag == 0x12, Unsupported(format!("ValidatorSet {tag:#x}")));
    p.skip_bits(64)?; // utime_since, utime_until
    let total = p.load_u16(16)? as usize;
    let main = p.load_u16(16)? as usize;
    let total_weight = p.load_u64(64)?;
    ensure!(main >= 1 && main <= total, "bad validator count");
    let dict = p.load_maybe_cell_ref()?.context("empty validator list")?;
    let mut list = Vec::with_capacity(total);
    hashmap_each(open(&dict)?, 16, 0, &mut |i, p| {
        ensure!(i as usize == list.len(), "validator index gap");
        let tag = p.load_u8(8)?;
        ensure!(
            tag == 0x53 || tag == 0x73,
            Unsupported(format!("ValidatorDescr {tag:#x}"))
        );
        ensure!(
            p.load_u32(32)? == 0x8e81278a,
            Unsupported("validator key is not ed25519".into())
        );
        let key = p.load_u256()?;
        let weight = p.load_u64(64)?;
        let adnl = if tag == 0x73 { p.load_u256()? } else { [0; 32] };
        ensure!(weight > 0, "zero validator weight");
        list.push(Validator { key, weight, adnl });
        Ok(())
    })?;
    ensure!(list.len() == total, "validator list is not `total` long");
    let sum = list.iter().try_fold(0u64, |s, v| s.checked_add(v.weight));
    ensure!(sum == Some(total_weight), "total_weight is not the sum");
    Ok((ValidatorSet { main, list }, shuffle))
}

/// The masterchain subset, as `Config::do_compute_validator_set` for the
/// masterchain: the first `main` validators, shuffled by `ValidatorSetPRNG`
/// when ConfigParam 28 asks so.
fn main_validators(vset: &ValidatorSet, shuffle: bool, cc_seqno: u32) -> Vec<Validator> {
    let count = vset.main.min(vset.list.len());
    if !shuffle {
        return vset.list[..count].to_vec();
    }
    // validator_set_descr: zero seed, shard, workchain, cc_seqno (big-endian).
    let mut descr = [0u8; 48];
    descr[32..40].copy_from_slice(&MC_SHARD.to_be_bytes());
    descr[40..44].copy_from_slice(&(-1i32).to_be_bytes());
    descr[44..48].copy_from_slice(&cc_seqno.to_be_bytes());
    let (mut hash, mut pos) = ([0u8; 64], 8);
    let mut next_ranged = |range: u64| {
        if pos == 8 {
            hash.copy_from_slice(&Sha512::digest(descr));
            for b in descr[..32].iter_mut().rev() {
                *b = b.wrapping_add(1);
                if *b != 0 {
                    break;
                }
            }
            pos = 0;
        }
        let y = u64::from_be_bytes(hash[pos * 8..pos * 8 + 8].try_into().unwrap());
        pos += 1;
        ((u128::from(range) * u128::from(y)) >> 64) as usize
    };
    let mut idx = vec![0usize; count];
    for i in 0..count {
        let j = next_ranged(i as u64 + 1);
        idx[i] = idx[j];
        idx[j] = i;
    }
    idx.into_iter().map(|i| vset.list[i].clone()).collect()
}

/// `compute_validator_set_hash` (`crypto/block/block.cpp`): CRC32C of the TL
/// of `test0.validatorSet cc_seqno [key weight adnl]`.
fn validator_set_hash(cc_seqno: u32, nodes: &[Validator]) -> u32 {
    let mut b = Vec::with_capacity(12 + nodes.len() * 72);
    put_u32(&mut b, -1877581587i32 as u32);
    put_u32(&mut b, cc_seqno);
    put_u32(&mut b, nodes.len() as u32);
    for n in nodes {
        b.extend_from_slice(&n.key);
        b.extend_from_slice(&n.weight.to_le_bytes());
        b.extend_from_slice(&n.adnl);
    }
    crc::Crc::<u32>::new(&crc::CRC_32_ISCSI).checksum(&b)
}

/// `pub.ed25519` short id: SHA-256 of the boxed key.
fn node_id(key: &[u8; 32]) -> [u8; 32] {
    Sha256::new()
        .chain_update(0x4813b4c6u32.to_le_bytes())
        .chain_update(key)
        .finalize()
        .into()
}

/// As `BlockSignatureSetBase::check_signatures_impl`: every signature is of a
/// distinct validator of `set` and valid; their weight is more than 2/3.
fn check_signatures(set: &[Validator], message: &[u8], sigs: &[Signature]) -> Result<()> {
    let ids: Vec<[u8; 32]> = set.iter().map(|v| node_id(&v.key)).collect();
    let mut seen = HashSet::new();
    let mut signed = 0u128;
    for sig in sigs {
        ensure!(seen.insert(sig.node_id_short), "duplicate signer");
        let i = ids
            .iter()
            .position(|id| *id == sig.node_id_short)
            .context("signer is not in the validator set")?;
        let s: [u8; 64] = sig
            .signature
            .as_slice()
            .try_into()
            .context("signature size")?;
        VerifyingKey::from_bytes(&set[i].key)?
            .verify_strict(message, &EdSignature::from_bytes(&s))
            .context("bad validator signature")?;
        signed += u128::from(set[i].weight);
    }
    let total: u128 = set.iter().map(|v| u128::from(v.weight)).sum();
    ensure!(signed * 3 > total * 2, "signed weight is not above 2/3");
    Ok(())
}

/// The trust cache `state/ton-trust-<net>.json`: the newest proven key block and
/// head. It starts from the embedded root (`init_block`, or the newer
/// accelerator the build carries); a missing, damaged, other-network or
/// other-root file (a network reset, a hardfork in a launcher update) falls
/// back to it. The stored blocks only move forward.
pub struct TrustStore {
    network: Network,
    /// `init_block.root_hash` of the embedded root, hex: the root the stored
    /// blocks are proven from.
    root: String,
    path: PathBuf,
    key_block: BlockRef,
    head: Option<BlockRef>,
}

#[derive(Serialize, Deserialize)]
struct TrustFile {
    network: String,
    /// Absent in files of earlier builds: they start once from the root.
    #[serde(default)]
    root: String,
    key_block: SavedBlock,
    head: Option<SavedBlock>,
}

#[derive(Serialize, Deserialize)]
struct SavedBlock {
    seqno: u32,
    root_hash: String,
    file_hash: String,
    gen_utime: u32,
    #[serde(default, skip_serializing_if = "is_zero")]
    config_key_seqno: u32,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

impl SavedBlock {
    fn new(b: &BlockRef) -> Self {
        Self {
            seqno: b.id.seqno,
            root_hash: hex::encode(b.id.root_hash),
            file_hash: hex::encode(b.id.file_hash),
            gen_utime: b.gen_utime,
            config_key_seqno: b.config_key_seqno,
        }
    }

    fn block(&self) -> Result<BlockRef> {
        let h = |s: &str| -> Result<[u8; 32]> {
            hex::decode(s)?
                .try_into()
                .map_err(|_| anyhow::anyhow!("hash size"))
        };
        Ok(BlockRef {
            id: BlockIdExt {
                workchain: -1,
                shard: MC_SHARD,
                seqno: self.seqno,
                root_hash: h(&self.root_hash)?,
                file_hash: h(&self.file_hash)?,
            },
            gen_utime: self.gen_utime,
            config_key_seqno: self.config_key_seqno,
        })
    }
}

impl TrustStore {
    pub fn open(network: Network, path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let embedded = TrustRoot::embedded(network);
        let root = hex::encode(embedded.init_block.root_hash);
        let start = BlockRef {
            id: embedded.accelerator,
            gen_utime: 0,
            config_key_seqno: 0,
        };
        let saved = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice::<TrustFile>(&b).ok())
            .filter(|f| f.network == network.name() && f.root == root)
            .and_then(|f| {
                let key = f.key_block.block().ok()?;
                let head = f.head.map(|h| h.block()).transpose().ok()?;
                Some((key, head))
            })
            .filter(|(key, _)| key.id.seqno > start.id.seqno);
        let (key_block, head) = saved.unwrap_or((start, None));
        Self {
            network,
            root,
            path,
            key_block,
            head,
        }
    }

    /// Where the next `getBlockProof` starts.
    pub fn key_block(&self) -> &BlockRef {
        &self.key_block
    }

    pub fn head(&self) -> Option<&BlockRef> {
        self.head.as_ref()
    }

    /// Verifies a `getBlockProof` answer from [`Self::key_block`], moves the
    /// store forward and saves it. Returns the block the answer proves.
    pub fn advance(&mut self, proof: &PartialBlockProof) -> Result<BlockRef> {
        let end = verify_proof(&self.key_block, proof)?;
        self.record(end)
    }

    /// Advances only `key_block` when a partial catch-up chain made forward
    /// progress before failing, without touching `head`.
    pub(super) fn record_key_block(&mut self, kb: BlockRef) {
        if kb.id.seqno > self.key_block.id.seqno {
            self.key_block = kb;
            if let Err(e) = self.save() {
                eprintln!("state/ton-trust: {e:#}");
            }
        }
    }

    /// Saves a chain end that [`verify_proof`] proved from this store's key
    /// block (or from a key block proven after it). `key_block` is kept
    /// monotonic so a concurrent partial key-block advance (or a skipped
    /// config-only key block) never causes a proven newer head to be rejected.
    pub(super) fn record(&mut self, end: ChainEnd) -> Result<BlockRef> {
        if let Some(head) = &self.head {
            ensure!(
                end.last.id.seqno >= head.id.seqno,
                "block is older than the proven head"
            );
        }
        if end.key_block.id.seqno > self.key_block.id.seqno {
            self.key_block = end.key_block;
        }
        self.head = Some(end.last);
        // The mark holds in memory for this session; a failed write
        // stops no proven read.
        if let Err(e) = self.save() {
            eprintln!("state/ton-trust: {e:#}");
        }
        Ok(end.last)
    }

    fn save(&self) -> Result<()> {
        let file = TrustFile {
            network: self.network.name().into(),
            root: self.root.clone(),
            key_block: SavedBlock::new(&self.key_block),
            head: self.head.as_ref().map(SavedBlock::new),
        };
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        write_synced(&self.path, &serde_json::to_vec_pretty(&file)?)
    }
}

/// Replaces a state file through a unique synced temporary file and a rename:
/// concurrent writers never collide on a shared `.tmp` path, and a power cut
/// leaves the old record or the new one, never a torn one.
pub(crate) fn write_synced(path: &std::path::Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut name = path
        .file_name()
        .context("state path has no file name")?
        .to_owned();
    let unique = NEXT.fetch_add(1, Ordering::Relaxed);
    name.push(format!(".{}-{unique}.tmp", std::process::id()));
    let tmp = path.with_file_name(name);
    let written = (|| -> Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, path)?;
        Ok(())
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    fn signer(i: u8, weight: u64) -> (SigningKey, Validator) {
        let sk = SigningKey::from_bytes(&[i; 32]);
        let key = sk.verifying_key().to_bytes();
        (
            sk,
            Validator {
                key,
                weight,
                adnl: [0; 32],
            },
        )
    }

    fn sign(sk: &SigningKey, msg: &[u8]) -> Signature {
        Signature {
            node_id_short: node_id(&sk.verifying_key().to_bytes()),
            signature: sk.sign(msg).to_bytes().to_vec(),
        }
    }

    #[test]
    fn weight_must_be_strictly_above_two_thirds() {
        let msg = b"block";
        let keys: Vec<_> = (1..=3).map(|i| signer(i, 10)).collect();
        let set: Vec<Validator> = keys.iter().map(|k| k.1.clone()).collect();
        let sigs: Vec<Signature> = keys.iter().map(|k| sign(&k.0, msg)).collect();
        // 20 of 30 is exactly 2/3: rejected; 30 of 30 is accepted.
        assert!(check_signatures(&set, msg, &sigs[..2]).is_err());
        check_signatures(&set, msg, &sigs).unwrap();
        // 21 of 31 is above 2/3.
        let mut heavy = set.clone();
        heavy[0].weight = 11;
        check_signatures(&heavy, msg, &sigs[..2]).unwrap();
        // A duplicate signer does not count twice.
        let dup = [sigs[0].clone(), sigs[0].clone(), sigs[1].clone()];
        assert!(check_signatures(&set, msg, &dup).is_err());
        // A signer outside the set is rejected, even with enough weight.
        let mut extra = sigs.clone();
        extra.push(sign(&signer(9, 1).0, msg));
        assert!(check_signatures(&set, msg, &extra).is_err());
    }

    #[test]
    fn validator_set_hash_depends_on_every_field() {
        let set: Vec<Validator> = (1..=3).map(|i| signer(i, 10).1).collect();
        let h = validator_set_hash(7, &set);
        assert_ne!(h, validator_set_hash(8, &set));
        let mut other = set.clone();
        other[1].weight += 1;
        assert_ne!(h, validator_set_hash(7, &other));
        other.swap(0, 1);
        assert_ne!(h, validator_set_hash(7, &other));
    }
}
