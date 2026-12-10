//! The publisher wizard (policy §8; protocol §3.3, §3.4, §4): a folder of a
//! ready native game → package v3 (`dodged_net::package`) → `Register`
//! when the record does not exist yet → the manifest gets its `gameKey` →
//! the release objects go into the role's store → `Publish` of
//! `manifestHash`, written to the publish journal before it is signed
//! (`releases::Book::journal_publish`).
//!
//! - The launcher changes no file of the game: its EXE is not patched. The
//!   wizard shows the GameKey; the developer puts it into the game for the
//!   self-check by `Welcome.gameKey`.
//! - The publisher and the guardian are any wallets. A message is signed by
//!   the launcher's wallet (after the native confirmation) or by a
//!   wallet on another device through a `ton://transfer` link and its QR
//!   code (`releases::transfer_link_to`).
//! - Paths come from native dialogs only, never from the WebView: a page of
//!   the WebView cannot make the launcher read and seed another folder.
//! - Drafts live in `<app data>/publish/<id>/`: `draft.json`, `content.json`
//!   and `manifest.json`. The content and the packs do not depend on the
//!   GameKey: after `Register` only the root is written again.
//! - A launcher (policy §9) is a draft with a folder of sources: they are
//!   packed by the same packer into `source.json` (`payload.source`), the
//!   root is of kind `launcher`, and the sources are seeded with the release.
//! - An existing record is changed by one message and no draft (`change`):
//!   its price by the publisher; on or off sale and its invoice key by the
//!   guardian; its payout address by the payout address itself (`SetPayout`).
//! - The steps are plain functions (`steps`); a command (`commands`) passes
//!   its arguments to one and answers what it returns.
//! - A curator's list (protocol §6) is a draft without a folder (`list`):
//!   the favorites and the marks of the user instead of the packing step,
//!   then the same record, seeding and `Publish` — one button. Once that
//!   list is in TON and signed here, every favorite and mark publishes
//!   itself, one `Publish` at a time (`queue`).

mod change;
mod commands;
mod draft;
mod list;
mod queue;
mod record;
mod steps;
#[cfg(test)]
mod tests;
mod view;

pub use commands::{
    publish_bind, publish_board_place, publish_choose, publish_collection,
    publish_collection_status, publish_deposit, publish_drafts, publish_forget, publish_pack,
    publish_record_change, publish_record_status, publish_records, publish_register,
    publish_release, publish_reuse_previous, publish_source,
};
pub use commands::{publish_image, publish_image_data};
pub use steps::{marks_changed, on_collection_updated, on_preferences_updated};
