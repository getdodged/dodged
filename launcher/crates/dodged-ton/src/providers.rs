//! Providers (`docs/ton-liteserver-proofs.md`, §5.2): proven reads of the
//! family `dodged-open-1` and of wallets. Each one derives the address with
//! the formulas of this crate and checks `code_hash` before parsing `data`
//! (`read`). Frozen and uninit accounts are explicit outcomes. Records are
//! named by their GameSale address, the `GameKey` (§2).

use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::{anyhow, bail, ensure, Result};
use num_bigint::BigUint;
use serde::{Deserialize, Serialize};
use tonlib_core::tlb_types::tlb::TLB;
use tonlib_core::wallet::versioned::{v4::WalletDataV4, v5::WalletDataV5};
use tonlib_core::wallet::wallet_version::WalletVersion;
use tonlib_core::TonAddress;

use crate::fees::{Prices, CONFIG_PARAMS};
use crate::lite::chain::BlockRef;
use crate::lite::pool::{Freshness, LiteTransport, ReadError, TonReader};
use crate::lite::proof::{AccountState, ProvenAccount, ProvenTx};
use crate::read::{self, GameState, RootState, VipPassState};
use crate::Family;

/// A provider result, the masterchain `seqno` it was anchored at, and the
/// proven block time (`shard_gen_utime` for account reads, masterchain
/// `gen_utime` for config reads).
#[derive(Clone, Debug)]
pub struct Verified<T> {
    pub value: T,
    pub seqno: u32,
    pub gen_utime: u32,
}

fn at<T>(value: T, block: &BlockRef) -> Verified<T> {
    Verified {
        value,
        seqno: block.id().seqno,
        gen_utime: block.gen_utime(),
    }
}

/// A value read from `acc`: the masterchain seqno of the proof and the time
/// of the shard block that holds the account.
pub(crate) fn shard_at<T>(value: T, acc: &ProvenAccount) -> Verified<T> {
    Verified {
        value,
        seqno: acc.block.id().seqno,
        gen_utime: acc.shard_gen_utime,
    }
}

/// Proven state of a wallet's standalone `VipPass`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VipPass {
    /// Not deployed yet (`Nonexist` or `Uninit`).
    Absent,
    /// Deployed earlier, now frozen for storage debt (`AccountState::Frozen`).
    Frozen,
    /// Active `VipPass` running the companion pass code.
    Active(VipPassState),
}

impl VipPass {
    pub fn as_active(&self) -> Option<&VipPassState> {
        match self {
            Self::Active(p) => Some(p),
            Self::Absent | Self::Frozen => None,
        }
    }

    pub fn into_active(self) -> Option<VipPassState> {
        match self {
            Self::Active(p) => Some(p),
            Self::Absent | Self::Frozen => None,
        }
    }
}

/// The right of a wallet to launch a game (§3.10).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// The effective price is 0: no license is needed, and the contract
    /// guarantees price stays 0 until at least `free_until`.
    Free { gen_utime: u32, free_until: u32 },
    /// The license `Receipt(sale, wallet, 0)` is paid, proven in this block.
    Licensed { seqno: u32, gen_utime: u32 },
    /// A paid game without a paid license of this wallet, or without a wallet.
    Closed,
}

/// `None` means a paid game's wallet-specific access receipt must be proven.
/// `at` is the `gen_utime` of the block the record was read in: the effective
/// price is taken at that time (§3.7); at price 0 no license is needed (§3.10).
fn access_without_receipt(
    game: &GameState,
    at: u32,
    terms_delay: u32,
    has_owner: bool,
) -> Result<Option<Access>> {
    let Some(record) = &game.mutable else {
        bail!("игра #{} не настроена в магазине", game.game_id);
    };
    Ok(if let Some(free_until) = record.free_until(at, terms_delay) {
        Some(Access::Free {
            gen_utime: at,
            free_until,
        })
    } else if !has_owner {
        Some(Access::Closed)
    } else {
        None
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReceiptInfo {
    pub address: TonAddress,
    /// A frozen receipt with a paid state hash is paid too.
    pub paid: bool,
    /// The license gave its one vote.
    pub voted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WalletInfo {
    /// Time of the proven shard state (not merely its masterchain anchor).
    pub proven_at: u32,
    /// `None`: the wallet is not deployed yet (uninit or nonexistent).
    pub version: Option<WalletVersion>,
    pub balance: u128,
    pub seqno: u32,
    pub wallet_id: i32,
    pub public_key: [u8; 32],
    /// A V5 wallet may turn signed messages off (an extension then rules
    /// it): such a wallet refuses whatever the launcher signs.
    pub signature_allowed: bool,
}

/// `state/ton-reads-<net>.json` (§5.3): the highest `releaseId` proven of
/// each GameSale, which only grows. It belongs to one StoreRoot: another
/// family starts it anew. A license proven once is remembered elsewhere
/// (`state/licenses.json` of the launcher).
#[derive(Default, Serialize, Deserialize)]
struct Cache {
    #[serde(default)]
    root: String,
    #[serde(default)]
    release_ids: BTreeMap<String, u32>,
}

/// Proven reads of one family with the local cache.
pub struct Store<T> {
    pub reader: TonReader<T>,
    family: &'static Family,
    path: PathBuf,
    cache: Cache,
}

impl<T: LiteTransport> Store<T> {
    pub fn new(
        reader: TonReader<T>,
        family: &'static Family,
        cache_file: impl Into<PathBuf>,
    ) -> Self {
        let path = cache_file.into();
        let root = family.store_root.to_hex();
        let cache = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice::<Cache>(&b).ok())
            .filter(|c| c.root == root)
            .unwrap_or(Cache {
                root,
                ..Cache::default()
            });
        Self {
            reader,
            family,
            path,
            cache,
        }
    }

    pub fn family(&self) -> &'static Family {
        self.family
    }

    /// StoreRoot: `gameCount`, the next `gameId`.
    pub async fn root(&mut self, need: Freshness) -> Result<Verified<RootState>, ReadError> {
        let f = self.family;
        let acc = self.reader.account(&f.store_root, need).await?;
        let root = read::parse_root(acc.data_with_code(&f.codes.store_root)?)?;
        if root.network != f.network_id {
            return Err(anyhow!("StoreRoot holds another network").into());
        }
        Ok(shard_at(root, &acc))
    }

    /// The record of GameSale `sale`. A `releaseId` below one proven before is refused.
    pub async fn game(
        &mut self,
        sale: &TonAddress,
        need: Freshness,
    ) -> Result<Verified<GameState>, ReadError> {
        let Verified {
            value: game,
            seqno,
            gen_utime,
        } = game(&mut self.reader, self.family, sale, need).await?;
        if let Some(release) = game.mutable.as_ref().and_then(|m| m.current.as_ref()) {
            let id = sale.to_hex();
            let seen = self.cache.release_ids.get(&id).copied().unwrap_or(0);
            if release.release_id < seen {
                return Err(anyhow!(
                    "releaseId {} игры {} старше уже проверенного {seen}",
                    release.release_id,
                    game.game_id
                )
                .into());
            }
            if release.release_id > seen {
                // The mark holds in memory for this session; a failed write
                // stops no proven read.
                self.cache.release_ids.insert(id, release.release_id);
                if let Err(e) = self.save() {
                    eprintln!("state/ton-reads: {e:#}");
                }
            }
        }
        Ok(Verified {
            value: game,
            seqno,
            gen_utime,
        })
    }

    /// The receipt `(sale, owner, key)`; key 0 is the game license.
    pub async fn receipt(
        &mut self,
        sale: &TonAddress,
        owner: &TonAddress,
        key: &BigUint,
        need: Freshness,
    ) -> Result<Verified<ReceiptInfo>, ReadError> {
        receipt(&mut self.reader, self.family, sale, owner, key, need).await
    }

    /// The access rule at a newly proven head (§3.10): the effective price of
    /// the record, then the current wallet's license `Receipt(sale, wallet, 0)`
    /// of a paid game — never catalogue metadata or a locally saved PAID mark.
    pub async fn access(
        &mut self,
        sale: &TonAddress,
        owner: Option<&TonAddress>,
    ) -> Result<Access, ReadError> {
        let game = self.game(sale, Freshness::Action).await?;
        if let Some(access) = access_without_receipt(
            &game.value,
            game.gen_utime,
            self.family.constants.terms_delay,
            owner.is_some(),
        )? {
            return Ok(access);
        }
        let owner = owner.expect("paid access requires a current wallet");
        let key = BigUint::from(crate::ACCESS_KEY);
        let receipt = self.receipt(sale, owner, &key, Freshness::Action).await?;
        Ok(match receipt.value.paid {
            true => Access::Licensed {
                seqno: receipt.seqno,
                gen_utime: receipt.gen_utime,
            },
            false => Access::Closed,
        })
    }

    /// The standalone `VipPass` of `wallet`: [`vip_pass`].
    pub async fn vip_pass(
        &mut self,
        wallet: &TonAddress,
        need: Freshness,
    ) -> Result<Verified<VipPass>, ReadError> {
        vip_pass(&mut self.reader, self.family, wallet, need).await
    }

    /// A standalone `VipPass` read directly by its contract address alongside
    /// its proven TON balance (used by keepers discovering passes from
    /// Treasury `Fee` history).
    pub async fn vip_pass_by_address(
        &mut self,
        address: &TonAddress,
        need: Freshness,
    ) -> Result<Verified<(VipPass, BigUint)>, ReadError> {
        vip_pass_by_address(&mut self.reader, self.family, address, need).await
    }

    /// Whether a payout to `address` leaves the family (§3.5: the client must
    /// not put contracts of the family into the report or `curators`): a deployed
    /// account running a code of the family is refused, and so is a frozen
    /// one, whose code is unknown. Undeployed addresses and other code pass.
    /// [`Family::singletons`] are refused by their addresses, deployed or not.
    pub async fn payout_allowed(
        &mut self,
        address: &TonAddress,
        need: Freshness,
    ) -> Result<bool, ReadError> {
        if self.family.singletons().contains(&address) {
            return Ok(false);
        }
        let c = &self.family.codes;
        let ours = [
            &c.store_root,
            &c.treasury,
            &c.game_sale,
            &c.receipt,
            &self.family.vip.code,
            &self.family.usd_rate.code,
            &self.family.board.code,
        ];
        let acc = self.reader.account(address, need).await?;
        Ok(match &acc.state {
            AccountState::Nonexist | AccountState::Uninit => true,
            AccountState::Frozen { .. } => false,
            AccountState::Active { code_hash, .. } => !ours.iter().any(|code| {
                code_hash
                    .as_ref()
                    .is_some_and(|hash| hash == tonlib_core::cell::Cell::cell_hash(code).as_slice())
            }),
        })
    }

    /// Prices of the purchase budgets (§3.9) in the state at the head for `need`.
    pub async fn prices(&mut self, need: Freshness) -> Result<Verified<Prices>, ReadError> {
        let config = self.reader.config(&CONFIG_PARAMS, need).await?;
        let prices = Prices::from_config(&config.params, config.block.gen_utime())?;
        Ok(at(prices, &config.block))
    }

    fn save(&self) -> Result<()> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        crate::lite::chain::write_synced(&self.path, &serde_json::to_vec_pretty(&self.cache)?)
    }
}

/// The record of GameSale `sale`, proven, without the local marks of
/// [`Store`]: what a game server reads (`dodged-serve`).
pub async fn game<T: LiteTransport>(
    reader: &mut TonReader<T>,
    f: &Family,
    sale: &TonAddress,
    need: Freshness,
) -> Result<Verified<GameState>, ReadError> {
    let acc = reader.account(sale, need).await?;
    let game = read::parse_game(acc.data_with_code(&f.codes.game_sale)?)?;
    // Code and address fix the initial data, so `gameId` and `root` are ours.
    // `Codes.usdRate` is the one its registrant or publisher named: a payment
    // in dollars checks it ([`read::GameMutable::effective_usd_rate`]).
    if game.root != f.store_root || f.game_sale(game.game_id)? != *sale {
        return Err(anyhow!("GameSale {sale} is not a record of this family").into());
    }
    Ok(shard_at(game, &acc))
}

/// The standalone `VipPass` of `wallet`, proven: `gen_utime` of the answer is
/// the shard time to compare `until` with. [`VipPass::Absent`] until its first
/// `BuyVip`; [`VipPass::Frozen`] when frozen for storage debt (§3.13).
pub async fn vip_pass<T: LiteTransport>(
    reader: &mut TonReader<T>,
    f: &Family,
    wallet: &TonAddress,
    need: Freshness,
) -> Result<Verified<VipPass>, ReadError> {
    let address = f.vip_pass(wallet)?;
    let acc = reader.account(&address, need).await?;
    Ok(shard_at(vip_pass_of(f, Some(wallet), &acc)?, &acc))
}

/// A standalone `VipPass` read directly by its contract address alongside its
/// proven TON balance: checks code hash, `network`, `treasury`, and that
/// `f.vip_pass(&p.wallet) == *address`.
pub async fn vip_pass_by_address<T: LiteTransport>(
    reader: &mut TonReader<T>,
    f: &Family,
    address: &TonAddress,
    need: Freshness,
) -> Result<Verified<(VipPass, BigUint)>, ReadError> {
    let acc = reader.account(address, need).await?;
    let pass = vip_pass_of(f, None, &acc)?;
    Ok(shard_at((pass, BigUint::from(acc.balance)), &acc))
}

/// The `VipPass` in the proven state of its account.
fn vip_pass_of(
    f: &Family,
    wallet: Option<&TonAddress>,
    acc: &ProvenAccount,
) -> Result<VipPass> {
    let address = &acc.address;
    Ok(match &acc.state {
        AccountState::Nonexist | AccountState::Uninit => VipPass::Absent,
        AccountState::Frozen { .. } => VipPass::Frozen,
        AccountState::Active { .. } => {
            let p = read::parse_vip_pass(acc.data_with_code(&f.vip.code)?)?;
            ensure!(
                p.network == f.network_id && p.treasury == f.treasury,
                "VipPass {address} holds another network or treasury"
            );
            if let Some(w) = wallet {
                ensure!(p.wallet == *w, "VipPass {address} holds another wallet");
            }
            ensure!(
                f.vip_pass(&p.wallet)? == *address,
                "VipPass {address} does not match its wallet"
            );
            VipPass::Active(p)
        }
    })
}

/// The receipt `(sale, owner, key)`, proven, without the local marks of
/// [`Store`]; key 0 is the game license.
pub async fn receipt<T: LiteTransport>(
    reader: &mut TonReader<T>,
    f: &Family,
    sale: &TonAddress,
    owner: &TonAddress,
    key: &BigUint,
    need: Freshness,
) -> Result<Verified<ReceiptInfo>, ReadError> {
    let address = f.receipt(sale, owner, key)?;
    let paid_hash = |voted| f.receipt_state(sale, owner, key, true, voted);
    let paid_hashes = [paid_hash(false)?.hash_part, paid_hash(true)?.hash_part];
    let acc = reader.account(&address, need).await?;
    let (paid, voted) = match &acc.state {
        AccountState::Nonexist | AccountState::Uninit => (false, false),
        AccountState::Frozen { state_hash } => {
            let is = |voted: usize| *state_hash == paid_hashes[voted].as_slice();
            (is(0) || is(1), is(1))
        }
        AccountState::Active { .. } => {
            let r = read::parse_receipt(acc.data_with_code(&f.codes.receipt)?)?;
            if (&r.sale, &r.owner, &r.key) != (sale, owner, key) {
                return Err(anyhow!("receipt holds another payment").into());
            }
            (r.paid, r.voted)
        }
    };
    let info = ReceiptInfo {
        address,
        paid,
        voted,
    };
    Ok(shard_at(info, &acc))
}

/// How far the history of an account is read: every transaction up to
/// logical time `after`, and, while `rest` is set, the newer ones above the
/// point a read stopped at its limit — the next read goes on from there.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cursor {
    pub after: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rest: Option<Rest>,
}

/// Where a read stopped at its limit: the transaction to go on from, the
/// time of the last one read, and the newest logical time read (the next
/// `after` once the rest is read).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rest {
    pub lt: u64,
    pub hash: [u8; 32],
    pub at: u32,
    pub newest: u64,
}

/// A rest older than this, seconds by the proven account time, is skipped:
/// servers do not keep old history for long, and a rest no server gives
/// would stop every later read.
pub const REST_KEPT: u32 = 86_400;

impl Cursor {
    /// Everything after logical time `lt` is unread.
    pub fn after(lt: u64) -> Self {
        Cursor {
            after: lt,
            rest: None,
        }
    }

    /// The newest logical time read.
    pub fn newest(&self) -> u64 {
        self.rest.map_or(self.after, |rest| rest.newest)
    }

    /// The cursor a read at the account time `now` goes on from: a rest
    /// older than [`REST_KEPT`] is skipped.
    pub fn current(self, now: u32) -> Cursor {
        match self.rest {
            Some(rest) if now > rest.at.saturating_add(REST_KEPT) => Cursor::after(rest.newest),
            _ => self,
        }
    }
}

/// Up to `limit` proven transactions of an account that `cursor` has not
/// read, newest first, and the cursor after them. A read stopped by `limit`
/// keeps where it stopped: no transaction after `after` is skipped.
pub async fn history<T: LiteTransport>(
    reader: &mut TonReader<T>,
    account: &ProvenAccount,
    cursor: Cursor,
    limit: usize,
) -> Result<(Vec<ProvenTx>, Cursor), ReadError> {
    let cursor = cursor.current(account.shard_gen_utime);
    let after = cursor.after;
    let start = cursor
        .rest
        .map_or(account.last_tx, |rest| Some((rest.lt, rest.hash)));
    let mut out: Vec<ProvenTx> = Vec::new();
    let mut next = start.filter(|(lt, _)| *lt > after);
    while let Some(from) = next.filter(|_| out.len() < limit) {
        let count = (limit - out.len()).min(16) as u32;
        let page = reader.transactions(&account.address, from, count).await?;
        next = page.last().map(|tx| tx.prev).filter(|prev| prev.0 > after);
        out.extend(page.into_iter().filter(|tx| tx.lt > after));
    }
    let newest = (cursor.rest.map(|rest| rest.newest))
        .or(out.first().map(|tx| tx.lt))
        .unwrap_or(after);
    let at = (out.last().map(|tx| tx.now))
        .or(cursor.rest.map(|rest| rest.at))
        .unwrap_or(account.shard_gen_utime);
    let rest = next.map(|(lt, hash)| Rest {
        lt,
        hash,
        at,
        newest,
    });
    let after = if rest.is_some() { after } else { newest };
    Ok((out, Cursor { after, rest }))
}

/// Wallet key, version, seqno and balance (§5.2 `WalletReader`).
pub async fn wallet<T: LiteTransport>(
    reader: &mut TonReader<T>,
    address: &TonAddress,
    need: Freshness,
) -> Result<Verified<WalletInfo>, ReadError> {
    let acc = reader.account(address, need).await?;
    Ok(shard_at(wallet_info(&acc)?, &acc))
}

fn wallet_info(acc: &ProvenAccount) -> Result<WalletInfo> {
    let mut info = WalletInfo {
        proven_at: acc.shard_gen_utime,
        version: None,
        balance: acc.balance,
        seqno: 0,
        wallet_id: 0,
        public_key: [0; 32],
        signature_allowed: true,
    };
    let data = match &acc.state {
        AccountState::Nonexist | AccountState::Uninit => return Ok(info),
        AccountState::Active {
            data: Some(data), ..
        } => data,
        other => bail!("account is not a usable wallet: {other:?}"),
    };
    let version = acc.wallet_version();
    ensure!(version.is_some(), "account is not a supported wallet");
    info.version = version;
    let key;
    if version == Some(WalletVersion::V4R2) {
        let d = WalletDataV4::from_cell(data)?;
        (info.seqno, info.wallet_id, key) = (d.seqno, d.wallet_id, d.public_key);
    } else {
        let d = WalletDataV5::from_cell(data)?;
        (info.seqno, info.wallet_id, key) = (d.seqno, d.wallet_id, d.public_key);
        info.signature_allowed = d.signature_allowed;
    }
    info.public_key = key.as_slice().try_into()?;
    Ok(info)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::body::Keys;
    use crate::read::GameMutable;

    /// The `VipPass` of `spec/vectors/ton/vip.json` after `BuyVip`, in a
    /// proven account: `period` and `until` are read with it; only the pass of
    /// the asked wallet under the `VipPass` code is accepted, and an undeployed
    /// one is `Absent`.
    #[test]
    fn a_vip_pass_is_read() {
        use crate::lite::chain::BlockRef;
        use crate::lite::config::Network;

        let f = Family::embedded(Network::Testnet);
        let v: serde_json::Value =
            serde_json::from_str(include_str!("../../../../spec/vectors/ton/vip.json")).unwrap();
        let buy = &v["buy"];
        let wallet = crate::parse_address(buy["wallet"].as_str().unwrap()).unwrap();
        let data = crate::cell_from_b64(buy["state"]["data"]["boc"].as_str().unwrap()).unwrap();
        let block = BlockRef::init_block(Network::Testnet);
        let account = |code: &tonlib_core::cell::ArcCell, state: Option<AccountState>| {
            let hash = tonlib_core::cell::Cell::cell_hash(code);
            let active = AccountState::Active {
                code_hash: Some(hash.as_slice().try_into().unwrap()),
                data: Some(data.clone()),
            };
            ProvenAccount {
                block,
                shard_block: *block.id(),
                shard_gen_utime: 0,
                address: f.vip_pass(&wallet).unwrap(),
                state: state.unwrap_or(active),
                balance: 0,
                last_tx: None,
                storage: Default::default(),
            }
        };
        let code = &f.vip.code;
        let mut acc = account(code, None);
        acc.shard_gen_utime = 1_900_000_010;
        let pass = vip_pass_of(f, Some(&wallet), &acc).unwrap();
        assert_eq!(vip_pass_of(f, None, &acc).unwrap(), pass);
        assert_eq!(shard_at((), &acc).gen_utime, 1_900_000_010);
        let st = pass.into_active().unwrap();
        assert_eq!(
            u64::from(st.until),
            buy["state"]["fields"]["period"]["until"].as_u64().unwrap()
        );
        assert!(st.open_at(1_900_000_010));
        assert!(st.period.is_some());

        let other = TonAddress::new(0, tonlib_core::TonHash::from([7; 32]));
        assert!(vip_pass_of(f, Some(&other), &account(code, None)).is_err());
        assert!(vip_pass_of(f, Some(&wallet), &account(&f.codes.receipt, None)).is_err());
        let state = |state| vip_pass_of(f, Some(&wallet), &account(code, Some(state)));
        assert_eq!(state(AccountState::Nonexist).unwrap(), VipPass::Absent);
        assert_eq!(state(AccountState::Uninit).unwrap(), VipPass::Absent);
        let frozen = AccountState::Frozen {
            state_hash: [1; 32],
        };
        assert_eq!(state(frozen).unwrap(), VipPass::Frozen);
    }

    #[test]
    fn only_a_configured_record_at_effective_price_0_skips_the_wallet_receipt() {
        let mut game = GameState {
            root: TonAddress::NULL,
            game_id: 2,
            mutable: None,
        };
        // A record before ConfigureGame is not a game.
        let delay = 7 * 86_400;
        assert!(access_without_receipt(&game, 100, delay, true).is_err());
        let mut record = GameMutable {
            listed: true,
            frozen: false,
            price: BigUint::ZERO,
            price_usd: BigUint::ZERO,
            invoice_key: BigUint::ZERO,
            likes: 0,
            dislikes: 0,
            keys: Keys {
                publisher: TonAddress::NULL,
                guardian: TonAddress::NULL,
                seller_payout: TonAddress::NULL,
            },
            usd_rate: TonAddress::NULL,
            current: None,
            pending_price: None,
        };
        game.mutable = Some(record.clone());
        assert_eq!(
            access_without_receipt(&game, 100, delay, false).unwrap(),
            Some(Access::Free {
                gen_utime: 100,
                free_until: 100 + delay,
            })
        );
        assert_eq!(
            access_without_receipt(&game, 100, delay, true).unwrap(),
            Some(Access::Free {
                gen_utime: 100,
                free_until: 100 + delay,
            })
        );
        // A scheduled non-zero pending price caps `free_until` at `activation_at`.
        record.pending_price = Some(crate::read::PendingPrice {
            price: BigUint::from(50_000_000u32),
            price_usd: BigUint::ZERO,
            usd_rate: TonAddress::NULL,
            activation_at: 500,
        });
        game.mutable = Some(record.clone());
        assert_eq!(
            access_without_receipt(&game, 100, delay, false).unwrap(),
            Some(Access::Free {
                gen_utime: 100,
                free_until: 500,
            })
        );
        // Once `activation_at` is reached, a license is required.
        assert_eq!(
            access_without_receipt(&game, 500, delay, false).unwrap(),
            Some(Access::Closed)
        );
        assert_eq!(access_without_receipt(&game, 500, delay, true).unwrap(), None);
        record.pending_price = None;
        record.price = BigUint::from(50_000_000u32);
        game.mutable = Some(record.clone());
        assert_eq!(
            access_without_receipt(&game, 100, delay, false).unwrap(),
            Some(Access::Closed)
        );
        assert_eq!(access_without_receipt(&game, 100, delay, true).unwrap(), None);
        // Delisting stops new purchases, not an owner's existing access.
        record.listed = false;
        game.mutable = Some(record);
        assert_eq!(access_without_receipt(&game, 100, delay, true).unwrap(), None);
    }
}
