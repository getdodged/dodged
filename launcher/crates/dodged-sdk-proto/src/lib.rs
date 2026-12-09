//! Byte formats of the open protocol v1 outside the chain, without I/O
//! (docs/open-protocol-v1.md; for a game developer — docs/sdk-for-games.md).
//!
//! A game needs three items: [`sdk::Client`] (the channel to the launcher),
//! [`context::LaunchContext`] (the file of `--dodged-context`) and
//! `beacon::accept_hello` (feature `beacon`: the server's hello before a
//! ticket). Everything else is for the launcher and the network: ids, the
//! text rule, canonical CBOR, DHT keys, `DGWHO1`, the directory `peers/1`,
//! permission flags, the login ticket, change offers `changes/1`, the
//! `DGSRV1` beacon. The channel's
//! items are re-exported here, so `dodged_sdk_proto::Client` and the like
//! work.
#[cfg(feature = "beacon")]
pub mod beacon;
pub mod cbor;
#[cfg(feature = "ticket")]
pub mod change;
pub mod context;
pub mod dht;
pub mod ids;
pub mod peers;
pub mod permissions;
#[cfg(feature = "ticket")]
pub mod referral;
pub mod sdk;
pub mod text;
#[cfg(feature = "ticket")]
pub mod ticket;
pub mod whoami;
pub use cbor::{encode_map, get_b, get_t, get_u, Map, Value};
pub use sdk::*;
