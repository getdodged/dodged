//! Money in the client (reference-launcher-policy §3–4; protocol §3.5, §3.6,
//! §3.9, §7.3, §3.14). Every payment is one message: a price in GRAM is a
//! `Purchase` to the game's GameSale — the license (`Access`) or a developer
//! invoice (`ByInvoice`, from `pay_invoice` of the SDK channel) — carrying
//! exactly its value: the amount and the purchase budget priced by the proven
//! network config; unused gas comes back as change. A license priced in
//! dollars is a `Quote` to the UsdRate carrying that `Purchase` with the
//! ceiling (`prompt::Usd`); what the rate does not take comes back. Its
//! `Refs` carry the download report (the seeders of the game and their
//! verified bytes, from the journal) and the curators of this payment — up
//! to four subscribed curators whose lists pick the game, by weight, told by
//! the showcase (`set_showcase`). Every address paid passes the one rule
//! `payout::payout_ok`. Nothing is sent before the player confirms the
//! native payment window (`sign::send_after_window` shows it and signs;
//! `core::window` draws it); while it is open the game is paused and its
//! windows are hidden — a game that cannot be hidden gets no window
//! (`core::pause`).

mod pay;
mod payout;
mod prompt;
mod report;
mod settings;

pub(crate) use pay::{check_invoice, pay, pay_in, set_showcase};
pub(crate) use payout::{curator_payout, payout_ok, NOT_A_WALLET};
pub(crate) use prompt::{names, prompt, Facts, Pay};
pub(crate) use report::{
    flush_delivered, record_delivered, vip_finalize_expired, vip_fresh_digest, vip_record_pending,
    vip_seeders_batch, VipSeeder,
};
pub(crate) use settings::{payment_status, seeder_wallet, set_seeder_wallet};

#[cfg(test)]
mod tests;
