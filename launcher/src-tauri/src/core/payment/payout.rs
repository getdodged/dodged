//! The one rule of an address money is sent or paid out to ([`payout_ok`])
//! with its one refusal, and the payout address of a curator record read
//! with proofs ([`curator_payout`]).

use crate::ton_reads;
use crate::work::text;
use dodged_sdk_proto::ids::GameKey;
use tonlib_core::TonAddress;

/// The record `game` as a curator's, read with proofs: its number and its
/// payout address — who a thank-you or a curator's part goes to (policy §6).
/// A record that sells something or is frozen is no curator for payouts.
pub(crate) fn curator_payout(game: GameKey) -> Result<(u64, TonAddress), String> {
    let read = ton_reads::configured(game, ton_reads::Freshness::Action).map_err(text)?;
    let id = read.game_id;
    crate::catalog::check_curator(&read).map_err(|e| format!("Запись №{id}: {e:#}."))?;
    if read.record.frozen {
        return Err(format!("Запись №{id} заморожена."));
    }
    Ok((id, read.record.keys.seller_payout))
}

/// The one refusal of [`payout_ok`], wherever an address is refused.
pub(crate) const NOT_A_WALLET: &str = "Это адрес контракта магазина или замороженный аккаунт: деньги остались бы там навсегда. Нужен адрес кошелька.";

/// The one rule of an address money is sent or paid out to (§3.5): never
/// the `VipPass` of this account `wallet`, never one of `own` — what this
/// payout may not name and a read cannot tell yet (a record and the slots of
/// new ones, the `VipPass` contracts of its keys, the payer) — and `allowed`
/// passes it: the proven read `ton_reads::payout_allowed`, which refuses the
/// single contracts of the family by their addresses, a deployed contract of
/// the family and a frozen account. An error is a read that failed.
pub(crate) fn payout_ok(
    address: &TonAddress,
    wallet: Option<&TonAddress>,
    own: &[TonAddress],
    allowed: impl FnOnce(&TonAddress) -> anyhow::Result<bool>,
) -> anyhow::Result<bool> {
    let family = ton_reads::family();
    if family.singletons().iter().any(|s| *s == address) {
        return Ok(false);
    }
    let pass = wallet.map(|w| family.vip_pass(w)).transpose()?;
    if own.contains(address) || pass.as_ref() == Some(address) {
        return Ok(false);
    }
    allowed(address)
}
