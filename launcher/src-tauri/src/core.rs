//! The trusted core of the launcher: everything that can reach the keys of
//! the wallet or replace the launcher's own code.
//!
//! - `wallet_commands` — the wallet store and its commands;
//! - `sign` — the native windows and the one function that signs;
//! - `payment` — payments and the payment window;
//! - `pause` — every running game paused while a native window is open;
//! - `vote` — the player's one vote for a bought game;
//! - `thank` — «Поблагодарить»: a transfer to a curator or a participant
//!   of a record, without a text;
//! - `support` — «VIP»: 30-day locked escrow (`BuyVip`), background bps plan
//!   sync (`UpdatePlan`), and end-of-month distribution (`Distribute`) using
//!   the configurable launcher split (`VIP_SPLIT`);
//! - `keeper` — closes overdue `UsdRate` quote requests (`Flush`), writes the
//!   DHT bootstrap nodes of this wallet's `Board` places (`SetNodes`), syncs
//!   this wallet's `VipPass` plan/expiry, and distributes overdue stranger VIP
//!   escrows discovered from Treasury `Fee` history when sharing is enabled;
//! - `sdk_host` — the SDK channel of a running game: tickets, `pay_invoice`;
//! - `propose` — change offers: the one place the device key signs them;
//! - `updater` — the launcher's own updates;
//! - `clipboard` — the seed phrase pasted from the clipboard.
//!
//! The core stands on delivery and the showcase. The modules above it
//! (games, publishing) and `main` reach it only through the names
//! re-exported below.
//! The wallet store never leaves this directory: `wallet_commands::wallet` is
//! visible inside it only, and the test in `core/tests.rs` reads the sources.

mod clipboard;
mod keeper;
mod pause;
mod payment;
mod propose;
mod referral;
mod sdk_host;
mod sign;
mod support;
mod thank;
mod updater;
mod vote;
mod wallet_commands;
mod window;

// Commands of the interface, registered in `main`.
pub(crate) use payment::{payment_status, set_seeder_wallet};
pub(crate) use propose::{change_accept, change_propose, change_status, change_withdraw};
pub(crate) use referral::{
    change_own_code, referral_view, run_publisher as run_referral_publisher, save_referral,
    ReferralView,
};
pub(crate) use support::{support_pay, support_status, vip_split_for, VipSplit};
pub(crate) use thank::thank;
pub(crate) use updater::{launcher_check_file, launcher_compare_build};
pub(crate) use updater::{launcher_diff, launcher_history};
pub(crate) use updater::{
    launcher_install, launcher_refresh, launcher_restart, launcher_rollback,
    launcher_update_status, launcher_versions,
};
pub(crate) use vote::game_vote;
pub(crate) use wallet_commands::{
    game_buy, game_license, set_profile, wallet_balance, wallet_begin_backup,
    wallet_confirm_backup, wallet_create, wallet_export, wallet_import, wallet_open_profile,
    wallet_paste_phrase, wallet_status,
};

// What the modules above and `main` call.
pub(crate) use keeper::run as run_keeper;
pub(crate) use keeper::{nodes_key, quote_waiting, wake_vip};
pub(crate) use propose::run as run_propose;
pub(crate) use payment::{
    flush_delivered, payout_ok, record_delivered, seeder_wallet, set_showcase, NOT_A_WALLET,
};
pub(crate) use pause::{start_game, window_open};
pub(crate) use sdk_host::serve_api;
pub(crate) use sign::{confirm, send_after_window, Outgoing, SendError, Sent, Window};
pub(crate) use support::on_vip_updated;
pub(crate) use updater::{
    auto_restart_if_ready, before_tauri, ensure_production_ready, installed_exe, Updater, NOT_READY,
};
pub(crate) use wallet_commands::{
    account_exists, account_onboarding, address_shown, dollars, fallback_line, gated, gram, grams,
    parse_dollars, wallet_address, WalletState,
};

// Tests of the other modules: the answer to the native windows, the rule of
// the seed-phrase screens, the wallet and the purchase of the testnet stands.
#[cfg(test)]
pub(crate) use {
    payment::{pay_in, Pay},
    sign::TEST_ANSWER,
    wallet_commands::tests::{e2e_wallet, e2e_wallet_in},
    wallet_commands::{seed_screens_open, SEED_SCREENS_CLOSED},
};

#[cfg(test)]
mod tests;
