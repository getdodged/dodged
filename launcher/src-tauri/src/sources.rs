//! Sources, one layer under `core` for the launcher's updater and the page
//! of a game alike:
//! - [`store`] — the role's store of sealed objects (on the disk, or fetched
//!   under the root of a release), the listing, one file and the save into a
//!   folder with `.dodged/` beside the files;
//! - [`history`] — a version and its parents, the files that differ between
//!   two versions, the diff and its numbers;
//! - [`flags`] — «Что проверить» of a diff, watched by a list the caller
//!   gives (the launcher's own — `core/updater/flags.rs`);
//! - `commands` — the page of a game (policy §6): «Код», one file at a time,
//!   and «Скачать в папку…». Nothing is fetched until the player asks; a
//!   file is checked against its BLAKE3 and shown as lines by the limits of
//!   a diff (`dodged_package::diff::file_lines`).
//! - [`folder`] — the working folder: «Мои изменения» and «Подтянуть релиз».
//! - `git` — the folder's own `.git`, written after the save and «Подтянуть».
//! - `history_view` — «История» of the page of a game: the releases as
//!   commits and a commit opened as its diff against its parent.
//! - [`propose`] — «Предложить изменение»: the folder packed, checked and
//!   laid out for the role; the window and the signature are core's.
//! - [`offers`] — the offers of others: the pass, the shelves, the marks;
//!   [`review`] — one opened, its `changes.diff`, and the merge of «Принять».

mod commands;
pub mod flags;
pub mod folder;
mod git;
pub mod history;
mod history_view;
pub mod offers;
pub mod propose;
pub mod review;
pub mod store;

pub use commands::{sources_changes, sources_folder, sources_pull};
pub use commands::{sources_file, sources_save, sources_tree};
pub use folder::adopt_published;
pub use history_view::{sources_diff, sources_file_history, sources_history};
pub use offers::{change_mark, change_offers};
pub use review::change_offer;

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

/// The state of the page: the folder the last save wrote to, which
/// `app_open_folder("sources")` opens. In memory only.
#[derive(Clone, Default)]
pub struct Sources {
    saved: Arc<Mutex<Option<PathBuf>>>,
}

impl Sources {
    /// The folder the last «Скачать в папку…» wrote to.
    pub fn saved(&self) -> Option<PathBuf> {
        self.saved
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

#[cfg(test)]
mod tests;
