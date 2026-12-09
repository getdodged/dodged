//! The plan of a local operation: the installed package (manifest, content,
//! declaration) read from the library and cached by the manifest file's length
//! and time, with the paths, the identity and the bound originals.

use super::Games;
use super::{CachedPlan, Plan};
use anyhow::{ensure, Context};
use dodged_core::{game, Paths};
use dodged_package::{Hash, OriginalAssets, Package};
use dodged_sdk_proto::ids::GameKey;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Finds the existing sealed `.pack` file for `hash` across library and
/// download cache stores (falling back to the default library path).
fn sealed_pack_path(paths: &Paths, hash: &Hash) -> PathBuf {
    let name = format!("{}.pack", hex::encode(hash));
    for dir in paths.pack_dirs() {
        let candidate = dir.join(&name);
        if candidate.is_file() {
            return candidate;
        }
    }
    paths.pack_file(hash)
}

pub(super) fn local_preparation_ready(plan: &Plan) -> bool {
    plan.assets.as_ref().is_none_or(|assets| {
        assets.sources.iter().all(|source| {
            plan.bindings
                .get(&source.id)
                .is_some_and(|binding| binding.matches_source(source))
        })
    })
}

impl Games {
    /// The installed package (manifest and content) and the manifest file's
    /// length and time, which key the plan cache.
    pub(super) fn read_manifest_descriptor(
        paths: &Paths,
        manifest: &Hash,
    ) -> anyhow::Result<(Package, u64, Option<std::time::SystemTime>)> {
        let descriptor = game::read_package(&paths.pack_dirs(), manifest)?;
        let path = sealed_pack_path(paths, manifest);
        let meta = std::fs::metadata(&path)
            .with_context(|| format!("Cannot inspect {}", path.display()))?;
        Ok((descriptor, meta.len(), meta.modified().ok()))
    }

    /// Cached package descriptor (`manifest` + `content.json`) without reading
    /// or cloning `original-assets.json`; used by frequent `game_status` polls.
    pub(super) fn cached_descriptor(
        &self,
        paths: &Paths,
        manifest: &Hash,
    ) -> anyhow::Result<Arc<Package>> {
        let manifest_path = sealed_pack_path(paths, manifest);
        let packs = manifest_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        if let Ok(meta) = std::fs::metadata(&manifest_path) {
            let cached = self
                .plans
                .lock()
                .ok()
                .and_then(|plans| plans.get(&(packs.clone(), *manifest)).cloned());
            if let Some(cached) = cached {
                if meta.is_file()
                    && cached.manifest_len == meta.len()
                    && cached.manifest_modified == meta.modified().ok()
                {
                    return Ok(cached.descriptor);
                }
            }
        }
        let (descriptor, manifest_len, manifest_modified) =
            Self::read_manifest_descriptor(paths, manifest)?;
        let descriptor = Arc::new(descriptor);
        if let Ok(mut plans) = self.plans.lock() {
            if plans.len() >= 8 {
                plans.clear();
            }
            plans.entry((packs, *manifest)).or_insert_with(|| CachedPlan {
                manifest_len,
                manifest_modified,
                assets_len: None,
                assets_modified: None,
                descriptor: Arc::clone(&descriptor),
                assets: None,
            });
        }
        Ok(descriptor)
    }

    fn load_descriptor_and_assets(
        &self,
        paths: &Paths,
        manifest: &Hash,
    ) -> anyhow::Result<(Arc<Package>, Option<Arc<OriginalAssets>>)> {
        let manifest_path = sealed_pack_path(paths, manifest);
        let packs = manifest_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        if let Ok(meta) = std::fs::metadata(&manifest_path) {
            let cached = self
                .plans
                .lock()
                .ok()
                .and_then(|plans| plans.get(&(packs.clone(), *manifest)).cloned());
            if let Some(cached) = cached {
                if meta.is_file()
                    && cached.manifest_len == meta.len()
                    && cached.manifest_modified == meta.modified().ok()
                {
                    let assets_valid = match cached.descriptor.game().original_assets {
                        None => cached.assets.is_none(),
                        Some(reference) => {
                            let assets_path = sealed_pack_path(paths, &reference.blake3);
                            cached.assets.is_some()
                                && std::fs::metadata(&assets_path).is_ok_and(|assets_meta| {
                                    assets_meta.is_file()
                                        && cached.assets_len == Some(assets_meta.len())
                                        && cached.assets_modified == assets_meta.modified().ok()
                                })
                        }
                    };
                    if assets_valid {
                        return Ok((cached.descriptor, cached.assets));
                    }
                }
            }
        }
        let (descriptor, manifest_len, manifest_modified) =
            Self::read_manifest_descriptor(paths, manifest)?;
        let assets = game::read_declaration(paths, &descriptor)?.map(Arc::new);
        let (assets_len, assets_modified) = match descriptor.game().original_assets {
            Some(reference) => {
                let assets_path = sealed_pack_path(paths, &reference.blake3);
                let meta = std::fs::metadata(&assets_path).ok();
                (
                    meta.as_ref().map(|m| m.len()),
                    meta.and_then(|m| m.modified().ok()),
                )
            }
            None => (None, None),
        };
        let descriptor = Arc::new(descriptor);
        if let Ok(mut plans) = self.plans.lock() {
            if plans.len() >= 8 {
                plans.clear();
            }
            plans.insert(
                (packs, *manifest),
                CachedPlan {
                    manifest_len,
                    manifest_modified,
                    assets_len,
                    assets_modified,
                    descriptor: Arc::clone(&descriptor),
                    assets: assets.clone(),
                },
            );
        }
        Ok((descriptor, assets))
    }

    pub(super) fn game_plan(&self, game: GameKey, active: bool) -> Result<Plan, String> {
        let (paths, release, identity, bindings) = self.delivery.library(|library| {
            let release = if active {
                library.releases().get(&game)
            } else {
                library.chain(game)
            }
            .context("Сначала загрузите игру")?
            .clone();
            let identity = library
                .identity(game)
                .context("Не установлена идентичность игры")?
                .clone();
            Ok((
                library.paths().clone(),
                release,
                identity,
                library.bindings(game, active),
            ))
        })?;
        (|| -> anyhow::Result<Plan> {
            // The one identity check of every preparation and launch: the
            // record of the pinned family that the key names. Installations
            // of another StoreRoot or network (family 4.1 too) stop here.
            ensure!(
                identity == crate::ton_reads::game_identity(game),
                "Установка принадлежит другому магазину"
            );
            let (descriptor, assets) =
                self.load_descriptor_and_assets(&paths, &release.manifest)?;
            Ok(Plan {
                paths,
                identity,
                release,
                descriptor,
                assets,
                bindings,
            })
        })()
        .map_err(|error| format!("{error:#}"))
    }
}
