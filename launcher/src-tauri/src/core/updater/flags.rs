//! What «Что проверить» watches in a step of the launcher: the trust
//! boundary, the recipe of the build and the developer's support file. The
//! list and the common facts live in `sources::flags` so release diffs,
//! working-folder diffs and change offers against the launcher all apply the
//! same watch from the running launcher.

pub(super) use crate::sources::flags::LAUNCHER;
