//! The packer of a ready native game folder, package v3 (protocol §4): one
//! packer for the developer commands of `dodged_net_peer` and the
//! publisher wizard of the launcher (`src-tauri/src/publish.rs`).
//!
//! - [`author_blocks`] packs a game: it scans the folder, hashes every
//!   file, cuts the files into blocks, stores each as a zstd frame or as it
//!   is and writes the packs (`blocks/1`): `content.json` and a folder of
//!   packs. Blocks of a release packed before are copied, not compressed
//!   again.
//! - [`manifest_bytes`] writes the root of a template with its `gameKey`:
//!   the root changes when the key is known, the content and the packs do
//!   not.
//! - [`stage_package`] checks every listed file, pack and the declaration and
//!   puts the exact objects into a PackStore, the root last. The packs of a
//!   content in blocks lie in `packs` beside its `content.json` and move
//!   into the store.
//! - A launcher (`kind: "launcher"`) keeps the old form, so that a launcher
//!   before `blocks/1` can read its next version: [`author_content`] lists
//!   whole files in transport packs and writes nothing.
//! - Sources are always whole files, so that each is read alone (protocol
//!   §4): a second `content.json`, named by `payload.source`, staged and
//!   seeded with the release. A launcher's are its whole folder
//!   ([`author_content`]); a game's are the text files of its project
//!   folder, without the paths its `.gitignore` files leave out
//!   ([`author_game_sources`]); [`game_sources_stamp`] tells by metadata
//!   alone, by the same rules, whether they may have changed.
//!
//! - A curator list (`kind: "curator-list"`, protocol §6) has no folder:
//!   [`author_list`] writes `list.json` and its root, [`stage_list`] puts
//!   them and the card images into a PackStore.
//!
//! The folder is only read: no file of the game, its EXE included, is
//! changed. Original game inputs and prepared outputs never enter the store.

mod authoring;
mod cut;
mod folder;
mod ignore;
mod staging;

pub use authoring::{
    author_blocks, author_content, author_game_sources, author_launcher_sources, author_list,
    game_sources_stamp, inventory_files, launcher_sources, manifest_bytes, package_native,
    Authored, GameSources, ListPage, LAUNCHER_RECIPE,
};
pub use cut::{Previous, ZSTD_LEVEL};
pub use staging::{stage, stage_list, stage_package, stage_package_with_packs, stage_tree};

#[cfg(test)]
mod tests;
