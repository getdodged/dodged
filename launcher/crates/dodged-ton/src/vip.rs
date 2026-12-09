//! Standalone companion `VipPass` (`contracts/src/vip-pass.tolk`, §3.13):
//! decoupled from `StoreRoot` / `codesHash`, bound to `(networkId, treasury, wallet)`.
//!
//! 30-day locked escrow lifecycle:
//! 1. `BuyVip { queryId, amount, treasuryBps, vipKey }` from `wallet`: forwards
//!    Treasury's share via `Fee { gameId: escrow > 0 ? until : 0, key: walletHash }`
//!    and locks `escrow` + gas reserve for `VIP_TERM` (30 days).
//! 2. `UpdatePlan { signature, ^PlanEntry }` (external, signed by `vipKey`):
//!    replaces the bps payout plan up to `MAX_VIP_UPDATES` (12) times while the
//!    period is active.
//! 3. `Distribute { keeper }` (external or internal, permissionless once
//!    `now >= until`): pays `Share` (roles 6/7/8) by bps weights, pays
//!    `keeperReward()` after `VIP_KEEPER_GRACE` (24 h), sends unallocated
//!    remainder to Treasury as plain top-up, returns unused gas reserve via
//!    `Excess` to `wallet`, and resets `period = null`.
//!
//! `tests/parity.rs` checks every body and state against `spec/vectors/ton/vip.json`.

use anyhow::{ensure, Result};
use num_bigint::BigUint;
use serde::Deserialize;
use tonlib_core::cell::ArcCell;
use tonlib_core::TonAddress;

use crate::body::{header, ops};
use crate::fees::{Budget, Size};
use crate::{account_id, build, FileCode};

/// Companion `VipPass` contract parameters from `spec/families/dodged-open-1/<net>.json`.
#[derive(Clone)]
pub struct VipCompanion {
    pub code: ArcCell,
    /// Seconds of one VIP period (30 days = 2 592 000 s).
    pub term: u32,
    /// Smallest `BuyVip.amount` in `minPayout()` units (25 × 0.01 ≈ 0.25 GRAM).
    pub min_payouts: u64,
    /// Minimum Treasury share in basis points (1500 = 15 % floor).
    pub min_treasury_bps: u32,
    /// Maximum number of `VipPlanLine` entries in one plan (24).
    pub max_payouts: usize,
    /// Maximum number of `UpdatePlan` calls per period (12).
    pub max_updates: u32,
    /// Maximum `validUntil - now` window accepted by `UpdatePlan` (3 600 s).
    pub plan_window: u32,
    /// Grace seconds after `until` before a stranger keeper receives `keeperReward()` (86 400 s).
    pub keeper_grace: u32,
    /// Minimum `escrow` in `minPayout()` units for a keeper reward to be paid (4).
    pub keeper_floor: u64,
    /// Seconds of rent reserved for an open escrow period (60 days = 5 184 000 s).
    pub rent_seconds: u64,
    /// Worst-case gas & forwarding budget of `BuyVip`.
    pub buy_budget: Budget,
    /// Worst-case gas & import budget of one `UpdatePlan` (24 lines + StateInit).
    pub update_budget: Budget,
    /// Worst-case execution & forwarding budget of `Distribute` (27 out messages).
    pub distribute_budget: Budget,
    /// Worst-case external import size of `Distribute` (with StateInit).
    pub distribute_import: Size,
    /// Worst-case full state size (code + 24-line plan) for `vipRent`.
    pub state: Size,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FileVip {
    code: FileCode,
    constants: FileVipConstants,
    budgets: FileVipBudgets,
}

#[derive(Deserialize)]
#[allow(non_snake_case)]
#[serde(deny_unknown_fields)]
struct FileVipConstants {
    VIP_TERM: u32,
    VIP_MIN_PAYOUTS: u64,
    VIP_MIN_TREASURY_BPS: u32,
    MAX_VIP_PAYOUTS: usize,
    MAX_VIP_UPDATES: u32,
    VIP_PLAN_WINDOW: u32,
    VIP_KEEPER_GRACE: u32,
    VIP_KEEPER_FLOOR: u64,
    VIP_RENT_SECONDS: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FileVipBudgets {
    buy: Budget,
    update: Budget,
    distribute: Budget,
    distribute_import: Size,
    state: Size,
}

impl FileVip {
    pub(crate) fn vip(self) -> Result<VipCompanion> {
        let c = &self.constants;
        ensure!(c.VIP_TERM > 0, "VIP_TERM must be positive");
        ensure!(
            c.VIP_MIN_TREASURY_BPS <= 10_000,
            "VIP_MIN_TREASURY_BPS exceeds 100 %"
        );
        ensure!(c.MAX_VIP_UPDATES > 0, "MAX_VIP_UPDATES must be positive");
        ensure!(c.VIP_PLAN_WINDOW > 0, "VIP_PLAN_WINDOW must be positive");
        Ok(VipCompanion {
            code: self.code.cell("VipPass")?,
            term: c.VIP_TERM,
            min_payouts: c.VIP_MIN_PAYOUTS,
            min_treasury_bps: c.VIP_MIN_TREASURY_BPS,
            max_payouts: c.MAX_VIP_PAYOUTS,
            max_updates: c.MAX_VIP_UPDATES,
            plan_window: c.VIP_PLAN_WINDOW,
            keeper_grace: c.VIP_KEEPER_GRACE,
            keeper_floor: c.VIP_KEEPER_FLOOR,
            rent_seconds: c.VIP_RENT_SECONDS,
            buy_budget: self.budgets.buy,
            update_budget: self.budgets.update,
            distribute_budget: self.budgets.distribute,
            distribute_import: self.budgets.distribute_import,
            state: self.budgets.state,
        })
    }
}

/// One recipient line of `VipPeriod.plan` / `PlanEntry.plan` (`VipPlanLine` in
/// `vip-pass.tolk`): weights in basis points (`1..=10_000`) of `escrow`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VipPlanLine {
    pub dest: TonAddress,
    pub bps: u16,
    pub game_id: u64,
    /// `ROLE_VIP` (6), `ROLE_VIP_SEEDER` (7) or `ROLE_VIP_CURATOR` (8).
    pub role: u8,
}

/// Linked list of `VipPlanLine` cells in the order of `lines`; `None` when empty.
pub fn plan_cell(lines: &[VipPlanLine]) -> Result<Option<ArcCell>> {
    let mut next = None;
    for line in lines.iter().rev() {
        next = Some(build(|b| {
            b.store_slice(&account_id(&line.dest)?)?;
            b.store_u16(16, line.bps)?;
            b.store_u64(64, line.game_id)?;
            b.store_u8(8, line.role)?;
            b.store_ref_cell_optional(next.as_ref())?;
            Ok(())
        })?);
    }
    Ok(next)
}

/// `BuyVip { queryId, amount, treasuryBps, vipKey }` from a chain-0 wallet
/// (406) to its own `VipPass` ([`crate::Family::vip_pass`]). Its value is
/// [`crate::fees::buy_vip_value`]; to a pass not deployed yet it goes with
/// [`crate::Family::vip_pass_init`].
pub fn buy_vip(
    query_id: u64,
    amount: &BigUint,
    treasury_bps: u16,
    vip_key: &[u8; 32],
) -> Result<ArcCell> {
    build(|b| {
        header(b, ops().buy_vip, query_id)?;
        b.store_coins(amount)?;
        b.store_u16(16, treasury_bps)?;
        b.store_slice(vip_key)?;
        Ok(())
    })
}

/// `PlanEntry { vipPass, until, seq, validUntil, plan? }`: signed by `vipKey`
/// over its cell hash and carried as the reference of [`update_plan`].
pub fn plan_entry(
    vip_pass: &TonAddress,
    until: u32,
    seq: u32,
    valid_until: u32,
    plan: &[VipPlanLine],
) -> Result<ArcCell> {
    anyhow::ensure!(
        vip_pass.workchain == 0,
        "PlanEntry.vipPass must be in basechain 0, got {}",
        vip_pass.workchain
    );
    let list = plan_cell(plan)?;
    build(|b| {
        b.store_u8(3, 0b100)?;
        b.store_i8(8, vip_pass.workchain as i8)?;
        b.store_slice(vip_pass.hash_part.as_slice())?;
        b.store_u32(32, until)?;
        b.store_u32(32, seq)?;
        b.store_u32(32, valid_until)?;
        b.store_ref_cell_optional(list.as_ref())?;
        Ok(())
    })
}

/// `UpdatePlan { signature, ^PlanEntry }`: body of an external message
/// ([`crate::external`]) to `VipPass`. `signature` is Ed25519 of `vipKey` over
/// `entry.cell_hash()`.
pub fn update_plan(signature: &[u8; 64], entry: &ArcCell) -> Result<ArcCell> {
    build(|b| {
        b.store_u32(32, ops().update_plan)?;
        b.store_slice(signature)?;
        b.store_reference(entry)?;
        Ok(())
    })
}

/// `Distribute { keeper }`: body of a permissionless external (or internal)
/// message to `VipPass` once `now >= until`.
pub fn distribute(keeper: &TonAddress) -> Result<ArcCell> {
    anyhow::ensure!(
        keeper.workchain == 0,
        "Distribute.keeper must be in basechain 0, got {}",
        keeper.workchain
    );
    build(|b| {
        b.store_u32(32, ops().distribute_vip)?;
        b.store_u8(3, 0b100)?;
        b.store_i8(8, keeper.workchain as i8)?;
        b.store_slice(keeper.hash_part.as_slice())?;
        Ok(())
    })
}
