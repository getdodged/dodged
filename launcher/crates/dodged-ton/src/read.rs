//! Storage of the family's contracts (§3.1, `contracts/src/storage.tolk`) and
//! the effective price (§3.7). Pure cell parsing: it works on the raw data
//! cell from any source (a liteserver proof, a test). Every cell is read to
//! its end. `tests/parity.rs` checks the parsers against
//! `spec/vectors/ton/states.json`.

use anyhow::{Context, Result};
use num_bigint::BigUint;
use tonlib_core::cell::{ArcCell, CellParser};
use tonlib_core::TonAddress;

use crate::body::Keys;
use crate::vip::VipPlanLine;
use crate::{chain0, end};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub manifest_hash: BigUint,
    pub release_id: u32,
    /// Time of `Publish` or of the last unfreeze: the start of the clients' hold.
    pub activation_at: u32,
}

impl Release {
    /// `manifestHash` as the 32-byte BLAKE3 root that addresses the manifest.
    pub fn manifest_root(&self) -> Result<[u8; 32]> {
        let root = crate::u256_bytes(&self.manifest_hash)
            .ok_or_else(|| anyhow::anyhow!("manifestHash exceeds 256 bits"))?;
        anyhow::ensure!(root != [0; 32], "manifestHash is zero");
        Ok(root)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingPrice {
    pub price: BigUint,
    pub price_usd: BigUint,
    /// The UsdRate named with the price: `Codes.usdRate` once it matures.
    pub usd_rate: TonAddress,
    pub activation_at: u32,
}

/// `GameMutable`: everything a configured record can change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameMutable {
    pub listed: bool,
    pub frozen: bool,
    /// In GRAM; with `price_usd` above 0 the fallback price, never 0 then.
    pub price: BigUint,
    /// In micro-USD₮; 0 = a price in GRAM only (§3.14).
    pub price_usd: BigUint,
    /// Ed25519 key of developer invoices; 0 = invoices off.
    pub invoice_key: BigUint,
    /// Votes of license owners, one per license: numbers for display only.
    pub likes: u32,
    pub dislikes: u32,
    pub keys: Keys,
    /// `Codes.usdRate`: the UsdRate whose `Priced` the record takes, part
    /// of its price ([`Self::effective_usd_rate`]).
    pub usd_rate: TonAddress,
    pub current: Option<Release>,
    pub pending_price: Option<PendingPrice>,
}

impl GameMutable {
    /// The price in force at `at`, the `gen_utime` of the block the state was
    /// read in: a pending price once `at ≥ activationAt`, else `price` (§3.7).
    pub fn effective_price(&self, at: u32) -> &BigUint {
        match &self.pending_price {
            Some(p) if at >= p.activation_at => &p.price,
            _ => &self.price,
        }
    }

    /// Whether launching needs a license at `at`: the effective price is
    /// above 0 (§3.10).
    pub fn needs_license(&self, at: u32) -> bool {
        *self.effective_price(at) != BigUint::ZERO
    }

    /// Earliest proven Unix time until which a currently free record cannot
    /// become paid (`terms_delay` from `Family::constants`, capped by any
    /// already-scheduled non-zero `pending_price.activation_at`). Returns
    /// `None` if the record already requires a license at `at`.
    pub fn free_until(&self, at: u32, terms_delay: u32) -> Option<u32> {
        if self.needs_license(at) {
            return None;
        }
        let ceiling = at.saturating_add(terms_delay);
        let pending_paid = self
            .pending_price
            .as_ref()
            .filter(|p| {
                p.activation_at > at
                    && (p.price != BigUint::ZERO || p.price_usd != BigUint::ZERO)
            })
            .map(|p| p.activation_at);
        Some(match pending_paid {
            Some(starts_at) => ceiling.min(starts_at),
            None => ceiling,
        })
    }

    /// The price in dollars in force at `at`, as [`Self::effective_price`].
    pub fn effective_price_usd(&self, at: u32) -> &BigUint {
        match &self.pending_price {
            Some(p) if at >= p.activation_at => &p.price_usd,
            _ => &self.price_usd,
        }
    }

    /// The UsdRate in force at `at`, as [`Self::effective_price`]: a record
    /// takes `Priced` from this one only.
    pub fn effective_usd_rate(&self, at: u32) -> &TonAddress {
        match &self.pending_price {
            Some(p) if at >= p.activation_at => &p.usd_rate,
            _ => &self.usd_rate,
        }
    }

    /// What the license costs at `at` and `rate` ([`crate::usd_rate::usd_to_gram`]);
    /// rate 0 is the fallback price.
    pub fn price_at(&self, at: u32, rate: &BigUint) -> BigUint {
        let (usd, gram) = (self.effective_price_usd(at), self.effective_price(at));
        crate::usd_rate::usd_to_gram(usd, gram, rate)
    }
}

/// `GameStorage { root, gameId, mutable? }`; `mutable` is empty until `ConfigureGame`.
#[derive(Debug, Clone)]
pub struct GameState {
    pub root: TonAddress,
    pub game_id: u64,
    pub mutable: Option<GameMutable>,
}

/// `RootStorage { network, gameCount, treasury, deposit, codes }`;
/// `gameCount` is the next `gameId`, `deposit` what `Register` leaves on a
/// new record.
#[derive(Debug, Clone)]
pub struct RootState {
    pub network: i32,
    pub game_count: u64,
    pub treasury: TonAddress,
    pub deposit: BigUint,
}

/// `ReceiptStorage { sale, owner, key, paid, voted }`; key 0 is the game
/// license, which votes once.
#[derive(Debug, Clone)]
pub struct ReceiptState {
    pub sale: TonAddress,
    pub owner: TonAddress,
    pub key: BigUint,
    pub paid: bool,
    pub voted: bool,
}

/// Active 30-day escrow period stored inside `VipPassStorage.period`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VipPeriod {
    /// VIP holds while `now < until`; `Distribute` unlocks once `now >= until`.
    pub until: u32,
    /// Ed25519 public key authorized to sign background `UpdatePlan` calls
    /// (all zeroes disables plan updates).
    pub vip_key: [u8; 32],
    /// Escrowed TON (nanoGRAM) waiting for end-of-month `Distribute`.
    pub escrow: BigUint,
    /// Number of accepted `UpdatePlan` calls in this period (`0..=MAX_VIP_UPDATES`).
    pub seq: u32,
    /// Shard block time of the last accepted `UpdatePlan` (0 if none yet).
    pub plan_at: u32,
    /// Sum of `bps` across `plan` (`0..=10_000`).
    pub total_bps: u16,
    /// Current bps payout plan (empty = 100 % of escrow goes to Treasury).
    pub plan: Vec<VipPlanLine>,
}

/// `VipPassStorage { network, treasury, wallet, period? }` (§3.13): standalone
/// companion per-wallet 30-day VIP escrow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VipPassState {
    pub network: i32,
    pub treasury: TonAddress,
    pub wallet: TonAddress,
    /// Convenience mirror of `period.as_ref().map_or(0, |p| p.until)`:
    /// VIP holds while `now < until`.
    pub until: u32,
    /// `Some` while a period is open (active or awaiting `Distribute`); `None`
    /// before the first `BuyVip` and after `Distribute`.
    pub period: Option<VipPeriod>,
}

impl VipPassState {
    /// Whether VIP holds at `at`: while `at < until`.
    pub fn open_at(&self, at: u32) -> bool {
        vip_holds(self.until, u64::from(at))
    }

    /// Whether an open escrow period has ended at `at` (`at >= until`) and is
    /// ready for permissionless `Distribute`.
    pub fn distributable_at(&self, at: u32) -> bool {
        self.period
            .as_ref()
            .is_some_and(|p| p.escrow > BigUint::ZERO && at >= p.until)
    }
}

/// Whether a VIP term that ends at `until` holds at `at`: while
/// `at < until`. The one place of the rule, for a term read or remembered.
pub fn vip_holds(until: u32, at: u64) -> bool {
    at < u64::from(until)
}

/// `Share` (`contracts/src/messages.tolk`): a payout of a payment, an
/// ordinary transfer to the recipient's wallet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Share {
    pub query_id: u64,
    pub game_id: u64,
    /// The receipt key of the payment; for VIP roles (`6`, `7`, `8`), the
    /// account id of the player's chain-0 wallet.
    pub key: BigUint,
    /// 0 seller, 1 seeder, 2 undirected remainder, [`ROLE_CURATOR`] (4),
    /// [`ROLE_VIP`] (6), [`ROLE_VIP_SEEDER`] (7), [`ROLE_VIP_CURATOR`] (8);
    /// 3 and 5 are retired.
    pub role: u8,
}

/// The `Share` role of a curator line of a payment: its part of
/// `⌊N / CURATOR_PARTS⌋` by weight.
pub const ROLE_CURATOR: u8 = 4;

/// The `Share` role of a free-game author payout from a player's `VipPass`.
pub const ROLE_VIP: u8 = 6;

/// The `Share` role of a free-game seeder payout from a player's `VipPass`.
pub const ROLE_VIP_SEEDER: u8 = 7;

/// The `Share` role of a free-game curator payout from a player's `VipPass`.
pub const ROLE_VIP_CURATOR: u8 = 8;

/// The `Share` a message body is; `None` for any other body.
pub fn parse_share(body: &ArcCell) -> Option<Share> {
    let mut p = body.parser();
    if p.load_u32(32).ok()? != crate::body::ops().share {
        return None;
    }
    let share = Share {
        query_id: p.load_u64(64).ok()?,
        game_id: p.load_u64(64).ok()?,
        key: p.load_uint(256).ok()?,
        role: p.load_u8(8).ok()?,
    };
    end(&mut p, "Share").ok()?;
    Some(share)
}

/// Expected `VipPass` address for a `Fee` or VIP `Share` whose `key` is the
/// buyer's chain-0 wallet account id (§3.13).
pub fn vip_pass_of_key(family: &crate::Family, key: &BigUint) -> Option<TonAddress> {
    family.vip_pass(&chain0(crate::u256_bytes(key)?)).ok()
}

/// `Fee` (`contracts/src/messages.tolk`): the Treasury's part of a payment,
/// the value of the message that carries it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fee {
    pub query_id: u64,
    /// In `BuyVip` from a player's `VipPass`: `until` (Unix seconds, `> 0`)
    /// when `escrow > 0` so keepers discover the pass and its end time directly
    /// from Treasury history, or `0` when 100 % went straight to Treasury.
    pub game_id: u64,
    pub key: BigUint,
}

impl Fee {
    /// Verified `VipPass` sender of a `BuyVip` fee: derives
    /// `VipPass(chain0(key))` in `family` and returns `Some(pass)` ONLY when
    /// the incoming message source `from` equals that canonical `VipPass`.
    pub fn vip_pass(&self, family: &crate::Family, from: &TonAddress) -> Option<TonAddress> {
        if self.game_id > u64::from(u32::MAX) {
            return None;
        }
        let pass = vip_pass_of_key(family, &self.key)?;
        (pass == *from).then_some(pass)
    }

    /// `(vip_pass, until)` when this `Fee` carries a `BuyVip` escrow end time
    /// (`0 < game_id <= u32::MAX`) AND its sender `from` is the authentic
    /// `VipPass(chain0(key))` in `family`.
    pub fn vip_escrow(&self, family: &crate::Family, from: &TonAddress) -> Option<(TonAddress, u32)> {
        if self.game_id == 0 || self.game_id > u64::from(u32::MAX) {
            return None;
        }
        let pass = vip_pass_of_key(family, &self.key)?;
        (pass == *from).then_some((pass, self.game_id as u32))
    }
}

/// The `Fee` a message body is; `None` for any other body.
pub fn parse_fee(body: &ArcCell) -> Option<Fee> {
    let mut p = body.parser();
    if p.load_u32(32).ok()? != crate::body::ops().fee {
        return None;
    }
    let fee = Fee {
        query_id: p.load_u64(64).ok()?,
        game_id: p.load_u64(64).ok()?,
        key: p.load_uint(256).ok()?,
    };
    end(&mut p, "Fee").ok()?;
    Some(fee)
}

fn load_id(p: &mut CellParser) -> Result<TonAddress> {
    let mut id = [0u8; 32];
    p.load_slice(&mut id)?;
    Ok(chain0(id))
}

pub fn parse_root(data: &ArcCell) -> Result<RootState> {
    let mut p = data.parser();
    let state = RootState {
        network: p.load_i32(32).context("root.network")?,
        game_count: p.load_u64(64).context("root.gameCount")?,
        treasury: p.load_address().context("root.treasury")?,
        deposit: p.load_coins().context("root.deposit")?,
    };
    for code in ["gameSaleCode", "receiptCode"] {
        p.next_reference().with_context(|| format!("root.{code}"))?;
    }
    end(&mut p, "RootStorage")?;
    Ok(state)
}

pub fn parse_game(data: &ArcCell) -> Result<GameState> {
    let mut p = data.parser();
    let root = p.load_address().context("game.root")?;
    let game_id = p.load_u64(64).context("game.gameId")?;
    let mutable = p.load_maybe_cell_ref().context("game.mutable")?;
    end(&mut p, "GameStorage")?;
    Ok(GameState {
        root,
        game_id,
        mutable: mutable.map(|m| parse_mutable(&m)).transpose()?,
    })
}

fn parse_mutable(cell: &ArcCell) -> Result<GameMutable> {
    let mut p = cell.parser();
    let listed = p.load_bit()?;
    let frozen = p.load_bit()?;
    let price = p.load_coins().context("mutable.price")?;
    let price_usd = p.load_coins().context("mutable.priceUsd")?;
    let invoice_key = p.load_uint(256).context("mutable.invoiceKey")?;
    let likes = p.load_u32(32).context("mutable.likes")?;
    let dislikes = p.load_u32(32).context("mutable.dislikes")?;
    let keys = p.next_reference().context("mutable.keys")?;
    let mut k = keys.parser();
    let keys = Keys {
        publisher: load_id(&mut k)?,
        guardian: load_id(&mut k)?,
        seller_payout: load_id(&mut k)?,
    };
    end(&mut k, "Keys")?;
    let codes = p.next_reference().context("mutable.codes")?;
    let mut c = codes.parser();
    c.load_address().context("codes.treasury")?;
    let usd_rate = c.load_address().context("codes.usdRate")?;
    c.next_reference().context("codes.receiptCode")?;
    end(&mut c, "Codes")?;
    let current = match p.load_maybe_cell_ref().context("mutable.current")? {
        Some(c) => {
            let mut r = c.parser();
            let release = Release {
                manifest_hash: r.load_uint(256)?,
                release_id: r.load_u32(32)?,
                activation_at: r.load_u32(32)?,
            };
            end(&mut r, "Release")?;
            Some(release)
        }
        None => None,
    };
    let pending_price = match p.load_maybe_cell_ref().context("mutable.pendingPrice")? {
        Some(c) => {
            let mut r = c.parser();
            let pending = PendingPrice {
                price: r.load_coins()?,
                price_usd: r.load_coins()?,
                usd_rate: r.load_address().context("pendingPrice.usdRate")?,
                activation_at: r.load_u32(32)?,
            };
            end(&mut r, "PendingPrice")?;
            Some(pending)
        }
        None => None,
    };
    end(&mut p, "GameMutable")?;
    Ok(GameMutable {
        listed,
        frozen,
        price,
        price_usd,
        invoice_key,
        likes,
        dislikes,
        keys,
        usd_rate,
        current,
        pending_price,
    })
}

pub fn parse_receipt(data: &ArcCell) -> Result<ReceiptState> {
    let mut p = data.parser();
    let state = ReceiptState {
        sale: p.load_address().context("receipt.sale")?,
        owner: p.load_address().context("receipt.owner")?,
        key: p.load_uint(256).context("receipt.key")?,
        paid: p.load_bit().context("receipt.paid")?,
        voted: p.load_bit().context("receipt.voted")?,
    };
    end(&mut p, "ReceiptStorage")?;
    Ok(state)
}

fn parse_std_address(p: &mut CellParser, what: &str) -> Result<TonAddress> {
    let prefix = p.load_u8(3).with_context(|| format!("{what}.prefix"))?;
    anyhow::ensure!(prefix == 0b100, "{what}: expected addr_std without anycast");
    let wc = p.load_i8(8).with_context(|| format!("{what}.workchain"))?;
    let mut hash = [0u8; 32];
    p.load_slice(&mut hash)
        .with_context(|| format!("{what}.hash"))?;
    Ok(TonAddress::new(i32::from(wc), hash.into()))
}

pub fn parse_vip_pass(data: &ArcCell) -> Result<VipPassState> {
    let mut p = data.parser();
    let network = p.load_i32(32).context("vipPass.network")?;
    let treasury = parse_std_address(&mut p, "vipPass.treasury")?;
    let wallet = parse_std_address(&mut p, "vipPass.wallet")?;
    let period = p
        .load_maybe_cell_ref()
        .context("vipPass.period")?
        .map(|cell| parse_vip_period(&cell))
        .transpose()?;
    end(&mut p, "VipPassStorage")?;
    let until = period.as_ref().map_or(0, |per| per.until);
    Ok(VipPassState {
        network,
        treasury,
        wallet,
        until,
        period,
    })
}

fn parse_vip_period(cell: &ArcCell) -> Result<VipPeriod> {
    let mut p = cell.parser();
    let until = p.load_u32(32).context("vipPeriod.until")?;
    let mut vip_key = [0u8; 32];
    p.load_slice(&mut vip_key).context("vipPeriod.vipKey")?;
    let escrow = p.load_coins().context("vipPeriod.escrow")?;
    let seq = p.load_u32(32).context("vipPeriod.seq")?;
    let plan_at = p.load_u32(32).context("vipPeriod.planAt")?;
    let total_bps = p.load_u16(16).context("vipPeriod.totalBps")?;
    let head = p.load_maybe_cell_ref().context("vipPeriod.plan")?;
    end(&mut p, "VipPeriod")?;
    let plan = parse_vip_plan(head)?;
    Ok(VipPeriod {
        until,
        vip_key,
        escrow,
        seq,
        plan_at,
        total_bps,
        plan,
    })
}

fn parse_vip_plan(mut cur: Option<ArcCell>) -> Result<Vec<VipPlanLine>> {
    let mut lines = Vec::new();
    while let Some(cell) = cur {
        anyhow::ensure!(lines.len() < 64, "VipPlanLine list exceeds bound");
        let mut p = cell.parser();
        let dest = load_id(&mut p).context("vipPlan.dest")?;
        let bps = p.load_u16(16).context("vipPlan.bps")?;
        let game_id = p.load_u64(64).context("vipPlan.gameId")?;
        let role = p.load_u8(8).context("vipPlan.role")?;
        cur = p.load_maybe_cell_ref().context("vipPlan.next")?;
        end(&mut p, "VipPlanLine")?;
        lines.push(VipPlanLine {
            dest,
            bps,
            game_id,
            role,
        });
    }
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A license is needed at an effective price above 0; a pending price
    /// counts from its activation time on, by the block time.
    #[test]
    fn a_license_is_needed_at_an_effective_price_above_0() {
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
        assert!(!record.needs_license(100));
        record.pending_price = Some(PendingPrice {
            price: BigUint::from(50_000_000u32),
            price_usd: BigUint::ZERO,
            usd_rate: TonAddress::NULL,
            activation_at: 200,
        });
        assert!(!record.needs_license(199));
        assert!(record.needs_license(200));
        // And back to free: a pending price 0 over a paid one.
        record.price = BigUint::from(50_000_000u32);
        record.pending_price = Some(PendingPrice {
            price: BigUint::ZERO,
            price_usd: BigUint::ZERO,
            usd_rate: TonAddress::NULL,
            activation_at: 200,
        });
        assert!(record.needs_license(199));
        assert!(!record.needs_license(200));
    }

    /// VIP holds up to its last second before `until`, not at `until`.
    #[test]
    fn a_vip_pass_is_open_before_its_until_only() {
        let pass = VipPassState {
            network: -3,
            treasury: TonAddress::NULL,
            wallet: TonAddress::NULL,
            until: 1000,
            period: Some(VipPeriod {
                until: 1000,
                vip_key: [0; 32],
                escrow: BigUint::from(100u32),
                seq: 0,
                plan_at: 0,
                total_bps: 0,
                plan: Vec::new(),
            }),
        };
        assert!(pass.open_at(999));
        assert!(!pass.open_at(1000));
        assert!(!pass.open_at(1001));
        assert!(!pass.distributable_at(999));
        assert!(pass.distributable_at(1000));
    }

    /// Every `Share` body of `spec/vectors/ton/messages.json` reads back as
    /// its fields; a body of another message is not a `Share`.
    #[test]
    fn share_bodies_of_the_vectors_are_read() {
        let path = format!(
            "{}/../../../spec/vectors/ton/messages.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let (mut shares, mut others) = (0, 0);
        for m in v["messages"].as_array().unwrap() {
            let body = crate::cell_from_b64(m["boc"].as_str().unwrap()).unwrap();
            let f = &m["fields"];
            if m["name"] != "Share" {
                assert_eq!(parse_share(&body), None, "{}", m["case"]);
                others += 1;
                continue;
            }
            let number = |name: &str| f[name].as_str().unwrap().parse::<u64>().unwrap();
            let share = Share {
                query_id: number("queryId"),
                game_id: number("gameId"),
                key: BigUint::parse_bytes(f["key"].as_str().unwrap().as_bytes(), 16).unwrap(),
                role: f["role"].as_u64().unwrap() as u8,
            };
            assert_eq!(parse_share(&body), Some(share), "{}", m["case"]);
            shares += 1;
        }
        assert_eq!(shares, 7, "roles 0, 1, 2, 4, 6, 7 and 8");
        assert!(others > 0);
    }

    /// A `Fee` body reads back as its fields; a longer or another body is
    /// not a `Fee`.
    #[test]
    fn a_fee_body_is_read() {
        let body = |op: u32, tail: bool| {
            crate::build(|b| {
                b.store_u32(32, op)?.store_u64(64, 9)?.store_u64(64, 0)?;
                b.store_uint(256, &BigUint::ZERO)?;
                b.store_bit(tail)?;
                Ok(())
            })
        };
        let fee = crate::build(|b| {
            b.store_u32(32, crate::body::ops().fee)?;
            b.store_u64(64, 9)?.store_u64(64, 0)?;
            b.store_uint(256, &BigUint::ZERO)?;
            Ok(())
        })
        .unwrap();
        let read = Fee {
            query_id: 9,
            game_id: 0,
            key: BigUint::ZERO,
        };
        assert_eq!(parse_fee(&fee), Some(read));
        assert_eq!(
            parse_fee(&body(crate::body::ops().fee, true).unwrap()),
            None
        );
        assert_eq!(parse_fee(&body(crate::body::ops().share, false).unwrap()), None);

        let v: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../spec/vectors/ton/vip.json"
        ))
        .unwrap();
        let family = crate::Family::embedded(crate::lite::config::Network::Testnet);
        let boc = v["buy"]["fee"]["body"]["boc"].as_str().unwrap();
        let vip_fee = parse_fee(&crate::cell_from_b64(boc).unwrap()).unwrap();
        let expected = crate::parse_address(v["buy"]["fee"]["from"].as_str().unwrap()).unwrap();
        let until = v["buy"]["state"]["fields"]["period"]["until"].as_u64().unwrap() as u32;
        assert_eq!(vip_fee.vip_pass(family, &expected), Some(expected.clone()));
        assert_eq!(
            vip_fee.vip_escrow(family, &expected),
            Some((expected.clone(), until))
        );
        let imposter = chain0([0x99; 32]);
        assert_eq!(vip_fee.vip_pass(family, &imposter), None);
        assert_eq!(vip_fee.vip_escrow(family, &imposter), None);
        assert_eq!(
            Fee {
                game_id: 0,
                ..vip_fee.clone()
            }
            .vip_escrow(family, &expected),
            None
        );
        assert_eq!(
            Fee {
                game_id: u64::from(u32::MAX) + 1,
                ..vip_fee
            }
            .vip_escrow(family, &expected),
            None
        );
    }
}
