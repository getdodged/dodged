//! TL of `lite_api.tl` for the reads L1 needs: requests are encoded here, raw
//! responses are decoded here. Constructor ids are CRC32 of the declarations in
//! `ton-blockchain/ton` `tl/generate/scheme/lite_api.tl` (checked 04.11.2026).
//! Decoding is only parsing: nothing here proves anything.

/// Largest TL `bytes` field accepted (TL cannot encode more than 2^24 - 1).
const MAX_BYTES: usize = (1 << 24) - 1;

const BOOL_TRUE: u32 = 0x997275b5;
const BOOL_FALSE: u32 = 0xbc799737;
const ERROR: u32 = 0xbba9e148;
const MASTERCHAIN_INFO: u32 = 0x85832881;
const ACCOUNT_STATE: u32 = 0x7079c751;
const TRANSACTION_LIST: u32 = 0x6f26c60b;
const PARTIAL_BLOCK_PROOF: u32 = 0x8ed0d2c1;
const BLOCK_LINK_BACK: u32 = 0xef7e1bef;
const BLOCK_LINK_FORWARD: u32 = 0x520fce1c;
const SIGNATURE_SET_ORDINARY: u32 = 0xf644a6e6;
const SIGNATURE_SET_SIMPLEX: u32 = 0xac249800;
const SEND_MSG_STATUS: u32 = 0x3950e597;
const CONFIG_INFO: u32 = 0xae7b272f;
pub(crate) const QUERY: u32 = 0x798c06df;

#[derive(Debug, PartialEq, Eq)]
pub enum TlError {
    /// The server answered `liteServer.error`.
    Server {
        code: i32,
        message: String,
    },
    Truncated,
    UnknownConstructor(u32),
    TrailingBytes,
    BadLength,
}

impl std::fmt::Display for TlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TlError::Server { code, message } => write!(f, "liteserver error {code}: {message}"),
            TlError::Truncated => f.write_str("TL value truncated"),
            TlError::UnknownConstructor(id) => write!(f, "unknown TL constructor {id:#010x}"),
            TlError::TrailingBytes => f.write_str("trailing bytes after TL value"),
            TlError::BadLength => f.write_str("bad TL length prefix"),
        }
    }
}

impl std::error::Error for TlError {}

/// `tonNode.blockIdExt`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockIdExt {
    pub workchain: i32,
    pub shard: u64,
    pub seqno: u32,
    pub root_hash: [u8; 32],
    pub file_hash: [u8; 32],
}

/// `tonNode.zeroStateIdExt`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ZeroStateIdExt {
    pub workchain: i32,
    pub root_hash: [u8; 32],
    pub file_hash: [u8; 32],
}

/// `liteServer.accountId`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AccountId {
    pub workchain: i32,
    pub id: [u8; 32],
}

/// The lite_api methods of L1: the reads and `sendMessage` (stage 5).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LiteRequest {
    MasterchainInfo,
    /// `target = None` asks for the proof up to the server's last block.
    BlockProof {
        known: BlockIdExt,
        target: Option<BlockIdExt>,
    },
    AccountState {
        block: BlockIdExt,
        account: AccountId,
    },
    /// Up to `count` transactions, newest first, starting at `(lt, hash)`.
    Transactions {
        count: u32,
        account: AccountId,
        lt: u64,
        hash: [u8; 32],
    },
    /// A signed external message BoC for the network (`liteServer.sendMessage`).
    SendMessage {
        body: Vec<u8>,
    },
    /// The configuration parameters `params` of masterchain block `block`
    /// (`liteServer.getConfigParams`, mode 0: from its state).
    ConfigParams {
        block: BlockIdExt,
        params: Vec<i32>,
    },
}

impl LiteRequest {
    pub fn method(&self) -> &'static str {
        match self {
            LiteRequest::MasterchainInfo => "getMasterchainInfo",
            LiteRequest::BlockProof { .. } => "getBlockProof",
            LiteRequest::AccountState { .. } => "getAccountState",
            LiteRequest::Transactions { .. } => "getTransactions",
            LiteRequest::SendMessage { .. } => "sendMessage",
            LiteRequest::ConfigParams { .. } => "getConfigParams",
        }
    }

    /// The boxed TL function, as carried inside `liteServer.query`.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut w = Vec::new();
        match self {
            LiteRequest::MasterchainInfo => put_u32(&mut w, 0x89b5e62e),
            LiteRequest::BlockProof { known, target } => {
                put_u32(&mut w, 0x8aea9c44);
                put_u32(&mut w, u32::from(target.is_some()));
                put_block(&mut w, known);
                if let Some(target) = target {
                    put_block(&mut w, target);
                }
            }
            LiteRequest::AccountState { block, account } => {
                put_u32(&mut w, 0x6b890e25);
                put_block(&mut w, block);
                put_account(&mut w, account);
            }
            LiteRequest::Transactions {
                count,
                account,
                lt,
                hash,
            } => {
                put_u32(&mut w, 0x1c40e7a1);
                put_u32(&mut w, *count);
                put_account(&mut w, account);
                w.extend_from_slice(&lt.to_le_bytes());
                w.extend_from_slice(hash);
            }
            LiteRequest::SendMessage { body } => {
                put_u32(&mut w, 0x690ad482);
                put_bytes(&mut w, body);
            }
            LiteRequest::ConfigParams { block, params } => {
                put_u32(&mut w, 0x2a111c19);
                put_u32(&mut w, 0); // mode
                put_block(&mut w, block);
                put_u32(&mut w, params.len() as u32);
                for param in params {
                    w.extend_from_slice(&param.to_le_bytes());
                }
            }
        }
        w
    }
}

/// `request` behind `liteServer.waitMasterchainSeqno`: the server answers it
/// once it has masterchain block `seqno`, or fails after `timeout_ms`.
pub fn wait_for(seqno: u32, timeout_ms: u32, request: &LiteRequest) -> Vec<u8> {
    let mut w = Vec::new();
    put_u32(&mut w, 0xbaeab892);
    put_u32(&mut w, seqno);
    put_u32(&mut w, timeout_ms);
    w.extend(request.to_bytes());
    w
}

/// `liteServer.masterchainInfo`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MasterchainInfo {
    pub last: BlockIdExt,
    pub state_root_hash: [u8; 32],
    pub init: ZeroStateIdExt,
}

/// `liteServer.sendMsgStatus`: the server took the message (it proves nothing
/// about its inclusion; the result is read back with proofs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SendMsgStatus {
    pub status: i32,
}

/// `liteServer.accountState`: the proofs stay raw BoC bytes for the verifier.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountState {
    pub id: BlockIdExt,
    pub shardblk: BlockIdExt,
    pub shard_proof: Vec<u8>,
    pub proof: Vec<u8>,
    pub state: Vec<u8>,
}

/// `liteServer.transactionList`: `transactions` is one BoC with all roots.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransactionList {
    pub ids: Vec<BlockIdExt>,
    pub transactions: Vec<u8>,
}

/// `liteServer.configInfo`: `state_proof` proves the state hash of block
/// `id`, `config_proof` the parameters in that state (raw BoC bytes).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigInfo {
    pub mode: u32,
    pub id: BlockIdExt,
    pub state_proof: Vec<u8>,
    pub config_proof: Vec<u8>,
}

/// `liteServer.partialBlockProof`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PartialBlockProof {
    pub complete: bool,
    pub from: BlockIdExt,
    pub to: BlockIdExt,
    pub steps: Vec<BlockLink>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlockLink {
    Back {
        to_key_block: bool,
        from: BlockIdExt,
        to: BlockIdExt,
        dest_proof: Vec<u8>,
        proof: Vec<u8>,
        state_proof: Vec<u8>,
    },
    Forward {
        to_key_block: bool,
        from: BlockIdExt,
        to: BlockIdExt,
        dest_proof: Vec<u8>,
        config_proof: Vec<u8>,
        signatures: SignatureSet,
    },
}

impl BlockLink {
    pub fn ends(&self) -> (&BlockIdExt, &BlockIdExt) {
        match self {
            BlockLink::Back { from, to, .. } | BlockLink::Forward { from, to, .. } => (from, to),
        }
    }
}

/// `liteServer.signature`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signature {
    pub node_id_short: [u8; 32],
    pub signature: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SignatureSet {
    Ordinary {
        validator_set_hash: i32,
        catchain_seqno: i32,
        signatures: Vec<Signature>,
    },
    Simplex {
        cc_seqno: i32,
        validator_set_hash: i32,
        signatures: Vec<Signature>,
        session_id: [u8; 32],
        slot: i32,
        candidate: Vec<u8>,
    },
}

/// A decodable boxed response; `liteServer.error` becomes [`TlError::Server`].
pub trait LiteResponse: Sized {
    const ID: u32;
    fn read_body(r: &mut Reader<'_>) -> Result<Self, TlError>;

    fn from_bytes(bytes: &[u8]) -> Result<Self, TlError> {
        let mut r = Reader(bytes);
        let value = match r.u32()? {
            ERROR => {
                let code = r.i32()?;
                let message = String::from_utf8_lossy(r.bytes()?).into_owned();
                return Err(TlError::Server { code, message });
            }
            id if id == Self::ID => Self::read_body(&mut r)?,
            id => return Err(TlError::UnknownConstructor(id)),
        };
        if !r.0.is_empty() {
            return Err(TlError::TrailingBytes);
        }
        Ok(value)
    }
}

impl LiteResponse for MasterchainInfo {
    const ID: u32 = MASTERCHAIN_INFO;
    fn read_body(r: &mut Reader<'_>) -> Result<Self, TlError> {
        Ok(Self {
            last: r.block()?,
            state_root_hash: r.int256()?,
            init: ZeroStateIdExt {
                workchain: r.i32()?,
                root_hash: r.int256()?,
                file_hash: r.int256()?,
            },
        })
    }
}

impl LiteResponse for SendMsgStatus {
    const ID: u32 = SEND_MSG_STATUS;
    fn read_body(r: &mut Reader<'_>) -> Result<Self, TlError> {
        Ok(Self { status: r.i32()? })
    }
}

impl LiteResponse for AccountState {
    const ID: u32 = ACCOUNT_STATE;
    fn read_body(r: &mut Reader<'_>) -> Result<Self, TlError> {
        Ok(Self {
            id: r.block()?,
            shardblk: r.block()?,
            shard_proof: r.bytes()?.to_vec(),
            proof: r.bytes()?.to_vec(),
            state: r.bytes()?.to_vec(),
        })
    }
}

impl LiteResponse for ConfigInfo {
    const ID: u32 = CONFIG_INFO;
    fn read_body(r: &mut Reader<'_>) -> Result<Self, TlError> {
        Ok(Self {
            mode: r.u32()?,
            id: r.block()?,
            state_proof: r.bytes()?.to_vec(),
            config_proof: r.bytes()?.to_vec(),
        })
    }
}

impl LiteResponse for TransactionList {
    const ID: u32 = TRANSACTION_LIST;
    fn read_body(r: &mut Reader<'_>) -> Result<Self, TlError> {
        Ok(Self {
            ids: r.vector(80, Reader::block)?,
            transactions: r.bytes()?.to_vec(),
        })
    }
}

impl LiteResponse for PartialBlockProof {
    const ID: u32 = PARTIAL_BLOCK_PROOF;
    fn read_body(r: &mut Reader<'_>) -> Result<Self, TlError> {
        Ok(Self {
            complete: r.bool()?,
            from: r.block()?,
            to: r.block()?,
            steps: r.vector(4, Reader::block_link)?,
        })
    }
}

/// A cursor over untrusted TL bytes.
pub struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], TlError> {
        if self.0.len() < n {
            return Err(TlError::Truncated);
        }
        let (head, tail) = self.0.split_at(n);
        self.0 = tail;
        Ok(head)
    }

    fn u32(&mut self) -> Result<u32, TlError> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn i32(&mut self) -> Result<i32, TlError> {
        Ok(self.u32()? as i32)
    }

    fn u64(&mut self) -> Result<u64, TlError> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }

    fn int256(&mut self) -> Result<[u8; 32], TlError> {
        Ok(self.take(32)?.try_into().unwrap())
    }

    fn bool(&mut self) -> Result<bool, TlError> {
        match self.u32()? {
            BOOL_TRUE => Ok(true),
            BOOL_FALSE => Ok(false),
            id => Err(TlError::UnknownConstructor(id)),
        }
    }

    fn bytes(&mut self) -> Result<&'a [u8], TlError> {
        let first = self.take(1)?[0];
        let (len, head) = match first {
            0..=253 => (first as usize, 1),
            254 => {
                let l = self.take(3)?;
                (
                    l[0] as usize | (l[1] as usize) << 8 | (l[2] as usize) << 16,
                    4,
                )
            }
            255 => return Err(TlError::BadLength),
        };
        let data = self.take(len)?;
        self.take((4 - (head + len) % 4) % 4)?;
        Ok(data)
    }

    /// A TL vector; `min_item` bytes per element bounds the count by the input.
    fn vector<T>(
        &mut self,
        min_item: usize,
        item: fn(&mut Self) -> Result<T, TlError>,
    ) -> Result<Vec<T>, TlError> {
        let n = self.u32()? as usize;
        if n > self.0.len() / min_item {
            return Err(TlError::BadLength);
        }
        (0..n).map(|_| item(self)).collect()
    }

    fn block(&mut self) -> Result<BlockIdExt, TlError> {
        Ok(BlockIdExt {
            workchain: self.i32()?,
            shard: self.u64()?,
            seqno: self.u32()?,
            root_hash: self.int256()?,
            file_hash: self.int256()?,
        })
    }

    fn signature(&mut self) -> Result<Signature, TlError> {
        Ok(Signature {
            node_id_short: self.int256()?,
            signature: self.bytes()?.to_vec(),
        })
    }

    fn block_link(&mut self) -> Result<BlockLink, TlError> {
        match self.u32()? {
            BLOCK_LINK_BACK => Ok(BlockLink::Back {
                to_key_block: self.bool()?,
                from: self.block()?,
                to: self.block()?,
                dest_proof: self.bytes()?.to_vec(),
                proof: self.bytes()?.to_vec(),
                state_proof: self.bytes()?.to_vec(),
            }),
            BLOCK_LINK_FORWARD => Ok(BlockLink::Forward {
                to_key_block: self.bool()?,
                from: self.block()?,
                to: self.block()?,
                dest_proof: self.bytes()?.to_vec(),
                config_proof: self.bytes()?.to_vec(),
                signatures: self.signature_set()?,
            }),
            id => Err(TlError::UnknownConstructor(id)),
        }
    }

    fn signature_set(&mut self) -> Result<SignatureSet, TlError> {
        match self.u32()? {
            SIGNATURE_SET_ORDINARY => Ok(SignatureSet::Ordinary {
                validator_set_hash: self.i32()?,
                catchain_seqno: self.i32()?,
                signatures: self.vector(36, Self::signature)?,
            }),
            SIGNATURE_SET_SIMPLEX => Ok(SignatureSet::Simplex {
                cc_seqno: self.i32()?,
                validator_set_hash: self.i32()?,
                signatures: self.vector(36, Self::signature)?,
                session_id: self.int256()?,
                slot: self.i32()?,
                candidate: self.bytes()?.to_vec(),
            }),
            id => Err(TlError::UnknownConstructor(id)),
        }
    }
}

/// The block of a Simplex `candidate`: a boxed `consensus.CandidateHashData`
/// of `ton_api.tl` (ordinary or empty), with nothing after it.
pub fn simplex_candidate_block(candidate: &[u8]) -> Result<BlockIdExt, TlError> {
    let mut r = Reader(candidate);
    let block = match r.u32()? {
        0xe8f9bcdc => {
            // candidateHashDataOrdinary block collated_file_hash parent
            let block = r.block()?;
            r.int256()?;
            match r.u32()? {
                0x1a4b9af1 => {
                    // candidateParent id:consensus.CandidateId (boxed)
                    match r.u32()? {
                        0xb691cd3f => {}
                        id => return Err(TlError::UnknownConstructor(id)),
                    }
                    r.take(36)?;
                }
                0x22cbcca9 => {} // candidateWithoutParents
                id => return Err(TlError::UnknownConstructor(id)),
            }
            block
        }
        0x72b4d933 => {
            // candidateHashDataEmpty block parent:consensus.candidateId (bare)
            let block = r.block()?;
            r.take(36)?;
            block
        }
        id => return Err(TlError::UnknownConstructor(id)),
    };
    if !r.0.is_empty() {
        return Err(TlError::TrailingBytes);
    }
    Ok(block)
}

pub(crate) fn put_u32(w: &mut Vec<u8>, v: u32) {
    w.extend_from_slice(&v.to_le_bytes());
}

/// TL `bytes`: short or long length prefix, zero padding to 4.
pub(crate) fn put_bytes(w: &mut Vec<u8>, data: &[u8]) {
    assert!(data.len() <= MAX_BYTES, "TL bytes too long");
    let head = if data.len() < 254 {
        w.push(data.len() as u8);
        1
    } else {
        w.push(254);
        w.extend_from_slice(&(data.len() as u32).to_le_bytes()[..3]);
        4
    };
    w.extend_from_slice(data);
    w.resize(w.len() + (4 - (head + data.len()) % 4) % 4, 0);
}

fn put_block(w: &mut Vec<u8>, b: &BlockIdExt) {
    w.extend_from_slice(&b.workchain.to_le_bytes());
    w.extend_from_slice(&b.shard.to_le_bytes());
    w.extend_from_slice(&b.seqno.to_le_bytes());
    w.extend_from_slice(&b.root_hash);
    w.extend_from_slice(&b.file_hash);
}

fn put_account(w: &mut Vec<u8>, a: &AccountId) {
    w.extend_from_slice(&a.workchain.to_le_bytes());
    w.extend_from_slice(&a.id);
}

/// Splits one `(int256, bytes)` TL body (the ADNL query/answer layout).
pub(crate) fn read_id_bytes(body: &[u8]) -> Result<([u8; 32], &[u8]), TlError> {
    let mut r = Reader(body);
    let id = r.int256()?;
    let data = r.bytes()?;
    if !r.0.is_empty() {
        return Err(TlError::TrailingBytes);
    }
    Ok((id, data))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_round_trip_short_and_long() {
        for len in [0usize, 1, 3, 253, 254, 255, 70_000] {
            let data: Vec<u8> = (0..len).map(|i| i as u8).collect();
            let mut w = Vec::new();
            put_bytes(&mut w, &data);
            assert_eq!(w.len() % 4, 0);
            let mut r = Reader(&w);
            assert_eq!(r.bytes().unwrap(), &data[..]);
            assert!(r.0.is_empty());
        }
    }

    #[test]
    fn send_message_is_encoded_and_its_status_read() {
        let req = LiteRequest::SendMessage { body: vec![7; 5] };
        assert_eq!(hex::encode(req.to_bytes()), "82d40a690507070707070000");
        let mut w = Vec::new();
        put_u32(&mut w, SEND_MSG_STATUS);
        w.extend_from_slice(&1i32.to_le_bytes());
        assert_eq!(
            SendMsgStatus::from_bytes(&w),
            Ok(SendMsgStatus { status: 1 })
        );
    }

    #[test]
    fn config_params_are_encoded_and_their_answer_read() {
        let block = BlockIdExt {
            workchain: -1,
            shard: 1 << 63,
            seqno: 7,
            root_hash: [1; 32],
            file_hash: [2; 32],
        };
        let req = LiteRequest::ConfigParams {
            block,
            params: vec![18, 21, 25],
        };
        let mut want = hex::decode("191c112a00000000ffffffff000000000000008007000000").unwrap();
        want.extend([1; 32]);
        want.extend([2; 32]);
        want.extend(hex::decode("03000000120000001500000019000000").unwrap());
        assert_eq!(req.to_bytes(), want);
        let mut w = Vec::new();
        put_u32(&mut w, CONFIG_INFO);
        put_u32(&mut w, 0);
        put_block(&mut w, &block);
        put_bytes(&mut w, b"state");
        put_bytes(&mut w, b"config");
        assert_eq!(
            ConfigInfo::from_bytes(&w),
            Ok(ConfigInfo {
                mode: 0,
                id: block,
                state_proof: b"state".to_vec(),
                config_proof: b"config".to_vec(),
            })
        );
    }

    #[test]
    fn server_error_is_reported() {
        let mut w = Vec::new();
        put_u32(&mut w, ERROR);
        w.extend_from_slice(&651i32.to_le_bytes());
        put_bytes(&mut w, b"block not found");
        assert_eq!(
            MasterchainInfo::from_bytes(&w),
            Err(TlError::Server {
                code: 651,
                message: "block not found".into()
            })
        );
    }

    #[test]
    fn malformed_input_is_rejected_not_panicking() {
        assert_eq!(MasterchainInfo::from_bytes(&[]), Err(TlError::Truncated));
        let mut w = Vec::new();
        put_u32(&mut w, TRANSACTION_LIST);
        put_u32(&mut w, u32::MAX); // absurd vector length
        assert_eq!(TransactionList::from_bytes(&w), Err(TlError::BadLength));
        assert_eq!(
            AccountState::from_bytes(&0xdeadbeefu32.to_le_bytes()),
            Err(TlError::UnknownConstructor(0xdeadbeef))
        );
    }
}
