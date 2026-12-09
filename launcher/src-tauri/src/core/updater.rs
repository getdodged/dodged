//! The launcher's updater (policy §2, §9): the one place of the rules by
//! which the launcher offers and installs a version of itself.
//!
//! Read in this order:
//! - [`offer`]   — THE RULE (policy §2): pure, the facts of a pass
//!   ([`offer::Facts`]) → [`offer::Offer`].
//!   Change the policy here and nowhere else.
//! - [`pass`]    — one check: read the own record with proofs, gather the
//!   facts and run the rule ([`pass::Updater::check`]); install, restart and
//!   rollback run the rule again.
//! - [`fetch`]   — the objects of a release: wanted by a pass and fetched
//!   after it, downloaded for an install, each through the role `net`.
//! - [`install`] — the per-user folder, staging, trial, rollback, the
//!   journal of installs (`launcher-history.json`).
//! - [`share`]   — what is seeded and which sources are cleaned after a pass.
//! - [`steps`]   — the history (the chain of parents) and the diff of a
//!   step; [`flags`] — «Что проверить» of a diff.
//! - [`builds`]  — the player's own build against the release;
//!   [`support`] — the embedded support file (own record and canonical
//!   developer keys).
//! - [`view`]    — the status line, the data of the page «Лаунчер» and the
//!   texts of the native windows; [`commands`] — the Tauri commands.
//!
//! What decides «offer / install / alarm» comes only from proven reads of
//! TON, objects checked by BLAKE3 against them, and the player's answer in a
//! native window: the WebView never installs on its own.

mod builds;
mod commands;
mod fetch;
mod flags;
mod install;
mod offer;
mod pass;
mod share;
mod steps;
mod support;
#[cfg(test)]
pub(crate) mod tests;
mod view;

pub(crate) use commands::auto_restart_if_ready;
pub use commands::{launcher_check_file, launcher_compare_build};
pub use commands::{
    launcher_diff, launcher_history, launcher_install, launcher_refresh, launcher_restart,
    launcher_rollback, launcher_update_status, launcher_versions,
};
pub use install::{before_tauri, installed_exe};
pub use pass::Updater;
pub use support::{ensure_production_ready, NOT_READY};
