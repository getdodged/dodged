//! Removal of local generations: `cleanup` of a whole game and `prune` of
//! the generations no release needs. Only our own trees are removed, by
//! `std::fs::remove_dir_all`: it deletes a link (junction, symlink) without
//! entering it and a read-only or hard-linked leaf without touching the file
//! behind it, so whatever the game left in `logs/game` cannot stop removal.

use crate::Paths;
use anyhow::{ensure, Context, Result};
use dodged_package::Hash;
use std::{collections::BTreeSet, fs, path::Path};

use super::{
    game_root, profile_name, validate_ancestors, GameIdentity, Layout, NATIVE, PREPARE,
    WORK_PREFIXES,
};

/// Bound of the stale entries of one game's work directory.
const MAX_WORK_ENTRIES: usize = 131_072;

/// Remove only this game's generated code/data and its AppContainer profiles
/// (Windows keeps in them the TEMP of the game's processes). Caller first
/// stops its job and preparation worker. Saves and installed original games
/// are deliberately separate.
pub fn cleanup(paths: &Paths, identity: &GameIdentity) -> Result<()> {
    let key = identity.key()?;
    for kind in [NATIVE, PREPARE] {
        dodged_roles::sandbox::delete_profile(&profile_name(kind, &key))
            .context("delete the game's AppContainer profile")?;
    }
    remove_managed_root(&game_root(paths, &key))?;
    if let Some(runtime) = paths.game_runtime_root(&key) {
        remove_managed_root(&runtime)?;
    }
    Ok(())
}

fn remove_managed_root(target: &Path) -> Result<()> {
    let parent = target.parent().context("a game folder has a parent")?;
    validate_ancestors(parent)?;
    if !parent.try_exists()? {
        return Ok(());
    }
    let parent = fs::canonicalize(parent)?;
    if !target.try_exists()? {
        return Ok(());
    }
    validate_ancestors(target)?;
    let target = fs::canonicalize(target)?;
    ensure!(
        target.parent() == Some(parent.as_path()),
        "invalid native cleanup root"
    );
    remove_tree(&target)?;
    Ok(())
}

/// Keep generations referenced by the active release and pending update only.
/// The caller excludes concurrently running workers/players before pruning.
pub fn prune(paths: &Paths, identity: &GameIdentity, keep: &[(Hash, String)]) -> Result<()> {
    let key = identity.key()?;
    let root = game_root(paths, &key);
    let runtime = paths.game_runtime_root(&key);
    if !root.try_exists()? && !runtime.as_ref().is_some_and(|r| r.try_exists().unwrap_or(false)) {
        return Ok(());
    }
    // Remove legacy mutable subdirs left inside `<library>/common/<game>` by
    // builds before runtime isolation so `common/` holds `releases/` only.
    if runtime.is_some() {
        for legacy in ["prepared", "work", "logs"] {
            let dir = root.join(legacy);
            if dir.try_exists()? {
                remove_managed_root(&dir)?;
            }
        }
    }
    let layout = Layout::new(paths, identity)?;
    let release_keys: BTreeSet<_> = keep.iter().map(|(hash, _)| hex::encode(hash)).collect();
    let prepared_keys: BTreeSet<_> = keep.iter().map(|(_, key)| key.clone()).collect();
    ensure!(
        prepared_keys.iter().all(|key| crate::is_hex64(key)),
        "invalid preparation key"
    );
    for (parent, keys) in [
        (&layout.releases, release_keys),
        (&layout.prepared, prepared_keys),
    ] {
        for entry in fs::read_dir(parent)? {
            let entry = entry?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| anyhow::anyhow!("invalid generation name"))?;
            ensure!(crate::is_hex64(&name), "unexpected native generation name");
            if !keys.contains(&name) {
                remove_generation(parent, &entry.path())?;
            }
        }
    }
    let work = fs::canonicalize(&layout.work)?;
    for (count, entry) in fs::read_dir(&work)?.enumerate() {
        ensure!(
            count < MAX_WORK_ENTRIES,
            "too many stale native work directories"
        );
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let owned = WORK_PREFIXES.iter().any(|prefix| {
            name.strip_prefix(prefix).is_some_and(|suffix| {
                !suffix.is_empty()
                    && suffix.len() <= 64
                    && suffix.bytes().all(|c| c.is_ascii_alphanumeric())
            })
        });
        if !owned {
            continue;
        }
        let target = entry.path();
        validate_ancestors(&target)?;
        let target = fs::canonicalize(target)?;
        ensure!(
            target.parent() == Some(work.as_path()),
            "work directory outside native root"
        );
        remove_tree(&target)?;
    }
    Ok(())
}

pub(super) fn remove_generation(parent: &Path, target: &Path) -> Result<()> {
    validate_ancestors(target)?;
    ensure!(
        target
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(crate::is_hex64),
        "invalid native generation name"
    );
    let parent = fs::canonicalize(parent)?;
    let target = fs::canonicalize(target)?;
    ensure!(
        target.parent() == Some(parent.as_path()),
        "generation outside managed root"
    );
    remove_tree(&target)?;
    Ok(())
}

/// `target` is canonical and checked by the caller to be ours.
fn remove_tree(target: &Path) -> Result<()> {
    fs::remove_dir_all(target)
        .with_context(|| format!("remove managed native directory {}", target.display()))
}
