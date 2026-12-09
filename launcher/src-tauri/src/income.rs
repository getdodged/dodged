//! What this account received: the `Share` payouts (protocol §3.5, §3.13) that
//! arrived at the account wallet and at the seeder wallet of the payment
//! settings — for seeding (from paid sales or VIP), as a curator of a payment,
//! from sales, or from the VIP of players of a free game. The journal
//! `state/income.json` keeps, per wallet, where its history was read up to,
//! the sums of all time and the latest payouts.
//!
//! VIP roles (6, 7, 8) are verified locally against the deterministic
//! `VipPass(Share.key)` sender address ([`of_family`]). Paid-sale `Receipt`
//! roles (0, 1, 2, 4) are not sender-checked without extra reads, so minimum
//! value floors ([`MIN_UNVERIFIED_NETWORK_SHARE`], [`MIN_UNVERIFIED_SALE_SHARE`])
//! prevent cheap 1-nanogram dusting attacks from evicting genuine 30-day payouts
//! from [`KEPT`]. The journal is a display, not accounting: nothing is decided by it.

use crate::ton_reads::IncomingShare;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;
use tonlib_core::TonAddress;

/// Transactions taken by the first read of a wallet and by a later one.
const FIRST_READ: usize = 64;
const NEXT_READ: usize = 256;
/// Payouts kept per wallet and group, the latest.
const KEPT: usize = 200;
/// «За 30 дней».
const RECENT: u64 = 30 * 24 * 3600;
/// Minimum value for unverified `Receipt` roles so 1-nanogram dusting attacks
/// cannot evict real payouts from the 200-entry rolling window:
/// - `ROLE_SEEDER` (1) and `ROLE_CURATOR` (4) enforce `minPayout` (≈ 0.01 GRAM)
///   on-chain, so 0.005 GRAM safely rejects dust without dropping real payouts.
/// - `ROLE_SELLER` (0) and `ROLE_NETWORK` (2) have no on-chain `minPayout`, so
///   a smaller 0.0001 GRAM floor keeps legitimate micro-invoices visible.
const MIN_UNVERIFIED_NETWORK_SHARE: u128 = 5_000_000;
const MIN_UNVERIFIED_SALE_SHARE: u128 = 100_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Group {
    /// Roles 1 and 7: seeding payout from a paid sale or a player's VIP.
    Seeding = 0,
    /// Roles 0 and 2: the seller's parts.
    Sales = 2,
    /// Role 6: a part of a player's VIP payment, to the author of a free game.
    Vip = 3,
    /// Roles 4 and 8: a curator's part of a payment or VIP.
    Curator = 4,
}

/// The sums of [`Wallet::totals`], by the number of [`Group`]. Slot 1 held
/// the inviter's parts of earlier versions: it stays in a saved journal, so
/// the other sums keep their places, and is shown nowhere.
const GROUPS: usize = 5;

fn group(role: u8) -> Option<Group> {
    use dodged_ton::read::{ROLE_CURATOR, ROLE_VIP, ROLE_VIP_CURATOR, ROLE_VIP_SEEDER};
    match role {
        1 | ROLE_VIP_SEEDER => Some(Group::Seeding),
        ROLE_CURATOR | ROLE_VIP_CURATOR => Some(Group::Curator),
        0 | 2 => Some(Group::Sales),
        ROLE_VIP => Some(Group::Vip),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Entry {
    time: u64,
    /// nanoGRAM.
    amount: u64,
    game_id: u64,
    role: u8,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Wallet {
    /// Logical time of the newest transaction read; 0: never read.
    lt: u64,
    /// nanoGRAM of all time by [`Group`], in its order. A journal written
    /// before a group existed holds no sum of it.
    #[serde(deserialize_with = "totals")]
    totals: [u64; GROUPS],
    /// Newest first.
    entries: Vec<Entry>,
}

fn totals<'de, D: serde::Deserializer<'de>>(saved: D) -> Result<[u64; GROUPS], D::Error> {
    let mut saved = Vec::<u64>::deserialize(saved)?;
    saved.resize(GROUPS, 0);
    let mut totals = [0; GROUPS];
    totals.copy_from_slice(&saved[..GROUPS]);
    Ok(totals)
}

/// By the raw address of a wallet.
#[derive(Default, Serialize, Deserialize)]
struct Journal {
    wallets: BTreeMap<String, Wallet>,
}

/// Adds what a read returned — the payouts after `wallet.lt`, newest first —
/// and moves the wallet to `newest`.
fn merge(wallet: &mut Wallet, newest: u64, shares: &[IncomingShare]) {
    let mut entries = Vec::new();
    for share in shares.iter().filter(|share| share.lt > wallet.lt) {
        let Some(group) = group(share.role) else {
            continue;
        };
        let amount = u64::try_from(share.amount).unwrap_or(u64::MAX);
        let total = &mut wallet.totals[group as usize];
        *total = total.saturating_add(amount);
        entries.push(Entry {
            time: u64::from(share.time),
            amount,
            game_id: share.game_id,
            role: share.role,
        });
    }
    entries.append(&mut wallet.entries);
    // An entry of no group (role 5 of the earlier family, in a journal saved
    // then) is dropped: it would take a place of the seeding payouts.
    let mut kept = [0; GROUPS];
    entries.retain(|entry| {
        let Some(group) = group(entry.role) else {
            return false;
        };
        let seen = &mut kept[group as usize];
        *seen += 1;
        *seen <= KEPT
    });
    wallet.entries = entries;
    wallet.lt = wallet.lt.max(newest);
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Sum {
    /// nanoGRAM of all time and of the last 30 days.
    total: String,
    recent: String,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Payout {
    /// Unix time of the transaction.
    at: u64,
    group: Group,
    game_id: u64,
    /// nanoGRAM.
    amount: String,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IncomeView {
    seeding: Sum,
    curator: Sum,
    sales: Sum,
    vip: Sum,
    /// The kept payouts, newest first.
    payouts: Vec<Payout>,
    /// The last read failed: the numbers are the saved ones.
    error: Option<String>,
}

/// The journal of `wallets` as the pages show it at `now`.
fn view(journal: &Journal, wallets: &[TonAddress], now: u64, error: Option<String>) -> IncomeView {
    let (mut totals, mut recent) = ([0u64; GROUPS], [0u64; GROUPS]);
    let mut payouts = Vec::new();
    let known = wallets
        .iter()
        .filter_map(|w| journal.wallets.get(&w.to_hex()));
    for wallet in known {
        for (sum, add) in totals.iter_mut().zip(wallet.totals) {
            *sum = sum.saturating_add(add);
        }
        for entry in &wallet.entries {
            let Some(group) = group(entry.role) else {
                continue;
            };
            if entry.time + RECENT > now {
                recent[group as usize] = recent[group as usize].saturating_add(entry.amount);
            }
            payouts.push(Payout {
                at: entry.time,
                group,
                game_id: entry.game_id,
                amount: entry.amount.to_string(),
            });
        }
    }
    payouts.sort_by(|a, b| b.at.cmp(&a.at));
    let sum = |group: Group| Sum {
        total: totals[group as usize].to_string(),
        recent: recent[group as usize].to_string(),
    };
    IncomeView {
        seeding: sum(Group::Seeding),
        curator: sum(Group::Curator),
        sales: sum(Group::Sales),
        vip: sum(Group::Vip),
        payouts,
        error,
    }
}

/// Reads the new transactions of `wallets` with `read` (wallet, after,
/// limit), adds their payouts to the journal in `dir` and shows it. A failed
/// read leaves that wallet as saved and is named in the view. One refresh
/// at a time (the update of the journal is one step): two pages ask at
/// once, and a payout is added once.
fn refresh(
    dir: &Path,
    wallets: &[TonAddress],
    now: u64,
    read: impl Fn(&TonAddress, u64, usize) -> Result<(u64, Vec<IncomingShare>)>,
) -> IncomeView {
    let path = dir.join("income.json");
    let saved: Journal = dodged_core::load_json(&path).unwrap_or_default();
    let mut error = None;
    let mut updates: Vec<(String, u64, Vec<IncomingShare>)> = Vec::new();
    for address in wallets {
        let hex = address.to_hex();
        let lt = saved.wallets.get(&hex).map_or(0, |w| w.lt);
        let limit = if lt == 0 { FIRST_READ } else { NEXT_READ };
        match read(address, lt, limit) {
            Ok((newest, shares)) => {
                if newest > lt || shares.iter().any(|s| s.lt > lt) {
                    updates.push((hex, newest, shares));
                }
            }
            Err(why) => error = Some(format!("{why:#}")),
        }
    }
    if updates.is_empty() {
        return view(&saved, wallets, now, error);
    }
    let updated = dodged_core::update_json(&path, |journal: &mut Journal| {
        for (hex, newest, shares) in &updates {
            let wallet = journal.wallets.entry(hex.clone()).or_default();
            merge(wallet, *newest, shares);
        }
        Ok(view(journal, wallets, now, None))
    });
    // The journal was not written: what is saved is shown, with the reason.
    let mut shown = updated.unwrap_or_else(|why| {
        error.get_or_insert(format!("Не удалось сохранить журнал поступлений: {why:#}"));
        let saved: Journal = dodged_core::load_json(&path).unwrap_or_default();
        view(&saved, wallets, now, None)
    });
    shown.error = error;
    shown
}

/// The payouts of `shares` this family's roles name:
/// - VIP shares (roles 6, 7, 8) count only when `from == VipPass(Share.key)`
///   of this family (checked locally in O(1), no network read).
/// - Paid-sale shares require `amount >= MIN_UNVERIFIED_SALE_SHARE` (roles 0, 2)
///   or `>= MIN_UNVERIFIED_NETWORK_SHARE` (roles 1, 4) so 1-nanogram dusting
///   attacks cannot evict genuine payouts.
/// - Retired roles (3, 5) and unknown roles never count.
fn of_family(shares: Vec<IncomingShare>) -> Vec<IncomingShare> {
    use dodged_ton::read::{vip_pass_of_key, ROLE_CURATOR, ROLE_VIP, ROLE_VIP_CURATOR, ROLE_VIP_SEEDER};
    let family = crate::ton_reads::family();
    let ours = |share: &IncomingShare| match share.role {
        ROLE_VIP | ROLE_VIP_SEEDER | ROLE_VIP_CURATOR => {
            vip_pass_of_key(family, &share.key).is_some_and(|pass| pass == share.from)
        }
        0 | 2 => share.amount >= MIN_UNVERIFIED_SALE_SHARE,
        1 | ROLE_CURATOR => share.amount >= MIN_UNVERIFIED_NETWORK_SHARE,
        _ => false,
    };
    shares.into_iter().filter(ours).collect()
}

/// [`crate::ton_reads::incoming_shares`] of this family's payouts ([`of_family`]).
fn family_shares(
    address: &TonAddress,
    after: u64,
    limit: usize,
) -> Result<(u64, Vec<IncomingShare>)> {
    // The journal goes on from the newest payout read: a read stopped at its
    // limit leaves older ones out of the journal, not out of the wallet.
    let (newest, shares) = crate::ton_reads::incoming_shares(address, after, limit)?;
    Ok((newest, of_family(shares)))
}

/// The account wallet and, when it is set and another one, the seeder wallet
/// of the payment settings in `dir`.
fn wallets(dir: &Path) -> Vec<TonAddress> {
    let mut wallets: Vec<TonAddress> = crate::core::wallet_address().into_iter().collect();
    let seeder = crate::core::seeder_wallet(dir).map(dodged_ton::chain0);
    wallets.extend(seeder.filter(|seeder| !wallets.contains(seeder)));
    wallets
}

/// What arrived at the account wallet and the seeder wallet, read anew.
#[tauri::command]
pub async fn payment_income() -> Result<IncomeView, String> {
    crate::work::blocking(|| -> Result<IncomeView> {
        let dir = dodged_core::Paths::state_dir()?;
        let now = crate::freshness::unix_now();
        Ok(refresh(&dir, &wallets(&dir), now, family_shares))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn share(lt: u64, time: u32, amount: u128, role: u8) -> IncomingShare {
        IncomingShare {
            lt,
            time,
            amount,
            game_id: 7,
            key: num_bigint::BigUint::ZERO,
            role,
            from: TonAddress::new(0, tonlib_core::TonHash::from([0x60; 32])),
        }
    }

    /// VIP roles (6, 7, 8) count only from `VipPass(chain0(share.key))` of
    /// this family; unverified Receipt roles require the sale/network dust
    /// floors so 1-nanogram dust cannot evict real payouts; retired/unknown roles never.
    #[test]
    fn only_the_roles_of_this_family_count() {
        let family = crate::ton_reads::family();
        let from = |byte: u8| TonAddress::new(0, tonlib_core::TonHash::from([byte; 32]));
        let with = |mut s: IncomingShare, byte: u8| {
            s.from = from(byte);
            s
        };
        let payer = from(0x44);
        let vip_pass = family.vip_pass(&payer).unwrap();
        let payer_key = num_bigint::BigUint::from_bytes_be(payer.hash_part.as_slice());
        let vip_share = |lt: u64, amount: u128, role: u8, sender: TonAddress| IncomingShare {
            lt,
            time: lt as u32,
            amount,
            game_id: 7,
            key: payer_key.clone(),
            role,
            from: sender,
        };
        let big = MIN_UNVERIFIED_NETWORK_SHARE;
        let micro = MIN_UNVERIFIED_SALE_SHARE;
        let shares = vec![
            with(share(14, 14, big + 1, 3), 0x01),              // retired role 3
            with(share(13, 13, big + 2, 4), 0x01),              // curator (Receipt)
            with(share(12, 12, big + 3, 5), 0x01),              // retired role 5
            with(share(11, 11, big + 4, 1), 0x02),              // seeder (Receipt)
            with(share(10, 10, big - 1, 1), 0x02),              // seeder dust -> rejected
            with(share(9, 9, micro + 5, 0), 0x02),              // small micro-invoice seller -> kept
            with(share(8, 8, micro - 1, 0), 0x02),              // 1-nano seller dust -> rejected
            with(share(7, 7, micro + 6, 2), 0x02),              // small network remainder -> kept
            vip_share(6, 80, 6, vip_pass.clone()),              // real VIP author
            vip_share(5, 90, 7, vip_pass.clone()),              // real VIP seeder
            vip_share(4, 100, 8, vip_pass.clone()),             // real VIP curator
            vip_share(3, 800, 6, from(0x02)),                   // spoofed VIP author
            vip_share(2, 900, 7, from(0x02)),                   // spoofed VIP seeder
            vip_share(1, 950, 8, family.game_sale(7).unwrap()), // old GameSale rejected for VIP
            with(share(0, 0, big + 9, 9), 0x01),                // unknown role
        ];
        let amounts: Vec<u128> = of_family(shares).iter().map(|s| s.amount).collect();
        assert_eq!(amounts, [big + 2, big + 4, micro + 5, micro + 6, 80, 90, 100]);
    }

    /// The first read takes the newest 64 transactions, a later one what
    /// came after the cursor; sums are kept by group, a payout is added
    /// once, an unknown role is not income.
    #[test]
    fn payouts_are_added_once_by_group() {
        let dir = tempfile::tempdir().unwrap();
        let wallet = TonAddress::new(0, tonlib_core::TonHash::from([0x51; 32]));
        let now = 100 * 24 * 3600;
        let old = (now - RECENT - 1) as u32;
        let asked = std::cell::RefCell::new(Vec::new());
        let first = refresh(dir.path(), &[wallet.clone()], now, |_, after, limit| {
            asked.borrow_mut().push((after, limit));
            let shares = vec![
                share(50, now as u32, 300, 1),
                share(40, now as u32, 20, 4),
                share(30, old, 5, 3),
                share(20, old, 1000, 0),
                share(15, now as u32, 77, 6),
                share(10, old, 9, 9),
            ];
            Ok((60, shares))
        });
        assert_eq!(first.error, None);
        let sum = |total: u64, recent: u64| Sum {
            total: total.to_string(),
            recent: recent.to_string(),
        };
        assert_eq!(first.seeding, sum(300, 300));
        assert_eq!(first.curator, sum(20, 20));
        assert_eq!(first.sales, sum(1000, 0));
        assert_eq!(first.vip, sum(77, 77));
        assert_eq!(first.payouts.len(), 4, "the retired role 3 is no income");
        assert_eq!(first.payouts[1].group, Group::Curator);
        assert_eq!(first.payouts[2].group, Group::Vip);
        assert_eq!(first.payouts[3].group, Group::Sales);

        // The server repeats a payout already counted and adds a new one.
        let second = refresh(dir.path(), &[wallet.clone()], now, |_, after, limit| {
            asked.borrow_mut().push((after, limit));
            Ok((
                70,
                vec![share(70, now as u32, 2, 2), share(50, now as u32, 300, 1)],
            ))
        });
        assert_eq!(second.seeding, sum(300, 300));
        assert_eq!(second.sales, sum(1002, 2));
        assert_eq!(*asked.borrow(), [(0, FIRST_READ), (60, NEXT_READ)]);

        // A failed read shows the saved numbers and says so.
        let failed = refresh(dir.path(), &[wallet.clone()], now, |_, _, _| {
            anyhow::bail!("нет связи")
        });
        assert_eq!(failed.error.as_deref(), Some("нет связи"));
        assert_eq!(failed.sales, second.sales);
        assert_eq!(failed.payouts, second.payouts);
        // Another wallet has received nothing.
        let other = TonAddress::new(0, tonlib_core::TonHash::from([0x52; 32]));
        let empty = refresh(dir.path(), &[other], now, |_, _, _| Ok((0, Vec::new())));
        assert_eq!(empty.seeding, sum(0, 0));
        assert!(empty.payouts.is_empty() && empty.error.is_none());
    }

    #[test]
    fn the_latest_payouts_of_each_group_are_kept() {
        let mut wallet = Wallet::default();
        let seeding: Vec<_> = (1..=KEPT as u64 + 5)
            .rev()
            .map(|lt| share(lt, lt as u32, 1, 1))
            .collect();
        merge(&mut wallet, KEPT as u64 + 5, &seeding);
        // Roles 3 and 5 are sent by no contract of the family: not income.
        let shares = [share(1000, 1000, 3, 4), share(999, 999, 8, 5), share(998, 998, 2, 3)];
        merge(&mut wallet, 1000, &shares);
        assert_eq!(wallet.entries.len(), KEPT + 1);
        assert_eq!(wallet.entries[0].role, 4);
        assert_eq!(wallet.entries.last().unwrap().time, 6);
        assert_eq!(wallet.totals, [KEPT as u64 + 5, 0, 0, 0, 3]);
        assert_eq!(wallet.lt, 1000);

        // A journal saved with role 5 entries: they are dropped and take no
        // place of the seeding payouts.
        let mut saved = Wallet::default();
        let mut old: Vec<_> = (1..=KEPT as u64)
            .rev()
            .map(|lt| share(lt, lt as u32, 1, 1))
            .collect();
        merge(&mut saved, KEPT as u64, &old);
        saved.entries.insert(
            0,
            Entry {
                time: 5000,
                amount: 4,
                game_id: 7,
                role: 5,
            },
        );
        old = vec![share(KEPT as u64 + 1, 6000, 1, 1)];
        merge(&mut saved, KEPT as u64 + 1, &old);
        assert_eq!(saved.entries.len(), KEPT);
        assert!(saved.entries.iter().all(|entry| entry.role == 1));
        assert_eq!(saved.entries.last().unwrap().time, 2);
    }

    /// A journal saved before VIP holds three sums per wallet, one saved
    /// before the curator's part four, one of the referral times a count of
    /// referrals: it is read, the sums it lacks start at 0, and the sum of
    /// the inviter's parts (slot 1) keeps its place.
    #[test]
    fn a_journal_without_the_vip_sum_is_read() {
        let saved = r#"{"lt":5,"totals":[1,2,3],"referrals":1,"entries":[]}"#;
        let mut wallet: Wallet = serde_json::from_str(saved).unwrap();
        assert_eq!(wallet.totals, [1, 2, 3, 0, 0]);
        merge(&mut wallet, 9, &[share(9, 9, 4, 6), share(8, 8, 5, 4), share(7, 7, 10, 7), share(6, 6, 11, 8)]);
        assert_eq!(wallet.totals, [11, 2, 3, 4, 16]);
        let again: Wallet = serde_json::from_str(&serde_json::to_string(&wallet).unwrap()).unwrap();
        assert_eq!(again, wallet);
    }
}
