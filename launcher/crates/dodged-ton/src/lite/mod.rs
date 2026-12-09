//! L1: TON reads from public liteservers (`docs/ton-liteserver-proofs.md`):
//! transport, TL and config; shard, account and history proofs against a
//! masterchain block (`proof`); that block, proven by the key-block chain
//! from the embedded root (`chain`); the server pool, freshness and bans
//! (`pool`).

pub mod chain;
pub mod config;
pub mod pool;
pub mod proof;
pub mod tl;
pub mod transport;

/// An answer in a format this build cannot check: a new TL constructor,
/// block layout or validator record inside proven data, or a hardfork. The
/// server is not caught forging (it is not banned); the launcher needs an
/// update. Raised with `bail!(Unsupported(..))` and recognised by the pool.
#[derive(Debug)]
pub struct Unsupported(pub String);

impl std::fmt::Display for Unsupported {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "unsupported TON format: {}", self.0)
    }
}

impl std::error::Error for Unsupported {}

/// An answer with more cells than this build reads (`proof::MAX_BOC_CELLS`).
/// Like a frame over the transport's limit it proves no forging: the server
/// is not banned (an honest answer about a huge account must not ban every
/// honest server), the read fails as if the server had not answered.
#[derive(Debug)]
pub struct TooLarge;

impl std::fmt::Display for TooLarge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TON answer has more cells than this build reads")
    }
}

impl std::error::Error for TooLarge {}
