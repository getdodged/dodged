//! The split of one payment (§3.5, `contracts/src/split.tolk`), for the
//! payment window only: the contracts pay, this shows what they will pay —
//! and the choice of the curator lines and of the lines of the download
//! report, which the contracts leave to the client. Constants come from the family description, the
//! smallest payout `min` from the network prices (`fees::Prices::min_payout`);
//! `tests/parity.rs` checks the result against `spec/vectors/ton/split.json`.

use num_bigint::BigUint;

use crate::Constants;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Split {
    /// `S = P − N`: to the seller at once (`Share` role 0).
    pub seller: BigUint,
    /// `N = ⌊P × NETWORK_BPS / 10000⌋`: the network share.
    pub network: BigUint,
    /// What each curator line gets (role 4), in the order of the list:
    /// `⌊C × weight / max(CURATOR_UNIT, Σ weight)⌋` of `C = ⌊N / CURATOR_PARTS⌋`,
    /// 0 below `min`.
    pub curators: Vec<BigUint>,
    /// `T = N − Σ curators`: split between the lines of the report by bytes.
    pub seeders: BigUint,
    /// What each line of the report gets (role 1), in the order of the
    /// report: `⌊T × size / Σ size⌋`, 0 below `min`.
    pub lines: Vec<BigUint>,
    /// What nobody took of `T`: to the seller (role 2).
    pub rest: BigUint,
}

/// The parts of `pot` for lines of `sizes`: each `⌊pot × size / max(least, Σ)⌋`,
/// 0 below `min` (`payLines` of `split.tolk`).
fn parts(pot: &BigUint, sizes: &[u64], least: u64, min: &BigUint) -> Vec<BigUint> {
    let sum: BigUint = sizes.iter().map(|size| BigUint::from(*size)).sum();
    let total = sum.max(BigUint::from(least));
    if total == BigUint::ZERO {
        return vec![BigUint::ZERO; sizes.len()];
    }
    (sizes.iter())
        .map(|size| pot * BigUint::from(*size) / &total)
        .map(|part| if part < *min { BigUint::ZERO } else { part })
        .collect()
}

/// `N = ⌊P × NETWORK_BPS / 10000⌋`: the network share of a payment of `price`.
fn network(c: &Constants, price: &BigUint) -> BigUint {
    price * BigUint::from(c.network_bps) / BigUint::from(10_000u32)
}

/// `C = ⌊N / CURATOR_PARTS⌋`: the curators' pool of a payment of `price`.
pub fn curator_pool(c: &Constants, price: &BigUint) -> BigUint {
    network(c, price) / BigUint::from(c.curator_parts)
}

/// The split of `price` for curators of `weights` and a report of lines of
/// `sizes` verified bytes; `min` is the smallest payout to a curator or a
/// seeder.
pub fn split(c: &Constants, min: &BigUint, price: &BigUint, weights: &[u64], sizes: &[u64]) -> Split {
    let network = network(c, price);
    let curators = parts(&curator_pool(c, price), weights, c.curator_unit, min);
    let seeders = &network - curators.iter().sum::<BigUint>();
    let lines = parts(&seeders, sizes, 0, min);
    let rest = &seeders - lines.iter().sum::<BigUint>();
    Split {
        seller: price - &network,
        network,
        curators,
        seeders,
        lines,
        rest,
    }
}

/// The curator lines of a payment of `price` out of `candidates` (a payout
/// wallet and its weight, in the order the client chose — the order decides
/// between equal weights): the heaviest first, at most `MAX_CURATORS`, then
/// the last is dropped while its part is below `min`, counted anew each time.
/// A part below `min` would go to the seeders, so the client names only the
/// curators that are paid. Weights are clamped to `1..=CURATOR_UNIT`.
pub fn curators<W>(c: &Constants, min: &BigUint, price: &BigUint, mut candidates: Vec<(W, u64)>) -> Vec<(W, u64)> {
    let pool = curator_pool(c, price);
    for (_, weight) in candidates.iter_mut() {
        *weight = (*weight).clamp(1, c.curator_unit);
    }
    candidates.sort_by(|a, b| b.1.cmp(&a.1));
    candidates.truncate(c.max_curators);
    while !candidates.is_empty() {
        let weights: Vec<u64> = candidates.iter().map(|(_, w)| *w).collect();
        if parts(&pool, &weights, c.curator_unit, min).last() >= Some(min) {
            break;
        }
        candidates.pop();
    }
    candidates
}

/// The lines of the download report out of `candidates` (a wallet and the
/// verified bytes it sent, one entry per wallet): the `MAX_SEEDERS` largest,
/// then the smallest is dropped while its part of `seeders` (`T` of the
/// payment) is below `min`, counted anew each time — so as many lines stay as
/// are paid: of two equal lines below `min` one stays and takes both parts.
/// The contract gives the part of such a line to the seller, not to the other
/// lines, so the client drops it beforehand. Largest first; equal sizes in
/// the order of the wallets.
pub fn report<W: Ord>(
    c: &Constants,
    min: &BigUint,
    seeders: &BigUint,
    mut candidates: Vec<(W, u64)>,
) -> Vec<(W, u64)> {
    candidates.retain(|(_, size)| *size > 0);
    candidates.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    candidates.truncate(c.max_seeders);
    while !candidates.is_empty() {
        let sizes: Vec<u64> = candidates.iter().map(|(_, size)| *size).collect();
        if parts(seeders, &sizes, 0, min).last() >= Some(min) {
            break;
        }
        candidates.pop();
    }
    candidates
}
