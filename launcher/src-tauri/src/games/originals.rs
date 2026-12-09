//! The player's originals of a BYOA game: where their folders are looked for,
//! how a found folder is checked against the declaration, and binding a chosen
//! folder to the release. Originals are only read, never changed.

use super::status::GameStatus;
use super::Games;
use super::{Plan, SourceResolution};
use crate::delivery::Phase;
use crate::folder_dialog;
use anyhow::{ensure, Context};
use dodged_core::originals::{self, SourceBinding};
use dodged_sdk_proto::ids::GameKey;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

fn derive_candidate_roots(
    source: &dodged_package::AssetSource,
    hint_roots: &[PathBuf],
) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    let mut push_unique = |path: PathBuf| {
        if !candidates.contains(&path) {
            candidates.push(path);
        }
    };
    for hint in hint_roots {
        let mut bases = vec![hint.clone()];
        if let Ok(canonical) = originals::resolve_source_root(hint) {
            if !bases.contains(&canonical) {
                bases.push(canonical);
            }
        }
        for base in bases {
            push_unique(base.clone());
            // Enclosing Steam library roots: e.g. when `base` is
            // `<steam_lib>/steamapps/common/<game>`, `<steam_lib>` may be
            // `base.parent().and_then(|p| p.parent())` or 3 levels up.
            for steam_lib in base.ancestors().take(5) {
                if let Ok(discovered) =
                    originals::discover_source_in(source, &[steam_lib.to_path_buf()])
                {
                    for item in discovered {
                        push_unique(item.root);
                    }
                }
                // The launcher knows no game by name: a Steam product is
                // found by its metadata above, a Workshop item by its ids.
                if let dodged_package::Product::SteamWorkshop { app_id, item_id } = &source.product
                {
                    for content in ["steamapps/workshop/content", "workshop/content"] {
                        push_unique(
                            steam_lib
                                .join(content)
                                .join(app_id.to_string())
                                .join(item_id.to_string()),
                        );
                    }
                }
            }
        }
    }
    candidates
}

fn validate_candidate_root(
    source: &dodged_package::AssetSource,
    root: &Path,
    cancel: &AtomicBool,
) -> anyhow::Result<originals::ValidatedSource> {
    let resolved = originals::resolve_source_root(root)?;
    originals::validate_source_with_cancel(source, &resolved, cancel)
}

pub(super) fn resolve_originals(
    plan: &Plan,
    cancel: &AtomicBool,
) -> anyhow::Result<SourceResolution> {
    resolve_originals_from_root(plan, None, cancel)
}

pub(super) fn resolve_originals_from_root(
    plan: &Plan,
    picked: Option<(&str, &Path)>,
    cancel: &AtomicBool,
) -> anyhow::Result<SourceResolution> {
    let mut resolved = SourceResolution::default();
    let Some(assets) = &plan.assets else {
        return Ok(resolved);
    };
    resolved.declared = assets.sources.iter().map(|s| s.id.clone()).collect();
    let mut hint_roots: Vec<PathBuf> = plan
        .bindings
        .values()
        .map(|binding| binding.root.clone())
        .collect();
    let mut prevalidated: Option<(String, SourceBinding)> = None;
    if let Some((picked_id, picked_root)) = picked {
        let source = assets
            .sources
            .iter()
            .find(|source| source.id == picked_id)
            .context("Неизвестный источник")?;
        if !hint_roots.iter().any(|p| p == picked_root) {
            hint_roots.insert(0, picked_root.to_path_buf());
        }
        let mut chosen = validate_candidate_root(source, picked_root, cancel);
        if chosen.is_err() {
            for candidate in derive_candidate_roots(source, &[picked_root.to_path_buf()]) {
                ensure!(!cancel.load(Ordering::Acquire), "Операция отменена");
                if let Ok(value) = validate_candidate_root(source, &candidate, cancel) {
                    chosen = Ok(value);
                    break;
                }
            }
        }
        let value = chosen?;
        if !hint_roots.contains(&value.binding.root) {
            hint_roots.insert(0, value.binding.root.clone());
        }
        prevalidated = Some((source.id.clone(), value.binding));
    }

    for source in &assets.sources {
        ensure!(!cancel.load(Ordering::Acquire), "Операция отменена");
        if let Some((_, ref binding)) = prevalidated.as_ref().filter(|(id, _)| id == &source.id) {
            resolved.bindings.push(binding.clone());
            continue;
        }
        // The same full validation applies to a remembered manual root,
        // a derived root from the chosen game folder, and a discovered Steam candidate.
        let mut validated = plan
            .bindings
            .get(&source.id)
            .and_then(|binding| validate_candidate_root(source, &binding.root, cancel).ok());
        ensure!(!cancel.load(Ordering::Acquire), "Операция отменена");
        if validated.is_none() {
            for candidate in derive_candidate_roots(source, &hint_roots) {
                if let Ok(value) = validate_candidate_root(source, &candidate, cancel) {
                    validated = Some(value);
                    break;
                }
                ensure!(!cancel.load(Ordering::Acquire), "Операция отменена");
            }
        }
        if validated.is_none() {
            for candidate in originals::discover_source(source).unwrap_or_default() {
                if let Ok(value) = validate_candidate_root(source, &candidate.root, cancel) {
                    validated = Some(value);
                    break;
                }
                ensure!(!cancel.load(Ordering::Acquire), "Операция отменена");
            }
        }
        match validated {
            Some(value) => {
                if !hint_roots.contains(&value.binding.root) {
                    hint_roots.push(value.binding.root.clone());
                }
                resolved.bindings.push(value.binding);
            }
            None => {
                resolved.missing.push(source.id.clone());
            }
        }
    }
    Ok(resolved)
}

impl Games {
    pub(super) fn bind_originals(
        &self,
        game: GameKey,
        source_id: Option<String>,
    ) -> Result<GameStatus, String> {
        let (plan, token, cancel) = {
            let _serial = self.delivery.serial()?;
            let plan = self.game_plan(game, false)?;
            if !self.files_ready(game)? || self.delivery.is_busy_installing(game) {
                return Err("Дождитесь завершения загрузки игры".to_owned());
            }
            let manifest = plan.release.manifest;
            let (token, cancel) = self
                .delivery
                .begin_operation(game, manifest, Phase::Checking)?;
            (plan, token, cancel)
        };
        let result = (|| -> anyhow::Result<()> {
            let assets = plan
                .assets
                .as_ref()
                .context("Эта игра не требует оригиналов")?;
            let sources = if let Some(id) = source_id {
                ensure!(
                    assets.sources.iter().any(|source| source.id == id),
                    "Неизвестный источник"
                );
                let Some(root) =
                    folder_dialog::choose("Выберите папку установленной оригинальной игры", true)?
                else {
                    return Ok(());
                };
                resolve_originals_from_root(&plan, Some((&id, &root)), &cancel)?
            } else {
                resolve_originals(&plan, &cancel)?
            };
            self.complete_source_check(game, plan.release.manifest, token, &cancel, sources)
                .map_err(anyhow::Error::msg)
        })()
        .map_err(|error| format!("{error:#}"));
        self.finish(game, token, result.clone());
        // A closed folder dialog changed nothing: the status as it stands.
        result?;
        self.install_status(game)
    }
}
